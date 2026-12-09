//! A room: what it plays, who is in it, and what they draw and say.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub(crate) use super::drawing::Kept;
use super::drawing::kept_line;
use super::markers::Markers;
use super::names::Names;
use super::play::{Pace, State};
use super::scores::{Added, Scores};
use crate::cameras::{self, Shot, Spot};
use crate::matches::hub::{SharedHub, announce};
use crate::matches::recording::Recording;
use crate::relays::pool::{Offer, RoomRelay, Was};
use crate::rooms::people::People;
use crate::sync::lock;

pub(crate) const SPEEDS: [f64; 5] = [0.25, 0.5, 1.0, 2.0, 4.0];

/// Coordinates pages may send: well past any map (Source's reach 16384).
pub(super) const MAP_REACH: f64 = 1e6;

/// Whether `v` is a coordinate pages may send.
pub(super) fn on_map(v: f64) -> bool {
    v.is_finite() && v.abs() < MAP_REACH
}

pub(crate) struct Room {
    pub(crate) id: String,
    pub(crate) hub: SharedHub,
    /// Everything but playback. Taken after `state` when both are held, never before, and not
    /// held while a file is read or a relay started.
    pub(crate) inner: Mutex<Inner>,
    pub(super) recording: Arc<Recording>,
    /// Playback: the player holds it while it plays (seeks included) and waits on `wake`.
    pub(super) state: Mutex<State>,
    pub(super) wake: Condvar,
    /// Where its relay would play from, if it can have one.
    pub(super) offer: OnceLock<Offer>,
    /// Where the maps' geometry is kept: the floors arcs and the relay's strokes are laid on.
    pub(super) maps: OnceLock<std::path::PathBuf>,
    /// The voice handed to its relay, whether it has one or not.
    #[cfg(test)]
    pub(super) relayed: Mutex<Vec<stvtf::relay::VoiceIn>>,
}

/// A room's state other than playback: who is in it, the view, its relay and what its admins
/// kept.
pub(crate) struct Inner {
    pub(super) people: People,
    /// Its pages, overlays included.
    pub(super) viewers: usize,
    pub(crate) idle_since: Option<Instant>,
    /// The admin who leads the view, their page and the kind of view, once an admin chose one.
    pub(super) leader: Option<Leader>,
    /// The latest view line, to save.
    pub(super) view: Option<Arc<str>>,
    /// The view before a player was followed, and who led it: a follow ended goes back to it.
    pub(super) before_follow: Option<(Leader, Arc<str>)>,
    /// The user id the view follows; the relay's camera does too.
    pub(super) camera: Option<u16>,
    /// Where an admin put the relay's camera instead: a spot, and the path it set off on if any.
    pub(super) spot: Option<Shot>,
    /// Its relay to TF2 clients, and what goes with it.
    pub(super) relay: RelayState,
    /// The room's own cameras, as its admins placed them.
    pub(super) cameras: cameras::Kept,
    /// The names its admins gave the players and teams.
    pub(super) names: Names,
    /// The scores its admins gave its games.
    pub(super) scores: Scores,
    /// The permanent marker, and the map whose marker the pages and the relay were last told.
    pub(super) marker: MarkerState,
}

/// A room's relay, while the room is open and someone has been on a page of it, and what was
/// last said of it.
#[derive(Default)]
pub(super) struct RelayState {
    pub(super) current: Option<RoomRelay>,
    /// What its pages were last told of the relay.
    pub(super) said: Option<String>,
    /// What its relay was last told.
    pub(super) sent: Option<stvtf::relay::Want>,
    /// Its relay's port and password, for one started again.
    pub(super) was: Option<Was>,
    /// The last relay that could not start: when, and why, so it is tried again and logged at a
    /// pace (the relay process may be away for a while).
    pub(super) failed: Option<(Instant, String)>,
}

/// A room's permanent marker strokes, by the map they are on.
pub(super) struct MarkerState {
    pub(super) strokes: Markers,
    /// The map whose marker the pages and the relay were last told (the one drawings land on).
    pub(super) load: usize,
    /// The marker changed since the relay was last handed it.
    pub(super) dirty: bool,
}

