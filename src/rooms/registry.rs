//! The rooms open now. With a store (`--sessions`), each is saved as it goes, so the process that
//! replaces this one (a deploy) picks it up when its pages reconnect: a pause of a second or two.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::matches::live_demos;
use crate::matches::recording::Recording;
use crate::matches::sessions::{
    DEMO_PREFIX, LIVE_PREFIX, Session, Sessions, Store, Viewer, age, demo_dem, demo_output, is_kept_demo, logged, sweep_demos,
};
use crate::relays::pool::{DemoOf, Offer, Pool};
use crate::report::fault;
use crate::rooms::room::{Room, Saved, StartAt, read_marker};
use crate::sync::lock;

/// A saved room nobody came back for is dropped after this long.
const STALE: Duration = Duration::from_hours(1);
/// A room picked up within this of its last save played on meanwhile (a deploy): after longer its
/// process was gone, and so was its relay.
const PLAYED_ON: Duration = Duration::from_mins(2);
/// A room file not saved or touched for this long has no process playing it (they do every second,
/// but not while they stop).
const QUIET: Duration = Duration::from_secs(5);
/// A live match's `.dem` file not written for this long is past what its recording keeps.
const LIVE_DEMO_KEPT: Duration = Duration::from_hours(3);
/// Demos kept with their comms, to download, to watch, and for their teams to say whose voice
/// is whose: for 30 days, and at most 25 GB of them unless `--comms-gb` says otherwise (the
/// oldest go first).
pub(crate) const COMMS_DEMOS_KEPT: Duration = Duration::from_hours(30 * 24);
const COMMS_DEMOS_BUDGET: u64 = 25 << 30;

/// demos.tf demos kept for the next to play them (the file, and what it decodes to): for a
/// month since last played, and at most 10 GB of them unless `--demos-gb` says otherwise (the
/// longest unplayed go first).
const DEMOS_KEPT: Duration = Duration::from_hours(30 * 24);
const DEMOS_BUDGET: u64 = 10 << 30;

#[derive(Default)]
pub(crate) struct Rooms {
    /// The rooms open here, by id.
    open: Mutex<HashMap<String, Entry>>,
    /// Where they are saved, if anywhere.
    store: Option<Store>,
    /// The recordings of demos that picked-up rooms play, while a room plays them: rooms on the
    /// same demo share one.
    shared: Mutex<HashMap<String, Weak<Recording>>>,
    /// The ports rooms are relayed on, if they are (`--relay-ports`).
    relays: Option<Arc<Pool>>,
    /// Where the maps' geometry is kept, for the relays to draw strokes on their floors.
    maps: Option<PathBuf>,
    /// Quiet room files found to have no relay.
    unrelayed: Mutex<HashSet<String>>,
    /// This process's mark in the room files it saves: a room is saved by one process at a time.
    mark: String,
    /// The most bytes of demos with comms kept (`--comms-gb`); else `COMMS_DEMOS_BUDGET`.
    comms_budget: Option<u64>,
    /// The most bytes of demos.tf and uploaded demos kept (`--demos-gb`); else `DEMOS_BUDGET`.
    demos_budget: Option<u64>,
}

/// A room open here, and what goes with it.
struct Entry {
    room: Arc<Room>,
    /// What it plays; none for a private playback, which is not saved.
    source: Option<Source>,
    /// A room on a live match keeps it watched, till the entry goes.
    _viewer: Option<Viewer>,
    /// Who opened it, for the limits per person, and when.
    by: Option<(String, Instant)>,
    /// A hash of each of its files as last written here: a file that is still the same is only
    /// touched.
    written: HashMap<String, u64>,
}

impl Entry {
    fn new(room: &Arc<Room>, source: Option<Source>, by: Option<&str>) -> Entry {
        let by = by.map(|by| (by.to_string(), Instant::now()));
        Entry { room: room.clone(), source, _viewer: None, by, written: HashMap::new() }
    }

    fn is_private(&self) -> bool {
        self.source.is_none()
    }
}

/// Private playbacks at once, at most.
pub(crate) const MAX_PRIVATE: usize = 200;
/// Rooms and private playbacks one person may have opened at once.
pub(crate) const ROOMS_PER_PERSON: usize = 2;
pub(crate) const PRIVATE_PER_PERSON: usize = 3;

/// What a room plays: a fixed match's recording, there again in the next process; a demos.tf
/// demo's output, saved beside the rooms on it since its match is not; or a live match's
/// recording, which the match keeps.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
enum Source {
    Pinned(String),
    Demo(u64),
    Live(String),
}

