//! A match's live demos as they are written: the one being written and those before.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::about::{self, Player, Speaker, Whom};
use super::comms::voice_of;
use super::downloads::{load_tick, map_of};
use super::sweep::{KEPT_PREFIX, drop_or_keep};
use super::{By, Spoken};
use crate::matches::loads::Loads;
use crate::matches::sessions::LIVE_PREFIX;
use crate::report::fault;
use crate::sync::lock;

/// A demo of the match being relayed.
pub(super) struct Demo {
    pub(super) path: PathBuf,
    pub(super) map: String,
    /// The load it is of: its part's number.
    pub(super) load: usize,
    pub(super) first_tick: u32,
    /// Named without its load: how many loads before the newest of those it is.
    pub(super) back: Option<usize>,
}

/// What follows the match in the name of a demo of an earlier map that was set aside
/// (`live-<match>-past-…`): never relayed, gone with the match.
pub(super) const PAST: &str = "past-";

#[derive(Default)]
pub(super) struct Inner {
    /// By load, then first tick.
    pub(super) demos: Vec<Demo>,
    /// Demos set aside as `past-`, and those not of the load their name says.
    pub(super) past: Vec<PathBuf>,
    /// The match's loads, as the lines its recording gets say.
    pub(super) loads: Loads,
}

/// Who is in a match, for the file that says whose its comms are (see [`about`]).
#[derive(Default)]
pub(super) struct People {
    /// The players seen in it, by account, and their names.
    players: HashMap<u32, String>,
    /// Those who talked in it: a player's account, or who a voice is where it talks.
    spoke: HashSet<String>,
    /// Whether the file is there: a match nobody talked in has none.
    written: bool,
}

pub(crate) struct LiveDemos {
    pub(super) dir: PathBuf,
    pub(super) id: String,
    /// Who started the match: their Steam id as the site signs them in.
    owner: Option<String>,
    /// Nothing was said in it before this process had it: the players it sees are all of them.
    whole: bool,
    pub(super) inner: Mutex<Inner>,
    people: Mutex<People>,
}

/// Match `id`'s demos in `dir`, as a restart finds them. Of those named without their load, the
/// `live-` ones are of the load the match was at, and those before it where its ticks started
/// over: in time order, one of another map or with a lower first tick than the one before starts
/// the next. The `kept-` ones named without a load are for downloading only.
pub(super) fn demos_on_disk(dir: &Path, id: &str) -> Inner {
    let mut inner = Inner::default();
    let mut unnumbered = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let live = name.starts_with(LIVE_PREFIX);
        let Some(rest) = [LIVE_PREFIX, KEPT_PREFIX].iter().find_map(|p| name.strip_prefix(p)) else { continue };
        let Some(file) = rest.strip_prefix(id).and_then(|r| r.strip_prefix('-')).and_then(|r| r.strip_suffix(".dem")) else { continue };
        if live && file.starts_with(PAST) {
            inner.past.push(e.path());
            continue;
        }
        let (Some((load, first_tick)), Some(map)) = (load_tick(file), map_of(&e.path())) else { continue };
        let demo = Demo { path: e.path(), map, load, first_tick, back: None };
        if file.contains('-') {
            inner.demos.push(demo);
        } else if live {
            let written = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            unnumbered.push((written, demo));
        }
    }
    unnumbered.sort_by_key(|(written, d)| (*written, d.first_tick));
    let mut group = 0;
    for i in 0..unnumbered.len() {
        let (before, d) = (i.checked_sub(1).map(|b| &unnumbered[b].1), &unnumbered[i].1);
        group += usize::from(before.is_some_and(|b| b.map != d.map || d.first_tick < b.first_tick));
        unnumbered[i].1.load = group;
    }
    inner.demos.extend(unnumbered.into_iter().map(|(_, d)| Demo { back: Some(group - d.load), ..d }));
    inner
}

impl Inner {
    /// The load the match was at when its demos were last named without one, and its map if known:
    /// that of the first demo named with its load, else `latest`.
    pub(super) fn deployed_at(&self, latest: usize, map: Option<&str>) -> (usize, Option<String>) {
        let numbered = self.demos.iter().filter(|d| d.back.is_none()).min_by_key(|d| d.load);
        numbered.map_or((latest, map.map(str::to_string)), |d| (d.load, Some(d.map.clone())))
    }