/// Who leads the view: the admin's number, their page, and the kind of view it chose. Saved as
/// `[by, page, kind]`.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(from = "(u32, String, String)", into = "(u32, String, String)")]
pub(super) struct Leader {
    pub(super) by: u32,
    pub(super) page: String,
    pub(super) kind: String,
}

impl From<(u32, String, String)> for Leader {
    fn from((by, page, kind): (u32, String, String)) -> Self {
        Leader { by, page, kind }
    }
}

impl From<Leader> for (u32, String, String) {
    fn from(l: Leader) -> Self {
        (l.by, l.page, l.kind)
    }
}

/// Where a room or private playback starts: at `at`, at `speed` (1× unless one of [`SPEEDS`]),
/// paused or not.
#[derive(Copy, Clone, Debug)]
pub(crate) struct StartAt {
    pub(crate) at: u64,
    pub(crate) speed: f64,
    pub(crate) paused: bool,
}

/// What a room is, saved for the next process: where playback is, who is in it, and the view.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Saved {
    pub(super) paused: bool,
    pub(super) speed: f64,
    pub(super) at: u64,
    pub(super) people: People,
    pub(super) leader: Option<Leader>,
    pub(super) view: Option<String>,
    /// Saved in a file of its own (see `Rooms::save`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) markers: Markers,
    /// The marker of the latest map, in files from before markers were kept by map.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) marker: Vec<Kept>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) relay: Option<Was>,
    /// The map of the match it is on, by number; none in files from before: the latest.
    #[serde(default, rename = "part")]
    pub(super) load: Option<usize>,
    /// It goes on to the next map by itself (see `State::follows_live`).
    #[serde(default, rename = "follows")]
    pub(super) follows_live: bool,
    /// Its map was over, and whether it follows live decided (see `State::over`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) decided: bool,
    /// Whether it played the match as it came.
    #[serde(default, skip_serializing_if = "Pace::is_own")]
    pub(super) pace: Pace,
    #[serde(default, skip_serializing_if = "Names::is_empty")]
    pub(super) names: Names,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) scores: Vec<Added>,
    /// Its own cameras.
    #[serde(default)]
    pub(super) cameras: cameras::Kept,
    /// Where the relay's camera stands (where its path ends, if it was moving); none with the
    /// director, or on the player followed, which the view says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) spot: Option<Spot>,
}

/// A page in the room, by its guest cookie if it is listed, until dropped.
pub(crate) struct Watching(Arc<Room>, Option<String>);

impl Drop for Watching {
    fn drop(&mut self) {
        let mut inner = self.0.inner();
        if let Some(guest) = &self.1 {
            inner.people.leave(guest);
            self.0.announce_people(&inner.people);
        }
        inner.viewers -= 1;
        if inner.viewers == 0 {
            inner.idle_since = Some(Instant::now());
        }
    }
}

impl Room {
    /// A room playing `recording` from the start, at 1×; a live match's from where it is now (the
    /// map just played, while the next has none: at its end, so it goes on with the match).
    pub(crate) fn start(id: String, owner: &str, recording: Arc<Recording>) -> Arc<Room> {
        let at = if recording.is_live() { recording.length() } else { 0 };
        let load = recording.watchable().load;
        let seek = (at > 0).then_some(at);
        let (follows_live, over, pace) = (false, None, Pace::Own);
        let state = State { paused: false, speed: 1.0, at, seek, stop: false, tick: None, load, follows_live, over, pace };
        Room::run(id, People::new(owner), None, None, state, recording)
    }

    /// A room playing `recording` from where `start` says.
    pub(crate) fn start_at(id: String, owner: &str, recording: Arc<Recording>, start: StartAt) -> Arc<Room> {
        let StartAt { at, speed, paused } = start;
        let at = at.clamp(recording.start(), recording.length());
        let speed = if SPEEDS.contains(&speed) { speed } else { 1.0 };
        let load = recording.watchable().load;
        let (follows_live, over, pace) = (false, None, Pace::Own);
        let state = State { paused, speed, at, seek: Some(at), stop: false, tick: None, load, follows_live, over, pace };
        Room::run(id, People::new(owner), None, None, state, recording)
    }
}

