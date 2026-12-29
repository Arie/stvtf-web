//! Many matches at once: started, found, watched, saved and stopped.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};

pub(crate) use super::address::is_public;
pub(crate) use super::ids::{Own, demo_id, is_id, own_demo, random_id};
use super::record::{LiveFile, record};
use super::session::join;
pub(crate) use super::session::{Listed, Session};
pub(crate) use super::store::{Store, demo_dem, demo_info};
use crate::cli::{DEFAULT_TV_PASSWORD, parse_connect};
use crate::matches::demostf;
use crate::matches::hub::{SharedHub, watch_into};
use crate::matches::live_demos::{self, LiveDemos};
use crate::report::fault;
use crate::sync::lock;
use crate::voice::who::WhoIsWho;

/// What makes a demo of ours, for the thread that plays it.
pub(super) type MadeDemo = Box<dyn Fn() -> Result<(Vec<u8>, Vec<stvtf::output::Voice>)> + Send>;

/// A live match in play stays watched with nobody watching it for this long, at most.
pub(super) const UNWATCHED_PLAY: Duration = Duration::from_hours(6);

/// A match nobody has watched for this long makes room for a new one when there are as many as
/// there may be (one just started has no viewer yet either).
pub(crate) const MAKES_ROOM: Duration = Duration::from_mins(3);

/// Matches one person may have started at once (see [`Sessions::open_as`]).
pub(crate) const MATCHES_PER_PERSON: usize = 4;

/// How long a process told to stop, and taken over, waits for its files to be asked for: the next
/// one's streams need their signon first.
pub(super) const ASK_WAIT: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 12_000 });

/// How long a process told to stop records on for the recordings asked for and not yet at the
/// tick asked at: some more than a new connection's first frame is ahead of the stream (11 s
/// seen). With [`ASK_WAIT`], which a stop waits once, within the 30 s Kamal gives a container to
/// stop.
pub(crate) const STOP_WAIT: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 15_000 });

/// A saved match that no process had for this long is not picked up: its server is another
/// match's by now. As long as a live match's recording is kept unwritten (see `rooms::registry`).
pub(super) const SAVED_KEPT: Duration = Duration::from_hours(1);

/// The server of a match that watches none: the demo, a demos.tf demo.
pub(super) const NOWHERE: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));

pub struct Sessions {
    pub(super) map: Mutex<HashMap<String, Arc<Session>>>,
    /// Refuse private and internal addresses: for a server that strangers can use.
    pub public: bool,
    pub max: usize,
    pub hz: f32,
    pub store: Option<Store>,
    /// Keep `.dem` files in the store for rooms' relays (`--relay-ports`): live matches recorded,
    /// demos.tf demos kept.
    pub demos: bool,
    /// How long a saved match no process had is still picked up at start: [`SAVED_KEPT`], or
    /// `--linger` if longer.
    pub saved_kept: Duration,
    /// This process's mark in the store, once it took the folder over.
    pub(super) claim: String,
    /// Held while a saved match is picked up, so that it is picked up once: its recording is
    /// read from its file then, which is not done under the lock on `map`.
    picking: Mutex<()>,
}

impl Sessions {
    pub fn new(public: bool, max: usize, hz: f32) -> Self {
        Sessions {
            map: Mutex::default(),
            public,
            max,
            hz,
            store: None,
            demos: false,
            saved_kept: SAVED_KEPT,
            claim: random_id(),
            picking: Mutex::default(),
        }
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Session>>> {
        lock(&self.map)
    }

    /// The session `id`, or one the release this process replaces started after this one took
    /// over its folder, picked up as its page reconnects here.
    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        let known = |id: &str| self.lock().get(id).cloned();
        if let Some(s) = known(id) {
            return Some(s);
        }
        let store = self.store.as_ref()?;
        if !is_id(id) || !store.path(id).exists() {
            return None;
        }
        let _picking = lock(&self.picking);
        // Another page of it may have picked it up meanwhile.
        if let Some(s) = known(id) {
            return Some(s);
        }
        let s = self.pick_up(store, id)?;
        self.lock().insert(s.id.clone(), s.clone());
        Some(s)
    }

