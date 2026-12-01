//! A room's relay to TF2 clients: started while someone is on a page, told where the room is.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use base64::Engine;
use stvtf::Line;
use stvtf::relay::VoiceIn;

use super::play::State;
use super::state::Inner;
use super::{Room, Saved};
use crate::matches::hub::announce;
use crate::matches::sessions::logged;
use crate::relays::pool::{Offer, RoomRelay};
use crate::sync::lock;

/// A relay that could not start is tried again after this long.
pub(super) const RELAY_RETRY: Duration = Duration::from_secs(5);

/// A relay is told again when off by more than this (it jumps at a second).
pub(super) const RELAY_DRIFT: Duration = Duration::from_millis(250);

/// Whether a relay told `sent` is where `now` is without being told again: same course, within
/// [`RELAY_DRIFT`], on a server ticking every `interval` seconds.
pub(super) fn on_course(sent: &stvtf::relay::Want, now: &stvtf::relay::Want, interval: f64) -> bool {
    let same = sent.demo == now.demo
        && sent.paused == now.paused
        // One of a few set values.
        && sent.speed.to_bits() == now.speed.to_bits()
        && sent.from_start == now.from_start
        && sent.camera == now.camera;
    let gone = if sent.paused { 0.0 } else { now.at.saturating_duration_since(sent.at).as_secs_f64() * sent.speed };
    let expected = f64::from(sent.tick) + gone / interval.max(1e-3);
    same && (f64::from(now.tick) - expected).abs() * interval <= RELAY_DRIFT.as_secs_f64()
}

impl Inner {
    pub(super) fn relay_clients(&self) -> usize {
        self.relay.current.as_ref().map_or(0, RoomRelay::clients)
    }
}

impl Room {
    /// The room can be relayed to TF2 clients, from the demos `offer` says.
    pub(crate) fn offer_relay(&self, offer: Offer) {
        let _ = self.offer.set(offer);
        if self.wants_relay() {
            self.ensure_relay();
        }
    }

    /// Someone is on a page, or it had a relay (TF2 clients may be in it).
    pub(super) fn wants_relay(&self) -> bool {
        let inner = self.inner();
        inner.people.listed() > 0 || inner.relay.was.is_some()
    }

    /// Whether `saved` had a relay.
    pub(crate) fn relayed(saved: &Saved) -> bool {
        saved.relay.is_some()
    }

    /// Starts its relay if it can have one and has none. Takes the state's lock, then the inner
    /// one, and holds neither while the relay starts.
    pub(super) fn ensure_relay(&self) {
        let Some(offer) = self.offer.get() else { return };
        {
            let inner = self.inner();
            if inner.relay.current.is_some() {
                return;
            }
            if inner.relay.failed.as_ref().is_some_and(|(t, _)| t.elapsed() < RELAY_RETRY) {
                return;
            }
        }
        // A recording picked up is not at the match's latest until its file is taken: the relay
        // is, and plays on.
        let (want, known) = {
            let st = lock(&self.state);
            (self.want(&st, &self.inner(), offer, true), st.tick.is_some() && !self.recording.is_catching_up())
        };
        let Some(want) = want else { return };
        let was = self.inner().relay.was.clone();
        match offer.relays.start(&self.id, want.clone(), was.as_ref(), known) {
            Ok(Some(r)) => {
                let score = self.score_told();
                let mut inner = self.inner();
                inner.relay.failed = None;
                // Another page started one meanwhile: this one goes.
                if inner.relay.current.is_none() {
                    if let Some(was) = r.was() {
                        inner.relay.was = Some(was);
                    }
                    // While the room's place is not known, `want` is a stand-in: the relay is sent
                    // the room's place once it is known.
                    inner.relay.sent = known.then_some(want);
                    // A new relay has no marker yet, nor the room's names.
                    r.keep_names(lock(&self.names).for_tf2());
                    r.keep_score(score);
                    inner.relay.current = Some(r);
                    self.marker.dirty.store(true, Ordering::Relaxed);
                }
            }
            Ok(None) => {}
            Err(e) => {
                let why = format!("{e:#}");
                let failed = &mut self.inner().relay.failed;
                if failed.as_ref().is_none_or(|(_, before)| *before != why) {
                    tracing::warn!("room {}: {why}", logged(&self.id));
                }
                *failed = Some((Instant::now(), why));
            }
        }
        self.tell_relay();
    }

