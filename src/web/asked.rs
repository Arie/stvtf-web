//! What handlers take of a request: extractors of our own, and the queries they read.

use std::net::{IpAddr, SocketAddr};

use anyhow::{Result, anyhow};
use axum::extract::{ConnectInfo, FromRequestParts, Query};
use axum::http::header::{self, HeaderName};
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::answer::unix_now;
use super::client::client_of;
use super::limits::{GUEST_COOKIE, USER_COOKIE};
use super::visitor::Who;
use super::{Answered, Early, Shared};
use crate::app::{App, Matches};
use crate::matches::sessions::{self, Sessions};
use crate::rooms::people::steam_key;

/// A request's visitor and where it is from: what most handlers go by.
pub(super) struct Visit {
    pub(super) app: Shared,
    pub(super) who: Who,
    pub(super) client: IpAddr,
    /// The path asked for.
    pub(super) path: String,
    /// An `Authorization: Bearer` token.
    pub(super) bearer: Option<String>,
    /// Whether the answer may be gzipped.
    pub(super) gzip: bool,
}

impl Visit {
    /// The matches of a server of any number of them.
    pub(super) fn sessions(&self) -> Result<&Sessions> {
        match &self.app.matches {
            Matches::Many(sessions) => Ok(sessions),
            Matches::One(_) => Err(anyhow!("one match here")),
        }
    }
}

fn one(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn all(headers: &HeaderMap, name: HeaderName) -> String {
    let values: Vec<&str> = headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).collect();
    values.join(", ")
}

/// `X-Forwarded-For`'s addresses, nearest hop last: read from the end, up to the first that is
/// not an address. What our proxy wrote is at the end, whatever a client put before it.
pub(super) fn forwarded(value: &str) -> Vec<IpAddr> {
    let mut hops: Vec<IpAddr> = value.rsplit(',').map_while(|a| a.trim().parse().ok()).collect();
    hops.reverse();
    hops
}

/// Who is asking (see [`client_of`]): none without the connection's address.
pub(super) fn client(app: &App, headers: &HeaderMap, extensions: &Extensions) -> Option<IpAddr> {
    let peer = extensions.get::<ConnectInfo<SocketAddr>>()?.0.ip();
    Some(client_of(app.proxied, &forwarded(&all(headers, HeaderName::from_static("x-forwarded-for"))), peer))
}

impl FromRequestParts<Shared> for Visit {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, StatusCode> {
        let client = client(app, &parts.headers, &parts.extensions).ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
        let who = Who::from_request_parts(parts, app).await?;
        let accepts = all(&parts.headers, header::ACCEPT_ENCODING);
        Ok(Visit {
            app: app.clone(),
            who,
            client,
            path: parts.uri.path().to_string(),
            bearer: one(&parts.headers, header::AUTHORIZATION).and_then(|a| a.trim().strip_prefix("Bearer ")).map(|t| t.trim().to_string()),
            gzip: accepts.split(',').any(|e| e.split(';').next().is_some_and(|e| e.trim().eq_ignore_ascii_case("gzip"))),
        })
    }
}

impl FromRequestParts<Shared> for Who {
    type Rejection = StatusCode;

    /// The signed-in user, else the guest the cookie names, else a new guest.
    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, StatusCode> {
        let Ok(jar) = CookieJar::from_request_parts(parts, app).await;
        let user = app.keys.as_ref().zip(jar.get(USER_COOKIE)).and_then(|(k, c)| k.kept(c.value(), unix_now()));
        let guest = jar.get(GUEST_COOKIE).map(cookie::Cookie::value).filter(|g| sessions::is_id(g)).map(str::to_string);
        if let Some(user) = user {
            crate::report::user(&user.uid);
            return Ok(Who { key: steam_key(&user.uid), cookie: None, user: Some(user), guest });
        }
        if let Some(g) = guest {
            return Ok(Who { key: g, cookie: None, user: None, guest: None });
        }
        Ok(Who::new_guest(app))
    }
}

/// A match id off a `/w/` path and what follows it: ids are one segment, or two (`demo/1a2b…`).
pub(super) struct MatchAt {
    pub(super) id: String,
    pub(super) rest: String,
    pub(super) moment: Moment,
}