    /// Numbers the demos named without their load back from load `at` of `map`; none of them is
    /// relayed if the newest is of another map.
    pub(super) fn number_back(&mut self, (at, map): (usize, Option<String>)) {
        let newest = self.demos.iter().find(|d| d.back == Some(0)).map(|d| d.map.clone());
        let wrong = map.is_some() && newest.is_some() && map != newest;
        let (gone, demos): (Vec<Demo>, Vec<Demo>) =
            std::mem::take(&mut self.demos).into_iter().partition(|d| d.back.is_some_and(|back| wrong || back > at));
        self.past.extend(gone.into_iter().map(|d| d.path));
        self.demos = demos;
        for d in &mut self.demos {
            if let Some(back) = d.back {
                d.load = at - back;
            }
        }
        self.demos.sort_by_key(|d| (d.load, d.first_tick));
    }
}

impl LiveDemos {
    /// [`LiveDemos::started_by`] nobody known.
    #[cfg(test)]
    pub(crate) fn new(dir: &Path, id: &str) -> Arc<LiveDemos> {
        LiveDemos::started_by(dir, id, None)
    }

    /// Match `id`'s demos in `dir`, with those a process before this one left there; its loads go
    /// on from the latest of them, till [`LiveDemos::go_on_from`] says better. `owner` started
    /// the match.
    pub(crate) fn started_by(dir: &Path, id: &str, owner: Option<String>) -> Arc<LiveDemos> {
        let mut inner = demos_on_disk(dir, id);
        let newest = inner.demos.iter().filter_map(|d| d.back).max().unwrap_or(0);
        inner.number_back(inner.deployed_at(newest, None));
        inner.loads = inner.demos.last().map_or_else(Loads::default, |d| Loads::resumed(d.load, Some(d.map.clone()), Some(d.first_tick)));
        let known = about::about(dir, id);
        let whole = known.is_none() && !inner.demos.iter().any(|d| super::comms::has_voice(&d.path));
        let spoke = known.iter().flat_map(|a| &a.speakers).map(|s| spoken_key(&s.whom)).collect();
        let people = People { players: HashMap::new(), spoke, written: known.is_some() };
        Arc::new(LiveDemos { dir: dir.to_owned(), id: id.to_string(), owner, whole, inner: Mutex::new(inner), people: Mutex::new(people) })
    }

    /// Writes whose the match's comms are: who started it, its players so far, and `speaker` if
    /// they just talked for the first time.
    fn settle(&self, speaker: Option<Speaker>) {
        let players = {
            let mut people = lock(&self.people);
            people.written = true;
            people.players.iter().map(|(account, name)| Player { account: *account, name: name.clone() }).collect()
        };
        about::settle(&self.dir, &self.id, self.owner.as_deref(), players, speaker, self.whole);
    }

    /// The players in a snapshot are in the match. Written down once someone has talked.
    fn note_players(&self, players: &[stvtf::output::Player]) {
        let mut people = lock(&self.people);
        let mut new = false;
        for p in players {
            let Some(account) = crate::voice::ids::account_of(&p.steamid) else { continue };
            match people.players.get_mut(&account) {
                Some(name) if name.is_empty() && !p.name.is_empty() => name.clone_from(&p.name),
                Some(_) => continue,
                None => drop(people.players.insert(account, p.name.clone())),
            }
            new = true;
        }
        let written = people.written;
        drop(people);
        if new && written {
            self.settle(None);
        }
    }

    /// Someone talked: written down the first time they do.
    fn note_speaker(&self, by: &By) {
        let whom = match by {
            By::Player { account, .. } => Whom::Account { account: *account },
            By::Voice { who, .. } => Whom::Voice { who: who.clone() },
        };
        if !lock(&self.people).spoke.insert(spoken_key(&whom)) {
            return;
        }
        let name = match by {
            By::Voice { name, .. } => name.clone().unwrap_or_default(),
            By::Player { .. } => String::new(),
        };
        self.settle(Some(Speaker { whom, name }));
    }