#[derive(Deserialize, Serialize)]
struct SavedRoom {
    source: Source,
    room: Saved,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    /// The mark of the process that saved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark: Option<String>,
}

/// Whose a room's file is.
#[derive(Deserialize)]
struct SavedBy {
    mark: Option<String>,
}

/// Whose a saved room's file is.
enum Held {
    Here,
    Another,
    /// Saved by a process from before rooms were marked.
    Unmarked,
}

/// What keeps match `from` watched for a room on it: a live one only.
fn watching(from: &Arc<Session>, source: &Source) -> Option<Viewer> {
    matches!(source, Source::Live(_)).then(|| Viewer::new(from.clone()))
}

/// What the names of a room's files in the store start with.
const ROOM_PREFIX: &str = "room-";

/// A room's file in the store, and the file of its marker.
fn file(id: &str) -> String {
    format!("{ROOM_PREFIX}{id}")
}
fn marker_file(id: &str) -> String {
    format!("{}-marker", file(id))
}

impl Rooms {
    pub(crate) fn new(store: Option<Store>, relays: Option<Arc<Pool>>) -> Rooms {
        Rooms { store, relays, mark: crate::matches::sessions::random_id(), ..Rooms::default() }
    }

    /// Their relays draw strokes on the floors of the maps kept in `cache`.
    pub(crate) fn with_maps(mut self, cache: PathBuf) -> Rooms {
        self.maps = Some(cache);
        self
    }

    /// The most bytes kept of demos with comms, and of demos.tf and uploaded demos, as the
    /// `options` say.
    pub(crate) fn with_budgets(mut self, options: &crate::cli::Options) -> Rooms {
        (self.comms_budget, self.demos_budget) = (Some(options.comms_budget), Some(options.demos_budget));
        self
    }

    /// Tells `room` where the maps' geometry is, for the floors it draws on.
    fn give_maps(&self, room: &Room) {
        if let Some(maps) = &self.maps {
            room.set_maps(maps.clone());
        }
    }

    /// Lets `room` be relayed to TF2 clients, from where `demo_of` says its demos are.
    fn offer(&self, room: &Room, demo_of: Option<DemoOf>) {
        if let (Some(relays), Some(demo_of)) = (&self.relays, demo_of) {
            room.offer_relay(Offer { relays: relays.clone(), demo_of });
        }
    }

    /// Where the demos of what `source` plays are.
    fn demo_of(&self, source: &Source, sessions: &Sessions) -> Option<DemoOf> {
        match source {
            Source::Pinned(id) | Source::Live(id) => sessions.get(id)?.demo_of(self.store.as_ref()),
            Source::Demo(demo) => {
                let path = self.store.as_ref()?.dir.join(demo_dem(*demo));
                Some(Arc::new(move |_, _| path.exists().then(|| path.clone())))
            }
        }
    }

    /// The live match room `id` is on, if it is on one.
    pub(crate) fn live_match(&self, id: &str, sessions: &Sessions) -> Option<Arc<Session>> {
        let source = lock(&self.open).get(id)?.source.clone()?;
        match source {
            Source::Live(m) => sessions.get(&m).filter(|s| s.is_live()),
            Source::Pinned(_) | Source::Demo(_) => None,
        }
    }

    /// The room `owner` opened on match `from` and still has, if any (not a private playback).
    pub(crate) fn owned(&self, from: &Session, owner: &str) -> Option<Arc<Room>> {
        let source = Some(Self::source(from));
        let ours: Vec<Arc<Room>> = lock(&self.open).values().filter(|e| e.source == source).map(|e| e.room.clone()).collect();
        ours.into_iter().find(|r| r.owned_by(owner))
    }

    /// What a room on match `from` plays.
    fn source(from: &Session) -> Source {
        match from.demo_id() {
            Some(demo) => Source::Demo(demo),
            None if from.is_pinned() => Source::Pinned(from.id.clone()),
            None => Source::Live(from.id.clone()),
        }
    }

