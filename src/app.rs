//! The app every request and thread shares: its matches, rooms, voice and settings.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::sync::lock;
use crate::maps::cache::MapFrom;
use crate::matches::hub::SharedHub;
use crate::matches::sessions::Sessions;
use crate::web::MAX_STREAMS_PER_CLIENT;

/// A room ends this long after its last viewer left: a reload does not end it.
pub(super) const ROOM_LINGER: Duration = Duration::from_secs(60);

/// Whether `s` is a name safe to use in a path: letters, digits and the bytes in `extra`.
pub(super) fn is_name(s: &str, extra: &[u8]) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
}

/// What the server watches: one match at `/`, or any number at `/w/<id>/`.
pub(super) enum Matches {
    One(SharedHub),
    Many(Sessions),
}

pub(super) struct App {
    pub(super) matches: Matches,
    /// How long a match nobody watches keeps its `SourceTV` connection (`--linger`).
    pub(super) linger: Duration,
    pub(super) cache: PathBuf,
    /// Fetch no maps or overviews: only what the cache has (`--offline`).
    pub(super) offline: bool,
    /// The backpack pictures and `items.json`.
    pub(super) backpack: PathBuf,
    /// One build of each map at a time; a map being built does not hold up the others.
    pub(super) maps: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    pub(super) overviews: Mutex<()>,
    /// Where a proxy serves us, like `/live`; empty at the root.
    pub(super) base: String,
    /// When set, matches start only from tokens a site in front of us made, or for whoever
    /// signed in. With `admin_key` they are made up at the start: no token opens with them, and
    /// they seal only the cookie of whoever signed in with that key.
    pub(super) keys: Option<Arc<super::web::token::Keys>>,
    /// The organiser's key (`STVTF_ADMIN_KEY`), where no site signs people in: who has it is
    /// signed in as a streamer, and the rest only watch.
    pub(super) admin_key: Option<String>,
    /// The site in front: where people sign in.
    pub(super) home: Option<String>,
    /// Whether a proxy is in front, whose `X-Forwarded-For` says who the visitor is
    /// (`--behind-proxy`, `STVTF_BEHIND_PROXY=1`).
    pub(super) proxied: bool,
    /// The leagues' names for a room's players.
    pub(super) leagues: super::leagues::Leagues,
    /// The cameras casters placed on maps.
    pub(super) cameras: super::cameras::Cameras,
    /// Open event streams by client address.
    pub(super) streams: Arc<Mutex<HashMap<IpAddr, usize>>>,
    /// Rate limits per client address (`--people-per-address`).
    pub(super) throttle: super::web::throttle::Throttle,
    /// Cancelled when the server stops: the event streams end, so the connections they are on can.
    pub(super) ending: tokio_util::sync::CancellationToken,
    pub(super) rooms: super::rooms::registry::Rooms,
    /// Team voice comms.
    pub(super) voice: super::voice::VoiceSetup,
}

/// Counts an event stream against its client's limit until dropped.
pub(super) struct Stream(Arc<Mutex<HashMap<IpAddr, usize>>>, IpAddr);

impl Drop for Stream {
    fn drop(&mut self) {
        let mut streams = lock(&self.0);
        if let Some(n) = streams.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                streams.remove(&self.1);
            }
        }
    }
}

impl App {
    /// Whether browsers reach us over https: where a site is in front. With an organiser's key
    /// there is none: a LAN's plain http.
    pub(super) fn https(&self) -> bool {
        self.keys.is_some() && self.admin_key.is_none()
    }

    /// Whether a match being watched, or a room, is on `map`: only those maps are fetched and
    /// built on request.
    pub(super) fn on_map(&self, map: &str) -> bool {
        let watched = match &self.matches {
            Matches::One(hub) => lock(hub).map.as_deref() == Some(map),
            Matches::Many(sessions) => sessions.on_map(map),
        };
        watched || self.rooms.on_map(map)
    }

    /// What map `name` may be built from, if it is not built yet.
    pub(super) fn map_from(&self, name: &str) -> MapFrom {
        match (self.on_map(name), self.offline) {
            (false, _) => MapFrom::Built,
            (true, true) => MapFrom::Cache,
            (true, false) => MapFrom::Fastdl,
        }
    }

    /// The lock around building map `name`.
    pub(super) fn map_lock(&self, name: &str) -> Arc<Mutex<()>> {
        lock(&self.maps).entry(name.to_string()).or_default().clone()
    }

    /// A slot for one more event stream from `client`, or None when it has too many open.
    pub(super) fn stream_slot(&self, client: IpAddr) -> Option<Stream> {
        let mut streams = lock(&self.streams);
        let n = streams.entry(client).or_default();
        if *n >= MAX_STREAMS_PER_CLIENT {
            return None;
        }
        *n += 1;
        Some(Stream(self.streams.clone(), client))
    }
}