    /// The match's loads go on from `loads`, its recording's, resumed: the demos named without
    /// their load are of its latest load, and those before it.
    pub(crate) fn go_on_from(&self, loads: Loads) {
        let mut inner = lock(&self.inner);
        let at = inner.deployed_at(loads.latest(), loads.map());
        inner.number_back(at);
        inner.loads = loads;
    }

    /// A line of the match, as its recording gets it: the load a snapshot is of.
    pub(crate) fn note_line(&self, line: &stvtf::Line) -> Option<usize> {
        match line {
            stvtf::Line::Server(s) => lock(&self.inner).loads.server(&s.map),
            stvtf::Line::Snapshot(s) => {
                let load = lock(&self.inner).loads.snapshot(s.tick).0;
                // Not under the lock: it may write a file.
                self.note_players(&s.players);
                return Some(load);
            }
            _ => {}
        }
        None
    }

    /// The match's loads now.
    #[cfg(test)]
    pub(crate) fn loads(&self) -> Loads {
        lock(&self.inner).loads.clone()
    }

    /// The demo with server tick `tick` of load `n`: the last of its demos to start at or before
    /// it, or the first if it is before them all.
    pub(crate) fn at(&self, n: usize, tick: u32) -> Option<PathBuf> {
        let inner = lock(&self.inner);
        let mut of = inner.demos.iter().filter(|d| d.load == n);
        let first = of.next()?;
        Some(of.take_while(|d| d.first_tick <= tick).last().unwrap_or(first).path.clone())
    }

    /// The loads before `n` are not kept any more: their demos go, but for those with comms,
    /// which are kept.
    pub(crate) fn keep_from(&self, n: usize) {
        let mut inner = lock(&self.inner);
        if inner.demos.first().is_none_or(|d| d.load >= n) {
            return;
        }
        let at = inner.demos.partition_point(|d| d.load < n);
        let kept = inner.demos.drain(..at).filter(|d| drop_or_keep(&d.path)).count();
        drop(inner);
        if kept > 0 {
            self.settle(None);
        }
    }

    /// The match ended: its demos go, those of loads before too, but for those with comms, which
    /// are kept.
    pub(crate) fn forget(&self) {
        let mut inner = lock(&self.inner);
        let demos: Vec<PathBuf> = inner.demos.drain(..).map(|d| d.path).collect();
        let kept = demos.iter().chain(&std::mem::take(&mut inner.past)).filter(|path| drop_or_keep(path)).count();
        drop(inner);
        if kept > 0 {
            self.settle(None);
        }
    }

    /// Something was said from outside the match: kept beside the demo being recorded.
    pub(crate) fn append_voice(&self, said: &Spoken) {
        let inner = lock(&self.inner);
        let Some(demo) = inner.demos.last() else { return };
        let written = serde_json::to_string(said)
            .map_err(std::io::Error::other)
            .and_then(|line| writeln!(File::options().create(true).append(true).open(voice_of(&demo.path))?, "{line}"));
        drop(inner);
        match written {
            Ok(()) => self.note_speaker(&said.by),
            Err(e) => fault!("keeping voice for a demo: {e}"),
        }
    }
}

/// What a speaker is known by among those who talked.
fn spoken_key(whom: &Whom) -> String {
    match whom {
        Whom::Account { account } => account.to_string(),
        Whom::Voice { who } => who.clone(),
    }
}

impl stvtf::demo::Files for LiveDemos {
    fn create(&self, map: &str, first_tick: u32) -> std::io::Result<File> {
        let mut inner = lock(&self.inner);
        // Made just before its first frame reaches the recording: the load that frame will be of.
        let load = inner.loads.would_be(map, first_tick);
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{LIVE_PREFIX}{}-{load}-{first_tick}.dem", self.id));
        let file = File::create(&path)?;
        inner.demos.retain(|d| d.path != path);
        inner.demos.push(Demo { path, map: map.to_string(), load, first_tick, back: None });
        inner.demos.sort_by_key(|d| (d.load, d.first_tick));
        Ok(file)
    }
}
