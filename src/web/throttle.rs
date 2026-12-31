//! Rate limits per client address (see [`super::client::client_of`]) on what costs the server:
//! opening matches (each connects to a server) and downloading their demos, uploads, posts to
//! rooms, asking the leagues about a room's players, reports of page faults, and asking the
//! voice bot into a Mumble channel. They are generous: at a LAN many people share one address, as
//! many as `--people-per-address` says. This machine has no limit, unless a proxy is in front.

use std::net::IpAddr;
use std::num::NonZeroU32;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use governor::clock::{Clock, DefaultClock};
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};

use super::Shared;

/// What is limited, each on its own.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    /// Starting or opening a match, a room, or a playback, and downloading a demo with its comms.
    Open,
    /// An upload's start, parts and end.
    Upload,
    /// What is posted to a room: views, strokes, notes, the playbar.
    Room,
    /// Asking the leagues about a room's players: each asks other sites.
    Leagues,
    /// What a page reports went wrong in it.
    Fault,
    /// Asking the voice bot into a Mumble channel: each makes it connect to a server.
    Mumble,
}

/// One person's share of each, a minute and at once: `--people-per-address` times this is an
/// address's.
const OPEN: (u32, u32) = (20, 10);
const UPLOAD: (u32, u32) = (60, 30);
/// A room's page posts a camera move as soon as the last is answered: many a second on a LAN.
const ROOM: (u32, u32) = (1200, 100);
const LEAGUES: (u32, u32) = (4, 4);
/// A room's own share of asking the leagues, whoever asks and however many they are.
const ROOM_LEAGUES: (u32, u32) = (6, 6);
/// An address's reports of page faults, however many people it is: under what is taken from all
/// addresses together (`report`), so one cannot use that up.
const FAULT: (u32, u32) = (10, 10);
/// An address's, however many people it is: few have a say in a match's voice.
const MUMBLE: (u32, u32) = (6, 6);

/// The limits, or none (`--people-per-address 0`, and in tests).
#[derive(Default)]
pub(crate) struct Throttle(Option<Limiters>);

struct Limiters {
    by_address: [DefaultKeyedRateLimiter<IpAddr>; 6],
    leagues_by_room: DefaultKeyedRateLimiter<String>,
}

/// `share` a minute and at once, `times` over.
fn quota((per_minute, burst): (u32, u32), times: u32) -> Option<Quota> {
    let scaled = |n: u32| NonZeroU32::new(n.saturating_mul(times));
    Some(Quota::per_minute(scaled(per_minute)?).allow_burst(scaled(burst)?))
}

impl Throttle {
    /// Limits for `people` behind one address; none for 0.
    pub(crate) fn new(people: u32) -> Throttle {
        let of = |share, times| Some(RateLimiter::keyed(quota(share, times)?));
        let once = people.min(1);
        Throttle((|| {
            let by_address =
                [of(OPEN, people)?, of(UPLOAD, people)?, of(ROOM, people)?, of(LEAGUES, people)?, of(FAULT, once)?, of(MUMBLE, once)?];
            Some(Limiters { by_address, leagues_by_room: RateLimiter::keyed(quota(ROOM_LEAGUES, once)?) })
        })())
    }

    /// Whether the leagues may be asked about `room`'s players once more.
    pub(super) fn leagues_of(&self, room: &str) -> bool {
        self.0.as_ref().is_none_or(|l| l.leagues_by_room.check_key(&room.to_string()).is_ok())
    }

    /// Whether `client` may do one more of `kind`, else how long until it may.
    pub(super) fn take(&self, kind: Kind, client: IpAddr) -> Result<(), Duration> {
        let Some(limiters) = &self.0 else { return Ok(()) };
        if client.to_canonical().is_loopback() {
            return Ok(());
        }
        limiters.by_address[kind as usize].check_key(&client).map_err(|not| not.wait_time_from(DefaultClock::default().now()))
    }

    /// Forgets addresses that are back to their full share: run from time to time.
    pub(crate) fn forget_idle(&self) {
        let Some(limiters) = &self.0 else { return };
        for limiter in &limiters.by_address {
            limiter.retain_recent();
            limiter.shrink_to_fit();
        }
        limiters.leagues_by_room.retain_recent();
        limiters.leagues_by_room.shrink_to_fit();
    }
}

/// Middleware: answers `429` to a client over its share of `kind`.
pub(super) async fn limited(State((app, kind)): State<(Shared, Kind)>, request: Request, next: Next) -> Response {
    let client = super::asked::client(&app, request.headers(), request.extensions());
    match client.map_or(Ok(()), |c| app.throttle.take(kind, c)) {
        Ok(()) => next.run(request).await,
        Err(wait) => {
            // Its body is not read: the connection closes after, so the client is told to not reuse
            // it, or its next request there fails.
            let headers = [(header::RETRY_AFTER, (wait.as_secs() + 1).to_string()), (header::CONNECTION, "close".to_string())];
            (StatusCode::TOO_MANY_REQUESTS, headers, "Slow down").into_response()
        }
    }
}