impl Saved {
    /// It played on for `time` since it was saved, unless paused: where it is now.
    pub(crate) fn played_on(&mut self, time: Duration) {
        if !self.paused {
            self.at += (time.as_secs_f64() * 1000.0 * self.speed) as u64;
        }
    }
}

/// The player a view line follows, if it follows one.
fn followed(view: &str) -> Option<u16> {
    let v: serde_json::Value = serde_json::from_str(view).ok()?;
    if v["mode"].as_str() != Some("follow") {
        return None;
    }
    v["player"].as_u64().and_then(|p| u16::try_from(p).ok())
}

impl Room {
    /// The room `saved` was, back where it was.
    pub(crate) fn restore(id: String, saved: Saved, recording: Arc<Recording>) -> Arc<Room> {
        // At live it is at live here too: the match went on since it was saved.
        let pace = if recording.is_live() { saved.pace } else { Pace::Own };
        let at = if pace == Pace::Live { recording.length() } else { saved.at.clamp(recording.start(), recording.length()) };
        let watchable = recording.watchable().load;
        let load = saved.load.filter(|n| *n <= recording.latest().load).unwrap_or(watchable);
        // Whether it follows live was decided on its map before: it is not again.
        let over = saved.decided.then_some(load);
        let (paused, speed, follows_live) = (saved.paused, saved.speed, saved.follows_live);
        let state = State { paused, speed, at, seek: Some(at), stop: false, tick: None, load, follows_live, over, pace };
        let spot = saved.spot.and_then(|s| Shot::new(s, None).ok());
        let room = Room::run(id, saved.people, saved.leader, saved.view.map(Into::into), state, recording);
        let view = room.inner().view.clone();
        if let Some(view) = &view {
            announce(&room.hub, "view", view);
        }
        // The relay's camera as it was: at its spot, else on the player the view follows.
        let told = spot.as_ref().map(|s| s.spot);
        {
            let mut inner = room.inner();
            inner.camera = view.as_deref().and_then(followed);
            inner.spot = spot;
        }
        if told.is_some() {
            room.tell_spot(told, false);
        }
        room.keep_scores(saved.scores);
        room.keep_cameras(saved.cameras);
        if !saved.names.is_empty() {
            room.keep_names(saved.names);
        }
        room.inner().relay.was = saved.relay;
        let mut markers = saved.markers;
        if !saved.marker.is_empty() {
            markers.entry(watchable).or_insert(saved.marker);
        }
        room.inner().marker.strokes = markers;
        announce(&room.hub, "marker", &kept_line(&room.current_marker()));
        room.announce_people(&room.inner().people);
        room
    }

    pub(super) fn run(
        id: String,
        people: People,
        leader: Option<Leader>,
        view: Option<Arc<str>>,
        state: State,
        recording: Arc<Recording>,
    ) -> Arc<Room> {
        let load = state.load;
        let room = Arc::new(Room {
            id,
            hub: SharedHub::default(),
            inner: Mutex::new(Inner {
                people,
                viewers: 0,
                idle_since: Some(Instant::now()),
                leader,
                view,
                before_follow: None,
                camera: None,
                spot: None,
                relay: RelayState::default(),
                cameras: cameras::Kept::default(),
                names: Names::default(),
                scores: Scores::default(),
                marker: MarkerState { strokes: Markers::new(), load, dirty: true },
            }),
            recording,
            state: Mutex::new(state),
            wake: Condvar::new(),
            offer: OnceLock::new(),
            maps: OnceLock::new(),
            #[cfg(test)]
            relayed: Mutex::new(Vec::new()),
        });
        announce(&room.hub, "marker", &kept_line(&[]));
        let player = room.clone();
        std::thread::spawn(move || {
            crate::report::tag("room", &player.id);
            player.play();
        });
        room
    }

