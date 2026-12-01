//! The player: a room's recording played in time, paused, sped up and sought.

use std::collections::VecDeque;
use std::sync::MutexGuard;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use stvtf::Line;

use super::{Room, SPEEDS, gap};
use crate::matches::hub::{announce, publish, restore};
use crate::matches::recording::Recording;
use crate::sync::lock;

/// How often pages hear where playback is while it plays.
pub(super) const ANNOUNCE_EVERY: Duration = Duration::from_secs(1);
/// How often a room nobody watches looks again, and one at a live match's end for more of it.
pub(super) const IDLE_POLL: Duration = Duration::from_millis(250);
pub(super) const LIVE_POLL: Duration = Duration::from_millis(20);
/// A room at live more than this far (ms of play) behind its recording's end goes there: more
/// came at once than plays in time (a file read on while another process writes it, a second or
/// so at a time, or what came while nobody watched).
pub(super) const LIVE_SLACK: u64 = 3000;

/// Where playback is in the recording: the chunk, how many of its lines are played, and the lines
/// after, as far as the recording had them when last looked at (`looked`: how many it had then).
/// `waiting`: it reached the tail of its map, and read what of it there was then.
#[derive(Default)]
pub(super) struct Cursor {
    chunk: usize,
    pub(super) done: usize,
    looked: Option<usize>,
    pub(super) lines: VecDeque<(u64, Line)>,
    pub(super) waiting: bool,
}

impl Cursor {
    /// Whether it has every line the recording has.
    pub(super) fn caught_up(&self, rec: &Recording) -> bool {
        self.lines.is_empty() && self.looked == Some(rec.count()) && self.chunk + 1 >= rec.chunks()
    }

    /// More of this chunk, if a live one grew; else on to the next.
    pub(super) fn refill(&mut self, rec: &Recording) {
        if self.lines.is_empty() && self.looked != Some(rec.count()) {
            self.looked = Some(rec.count());
            self.lines = rec.chunk(self.chunk).unwrap_or_default().into_iter().skip(self.done).collect();
        }
        while self.lines.is_empty() && self.chunk + 1 < rec.chunks() {
            (self.chunk, self.done) = (self.chunk + 1, 0);
            self.lines = rec.chunk(self.chunk).unwrap_or_default().into();
        }
    }
}

pub(super) struct State {
    pub(super) paused: bool,
    pub(super) speed: f64,
    /// Play time, in milliseconds.
    pub(super) at: u64,
    pub(super) seek: Option<u64>,
    pub(super) stop: bool,
    /// The server tick of the last snapshot played, since the last seek.
    pub(super) tick: Option<u32>,
    /// The map of the match it plays, by number.
    pub(super) load: usize,
    /// It goes on to the next map by itself: it was at live when its map ended, and nobody did
    /// anything in it since.
    pub(super) follows_live: bool,
    /// The map it last saw over: whether it follows live was decided there.
    pub(super) over: Option<usize>,
    pub(super) pace: Pace,
}

/// How a room goes through a live match: from where it was put, or at live, as the match comes
/// (it got to the end of what is recorded, playing, and nobody moved it since).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Pace {
    #[default]
    Own,
    Live,
}

impl Pace {
    #[expect(clippy::trivially_copy_pass_by_ref, reason = "as serde asks whether to skip it")]
    pub(crate) fn is_own(&self) -> bool {
        *self == Pace::Own
    }
}

impl State {
    /// Whether it plays at 1×.
    pub(super) fn at_normal_speed(&self) -> bool {
        (self.speed - 1.0).abs() < f64::EPSILON
    }

    /// Whether it plays on, at 1×: as at live.
    pub(super) fn playing_at_normal_speed(&self) -> bool {
        !self.paused && self.at_normal_speed()
    }

    /// It plays from `at` on, at 1×.
    pub(super) fn play_from(&mut self, at: u64) {
        (self.paused, self.speed, self.seek) = (false, 1.0, Some(at));
    }

    /// It goes to load `load` at live (`at`), and goes on from there with the match.
    pub(super) fn go_live_on(&mut self, load: usize, at: u64) {
        self.play_from(at);
        (self.load, self.follows_live, self.over) = (load, false, None);
    }

    /// It goes to load `load` at `at` and waits there: it does not go on to another map by
    /// itself, decided.
    pub(super) fn wait_on(&mut self, load: usize, at: u64) {
        (self.load, self.seek, self.follows_live, self.over) = (load, Some(at), false, Some(load));
        self.pace = Pace::Own;
    }
}

/// What an owner changes; unset fields stay.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Control {
    pub(crate) paused: Option<bool>,
    pub(crate) speed: Option<f64>,
    pub(crate) seek: Option<u64>,
}

/// Where playback is as time passes, from where it was last set down: at `at` milliseconds into
/// the match, at `speed`. Each wait measured by itself would lose what passes between waits (a
/// long sleep, the lines sent in between), and a room would fall behind the match it plays.
#[derive(Copy, Clone, Debug)]
pub(super) struct Clock {
    from: Instant,
    at: u64,
    speed: f64,
}