    /// The matches watched live now.
    pub(crate) fn live(&self) -> Vec<Arc<Session>> {
        lock(&self.map).values().filter(|s| s.is_live()).cloned().collect()
    }

    /// The ids of the matches whose recordings, and demos rooms can be relayed from, are in use:
    /// live, or given up but not ended.
    pub(crate) fn recorded(&self) -> std::collections::HashSet<String> {
        lock(&self.map).values().filter(|s| s.watches_server()).map(|s| s.id.clone()).collect()
    }

    pub fn list(&self) -> Vec<Listed> {
        let mut all: Vec<Listed> = self.lock().values().map(|s| s.listed()).collect();
        all.sort_by(|a, b| b.watching_for.cmp(&a.watching_for).then_with(|| a.id.cmp(&b.id)));
        all
    }

    /// The matches going that `owner` started, or that count against `by`.
    pub fn of(&self, owner: Option<&str>, by: Option<&str>) -> Vec<Listed> {
        let theirs =
            |s: &Session| (owner.is_some() && s.owner.as_deref() == owner) || (by.is_some() && s.by.get().map(String::as_str) == by);
        let mut all: Vec<Listed> =
            self.lock().values().filter(|s| !s.pinned && !s.done.load(Ordering::Relaxed) && theirs(s)).map(|s| s.listed()).collect();
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all
    }

    /// Whether any match, the demo included, is on `map`.
    pub fn on_map(&self, map: &str) -> bool {
        self.lock().values().any(|s| lock(&s.hub).map.as_deref() == Some(map))
    }

    /// The session for a connect string, joining one already watching that server. `owner`, who
    /// asked for it, limits nothing (anyone may watch any number of matches); of a new match they
    /// have a say in its voice, joining one they are only logged. `reservation` links the match
    /// to the site's reservation for the list of matches.
    pub fn open(&self, line: &str, owner: Option<&str>, reservation: Option<u64>) -> Result<Arc<Session>> {
        self.open_as(None, line, owner, reservation)
    }

    /// [`Sessions::open`], a new match counting against `by` (none: a streamer, the console).
    pub fn open_as(&self, by: Option<&str>, line: &str, owner: Option<&str>, reservation: Option<u64>) -> Result<Arc<Session>> {
        let (target, password) = parse_connect(line).ok_or_else(|| anyhow!("no server address"))?;
        let password = password.unwrap_or_else(|| DEFAULT_TV_PASSWORD.into());
        // Connect to the address that was checked, not whatever the name resolves to later.
        let server = stvtf::watch::resolve(&target)?;
        if self.public && !is_public(server.ip()) {
            bail!("{target} is not a public address");
        }
        let mut map = self.lock();
        if let Some(s) =
            map.values().find(|s| s.watches_server() && s.server == server && s.password == password && !s.done.load(Ordering::Relaxed))
        {
            s.link(reservation);
            return Ok(join(s, owner));
        }
        self.check_person(&mut map, by)?;
        self.check_room(&mut map)?;
        let s = self.start(random_id(), server, password, owner.map(str::to_string), SharedHub::default(), false);
        map.insert(s.id.clone(), s.clone());
        if let Some(by) = by {
            let _ = s.by.set(by.to_string());
        }
        s.link(reservation);
        tracing::info!("match {} started on {server}, owner {}", s.label(), owner.unwrap_or("-"));
        if let Some(store) = &self.store
            && let Err(e) = store.save(&s)
        {
            fault!("saving match {}: {e:#}", s.id);
        }
        Ok(s)
    }