/// A moment a page's link asks for: `t` (`12:34`), and `map`, the number of the map load it is
/// in.
#[derive(Default, Deserialize)]
pub(super) struct Moment {
    t: Option<String>,
    map: Option<String>,
}

impl Moment {
    /// `t`, if it is a moment as a page's clock writes it: `12:34`, `1:02:03`, `90`.
    pub(super) fn t(&self) -> Option<&str> {
        self.t.as_deref().filter(|t| is_moment(t))
    }

    pub(super) fn map(&self) -> Option<usize> {
        self.map.as_deref()?.parse().ok()
    }
}

/// Whether `v` is a moment as a page's clock writes it.
pub(super) fn is_moment(v: &str) -> bool {
    let parts: Vec<&str> = v.split(':').collect();
    let digits = |p: &str| !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit());
    parts.len() <= 3 && parts.iter().all(|p| digits(p))
}

impl FromRequestParts<Shared> for MatchAt {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, Response> {
        let (id, rest) = sessions::split_id(parts.uri.path().strip_prefix("/w/").unwrap_or_default());
        let (id, rest) = (id.to_string(), rest.to_string());
        let moment = Query::<Moment>::from_request_parts(parts, app).await.map_or_else(|_| Moment::default(), |Query(m)| m);
        Ok(MatchAt { id, rest, moment })
    }
}

/// An event stream's query.
#[derive(Default, Deserialize)]
pub(super) struct Stream {
    detail: Option<String>,
    voice: Option<String>,
    /// Who the viewer says they are, in a room.
    pub(super) name: Option<String>,
    overlay: Option<String>,
}

impl Stream {
    pub(super) fn detail(&self) -> bool {
        self.detail.as_deref() == Some("1")
    }

    pub(super) fn voice(&self) -> bool {
        self.voice.as_deref() == Some("1")
    }

    pub(super) fn overlay(&self) -> bool {
        self.overlay.as_deref() == Some("1")
    }
}

/// `?from=`: the marks from that one on.
#[derive(Default, Deserialize)]
pub(super) struct Marks {
    from: Option<String>,
}

impl Marks {
    pub(super) fn from(&self) -> usize {
        self.from.as_deref().and_then(|f| f.parse().ok()).unwrap_or(0)
    }
}

/// `?since=`: what changed since that version.
#[derive(Default, Deserialize)]
pub(super) struct Since {
    since: Option<String>,
}

impl Since {
    pub(super) fn since(&self) -> Option<u64> {
        self.since.as_deref()?.parse().ok()
    }
}

/// `?return=`: a page of ours to go back to.
#[derive(Default, Deserialize)]
pub(super) struct Back {
    #[serde(rename = "return")]
    pub(super) to: Option<String>,
    /// A sign-in's token.
    pub(super) t: Option<String>,
}

/// Runs work that may block (locks, files, a wait) off the async threads, and returns its answer.
pub(super) async fn answer(work: impl FnOnce() -> Answered + Send + 'static) -> Answered {
    // The request's Sentry scope and log span go along.
    let (hub, span) = (sentry::Hub::current(), tracing::Span::current());
    match tokio::task::spawn_blocking(move || span.in_scope(|| sentry::Hub::run(hub, work))).await {
        Ok(answered) => answered,
        Err(_) => Err(Early::from(StatusCode::INTERNAL_SERVER_ERROR.into_response())),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn work_off_the_runtime_is_in_the_requests_trace() {
        crate::report::on_for_tests();
        let header = "0123456789abcdef0123456789abcdef-0123456789abcdef-0";
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let trace = sentry::start_transaction(sentry::TransactionContext::continue_from_headers("t", "t", [("sentry-trace", header)]));
        sentry::configure_scope(|s| s.set_span(Some(trace.into())));
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let s = seen.clone();
        let _ = runtime.block_on(super::answer(move || {
            *s.lock().unwrap() = crate::report::trace_id();
            Ok(axum::response::IntoResponse::into_response(axum::http::StatusCode::OK))
        }));
        let seen = seen.lock().unwrap().take();
        assert_eq!(seen.as_deref(), Some("0123456789abcdef0123456789abcdef"));
    }
}