impl Clock {
    pub(super) fn new(from: Instant, at: u64, speed: f64) -> Self {
        Clock { from, at, speed }
    }

    /// When playback is at `t`.
    pub(super) fn due(&self, t: u64) -> Instant {
        self.from + wait(t.saturating_sub(self.at), self.speed)
    }

    /// Where playback is at `now`.
    pub(super) fn at(&self, now: Instant) -> u64 {
        self.at + (now.saturating_duration_since(self.from).as_secs_f64() * 1000.0 * self.speed).round() as u64
    }
}

/// Real time to wait out `gap` milliseconds of play at `speed`.
pub(super) fn wait(gap: u64, speed: f64) -> Duration {
    Duration::from_secs_f64(gap as f64 / 1000.0 / speed)
}

impl Room {
    pub(crate) fn control(&self, c: &Control) -> Result<()> {
        if let Some(speed) = c.speed
            && !SPEEDS.contains(&speed)
        {
            bail!("cannot play at speed {speed}: not one of {SPEEDS:?}");
        }
        let mut st = lock(&self.state);
        (st.follows_live, st.pace) = (false, Pace::Own);
        if let Some(speed) = c.speed {
            st.speed = speed;
        }
        if let Some(paused) = c.paused {
            st.paused = paused;
        }
        if let Some(at) = c.seek {
            st.seek = Some(self.held(&st, at));
        }
        self.announce(&st);
        self.wake.notify_all();
        Ok(())
    }

    pub(super) fn announce(&self, st: &State) {
        let (part, (_, end)) = (self.part(st), self.reach(st));
        let over = end.is_some();
        let maps = self.recording.parts().into_iter().filter(|p| p.ready || p.load == part.load);
        let maps: Vec<_> = maps.map(|p| serde_json::json!({ "load": p.load, "map": p.map, "ready": p.ready })).collect();
        let latest = part.load == self.recording.latest().load;
        let line = serde_json::json!({
            "type": "playback",
            "paused": st.paused,
            "speed": st.speed,
            "at": st.at,
            "length": end.unwrap_or_else(|| self.recording.length()),
            // Where its map shows from (what is kept of it), and where the map began.
            "start": part.start,
            "origin": part.origin,
            "rounds": self.recording.rounds_in(part.load),
            "live": latest && self.recording.is_live() && !over,
            // Its map's number, whether the match went on to another, and the maps kept.
            "load": part.load,
            "over": over,
            "maps": maps,
            // Marks so far: a page fetches the ones it lacks.
            "marks": self.recording.marks(usize::MAX).1,
        });
        announce(&self.hub, "playback", &line.to_string().into());
        self.steer_relay(st);
    }

    /// The player: until stopped, plays the lines in time, seeking and pausing when told. At the
    /// end of a live match's recording it waits for more; at the end of any other it pauses.
    pub(super) fn play(&self) {
        let rec = &self.recording;
        let mut cur = Cursor::default();
        let mut st = lock(&self.state);
        self.announce(&st);
        let mut announced = Instant::now();
        // The clock playing goes by, while it plays on undisturbed: a seek, a pause, the end of
        // what is recorded or another speed sets it down anew.
        let mut clock: Option<Clock> = None;
        // The recording was catching up with its file, and when last looked at is not: it has
        // the match's latest again.
        let (mut catching_up, mut caught_up) = (rec.is_catching_up(), false);
        loop {
            if st.stop {
                return;
            }
            caught_up |= std::mem::replace(&mut catching_up, rec.is_catching_up()) && !catching_up;
            // A live match goes on, paused or not: pages hear how long it is now.
            if rec.is_live() && announced.elapsed() >= ANNOUNCE_EVERY {
                self.announce_now(&st, &mut announced);
            }
            self.rehome(&mut st);
            self.trim_markers();
            let (start, _) = self.reach(&st);
            if st.seek.is_none() && st.at < start {
                st.seek = Some(start);
            }
            if let Some(target) = st.seek.take() {
                self.seek_to(&mut st, &mut cur, target);
                clock = None;
                continue;
            }
            if self.at_map_end(&mut st) {
                continue;
            }
            cur.refill(rec);
            // No line is played past the end of its map; looked at after the lines, so a line seen
            // has its part.
            let (_, end) = self.reach(&st);
            let Some(t) = cur.lines.front().map(|l| l.0).filter(|t| end.is_none_or(|end| *t <= end)) else {
                st = self.at_end(st, end, &mut cur);
                (clock, caught_up) = (None, false);
                continue;
            };
            if st.paused || !self.watched() {
                st = self.sleep(st, IDLE_POLL);
                clock = None;
                continue;
            }
            if self.keeps_up(&mut st, std::mem::take(&mut caught_up)) {
                continue;
            }
            if t > st.at {
                st = self.wait_until(st, t, &mut announced, &mut clock);
                continue;
            }
            let (_, line) = cur.lines.pop_front().expect("internal error: no line at the front though one was seen");
            (cur.done, cur.waiting) = (cur.done + 1, false);
            if gap::changes_map(&line) {
                continue;
            }
            publish(&self.hub, &line);
            self.relay_line(&line);
            if let Line::Snapshot(snap) = &line {
                self.snapshot_played(&mut st, snap);
            }
        }
    }