    /// Where its relay should be, as playback is in `st`: at the tick last played, or the first of
    /// the demo before any (`any`).
    pub(super) fn want(&self, st: &State, inner: &Inner, offer: &Offer, any: bool) -> Option<stvtf::relay::Want> {
        let tick = st.tick.or(any.then_some(0))?;
        let part = self.part(st);
        Some(stvtf::relay::Want {
            demo: (offer.demo_of)(part.load, tick)?,
            tick,
            at: Instant::now(),
            paused: st.paused,
            speed: st.speed,
            from_start: false,
            camera: inner.relay_camera(),
        })
    }

    /// Points the relay at where playback is, when it changed course: the relay plays on by itself.
    pub(super) fn steer_relay(&self, st: &State) {
        let Some(offer) = self.offer.get() else { return };
        let interval = lock(&self.hub).tick_interval();
        let mut inner = self.inner();
        let Some(r) = &inner.relay.current else { return };
        if self.recording.is_catching_up() {
            return;
        }
        let Some(want) = self.want(st, &inner, offer, false) else { return };
        if inner.relay.sent.as_ref().is_some_and(|s| on_course(s, &want, interval)) {
            return;
        }
        r.follow(want.clone());
        inner.relay.sent = Some(want);
    }

    pub(super) fn relay_clients(&self) -> usize {
        self.inner().relay_clients()
    }

    /// Tells the pages how to connect in TF2, when that changed.
    pub(super) fn tell_relay(&self) {
        let mut inner = self.inner();
        let line = inner.relay.current.as_ref().map_or_else(|| serde_json::json!({ "type": "relay" }), RoomRelay::line);
        let line = line.to_string();
        if inner.relay.said.as_deref() != Some(line.as_str()) {
            announce(&self.hub, "relay", &line.clone().into());
            inner.relay.said = Some(line);
        }
    }

    /// Looks after its relay, as the rooms are looked after: one that stopped (its demo cannot be
    /// read, say) goes, one wanted and missing (the demo not written yet, every port taken) is
    /// tried again, and the pages hear why it cannot play as soon as that is known.
    pub(crate) fn tend_relay(&self) {
        {
            let mut inner = self.inner();
            if inner.relay.current.as_ref().is_some_and(RoomRelay::stopped)
                && let Some(r) = inner.relay.current.take()
            {
                r.end();
                inner.relay.sent = None;
            }
        }
        let missing = self.inner().relay.current.is_none();
        if missing && self.wants_relay() {
            self.ensure_relay();
        }
        self.tell_relay();
        self.keep_marker_if_changed();
    }
}

/// What a relay must send of `line` as the room plays it: voice from outside the match (the
/// demo it plays has the match's own), unless said in a pause. Frames that are not base64 are
/// left out.
pub(super) fn relay_voice(line: &Line) -> Option<VoiceIn> {
    let Line::Voice(v) = line else { return None };
    if !v.injected || v.pause {
        return None;
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let frames: Vec<Vec<u8>> = v.frames.iter().filter_map(|f| b64.decode(f).ok()).collect();
    (!frames.is_empty()).then(|| VoiceIn { user: v.player.map(|p| p.0), steamid: v.steamid.clone(), rate: v.rate, frames })
}

impl Room {
    /// Gives the relay what it must send of a line being played.
    pub(super) fn relay_line(&self, line: &Line) {
        let Some(v) = relay_voice(line) else { return };
        #[cfg(test)]
        lock(&self.relayed).push(v.clone());
        if let Some(r) = &self.inner().relay.current {
            r.voice(v);
        }
    }
}