    /// The session playing demos.tf demo `demo`, joining one already playing it (where it is now)
    /// or starting it from the beginning; `owner` as for [`Sessions::open`], a new one counting
    /// against `by` as for [`Sessions::open_as`]. It is not saved for the next process.
    pub fn open_demo_as(&self, by: Option<&str>, demo: u64, owner: Option<&str>) -> Result<Arc<Session>> {
        self.play_demo(by, demo, owner, None)
    }

    /// The session playing demo `demo`, uploaded here and kept (see [`Sessions::open_demo_as`]):
    /// none when nothing is kept of it.
    pub fn open_upload_as(&self, by: Option<&str>, demo: u64) -> Option<Result<Arc<Session>>> {
        let store = self.store.as_ref()?;
        let info: serde_json::Value = serde_json::from_slice(&store.read(&demo_info(demo)).ok()?).ok()?;
        if !info["of"].is_null() || (store.kept_output(demo).is_none() && !store.has(&demo_dem(demo))) {
            return None;
        }
        Some(self.play_demo(by, demo, None, None))
    }

    /// The session playing match `id`'s demo `file` with its comms in it, as a demo of its own
    /// (see [`Sessions::open_demo_as`]). Once more is recorded or said, or someone in it is said
    /// to be another player (`who`), it is another demo.
    pub fn open_comms_demo_as(&self, by: Option<&str>, id: &str, file: &str, who: WhoIsWho) -> Result<Arc<Session>> {
        let dir = self.store.as_ref().map(|s| s.dir.clone()).ok_or_else(|| anyhow!("no demos are kept here"))?;
        let whom = |key: &str| who.account_now(key);
        let key = live_demos::comms_key(&dir, id, file, &whom).filter(|_| is_id(id)).ok_or_else(|| anyhow!("no such demo"))?;
        let of = (id.to_string(), file.to_string());
        let (id, file) = of.clone();
        let made = move || {
            let built = live_demos::build(&dir, &id, &file, &|key| who.account_now(key))?;
            Ok((built.demo, built.nobodys))
        };
        let demo = own_demo(Own::Comms, &key);
        let s = self.play_demo(by, demo, None, Some((of.clone(), Box::new(made))))?;
        // What it is of, for its link once it no longer plays.
        if let Some(store) = &self.store {
            let _ = std::fs::write(store.dir.join(demo_info(demo)), serde_json::json!({ "of": [of.0, of.1] }).to_string());
        }
        Ok(s)
    }

    /// The session playing what demo `demo` was of, a match's demo with its comms (see
    /// [`Sessions::open_comms_demo_as`]): another demo than `demo` if more is known of it since.
    /// None when it was no such demo, or its match's demo is no longer kept.
    pub fn open_kept_comms_as(&self, by: Option<&str>, demo: u64, who: WhoIsWho) -> Option<Arc<Session>> {
        let info: serde_json::Value = serde_json::from_slice(&self.store.as_ref()?.read(&demo_info(demo)).ok()?).ok()?;
        self.open_comms_demo_as(by, info["of"][0].as_str()?, info["of"][1].as_str()?, who).ok()
    }