    /// A room on match `from`, owned by `owner` and counting against `by` (none: a streamer): from
    /// where `start` says (its opener was watching there), else one on a live match starts at live.
    pub(crate) fn open(
        &self,
        from: &Arc<Session>,
        recording: Arc<Recording>,
        owner: &str,
        by: Option<&str>,
        start: Option<StartAt>,
    ) -> Result<Arc<Room>> {
        self.make_room_for(by, false)?;
        let id = crate::matches::sessions::random_id();
        let source = Self::source(from);
        if let (Source::Demo(demo), Some(store)) = (&source, &self.store)
            && store.kept_output(*demo).is_none()
        {
            let Some(output) = from.output() else { bail!("the demo is still being fetched") };
            store.put(&demo_output(*demo), &output)?;
        }
        let room = match start {
            Some(start) => Room::start_at(id, owner, recording, start),
            None => Room::start(id, owner, recording),
        };
        self.give_maps(&room);
        self.offer(&room, from.demo_of(self.store.as_ref()));
        let entry = Entry { _viewer: watching(from, &source), ..Entry::new(&room, Some(source), by) };
        lock(&self.open).insert(room.id.clone(), entry);
        self.save(&room);
        Ok(room)
    }

    /// Lets `by` open another room (or private playback): they have fewer than the limit, or their
    /// oldest is ended. A room is ended only once nobody has watched it for
    /// [`crate::matches::sessions::MAKES_ROOM`]; if none can be, this fails.
    fn make_room_for(&self, by: Option<&str>, private: bool) -> Result<()> {
        let Some(by) = by else { return Ok(()) };
        let max = if private { PRIVATE_PER_PERSON } else { ROOMS_PER_PERSON };
        let mut theirs: Vec<(Instant, Arc<Room>)> = lock(&self.open)
            .values()
            .filter_map(|e| Some((e.by.as_ref().filter(|(b, _)| b == by && e.is_private() == private)?.1, e.room.clone())))
            .collect();
        if theirs.len() < max {
            return Ok(());
        }
        theirs.sort_by_key(|(at, _)| *at);
        let makes_room = |r: &Room| private || r.idle_for().is_some_and(|t| t >= crate::matches::sessions::MAKES_ROOM);
        let Some((_, oldest)) = theirs.into_iter().find(|(_, r)| makes_room(r)) else {
            bail!("You have {max} rooms open already: close one first.")
        };
        let removed = lock(&self.open).remove(&oldest.id);
        if let Some(entry) = removed {
            entry.room.stop();
            self.forget_room(&entry);
        }
        Ok(())
    }

    /// A private playback of match `from` for `owner`, from where `start` says: theirs alone, not
    /// saved. It counts against `by`, as for [`Rooms::open`].
    pub(crate) fn open_private(
        &self,
        from: &Arc<Session>,
        recording: Arc<Recording>,
        owner: &str,
        start: StartAt,
        by: Option<&str>,
    ) -> Result<Arc<Room>> {
        self.make_room_for(by, true)?;
        if lock(&self.open).values().filter(|e| e.is_private()).count() >= MAX_PRIVATE {
            bail!("too many watching on their own");
        }
        let room = Room::start_at(crate::matches::sessions::random_id(), owner, recording, start);
        self.give_maps(&room);
        let entry = Entry { _viewer: watching(from, &Self::source(from)), ..Entry::new(&room, None, by) };
        lock(&self.open).insert(room.id.clone(), entry);
        Ok(room)
    }

    /// The rooms `owner` has open (not private playbacks): each one's id and map.
    pub(crate) fn of(&self, owner: &str) -> Vec<(String, String)> {
        let mut theirs: Vec<(String, String)> = lock(&self.open)
            .iter()
            .filter(|(_, e)| !e.is_private() && e.room.owned_by(owner))
            .map(|(id, e)| (id.clone(), e.room.map()))
            .collect();
        theirs.sort();
        theirs
    }

    pub(crate) fn shared_count(&self) -> usize {
        lock(&self.open).values().filter(|e| !e.is_private()).count()
    }

    /// The recording that rooms on `key` share, or the one `make` gives.
    fn shared(&self, key: &str, make: impl FnOnce() -> Option<Arc<Recording>>) -> Option<Arc<Recording>> {
        let mut shared = lock(&self.shared);
        shared.retain(|_, r| r.strong_count() > 0);
        if let Some(r) = shared.get(key).and_then(Weak::upgrade) {
            return Some(r);
        }
        let r = make()?;
        shared.insert(key.to_string(), Arc::downgrade(&r));
        Some(r)
    }

