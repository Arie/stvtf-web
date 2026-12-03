//! Whose a match's comms are (`kept-<match>.json`, beside its demos): who started it, who talked
//! and who played. Written from the first word said; gone with its last demo.
//!
//! A match kept before there was such a file gets one from its files ([`catch_up`]), without an
//! owner: who started it is not on disk.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::comms::{SLOTS_HZ, VOICE, WhoNow, has_voice, picks, voice_of};
use super::sweep::KEPT_PREFIX;
use crate::files::write_atomic;
use crate::matches::sessions::LIVE_PREFIX;
use crate::report::fault;
use crate::sync::lock;
use crate::voice::ids::{STEAM64_BASE, account_of};

/// What is known of a match with comms.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub(crate) struct About {
    /// Who started it: their Steam id as the site signs them in (the 64-bit number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<String>,
    /// Those who played in it, and the name each had in the game.
    #[serde(default)]
    pub(crate) players: Vec<Player>,
    /// Those who talked in it, the first to talk first.
    #[serde(default)]
    pub(crate) speakers: Vec<Speaker>,
    /// Its players are all there: its demos are not read for them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    complete: bool,
}

/// Someone who played in a match: their Steam account, and their name in the game.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(crate) struct Player {
    pub(crate) account: u32,
    #[serde(default)]
    pub(crate) name: String,
}

/// Someone who talked in a match. A player's name is with the players.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(crate) struct Speaker {
    #[serde(flatten)]
    pub(crate) whom: Whom,
    #[serde(default)]
    pub(crate) name: String,
}

/// Who a speaker is: a player by their Steam account, or who they are where they talk.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Whom {
    Account { account: u32 },
    Voice { who: String },
}

impl About {
    /// Whether the one signed in as `uid` (a 64-bit Steam id) started it.
    pub(crate) fn started_by(&self, uid: &str) -> bool {
        self.owner.as_deref() == Some(uid)
    }

    /// Whether the player with `account` talked in it: as that player, or as a voice they are
    /// known as by now (`who`).
    pub(crate) fn heard(&self, account: u32, who: WhoNow) -> bool {
        self.speakers.iter().any(|s| match &s.whom {
            Whom::Account { account: theirs } => *theirs == account,
            Whom::Voice { who: voice } => who(voice) == Some(account),
        })
    }

    /// Whether the player with `account` played in it.
    pub(crate) fn played(&self, account: u32) -> bool {
        self.players.iter().any(|p| p.account == account)
    }

    /// Whether it is listed for the one signed in as `uid` (their `account`): for its starter
    /// alone; without one, for who talked in it as a player (a voice counts once a pick in this
    /// match says whose it is, not by what is known of it elsewhere: anyone may suggest that).
    /// Never for playing in it: the comms may be the other team's.
    pub(crate) fn listed_for(&self, uid: &str, account: Option<u32>) -> bool {
        match &self.owner {
            Some(owner) => owner == uid,
            None => account.is_some_and(|account| self.heard(account, &|_| None)),
        }
    }

    /// Whether the player with `account` started it or talked in it.
    pub(crate) fn of(&self, account: u32, who: WhoNow) -> bool {
        self.started_by(&(STEAM64_BASE + u64::from(account)).to_string()) || self.heard(account, who)
    }

    /// The names of those who played or talked in it, each once.
    pub(crate) fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for name in self.players.iter().map(|p| p.name.as_str()).chain(self.speakers.iter().map(|s| s.name.as_str())) {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// `player` played in it. One already there takes the name if it had none.
    fn add_player(&mut self, player: Player) {
        match self.players.iter_mut().find(|p| p.account == player.account) {
            Some(known) if known.name.is_empty() => known.name = player.name,
            Some(_) => {}
            None => self.players.push(player),
        }
    }

    /// `speaker` talked in it. One already there takes the name if it had none.
    fn add(&mut self, speaker: Speaker) {
        match self.speakers.iter_mut().find(|s| s.whom == speaker.whom) {
            Some(known) if known.name.is_empty() => known.name = speaker.name,
            Some(_) => {}
            None => self.speakers.push(speaker),
        }
    }
}

/// The file that says whose match `id`'s comms are.
pub(super) fn about_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{KEPT_PREFIX}{id}.json"))
}