    /// Plays demo `demo`: demos.tf's, or the one `made`, of a match's demo with its comms. Its
    /// file is kept for relays.
    pub(super) fn play_demo(
        &self,
        by: Option<&str>,
        demo: u64,
        owner: Option<&str>,
        made: Option<((String, String), MadeDemo)>,
    ) -> Result<Arc<Session>> {
        let mut map = self.lock();
        if let Some(s) = map.values().find(|s| s.demo == Some(demo) && !s.done.load(Ordering::Relaxed)) {
            return Ok(join(s, owner));
        }
        self.check_person(&mut map, by)?;
        self.check_room(&mut map)?;
        let mut session = Session::new(demo_id(demo), SharedHub::default(), NOWHERE, String::new(), owner.map(str::to_string), false);
        session.demo = Some(demo);
        session.store.clone_from(&self.store);
        let (of, made) = made.unzip();
        session.comms_of = of;
        if let Some(by) = by {
            let _ = session.by.set(by.to_string());
        }
        let s = Arc::new(session);
        let kept = self.store.clone().map(|store| demostf::DemoFiles { store, dem: self.demos });
        let (player, hz) = (s.clone(), self.hz);
        let thread = std::thread::spawn(move || {
            crate::report::tag("match", &player.id);
            let made = made.as_deref().map(|m| m as demostf::Made);
            if let Err(e) =
                demostf::play(&player.hub, demo, hz, &|| player.watched(), &player.stop, kept.as_ref(), made, &*player, &|output| {
                    player.has_output(output);
                })
            {
                tracing::info!("match {} (demo {demo}) gave up: {e:#}", player.label());
            }
            player.done.store(true, Ordering::Relaxed);
        });
        *lock(&s.thread) = Some(thread);
        map.insert(s.id.clone(), s.clone());
        tracing::info!("match {} started on demo {demo}, owner {}", s.label(), owner.unwrap_or("-"));
        Ok(s)
    }

    /// Matches that count towards `max`.
    pub fn running(&self) -> usize {
        self.lock().values().filter(|s| !s.pinned).count()
    }

    /// Whether another match may start: there must be fewer than `max`. When there are not, the
    /// one nobody has watched the longest, for [`MAKES_ROOM`] at least (kept on for its players,
    /// see [`Sessions::reap`]), makes room.
    pub(super) fn check_room(&self, map: &mut HashMap<String, Arc<Session>>) -> Result<()> {
        if map.values().filter(|s| !s.pinned).count() < self.max {
            return Ok(());
        }
        let Some(s) = longest_unwatched(map.values().filter(|s| !s.pinned)).and_then(|id| map.remove(&id)) else {
            bail!("already watching {} matches, the most this server does", self.max);
        };
        self.end(&s, "making room");
        Ok(())
    }

    /// Whether `by` may start another match: fewer than [`MATCHES_PER_PERSON`] of theirs, or one
    /// nobody has watched for [`MAKES_ROOM`], which ends.
    pub(super) fn check_person(&self, map: &mut HashMap<String, Arc<Session>>, by: Option<&str>) -> Result<()> {
        let Some(by) = by else { return Ok(()) };
        let theirs: Vec<&Arc<Session>> =
            map.values().filter(|s| s.by.get().is_some_and(|b| b == by) && !s.done.load(Ordering::Relaxed)).collect();
        if theirs.len() < MATCHES_PER_PERSON {
            return Ok(());
        }
        let Some(s) = longest_unwatched(theirs).and_then(|id| map.remove(&id)) else {
            bail!("You are watching {MATCHES_PER_PERSON} matches already: close one first.");
        };
        self.end(&s, "making room for its starter's next");
        Ok(())
    }

    /// Watches `server` as session `id`, recording it (`resume`: going on from its saved recording,
    /// before the watcher makes any demo, so the demos go on from its loads). Not in the map yet.
    pub(super) fn start(
        &self,
        id: String,
        server: SocketAddr,
        password: String,
        owner: Option<String>,
        hub: SharedHub,
        resume: bool,
    ) -> Arc<Session> {
        let s = Arc::new(Session::new(id, hub, server, password, owner, false));
        let demos = self.store.as_ref().filter(|_| self.demos).map(|store| LiveDemos::started_by(&store.dir, &s.id, s.owner.clone()));
        if let Some(d) = &demos {
            let _ = s.demos.set(d.clone());
        }
        record(&s, self.store.as_ref(), &self.claim, resume);
        let (watcher, hz) = (s.clone(), self.hz);
        let thread = std::thread::spawn(move || {
            crate::report::tag("match", &watcher.id);
            let demos = demos.map(|d| d as Arc<dyn stvtf::demo::Files>);
            if let Err(e) = watch_into(&watcher.hub, &server.to_string(), &watcher.password, hz, demos, &watcher.stop) {
                tracing::info!("match {} gave up: {e}", watcher.label());
            }
            watcher.done.store(true, Ordering::Relaxed);
        });
        *lock(&s.thread) = Some(thread);
        s
    }