    /// The room as it is now, to pick up again.
    pub(crate) fn saved(&self) -> Saved {
        let st = lock(&self.state);
        let inner = self.inner();
        Saved {
            paused: st.paused,
            speed: st.speed,
            at: st.seek.unwrap_or(st.at),
            people: inner.people.clone(),
            leader: inner.leader.clone(),
            view: inner.view.as_deref().map(str::to_string),
            marker: Vec::new(),
            markers: inner.marker.strokes.clone(),
            relay: inner.relay.was.clone(),
            load: Some(st.load),
            follows_live: st.follows_live,
            decided: st.over == Some(st.load),
            pace: st.pace,
            names: inner.names.clone(),
            scores: inner.scores.added.clone(),
            cameras: inner.cameras.clone(),
            spot: inner.spot.as_ref().map(Shot::end),
        }
    }

    pub(super) fn inner(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    pub(crate) fn is_admin(&self, guest: &str) -> bool {
        self.inner().people.is_admin(guest)
    }

    /// The number pages know `guest` by, and whether they are an admin.
    pub(crate) fn me(&self, guest: &str) -> (u32, bool) {
        let people = &mut self.inner().people;
        (people.id(guest), people.is_admin(guest))
    }

    /// `guest`'s number, given one if they have none.
    pub(super) fn id_of(&self, guest: &str) -> u32 {
        self.inner().people.id(guest)
    }

    pub(crate) fn rename(&self, guest: &str, name: &str) {
        let people = &mut self.inner().people;
        people.rename(guest, name);
        self.announce_people(people);
    }

    /// `guest` makes themselves an admin, as a streamer of the site's may.
    pub(crate) fn make_admin(&self, guest: &str) {
        let people = &mut self.inner().people;
        people.make_admin(guest);
        self.announce_people(people);
    }

    /// `guest` signed in as `key`: their rights here go with them.
    pub(crate) fn signed_in(&self, guest: &str, key: &str) {
        let people = &mut self.inner().people;
        if people.hand_over(guest, key) {
            tracing::info!("room {}: a guest admin signed in", crate::matches::sessions::logged(&self.id));
            self.announce_people(people);
        }
    }

    pub(crate) fn set_ink(&self, guest: &str, ink: &str) -> Result<()> {
        let people = &mut self.inner().people;
        people.set_ink(guest, ink)?;
        self.announce_people(people);
        Ok(())
    }

    pub(crate) fn set_admin(&self, by: &str, id: u32, admin: bool) -> Result<()> {
        let people = &mut self.inner().people;
        people.set_admin(by, id, admin)?;
        self.announce_people(people);
        Ok(())
    }

    /// Tells the pages who is in the room, under the lock that changed it.
    pub(super) fn announce_people(&self, people: &People) {
        let line = serde_json::json!({ "type": "people", "people": people.shown() });
        announce(&self.hub, "people", &line.to_string().into());
    }

    /// A page of `guest`'s, called `name` if it says (or `site` when they signed in there),
    /// joins; an overlay is not listed.
    pub(crate) fn join(self: &Arc<Self>, guest: &str, name: Option<&str>, site: Option<&str>, listed: bool) -> Watching {
        {
            let mut inner = self.inner();
            inner.viewers += 1;
            inner.idle_since = None;
        }
        if listed {
            // A page, not an overlay: an overlay alone needs no TF2 address.
            self.ensure_relay();
            let people = &mut self.inner().people;
            people.join(guest, name, site);
            self.announce_people(people);
        }
        Watching(self.clone(), listed.then(|| guest.to_string()))
    }

    /// How long nobody has watched, if nobody does (on a page, or in TF2).
    pub(crate) fn idle_for(&self) -> Option<Duration> {
        let inner = self.inner();
        if inner.relay_clients() > 0 {
            return None;
        }
        inner.idle_since.map(|t| t.elapsed())
    }

    /// The timeline's marks, those of its map, from the `from`th of the match on, and how many
    /// the match has.
    pub(crate) fn marks(&self, from: usize) -> (Vec<crate::matches::recording::Mark>, usize) {
        let part = self.part(&lock(&self.state));
        self.recording.marks_in(part.load, from)
    }

    pub(crate) fn owned_by(&self, guest: &str) -> bool {
        self.inner().people.is_owner(guest)
    }

    pub(crate) fn stop(&self) {
        lock(&self.state).stop = true;
        self.wake.notify_all();
        if let Some(r) = self.inner().relay.current.take() {
            r.end();
        }
    }
}