/// The match a file that says whose its comms are is of.
pub(super) fn about_of(name: &str) -> Option<&str> {
    name.strip_prefix(KEPT_PREFIX)?.strip_suffix(".json").filter(|id| !id.contains('-'))
}

/// What is known of match `id`, once anything is.
pub(crate) fn about(dir: &Path, id: &str) -> Option<About> {
    serde_json::from_slice(&std::fs::read(about_file(dir, id)).ok()?).ok()
}

/// What is known of every match with comms in `dir`, by match.
pub(crate) fn abouts(dir: &Path) -> BTreeMap<String, About> {
    let known = |e: std::fs::DirEntry| {
        let name = e.file_name().to_string_lossy().into_owned();
        let id = about_of(&name)?;
        Some((id.to_string(), about(dir, id)?))
    };
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(known).collect()
}

/// Match `id`'s demos with anything said in them, by what follows the match in their names
/// (`<load>-<tick>`), in the order of those.
fn voiced(dir: &Path, id: &str) -> Vec<(String, PathBuf)> {
    let demo = |e: std::fs::DirEntry| {
        let name = e.file_name().to_string_lossy().into_owned();
        let rest = [LIVE_PREFIX, KEPT_PREFIX].iter().find_map(|p| name.strip_prefix(p))?;
        let file = rest.strip_prefix(id)?.strip_prefix('-')?.strip_suffix(".dem")?;
        has_voice(&e.path()).then(|| (file.to_string(), e.path()))
    };
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(demo).collect();
    found.sort();
    found
}

/// A line of a voice file, but for the sound.
#[derive(Deserialize)]
struct Heard {
    account: Option<u32>,
    who: Option<String>,
    name: Option<String>,
}

/// Those who talked in match `id`, as its voice files have them. A voice said since to be a
/// player (see [`pick`](super::pick)) is that player too, by the voice's name.
fn scanned(dir: &Path, id: &str) -> Vec<Speaker> {
    let mut found = About::default();
    for (file, demo) in voiced(dir, id) {
        let picks = picks(dir, id, &file);
        let Ok(voice) = File::open(voice_of(&demo)) else { continue };
        // Each speaker once a file: it has a line for every few frames they said.
        let mut seen: HashSet<String> = HashSet::new();
        for heard in std::io::BufReader::new(voice).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Heard>(&l).ok()) {
            let name = heard.name.unwrap_or_default();
            match (heard.account, heard.who) {
                (Some(account), _) => {
                    if seen.insert(account.to_string()) {
                        found.add(Speaker { whom: Whom::Account { account }, name: String::new() });
                    }
                }
                (None, Some(who)) => {
                    if !seen.insert(who.clone()) {
                        continue;
                    }
                    if let Some(account) = picks.get(&who).and_then(|said| account_of(said.as_deref()?)) {
                        found.add(Speaker { whom: Whom::Account { account }, name: name.clone() });
                    }
                    found.add(Speaker { whom: Whom::Voice { who }, name });
                }
                (None, None) => {}
            }
        }
    }
    found.speakers
}

/// Changes what is known of match `id`, and writes it if it changed. With no file it starts
/// from its voice files; a match nobody talked in gets none.
fn change(dir: &Path, id: &str, change: impl FnOnce(&mut About)) {
    // One at a time: what is read is what is written over.
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = lock(&WRITING);
    let before = about(dir, id);
    let mut now = before.clone().unwrap_or_else(|| About { speakers: scanned(dir, id), ..About::default() });
    change(&mut now);
    if now.speakers.is_empty() || before.as_ref() == Some(&now) {
        return;
    }
    let written = serde_json::to_vec(&now).map_err(std::io::Error::other).and_then(|json| write_atomic(&about_file(dir, id), &json));
    if let Err(e) = written {
        fault!("keeping whose match {id}'s comms are: {e}");
    }
}