    /// A snapshot was played: where the room is, for its relay and its score.
    fn snapshot_played(&self, st: &mut State, snap: &stvtf::output::Snapshot) {
        st.tick = Some(snap.tick);
        self.score_played(st, snap);
        self.steer_relay(st);
    }

    /// A room at live that lags goes to its recording's end, to be there again: when that is
    /// more than [`LIVE_SLACK`] ahead, or ahead at all as the recording has the match's latest
    /// again (`caught_up`). True when it does (the seek there is due).
    fn keeps_up(&self, st: &mut State, caught_up: bool) -> bool {
        if st.pace != Pace::Live || !self.recording.is_live() {
            return false;
        }
        let end = self.held(st, self.recording.length());
        let behind = end.saturating_sub(st.at);
        if behind > LIVE_SLACK || (caught_up && behind > 0) {
            st.seek = Some(end);
        }
        st.seek.is_some()
    }

    /// Pages and the relay hear where playback is, now.
    fn announce_now(&self, st: &State, announced: &mut Instant) {
        self.announce(st);
        self.tell_relay();
        *announced = Instant::now();
    }

    /// Playback goes to `target`: the hub as it was there, and the lines after.
    fn seek_to(&self, st: &mut State, cur: &mut Cursor, target: u64) {
        let rec = &self.recording;
        // Inside its map: at its end, its last moment, not the next map's first.
        let target = self.held(st, target);
        let (hub, chunk, done) = rec.seek(target, self.reach(st).1);
        // Where it went, paused or not: the relay follows at once.
        st.tick = hub.tick();
        let score = hub.summary().snapshot.map(|s| s.score);
        restore(&self.hub, hub);
        *cur = Cursor { chunk, done, ..Cursor::default() };
        st.at = target;
        if let Some(score) = score {
            self.score_at(st, [score.blue, score.red]);
        }
        // Every move between maps ends here: a follow of a player ends, the relay's camera leaves
        // its spot, and the marker shown is that of the new map.
        let n = self.part(st).load;
        if self.marker.load.load(Ordering::Relaxed) != n {
            self.end_follow();
            self.leave_spot();
        }
        self.announce(st);
        self.show_marker(n);
    }

    /// At the end of what is played (`end`, its map's, if it has one): of a map that is over, it
    /// waits there, hearing the gap; of what is recorded, a live match's goes on (at 1×, as it
    /// comes in, unless paused), any other pauses there.
    fn at_end<'a>(&self, mut st: MutexGuard<'a, State>, end: Option<u64>, cur: &mut Cursor) -> MutexGuard<'a, State> {
        let rec = &self.recording;
        if let Some(end) = end.filter(|_| self.part_over(&st)) {
            // At its end, not past it: live went as far as lines that were not play.
            if st.at > end || (!st.paused && st.at < end) {
                st.at = end;
                self.announce(&st);
            }
            let poll = self.hear_the_gap(&mut st, cur);
            return self.sleep(st, poll);
        }
        if rec.is_live() {
            if !st.paused {
                (st.at, st.pace) = (st.at.max(rec.length()), Pace::Live);
            }
            if !st.at_normal_speed() {
                st.speed = 1.0;
                self.announce(&st);
            }
            return self.sleep(st, LIVE_POLL);
        }
        if !st.paused {
            (st.paused, st.at) = (true, end.unwrap_or_else(|| rec.length()));
            self.announce(&st);
        }
        self.sleep(st, IDLE_POLL)
    }

    /// Waits toward the next line, at `t`, for at most [`ANNOUNCE_EVERY`], by `clock` (set down
    /// here when there is none, or the speed changed): playback is then where the clock says.
    fn wait_until<'a>(
        &self,
        st: MutexGuard<'a, State>,
        t: u64,
        announced: &mut Instant,
        clock: &mut Option<Clock>,
    ) -> MutexGuard<'a, State> {
        let now = Instant::now();
        let by = *clock.insert(match *clock {
            Some(c) if (c.speed - st.speed).abs() < f64::EPSILON => c,
            _ => Clock::new(now, st.at, st.speed),
        });
        let mut st = self.sleep(st, by.due(t).saturating_duration_since(now).min(ANNOUNCE_EVERY));
        // Woken to something else (a seek, a pause): the loop sees to it, and sets the clock anew.
        st.at = by.at(Instant::now()).clamp(st.at, t);
        if announced.elapsed() >= ANNOUNCE_EVERY {
            self.announce_now(&st, announced);
        }
        st
    }

    /// Whether anyone watches: on a page, or in TF2.
    fn watched(&self) -> bool {
        let viewers = self.inner().viewers;
        viewers > 0 || self.relay_clients() > 0
    }

    pub(super) fn sleep<'a>(&self, st: MutexGuard<'a, State>, d: Duration) -> MutexGuard<'a, State> {
        self.wake.wait_timeout(st, d).unwrap_or_else(std::sync::PoisonError::into_inner).0
    }
}
