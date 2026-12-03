//! Recordings: the matches with comms kept. All for streamers, their own for anyone else.

use std::path::Path;
use std::time::SystemTime;

use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;

use super::answer::query_of;
use super::asked::{Visit, answer};
use super::pages::{self, Listed};
use super::{Answered, token};
use crate::app::is_name;
use crate::matches::live_demos::{self, About, Download};
use crate::matches::sessions;
use crate::voice::ids::{STEAM64_BASE, account_of, parse_steamid};
use crate::voice::who::WhoIsWho;

/// How many matches a page of the list shows.
const PER_PAGE: usize = 50;

/// A match with comms kept.
struct Match {
    id: String,
    /// When its first demo was last written: the day it was played.
    played: Option<SystemTime>,
    /// Its maps with comms, in the order played.
    maps: Vec<String>,
    about: About,
}

impl Match {
    /// Match `id` with `demos`, if it has a page.
    fn of(id: String, about: About, demos: &[Download]) -> Option<Match> {
        let mut maps: Vec<String> = Vec::new();
        for d in demos.iter().filter(|d| is_name(&d.map, b"_-")) {
            if !maps.contains(&d.map) {
                maps.push(d.map.clone());
            }
        }
        let played = demos.iter().filter_map(|d| d.written).min();
        (!maps.is_empty() && sessions::is_id(&id)).then_some(Match { id, played, maps, about })
    }
}

/// The Steam account of someone signed in as `user`: none for the organiser.
fn account(user: &token::User) -> Option<u32> {
    u32::try_from(user.uid.parse::<u64>().ok()?.checked_sub(STEAM64_BASE)?).ok()
}

/// Every match with comms in `dir`, the latest first.
fn every(dir: &Path) -> Vec<Match> {
    let mut abouts = live_demos::abouts(dir);
    let mut found: Vec<Match> = live_demos::downloads_by_match(dir)
        .into_iter()
        .filter_map(|(id, demos)| {
            let about = abouts.remove(&id).unwrap_or_default();
            Match::of(id, about, &demos)
        })
        .collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.played));
    found
}

/// Whether `m` is what `q` looks for: a player by Steam id, else part of a name or a map.
fn sought(m: &Match, q: &str, who: &WhoIsWho) -> bool {
    if q.is_empty() {
        return true;
    }
    if let Some(account) = parse_steamid(q).and_then(|steamid| account_of(&steamid)) {
        return m.about.played(account) || m.about.of(account, &|key| who.account_now(key));
    }
    let q = q.to_lowercase();
    m.about.names().iter().chain(&m.maps.iter().map(String::as_str).collect::<Vec<_>>()).any(|text| text.to_lowercase().contains(&q))
}

/// `?q=<what to look for>&page=<n>`, pages counted from 0.
#[derive(Deserialize)]
pub(super) struct Asked {
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: usize,
}

/// `GET /comms`: all of them for streamers (for anyone, where nobody signs in), else those
/// listed for whoever is signed in.
pub(super) async fn all(v: Visit, Query(asked): Query<Asked>) -> Answered {
    answer(move || {
        let sessions = v.sessions()?;
        let (user, who) = (v.who.user.as_ref(), &v.app.voice.who);
        let all = v.app.keys.is_none() || user.is_some_and(|u| u.streamer);
        if !all && user.is_none() {
            return Ok((StatusCode::FORBIDDEN, "Not allowed").into_response());
        }
        let theirs = |m: &Match| all || user.is_some_and(|u| m.about.listed_for(&u.uid, account(u)));
        let q = asked.q.trim();
        let found: Vec<Match> = match &sessions.store {
            Some(store) => every(&store.dir).into_iter().filter(|m| theirs(m) && sought(m, q, who)).collect(),
            None => Vec::new(),
        };
        let from = asked.page.saturating_mul(PER_PAGE);
        let to = |page: usize| format!("comms?{}", query_of(&[("q", q), ("page", &page.to_string())]));
        let newer = asked.page.checked_sub(1).filter(|_| !found.is_empty()).map(|p| to(p.min((found.len() - 1) / PER_PAGE)));
        let older = (from.saturating_add(PER_PAGE) < found.len()).then(|| to(asked.page + 1));
        let shown: Vec<Listed> = found
            .iter()
            .skip(from)
            .take(PER_PAGE)
            .map(|m| Listed {
                page: format!("/w/{}/", m.id),
                day: m.played.map_or_default(pages::day),
                maps: m.maps.join(", "),
                names: m.about.names().join(", "),
            })
            .collect();
        Ok(pages::comms(&v.app, q, &shown, &newer.unwrap_or_default(), &older.unwrap_or_default()))
    })
    .await
}