    /// Room `id`: open here, or saved by the process this one replaced and picked up now.
    pub(crate) fn get(&self, id: &str, sessions: &Sessions) -> Option<Arc<Room>> {
        if let Some(e) = lock(&self.open).get(id) {
            return Some(e.room.clone());
        }
        let store = self.store.as_ref()?;
        if !crate::matches::sessions::is_id(id) {
            return None;
        }
        // How long ago it was saved: its relay played on meanwhile.
        let ago = store.written(&file(id)).and_then(|at| at.elapsed().ok());
        let mut saved: SavedRoom = serde_json::from_slice(&store.take(&file(id)).ok()?).ok()?;
        saved.room.played_on(ago.filter(|a| *a < PLAYED_ON).unwrap_or_default());
        let recording = match &saved.source {
            Source::Pinned(match_id) | Source::Live(match_id) => sessions.get(match_id)?.recording().ok()?,
            Source::Demo(demo) => self.shared(&format!("demo:{demo}"), || {
                let output = store.take(&store.kept_output(*demo)?).ok()?;
                if let Some(r) = store.demo_recording(*demo, &output) {
                    return Some(Arc::new(r));
                }
                let r = Recording::indexed();
                r.read_from(crate::matches::packed::unpacked(&output).ok()?, &format!("demo {demo}")).ok()?;
                store.keep_index(*demo, &r, output.len());
                Some(Arc::new(r))
            })?,
        };
        if let Ok(marker) = store.take(&marker_file(id)) {
            saved.room.markers = read_marker(&marker, recording.watchable().load);
        }
        let mut open = lock(&self.open);
        // Another page of it may have picked it up meanwhile.
        if let Some(e) = open.get(id) {
            return Some(e.room.clone());
        }
        let room = Room::restore(id.to_string(), saved.room, recording);
        self.give_maps(&room);
        self.offer(&room, self.demo_of(&saved.source, sessions));
        let viewer = match &saved.source {
            Source::Live(match_id) => sessions.get(match_id).and_then(|m| watching(&m, &saved.source)),
            Source::Pinned(_) | Source::Demo(_) => None,
        };
        open.insert(id.to_string(), Entry { _viewer: viewer, ..Entry::new(&room, Some(saved.source), saved.by.as_deref()) });
        drop(open);
        tracing::info!("room {} picked up", logged(id));
        // Saved at once, with this process's mark: the one that had it saves it no more.
        self.save(&room);
        Some(room)
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        lock(&self.open).len()
    }

    /// The rooms open now.
    fn rooms(&self) -> Vec<Arc<Room>> {
        lock(&self.open).values().map(|e| e.room.clone()).collect()
    }

    /// Whether an open room is on `map`: its geometry may be built (to draw on, in TF2 too).
    pub(crate) fn on_map(&self, map: &str) -> bool {
        self.rooms().iter().any(|r| r.map() == map)
    }

    fn save(&self, room: &Room) {
        let Some(store) = &self.store else { return };
        let Some((source, by, saved_here)) = lock(&self.open)
            .get(&room.id)
            .and_then(|e| Some((e.source.clone()?, e.by.clone().map(|(b, _)| b), e.written.contains_key(&file(&room.id)))))
        else {
            return;
        };
        if saved_here {
            match self.held_by(store, &room.id) {
                Held::Another => return,
                // A process from before the marks wrote over it as it stopped: written again below.
                Held::Unmarked => {
                    if let Some(e) = lock(&self.open).get_mut(&room.id) {
                        e.written.remove(&file(&room.id));
                    }
                }
                Held::Here => {}
            }
        }
        if let Source::Demo(demo) = source {
            store.touch_demo(demo);
        }
        let mut saved = SavedRoom { source, room: room.saved(), by, mark: Some(self.mark.clone()) };
        // The marker has a file of its own: it is not rewritten every second with where playback is.
        let marker = std::mem::take(&mut saved.room.markers);
        let written = serde_json::to_vec(&saved)
            .map_err(Into::into)
            .and_then(|plain| self.put_changed(store, &room.id, &file(&room.id), &plain))
            .and_then(|()| self.put_changed(store, &room.id, &marker_file(&room.id), &serde_json::to_vec(&marker)?));
        if let Err(e) = written {
            fault!("saving room {}: {e:#}", logged(&room.id));
        }
    }

    /// Whose room `id`, saved here before, is now. Another process's if that one picked it up (a
    /// deploy's next, as the room's pages reconnected to it) and saved it, or ended it.
    fn held_by(&self, store: &Store, id: &str) -> Held {
        let by = store.take(&file(id)).ok().and_then(|saved| serde_json::from_slice::<SavedBy>(&saved).ok());
        match by.map(|by| by.mark) {
            Some(Some(mark)) if mark == self.mark => Held::Here,
            Some(None) => Held::Unmarked,
            _ => Held::Another,
        }
    }