    /// Takes the folder over and picks up the matches a previous process saved (the one a deploy
    /// replaces), each under its old link and with its feed so far. Returns how many. Those no
    /// process had for [`Sessions::saved_kept`] (left by one that crashed long ago) are forgotten instead.
    pub fn restore(&self) -> usize {
        let Some(store) = &self.store else { return 0 };
        if let Err(e) = store.claim(&self.claim) {
            fault!("taking over {}: {e:#}", store.dir.display());
        }
        let Ok(entries) = std::fs::read_dir(&store.dir) else { return 0 };
        let _picking = lock(&self.picking);
        let mut restored = 0;
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if !is_id(&id) || self.lock().contains_key(&id) {
                continue;
            }
            let live = LiveFile::new(store, &id, &self.claim);
            if let Some(unheld) = live.unheld_for().filter(|t| *t > self.saved_kept) {
                tracing::info!("saved match {} is forgotten: no process had it for {} min", super::ids::logged(&id), unheld.as_secs() / 60);
                store.forget(&id);
                live.forget();
                continue;
            }
            if let Some(s) = self.pick_up(store, &id) {
                self.lock().insert(id, s);
                restored += 1;
            }
        }
        restored
    }

    /// Watches the match saved as `id` again, or drops its file if it cannot be read. Not in the
    /// map yet, and not to be called with the map locked: it reads the match's recording so far.
    pub(super) fn pick_up(&self, store: &Store, id: &str) -> Option<Arc<Session>> {
        let Ok(saved) = store.load(id) else {
            fault!("dropping unreadable saved match {id}");
            store.forget(id);
            return None;
        };
        let hub = SharedHub::default();
        {
            let mut h = lock(&hub);
            h.map = saved.map;
            h.history = saved.history.into_iter().map(Into::into).collect();
        }
        let s = self.start(id.to_string(), saved.server, saved.password, saved.owner, hub, true);
        if let Some(by) = saved.by {
            let _ = s.by.set(by);
        }
        if let Some(invite) = saved.voice_invite {
            let _ = s.comms.invite.set(invite);
        }
        *lock(&s.comms.mumble) = saved.mumble;
        s.link(saved.reservation);
        Some(s)
    }

    /// Saves every running match, with its feed so far, unless a newer process took the store
    /// over: it has these matches already, apart from the ones it ended.
    pub fn persist(&self) {
        let Some(store) = &self.store else { return };
        if store.taken_over(&self.claim) {
            return;
        }
        let running: Vec<Arc<Session>> = self.lock().values().filter(|s| !s.pinned).cloned().collect();
        for s in running {
            if let Err(e) = store.save(&s) {
                fault!("saving match {}: {e:#}", s.id);
            }
            // Saved only when its feed changes: touched so that a match this process still has,
            // its watcher given up or quiet, is not taken for one nobody had.
            store.touch(&s.id);
        }
    }

    /// A fixed session at `/w/<id>/` fed by `feed` (a recorded match on a loop, say). It is never
    /// reaped and nothing waits for its thread.
    pub fn pin(&self, id: &str, feed: impl FnOnce(&Session) + Send + 'static) {
        let s = Arc::new(Session::new(id.to_string(), SharedHub::default(), NOWHERE, String::new(), None, true));
        let session = s.clone();
        std::thread::spawn(move || feed(&session));
        self.lock().insert(id.to_string(), s);
    }

    /// Stops and forgets the sessions nobody has watched for `linger`, but for a live match still
    /// in play (see [`Session::in_play`]), which goes on being watched (and recorded, for those
    /// who come back to it) for up to [`UNWATCHED_PLAY`]. Their watchers disconnect on their own;
    /// nothing waits for them.
    pub fn reap(&self, linger: Duration) {
        let idle: Vec<Arc<Session>> = {
            let mut map = self.lock();
            let idle: Vec<String> = map
                .values()
                .filter(|s| !s.pinned)
                .filter(|s| {
                    lock(&s.idle_since).is_some_and(|t| {
                        let idle = t.elapsed();
                        idle >= linger && (idle >= UNWATCHED_PLAY || !s.in_play())
                    })
                })
                .map(|s| s.id.clone())
                .collect();
            idle.iter().filter_map(|id| map.remove(id)).collect()
        };
        for s in idle {
            self.end(&s, "unwatched");
        }
    }

    /// Stops a session already taken out of the map, and forgets its saved file.
    pub(super) fn end(&self, s: &Session, why: &str) {
        // Stopped once a save in progress is done, so no save writes the file again once forgotten.
        {
            let _saving = lock(&s.saving);
            s.stop.store(true, Ordering::Relaxed);
        }
        s.ended(why);
        if let Some(store) = &self.store {
            store.forget(&s.id);
            LiveFile::new(store, &s.id, &self.claim).forget();
            self.forget_voice(store, &s.id);
        }
        if let Some(d) = s.demos.get() {
            d.forget();
        }
    }

    /// Waits while a recording is asked for and written on to the tick asked at, for
    /// [`STOP_WAIT`] at most: its match is not cut short of that tick, nor is its demo.
    pub fn finish_giving(&self) {
        let told = std::time::Instant::now();
        // Taken over by a release whose streams have no tick yet: it has asked for nothing so
        // far, and what is given now would end short of where it begins.
        let taken_over = self.store.as_ref().is_some_and(|store| store.taken_over(&self.claim));
        // A match whose watcher gave up is recorded no more: nobody asks for its file at a tick.
        let unasked = |s: &Arc<Session>| s.is_live() && !s.giving.load(Ordering::Relaxed) && s.live.get().is_some_and(|r| r.is_written());
        while taken_over && told.elapsed() < ASK_WAIT && self.lock().values().any(unasked) {
            std::thread::sleep(super::record::RECORD_POLL);
        }
        let told = std::time::Instant::now();
        while told.elapsed() < STOP_WAIT && self.lock().values().any(|s| s.giving.load(Ordering::Relaxed)) {
            std::thread::sleep(super::record::RECORD_POLL);
        }
    }

    /// Disconnects every watcher cleanly, once the recordings asked for are given (see
    /// [`Sessions::finish_giving`]): a stop that saves nothing in between.
    #[cfg(test)]
    pub fn stop_all(&self) {
        self.finish_giving();
        self.disconnect_all();
    }

    /// Disconnects every watcher cleanly, so the servers free their `SourceTV` slots. Their saved
    /// files stay for the process that takes over, the recordings this one writes closed into
    /// theirs.
    pub fn disconnect_all(&self) {
        let all: Vec<Arc<Session>> = self.lock().drain().map(|(_, s)| s).collect();
        for s in &all {
            s.stop.store(true, Ordering::Relaxed);
            if let (Some(store), Some(recording)) = (&self.store, s.live.get()) {
                LiveFile::new(store, &s.id, &self.claim).give(recording);
            }
        }
        for s in all {
            if let Some(t) = lock(&s.thread).take() {
                let _ = t.join();
            }
        }
    }
}

/// The id of the one of `sessions` nobody has watched the longest, for [`MAKES_ROOM`] at least.
pub(super) fn longest_unwatched<'a>(sessions: impl IntoIterator<Item = &'a Arc<Session>>) -> Option<String> {
    sessions
        .into_iter()
        .filter_map(|s| lock(&s.idle_since).filter(|t| t.elapsed() >= MAKES_ROOM).map(|t| (t, s.id.clone())))
        .min_by_key(|(t, _)| *t)
        .map(|(_, id)| id)
}