/// Match `id` was started by `owner`; `players` played in it and `speaker` talked in it.
/// `whole`: by the process that heard its first word, so its players are all there.
pub(super) fn settle(dir: &Path, id: &str, owner: Option<&str>, players: Vec<Player>, speaker: Option<Speaker>, whole: bool) {
    change(dir, id, |about| {
        about.complete |= whole;
        if about.owner.is_none() {
            about.owner = owner.map(str::to_string);
        }
        for player in players {
            about.add_player(player);
        }
        if let Some(speaker) = speaker {
            about.add(speaker);
        }
    });
}

/// Reads match `id`'s speakers from its voice files again, after a pick. Names known stay.
pub(super) fn rescan(dir: &Path, id: &str) {
    let speakers = scanned(dir, id);
    change(dir, id, |about| {
        let before = std::mem::replace(&mut about.speakers, speakers);
        for known in before.into_iter().filter(|s| !s.name.is_empty()) {
            if let Some(s) = about.speakers.iter_mut().find(|s| s.whom == known.whom && s.name.is_empty()) {
                s.name = known.name;
            }
        }
    });
}

/// Those who played in match `id`, as its demos with comms have them. None if one could not be
/// read.
fn players_in_demos(dir: &Path, id: &str) -> Option<Vec<Player>> {
    let mut found = About::default();
    for (_, demo) in voiced(dir, id) {
        let demo = std::fs::read(demo).ok()?;
        let _ = stvtf::decode::demo_file(&demo, SLOTS_HZ, &mut |line| {
            let stvtf::Line::Snapshot(snap) = line else { return };
            for p in &snap.players {
                if let Some(account) = account_of(&p.steamid) {
                    found.add_player(Player { account, name: p.name.clone() });
                }
            }
        });
    }
    Some(found.players)
}

/// Reads match `id`'s demos for its players, once.
fn read_players(dir: &Path, id: &str) {
    if about(dir, id).is_none_or(|a| a.complete) {
        return;
    }
    // One that cannot be read now is tried at the next start.
    let Some(players) = players_in_demos(dir, id) else { return };
    change(dir, id, |about| {
        for player in players {
            about.add_player(player);
        }
        about.complete = true;
    });
}

/// The matches with comms in `dir`: those a demo with a voice file is of.
fn with_comms(dir: &Path) -> HashSet<String> {
    let of = |e: std::fs::DirEntry| {
        let name = e.file_name().to_string_lossy().into_owned();
        let demo = name.strip_suffix(VOICE)?.strip_suffix(".dem")?;
        let (id, _) = [LIVE_PREFIX, KEPT_PREFIX].iter().find_map(|p| demo.strip_prefix(p))?.split_once('-')?;
        Some(id.to_string())
    };
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(of).collect()
}

/// Writes the file for the matches in `dir` kept before there was one: speakers from their
/// voice files, players from their demos. Slow (it reads each demo, once): on its own thread.
pub(crate) fn catch_up(dir: &Path) {
    for id in with_comms(dir) {
        settle(dir, &id, None, Vec::new(), None, false);
        read_players(dir, &id);
    }
}

/// The match the demo named `name` is of.
fn demo_of(name: &str) -> Option<&str> {
    Some([LIVE_PREFIX, KEPT_PREFIX].iter().find_map(|p| name.strip_prefix(p))?.strip_suffix(".dem")?.split_once('-')?.0)
}

/// Drops what is known of the matches in `dir` that have no demo left.
pub(super) fn sweep_abouts(dir: &Path) {
    let names: Vec<String> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let with_demos: HashSet<&str> = names.iter().filter_map(|name| demo_of(name)).collect();
    for id in names.iter().filter_map(|n| about_of(n)).filter(|id| !with_demos.contains(id)) {
        let _ = std::fs::remove_file(about_file(dir, id));
    }
}