    /// Writes `plain` as room `id`'s file `name`, or only touches it (for the sweep) if it holds
    /// that already.
    fn put_changed(&self, store: &Store, id: &str, name: &str, plain: &[u8]) -> Result<()> {
        use std::hash::{BuildHasher, BuildHasherDefault};
        let hash = BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default().hash_one(plain);
        let same = lock(&self.open).get(id).is_some_and(|e| e.written.get(name) == Some(&hash));
        if same && store.has(name) {
            store.touch(name);
            return Ok(());
        }
        store.put(name, plain)?;
        if let Some(e) = lock(&self.open).get_mut(id) {
            e.written.insert(name.to_string(), hash);
        }
        Ok(())
    }

    /// Picks up the saved rooms with a relay that no process plays any more: the one a deploy
    /// replaced kept them till it went, and TF2 clients may be in them with no page to ask.
    pub(crate) fn pick_up_relayed(&self, sessions: &Sessions) {
        let (Some(store), Some(_)) = (&self.store, &self.relays) else { return };
        let Ok(entries) = std::fs::read_dir(&store.dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_prefix(ROOM_PREFIX).filter(|id| crate::matches::sessions::is_id(id)) else { continue };
            let quiet = age(&entry).is_ok_and(|a| a > QUIET && a < STALE);
            if !quiet || lock(&self.open).contains_key(id) || lock(&self.unrelayed).contains(id) {
                continue;
            }
            let relayed =
                store.take(&name).ok().and_then(|d| serde_json::from_slice::<SavedRoom>(&d).ok()).is_some_and(|s| Room::relayed(&s.room));
            if relayed {
                self.get(id, sessions);
            } else {
                lock(&self.unrelayed).insert(id.to_string());
            }
        }
    }

    /// Saves every room as it is now.
    pub(crate) fn persist(&self) {
        for room in self.rooms() {
            self.save(&room);
        }
    }

    /// Ends the rooms nobody has watched for `linger`, and forgets them.
    pub(crate) fn reap(&self, linger: Duration) {
        for room in self.rooms() {
            room.tend_relay();
        }
        let ended: Vec<Entry> = {
            let mut open = lock(&self.open);
            let idle: Vec<String> =
                open.iter().filter(|(_, e)| e.room.idle_for().is_some_and(|t| t >= linger)).map(|(id, _)| id.clone()).collect();
            idle.iter().filter_map(|id| open.remove(id)).collect()
        };
        for entry in ended {
            entry.room.stop();
            self.forget_room(&entry);
        }
    }

    /// Forgets the files of a room that ended, unless they are another process's now.
    fn forget_room(&self, ended: &Entry) {
        let id = &ended.room.id;
        if let Some(store) = &self.store
            && !(ended.written.contains_key(&file(id)) && matches!(self.held_by(store, id), Held::Another))
        {
            store.forget(&file(id));
            store.forget(&marker_file(id));
        }
        tracing::info!("room {} ended", logged(id));
    }

    /// Drops saved rooms nobody came back for, demos no room plays, and the files of live matches
    /// gone: those not written or used for an hour. A live match's `.dem` files go three hours
    /// after they were last written. Neither while the match is still running (`live`, by id):
    /// one whose watcher gave up is recorded no more, and rooms may still be on it. Run at start
    /// and from time to time.
    pub(crate) fn sweep(&self, live: &HashSet<String>) {
        let Some(store) = &self.store else { return };
        // A demos.tf demo's files are kept within a budget (below); one half fetched is not.
        store.forget_older_than(STALE, |name| {
            let ours = [ROOM_PREFIX, DEMO_PREFIX, LIVE_PREFIX].iter().any(|p| name.starts_with(p));
            let running = name.strip_prefix(LIVE_PREFIX).and_then(|of| of.split('.').next()).is_some_and(|id| live.contains(id));
            ours && !running && !is_kept_demo(name) && !live_demos::is_live_demo(name)
        });
        live_demos::sweep_live(&store.dir, live, LIVE_DEMO_KEPT);
        sweep_demos(&store.dir, DEMOS_KEPT, self.demos_budget.unwrap_or(DEMOS_BUDGET), STALE);
        live_demos::sweep_kept(&store.dir, COMMS_DEMOS_KEPT, self.comms_budget.unwrap_or(COMMS_DEMOS_BUDGET));
    }
}

#[cfg(test)]
mod tests;
