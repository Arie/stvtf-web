//! Rate limits per client address (see [`super::client::client_of`]) on what costs the server:
//! opening matches (each connects to a server), uploads, posts to rooms, and asking the voice bot
//! into a Mumble channel. They are generous: at
//! a LAN many people share one address, as many as `--people-per-address` says. This machine has
//! no limit.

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
    /// Starting or opening a match, a room, or a playback.
    Open,
    /// An upload's start, parts and end.
    Upload,
    /// What is posted to a room: views, strokes, notes, the playbar.
    Room,
    /// Asking the voice bot into a Mumble channel: each makes it connect to a server.
    Mumble,
}

/// One person's share of each, a minute and at once: `--people-per-address` times this is an
/// address's.
const OPEN: (u32, u32) = (20, 10);
const UPLOAD: (u32, u32) = (60, 30);
/// A room's page posts a camera move as soon as the last is answered: many a second on a LAN.
const ROOM: (u32, u32) = (1200, 100);
/// An address's, however many people it is: few have a say in a match's voice.
const MUMBLE: (u32, u32) = (6, 6);

/// The limits, or none (`--people-per-address 0`, and in tests).
#[derive(Default)]
pub(crate) struct Throttle(Option<[DefaultKeyedRateLimiter<IpAddr>; 4]>);

impl Throttle {
    /// Limits for `people` behind one address; none for 0.
    pub(crate) fn new(people: u32) -> Throttle {
        let limiter = |(per_minute, burst): (u32, u32), people: u32| {
            let scaled = |n: u32| NonZeroU32::new(n.saturating_mul(people));
            Some(RateLimiter::keyed(Quota::per_minute(scaled(per_minute)?).allow_burst(scaled(burst)?)))
        };
        Throttle((|| Some([limiter(OPEN, people)?, limiter(UPLOAD, people)?, limiter(ROOM, people)?, limiter(MUMBLE, people.min(1))?]))())
    }

    /// Whether `client` may do one more of `kind`, else how long until it may.
    pub(super) fn take(&self, kind: Kind, client: IpAddr) -> Result<(), Duration> {
        let Some(limiters) = &self.0 else { return Ok(()) };
        if client.to_canonical().is_loopback() {
            return Ok(());
        }
        limiters[kind as usize].check_key(&client).map_err(|not| not.wait_time_from(DefaultClock::default().now()))
    }

    /// Forgets addresses that are back to their full share: run from time to time.
    pub(crate) fn forget_idle(&self) {
        for limiter in self.0.iter().flatten() {
            limiter.retain_recent();
            limiter.shrink_to_fit();
        }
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
