//! Voice from outside a match (a team's Discord, through the bot): `POST /w/<id>/voice` with the
//! bot's key. Off without one (`STVTF_BOT_KEY`, or `STVTF_VOICE_KEY`).

use std::sync::Arc;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use serde::Deserialize;

use crate::app::App;
use crate::matches::sessions::Session;
use crate::voice::Seen;
use crate::voice::feed::{MAX_DELAY, Speaker};
use crate::voice::hold::Took;
use crate::voice::ids::is_voice_id;
use crate::voice::keys::is_key;

/// The most frames in a post (0.64 s), and the longest a frame is in base64.
const MAX_FRAMES: usize = 32;
const MAX_FRAME: usize = 2000;

#[derive(Deserialize)]
pub(in crate::web) struct VoicePost {
    /// The match's voice invite, from the link the bot was given.
    #[serde(default)]
    invite: Option<String>,
    /// The speaker's `SteamID`, when the bot knows their link; else who they are in Discord.
    #[serde(default)]
    steamid: Option<String>,
    #[serde(default, rename = "discord")]
    voice_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    /// The Discord voice channel they are in: those in one are taken for a team.
    #[serde(default)]
    channel: Option<String>,
    frames: Vec<String>,
    /// How far the match's stream is behind its game, in seconds, when the bot was told.
    #[serde(default)]
    delay: Option<f64>,
    /// How long ago it was said, in seconds: a post that waited (the server away, a slow post).
    #[serde(default)]
    late: f64,
    /// What the bot numbers the post with: sent again, it has the same.
    #[serde(default)]
    id: Option<String>,
}

/// The longest a post's id is.
const MAX_ID: usize = 40;

/// What a request with the bot's key is answered before anything else, if it lacks it: not
/// found where no voice is taken in, else unauthorized.
pub(in crate::web) fn not_the_bot(app: &App, bearer: Option<&str>) -> Option<Response> {
    if !app.voice.keys.on() {
        return Some(StatusCode::NOT_FOUND.into_response());
    }
    (!app.voice.keys.is_bot(bearer)).then(|| StatusCode::UNAUTHORIZED.into_response())
}

/// `[U:1:<account>]`.
fn is_steamid(s: &str) -> bool {
    s.strip_prefix("[U:1:")
        .and_then(|r| r.strip_suffix(']'))
        .is_some_and(|n| !n.is_empty() && n.len() <= 10 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The most characters of a speaker's name kept.
const MAX_NAME: usize = 40;

pub(in crate::web) fn post_voice(app: &App, m: &Arc<Session>, bearer: Option<&str>, said: VoicePost) -> Response {
    if let Some(no) = not_the_bot(app, bearer) {
        return no;
    }
    // The key says it is our bot; the invite, that whoever brought it in was let into this match.
    if !is_key(m.voice_invite(), said.invite.as_deref()) {
        return (StatusCode::FORBIDDEN, "not invited").into_response();
    }
    if said.frames.len() > MAX_FRAMES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "too many frames").into_response();
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let sound = !said.frames.is_empty() && said.frames.iter().all(|f| f.len() <= MAX_FRAME && b64.decode(f).is_ok_and(|d| !d.is_empty()));
    let known = match (&said.steamid, &said.voice_id) {
        (Some(steamid), _) => is_steamid(steamid),
        (None, Some(voice_id)) => is_voice_id(voice_id),
        (None, None) => false,
    };
    let numbered = said
        .id
        .as_ref()
        .is_none_or(|id| !id.is_empty() && id.len() <= MAX_ID && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if !sound || !known || !numbered || said.delay.is_some_and(|d| !(0.0..=MAX_DELAY).contains(&d)) || said.late < 0.0 {
        return (StatusCode::BAD_REQUEST, "not voice").into_response();
    }
    // Sent again (its answer was long in coming): taken once. While the first is still being
    // taken in, the bot is told to send it again later.
    match said.id.as_ref().map(|id| m.comms.posted.see(id)) {
        Some(Seen::Taken) => return (StatusCode::OK, "taken before").into_response(),
        Some(Seen::InHand) => return (StatusCode::CONFLICT, "in hand").into_response(),
        Some(Seen::First) | None => {}
    }
    let who = Speaker {
        steamid: said.steamid,
        voice_id: said.voice_id.filter(|d| is_voice_id(d)),
        name: said.name.map(|n| n.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect()),
        channel: said.channel.filter(|c| is_voice_id(c)),
    };
    let took = m.take_in_voice(&who, said.frames, said.delay, said.late);
    if let Some(id) = said.id {
        if matches!(took, Some(Took::Held { .. } | Took::PauseTalk | Took::Live)) {
            m.comms.posted.taken(&id);
        } else {
            m.comms.posted.forget(&id);
        }
    }
    match took {
        None => (StatusCode::NOT_FOUND, "not a live match").into_response(),
        Some(Took::Held { due }) => format!("held until tick {due}").into_response(),
        Some(Took::PauseTalk) => (StatusCode::OK, "pause talk").into_response(),
        Some(Took::Live) => (StatusCode::OK, "live").into_response(),
        Some(Took::NoStream) => (StatusCode::CONFLICT, "no stream yet").into_response(),
        Some(Took::Full) => (StatusCode::TOO_MANY_REQUESTS, "too many speakers").into_response(),
        Some(Took::Closed) => (StatusCode::SERVICE_UNAVAILABLE, "restarting").into_response(),
    }
}

/// Whether `who` gets a match's voice invite, and says whose voice is whose: whoever started it,
/// and the site's streamers; where nobody signs in (no site in front), anyone.
pub(in crate::web) fn has_say(app: &App, m: &Session, who: &crate::web::visitor::Who) -> bool {
    app.keys.is_none() || m.started_by(&who.key) || who.user.as_ref().is_some_and(|u| u.streamer)
}

/// `GET /w/<id>/voice-invite` (and a room's): the invite, and where to add the bot to a Discord
/// server (`STVTF_VOICE_BOT`), to those with a say. Every page asks: no content for the rest, and
/// where no voice comes in, rather than an error in everyone's console.
pub(in crate::web) fn get_voice_invite(app: &App, m: Option<&Session>, who: &crate::web::visitor::Who) -> Response {
    // A demo with comms watched here: no bot to bring in, only saying whose voice is whose.
    if super::who::reviewed(app, m, who).is_some() {
        return Json(serde_json::json!({ "review": true })).into_response();
    }
    let Some(m) = m.filter(|m| m.is_live() && app.voice.keys.on() && has_say(app, m, who)) else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let invite = serde_json::json!({ "invite": m.voice_invite(), "bot": app.voice.bot });
    Json(invite).into_response()
}
