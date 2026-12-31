//! Demos uploaded here, to watch with a team: a `SourceTV` demo, or a player's own (which has
//! only what that player's game was sent, and is relayed to TF2 as that player), as it is or
//! packed (see [`super::unpack`]). Sent in parts, a proxy in front taking only so much in one
//! request:
//!
//! - `GET /upload`: to the front page, which has the form.
//! - `POST /upload` `{"size"}`: begins one; `{"id", "part"}`, the most bytes a part may be.
//! - `PUT /upload/<id>?at=<bytes so far>`: the next part (see [`super::part`]); `409` with how
//!   many bytes there are when that is not where it goes on.
//! - `POST /upload/<id>` `{"name"}`: all of it is there; `{"page"}`, where it plays:
//!   `/w/demo/<its id>/`, or a player's own at `/w/pov/<its id>/`.
//!
//! By whoever is signed in (where nobody signs in, anyone). Kept as a demos.tf demo is, and of
//! one person only one: another takes its place. A streamer, or a visitor on this machine, counts
//! as nobody: all of theirs are kept.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use sha2::{Digest, Sha256};

use super::asked::{Visit, answer};
use super::client::counted;
use super::part::Turn;
use super::{Answered, Early, Shared};
use crate::matches::sessions::{self, DEMO_PREFIX, Store, demo_dem, demo_info};
use crate::sync::lock;

/// The biggest demo (sent, and unpacked), and part of one: under what Cloudflare lets through.
pub(super) const MAX_DEMO: u64 = 512 << 20;
pub(super) const MAX_PART: usize = 32 << 20;
/// What a `SourceTV` demo's header names as its client.
const STV_CLIENT: &str = "SourceTV Demo";

/// A demo on its way in, by its id: beside the others until it is whole (swept like a demo half
/// fetched).
pub(super) fn part_name(id: &str) -> String {
    format!("{DEMO_PREFIX}up-{id}.part")
}

/// `GET /upload`: the form is on the front page.
pub(super) async fn form(State(app): State<Shared>) -> Redirect {
    Redirect::to(&format!("{}/", app.base))
}

/// The upload store and the uploader (none if unlimited); refused without a store, or when the
/// visitor has to sign in first.
pub(super) fn uploading(v: &Visit) -> Result<(&Store, Option<String>), Early> {
    let Some(store) = &v.sessions()?.store else {
        return Err((StatusCode::NOT_FOUND, "No demos are kept here").into_response().into());
    };
    if v.app.keys.is_some() && v.who.user.is_none() {
        return Err((StatusCode::FORBIDDEN, "Sign in first").into_response().into());
    }
    Ok((store, counted(v.who.user.as_ref(), None, v.client)))
}

/// An upload's id in a path: one of ours, or answered early that there is none.
pub(super) fn upload_id(id: &str) -> Result<&str, Early> {
    if sessions::is_id(id) { Ok(id) } else { Err(StatusCode::NOT_FOUND.into_response().into()) }
}

fn said(done: Result<serde_json::Value>) -> Response {
    match done {
        Ok(said) => Json(said).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
    }
}

/// `POST /upload`.
pub(super) async fn begun(v: Visit, Json(upload): Json<Begin>) -> Answered {
    answer(move || {
        let (store, by) = uploading(&v)?;
        Ok(said(begin(&upload, store, by.as_deref())))
    })
    .await
}

/// `POST /upload/<id>`.
pub(super) async fn finished(v: Visit, Path(id): Path<String>, said_of_it: Option<Json<Finish>>) -> Answered {
    upload_id(&id)?;
    // No part of it is on its way in meanwhile.
    let turn = Turn::wait(&id).await;
    answer(move || {
        let _turn = turn;
        let (store, by) = uploading(&v)?;
        let name = said_of_it.map_or_default(|Json(said)| said);
        Ok(said(finish(&v, store, &id, by.as_deref(), &name)))
    })
    .await
}

#[derive(serde::Deserialize)]
pub(super) struct Begin {
    size: u64,
}

/// Each person's upload under way: beginning another drops it.
static UNDER_WAY: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub(super) fn begin(upload: &Begin, store: &Store, by: Option<&str>) -> Result<serde_json::Value> {
    let size = upload.size;
    if size > MAX_DEMO {
        bail!("Over {} MB", MAX_DEMO >> 20);
    }
    if size < stvtf::demo::HEADER_LEN as u64 {
        bail!("Not a demo");
    }
    let id = sessions::random_id();
    std::fs::create_dir_all(&store.dir)?;
    std::fs::File::create(store.dir.join(part_name(&id)))?;
    let last = by.and_then(|by| lock(&UNDER_WAY).get_or_insert_default().insert(by.to_string(), id.clone()));
    if let Some(last) = last {
        let _one = lock(&ONE_AT_A_TIME);
        let _ = std::fs::remove_file(store.dir.join(part_name(&last)));
    }
    Ok(serde_json::json!({ "id": id, "part": MAX_PART }))
}

/// Held while an upload is dropped or finished: what was checked of the others still holds.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(super) struct Finish {
    name: String,
}

