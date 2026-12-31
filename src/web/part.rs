//! A part of an upload (`PUT /upload/<id>?at=`, see [`super::upload`]): where it goes on is
//! checked before its body is read, and the body is written as it comes, never held whole. One
//! part of an upload is taken at a time, and only so many of all uploads: another waits its turn
//! with its body unread.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{FromRequestParts, Path, Query};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::IntoResponse;
use tokio::io::AsyncWriteExt;
use tokio_stream::StreamExt;

use super::asked::Visit;
use super::upload::{MAX_DEMO, part_name, upload_id, uploading};
use super::{Answered, Early, Shared};
use crate::sync::lock;

/// The most uploads a part is taken of, or that are finished, at a time.
const MAX_TURNS: usize = 8;
/// How often one that waits looks whether it is its turn.
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// A part's body sends nothing for this long: it is dropped, and the part can be sent again.
const STALLED_FOR: Duration = if cfg!(test) { Duration::from_secs(2) } else { Duration::from_secs(15) };

/// The uploads that have the turn.
static TURNS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// An upload's turn: until dropped, nothing else adds to it or finishes it.
pub(super) struct Turn(String);

impl Turn {
    /// The turn of upload `id`, unless it is taken or as many have one as may.
    fn take(id: &str) -> Option<Turn> {
        let mut turns = lock(&TURNS);
        let free = turns.len() < MAX_TURNS && !turns.iter().any(|t| t == id);
        free.then(|| {
            turns.push(id.to_string());
            Turn(id.to_string())
        })
    }

    /// The turn of upload `id`, once it is free. The request's time is up before long (see
    /// `server`), so nothing waits for good.
    pub(super) async fn wait(id: &str) -> Turn {
        loop {
            if let Some(turn) = Turn::take(id) {
                return turn;
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        lock(&TURNS).retain(|t| *t != self.0);
    }
}

/// `?at=`: where a part goes on.
#[derive(serde::Deserialize)]
struct At {
    at: Option<String>,
}

/// A part's upload, known before its body is read: one who may not upload, or a part of no upload
/// under way, is refused unread.
pub(super) struct Part {
    file: PathBuf,
    /// How long the upload is so far, and whether that is where this part says it goes on.
    had: u64,
    fits: bool,
    /// How long the part says it is.
    length: Option<u64>,
    _turn: Turn,
}

impl FromRequestParts<Shared> for Part {
    type Rejection = Early;

    async fn from_request_parts(parts: &mut Parts, app: &Shared) -> Result<Self, Early> {
        let v = Visit::from_request_parts(parts, app).await.map_err(IntoResponse::into_response)?;
        let Path(id) = Path::<String>::from_request_parts(parts, app).await.map_err(IntoResponse::into_response)?;
        let Query(at) = Query::<At>::from_request_parts(parts, app).await.map_err(IntoResponse::into_response)?;
        let (store, _) = uploading(&v)?;
        let file = store.dir.join(part_name(upload_id(&id)?));
        let none = || Early::from((StatusCode::NOT_FOUND, "No such upload").into_response());
        if !tokio::fs::try_exists(&file).await.unwrap_or(false) {
            return Err(none());
        }
        let turn = Turn::wait(&id).await;
        let had = tokio::fs::metadata(&file).await.map_err(|_| none())?.len();
        let length = parts.headers.get(axum::http::header::CONTENT_LENGTH).and_then(|l| l.to_str().ok()?.parse().ok());
        let fits = at.at.and_then(|a| a.parse().ok()) == Some(had);
        Ok(Part { file, had, fits, length, _turn: turn })
    }
}

/// `PUT /upload/<id>?at=`: the body goes on the end of what is there, if `at` is where that is.
/// Else it is read and dropped, so the browser gets to hear where the upload is.
pub(super) async fn part(part: Part, body: Body) -> Answered {
    let too_big = || Ok((StatusCode::PAYLOAD_TOO_LARGE, "Too big").into_response());
    let mut body = body.into_data_stream();
    let mut taken = part.had;
    let mut file = None;
    if part.fits && part.length.is_none_or(|l| part.had + l <= MAX_DEMO) {
        file = Some(tokio::fs::File::options().append(true).open(&part.file).await?);
    }
    loop {
        let chunk = match tokio::time::timeout(STALLED_FOR, body.next()).await {
            Ok(None) => break,
            Ok(Some(Ok(chunk))) => chunk,
            // Not all of it came: what did is taken off again.
            Ok(Some(Err(_))) | Err(_) => {
                if let Some(file) = file {
                    file.set_len(part.had).await?;
                }
                return Ok((StatusCode::BAD_REQUEST, "Incomplete").into_response());
            }
        };
        taken += chunk.len() as u64;
        if let Some(to) = &mut file {
            if taken > MAX_DEMO {
                to.set_len(part.had).await?;
                file = None;
                continue;
            }
            to.write_all(&chunk).await?;
        }
    }
    let Some(mut file) = file else {
        return if part.fits { too_big() } else { Ok((StatusCode::CONFLICT, part.had.to_string()).into_response()) };
    };
    // Written before the turn is given up: the next part finds it there.
    file.flush().await?;
    Ok(taken.to_string().into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_has_one_turn_and_only_so_many_have_one() {
        let held: Vec<Turn> = (0..=MAX_TURNS).filter_map(|n| Turn::take(&format!("turn-{n}"))).collect();
        assert!(!held.is_empty() && held.len() <= MAX_TURNS, "{}", held.len());
        assert!(Turn::take("turn-0").is_none(), "taken, or all are");
        drop(held);
        assert!(lock(&TURNS).iter().all(|t| !t.starts_with("turn-")));
    }
}
