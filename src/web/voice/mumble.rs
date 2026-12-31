//! Mumble for a match: `POST /w/<id>/voice-mumble` (a room's too) asks the voice bot into a channel
//! of a Mumble server. Without an `id` that is one more channel (each team's, on one server or on
//! several); with the `id` of a channel the bot is in, that one is moved. Without a password, the
//! one given before for the server is used. `{"leave": true}` sends the bot away from all
//! channels, or with an `id` from that one. Only for whoever has a say in the match's voice
//! (`incoming::has_say`), and not too often: each asking makes the bot connect to a server, so
//! a match has a share of them (`voice::mumble::Asks`) and so has an address (`throttle`). The bot asks for all that is wanted (`GET /voice/mumble`, with its key),
//! and says how each goes to `who` (`voice-status`).

use std::net::IpAddr;
use std::time::Duration;

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::incoming::{has_say, not_the_bot};
use crate::app::App;
use crate::matches::sessions::{Session, Sessions};
use crate::sync::lock;
use crate::voice::ChannelState;
use crate::voice::feed::{DEFAULT_DELAY, MAX_DELAY};
use crate::voice::mumble::{DEFAULT_PORT, MumbleJob, is_host, place};
use crate::web::throttle::Kind;
use crate::web::visitor::Who;

/// The longest a channel's name, a password or a status is, in characters.
const MAX_TEXT: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::web) struct Ask {
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: Option<u16>,
    /// With none, the one given before for this server.
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    channel: String,
    #[serde(default)]
    delay: Option<f64>,
    #[serde(default)]
    leave: bool,
    /// Which of the match's channels: none for one more.
    #[serde(default)]
    id: Option<u32>,
}

/// Why the bot is not asked.
enum No {
    Invalid(&'static str),
    /// Asked too often: how long until it may be again.
    TooOften(Duration),
}

/// `POST /w/<id>/voice-mumble`, from `client`.
pub(in crate::web) fn post_mumble(app: &App, m: Option<&Session>, ask: Ask, who: &Who, client: IpAddr) -> Response {
    let Some(m) = m.filter(|m| m.is_live() && app.voice.keys.on()) else {
        return (StatusCode::NOT_FOUND, "No voice here").into_response();
    };
    if !has_say(app, m, who) {
        return (StatusCode::FORBIDDEN, "Not allowed").into_response();
    }
    if ask.leave {
        leave_mumble(m, ask.id);
        app.voice.mumble_changes.changed();
        return StatusCode::NO_CONTENT.into_response();
    }
    // `want` decides under the match's lock; the answer is made once that is released.
    match want(app, m, ask, client) {
        Ok(()) => {}
        Err(No::Invalid(why)) => return (StatusCode::BAD_REQUEST, why).into_response(),
        Err(No::TooOften(wait)) => {
            let after = [(header::RETRY_AFTER, (wait.as_secs() + 1).to_string())];
            return (StatusCode::TOO_MANY_REQUESTS, after, "Slow down").into_response();
        }
    }
    app.voice.mumble_changes.changed();
    StatusCode::NO_CONTENT.into_response()
}

/// The bot leaves match `m`'s Mumble channel `id`, or with none all of them.
fn leave_mumble(m: &Session, id: Option<u32>) {
    let left: Vec<MumbleJob> = {
        let mut wanted = lock(&m.comms.mumble);
        let (left, stay) = wanted.drain(..).partition(|j| id.is_none_or(|id| id == j.id));
        *wanted = stay;
        left
    };
    for j in &left {
        drop_roster(m, j);
    }
}

/// Those the bot said are in `job`'s channel go with it.
fn drop_roster(m: &Session, job: &MumbleJob) {
    if let Some(roster) = &job.roster {
        m.comms.feed.set_roster(&m.hub, roster, []);
    }
}

/// Wants the bot in the channel `ask` names, for match `m`: in place of the one with its `id`,
/// else of the one for that channel already, else as one more. The error says why not.
fn want(app: &App, m: &Session, ask: Ask, client: IpAddr) -> Result<(), No> {
    let (port, delay) = (ask.port.unwrap_or(DEFAULT_PORT), ask.delay.unwrap_or(DEFAULT_DELAY));
    let channel = ask.channel.trim();
    let fits = |t: &str| t.chars().count() <= MAX_TEXT && !t.chars().any(char::is_control);
    let mut wanted = lock(&m.comms.mumble);
    let at = wanted.iter().position(|j| match ask.id {
        Some(id) => id == j.id,
        None => (j.host.as_str(), j.port, j.channel.as_str()) == (ask.host.as_str(), port, channel),
    });
    let on_server = |j: &&MumbleJob| j.host == ask.host && j.port == port;
    let before = at.map(|at| &wanted[at]).filter(on_server).or_else(|| wanted.iter().find(on_server)).map(|j| j.password.clone());
    let password = ask.password.or(before).unwrap_or_default();
    let bad = !is_host(&ask.host, app.voice.mumble_anywhere) || port == 0 || channel.is_empty() || !fits(channel) || !fits(&password);
    if bad || !(0.0..=MAX_DELAY).contains(&delay) || (ask.id.is_some() && at.is_none()) {
        return Err(No::Invalid("Invalid server, channel or delay"));
    }
    m.comms.mumble_asks.take().and_then(|()| app.throttle.take(Kind::Mumble, client)).map_err(No::TooOften)?;
    let job = MumbleJob {
        host: ask.host,
        port,
        password,
        channel: channel.to_string(),
        delay,
        status: "connecting".into(),
        state: Some(ChannelState::Connecting),
        asked: 1,
        id: wanted.iter().map(|j| j.id).max().unwrap_or(0) + 1,
        roster: None,
        said: None,
    };
    if !place(&mut wanted, at, job, &|j| drop_roster(m, j)) {
        return Err(No::Invalid("Too many channels"));
    }
    Ok(())
}

/// `GET /voice/mumble`, the bot's: every channel wanted, with what it takes to sit in it and to
/// post its voice, and the `version` of that. Asked with `?since=<version>` it waits (a while)
/// until something changed since.
pub(in crate::web) fn get_mumble_jobs(app: &App, sessions: &Sessions, bearer: Option<&str>, since: Option<u64>) -> Response {
    if let Some(no) = not_the_bot(app, bearer) {
        return no;
    }
    let version = app.voice.mumble_changes.wait(since);
    let jobs: Vec<serde_json::Value> = sessions
        .live()
        .iter()
        .flat_map(|m| {
            let jobs = lock(&m.comms.mumble).clone();
            jobs.into_iter()
                .map(|job| {
                    serde_json::json!({
                        "match": m.id, "invite": m.voice_invite(), "job": job.id,
                        "host": job.host, "port": job.port, "password": job.password, "channel": job.channel, "delay": job.delay, "asked": job.asked,
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect();
    Json(serde_json::json!({ "jobs": jobs, "version": version })).into_response()
}