/// The SHA-256 of the file at `path`.
fn sha256_of(path: &std::path::Path) -> Result<[u8; 32]> {
    let (mut file, mut hash, mut chunk) = (std::fs::File::open(path)?, Sha256::new(), vec![0u8; 1 << 20]);
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&chunk[..n]);
    }
}

/// What is known of the demo kept under number `demo`, if one is.
fn kept_as(store: &Store, demo: u64) -> Option<serde_json::Value> {
    let info = serde_json::from_slice(&std::fs::read(store.dir.join(demo_info(demo))).ok()?).ok()?;
    (store.kept_output(demo).is_some() || store.has(&demo_dem(demo))).then_some(info)
}

/// The uploads kept whose info is `theirs`: each one's number and info.
fn kept(store: &Store, theirs: impl Fn(&serde_json::Value) -> bool) -> Vec<(u64, serde_json::Value)> {
    std::fs::read_dir(&store.dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let demo: u64 = name.strip_prefix(DEMO_PREFIX)?.strip_suffix(".up")?.parse().ok()?;
            let info: serde_json::Value = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
            theirs(&info).then_some((demo, info))
        })
        .collect()
}

/// The uploads kept of user `uid`, or counting against `by`: each one's number and name.
pub(super) fn kept_by(store: &Store, uid: Option<&str>, by: Option<&str>) -> Vec<(u64, String)> {
    let is = |v: &serde_json::Value, who: Option<&str>| who.is_some() && v.as_str() == who;
    let mut theirs: Vec<(u64, String)> = kept(store, |info| is(&info["uid"], uid) || is(&info["by"], by))
        .into_iter()
        .map(|(demo, info)| (demo, info["name"].as_str().filter(|n| !n.is_empty()).or(info["map"].as_str()).unwrap_or("demo").to_string()))
        .collect();
    theirs.sort();
    theirs
}

fn forget(store: &Store, demo: u64) {
    for name in sessions::demo_files(demo) {
        let _ = std::fs::remove_file(store.dir.join(name));
    }
}

/// `POST /upload/<id>`: the demo is whole. It is kept, and plays.
fn finish(v: &Visit, store: &Store, id: &str, by: Option<&str>, said: &Finish) -> Result<serde_json::Value> {
    let (app, sessions, user) = (&v.app, v.sessions()?, &v.who.user);
    let part = store.dir.join(part_name(id));
    let demo = {
        let _one = lock(&ONE_AT_A_TIME);
        let kept = keep(store, &part, &said.name, by, user.as_ref().map(|u| u.uid.as_str()));
        if kept.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        kept?
    };
    lock(&UNDER_WAY).get_or_insert_default().retain(|_, theirs| theirs != id);
    let m = sessions.open_upload_as(by, demo).context("Not kept")??;
    tracing::info!(
        "demo {demo} uploaded by {}, {}",
        by.unwrap_or("-"),
        said.name.chars().filter(|c| !c.is_control()).take(80).collect::<String>()
    );
    Ok(serde_json::json!({ "page": format!("{}/w/{}/", app.base, m.id) }))
}

/// Keeps the upload at `part` as a demo of its own, counting against `by`. Returns its number.
pub(super) fn keep(store: &Store, part: &std::path::Path, name: &str, by: Option<&str>, uid: Option<&str>) -> Result<u64> {
    super::unpack::unpack(part, MAX_DEMO)?;
    let mut head = vec![0u8; stvtf::demo::HEADER_LEN];
    std::fs::File::open(part).context("No such upload")?.read_exact(&mut head).context("Not a demo")?;
    let header = stvtf::demo::Header::parse(&head).ok().filter(|h| h.game == "tf").context("Not a TF2 demo")?;
    let pov = header.client != STV_CLIENT;
    let (kind, sha) = (if pov { sessions::Own::Pov } else { sessions::Own::Demo }, sha256_of(part)?);
    let sha256 = sha.iter().fold(String::new(), |hex, b| format!("{hex}{b:02x}"));
    // Its number is the start of its SHA-256, the same whoever sends it. A number is only 50 bits,
    // so another file can be made to have it: then it is the hash's next 8 bytes, and so on.
    let numbers = sha.as_chunks::<8>().0.iter().map(|c| sessions::own_numbered(kind, u64::from_be_bytes(*c)));
    let mut free = None;
    for demo in numbers {
        match kept_as(store, demo) {
            // Sent before, by them or another: the one kept plays.
            Some(info) if info["sha256"].as_str() == Some(&sha256) => {
                std::fs::remove_file(part)?;
                return Ok(demo);
            }
            Some(_) => {}
            None => {
                free = Some(demo);
                break;
            }
        }
    }
    let demo = free.context("Not kept")?;
    // Their previous upload goes.
    for (old, _) in by.map_or_default(|by| kept(store, |info| info["by"].as_str() == Some(by))) {
        forget(store, old);
    }
    std::fs::rename(part, store.dir.join(demo_dem(demo)))?;
    let name: String = name.chars().filter(|c| !c.is_control()).take(100).collect();
    let info = serde_json::json!({ "by": by, "uid": uid, "pov": pov, "name": name, "map": header.map, "sha256": sha256 });
    std::fs::write(store.dir.join(demo_info(demo)), info.to_string())?;
    Ok(demo)
}
