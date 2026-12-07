//! A document one stv.tf (the home) holds for all regions, and the others keep a copy of: kept
//! in a file of the store, and kept up by asking the home every [`ASK_EVERY`] with the voice
//! bot's key. The cameras (`cameras`) and who is who (`voice::who`) are.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;
use ureq::typestate::{WithBody, WithoutBody};

use crate::files::write_atomic;
use crate::report::fault;
use crate::sync::lock;

/// How often the home is asked what changed, and how long it gets to answer.
pub(crate) const ASK_EVERY: Duration = Duration::from_secs(30);
pub(crate) const TIMEOUT: Duration = Duration::from_secs(5);

/// The document, and the file it is kept in.
pub(crate) struct Replicated<T> {
    file: Option<PathBuf>,
    kept: Mutex<T>,
}

impl<T: Default + Serialize> Replicated<T> {
    /// The one kept in `dir` as `name`, as `read` makes it of the file; a new one when there is
    /// no file or it cannot be read.
    pub(crate) fn open(dir: Option<&Path>, name: &str, read: impl FnOnce(&[u8]) -> Option<T>) -> Self {
        let file = dir.map(|d| d.join(name));
        let kept = file.as_ref().and_then(|f| read(&std::fs::read(f).ok()?)).unwrap_or_default();
        Replicated { file, kept: Mutex::new(kept) }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        lock(&self.kept)
    }

    /// Writes `kept` to its file, if it has one.
    pub(crate) fn save(&self, kept: &T) -> Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        Ok(write_atomic(file, &serde_json::to_vec(kept)?)?)
    }
}

/// The home: the stv.tf at `url`, asked with the bot's key.
pub(crate) struct Home {
    url: String,
    bearer: String,
    agent: ureq::Agent,
}

impl Home {
    pub(crate) fn new(url: &str, key: &str) -> Home {
        Home { url: url.trim_end_matches('/').to_string(), bearer: format!("Bearer {key}"), agent: crate::asking::agent(TIMEOUT) }
    }

    /// A request for `path` there, with the key.
    pub(crate) fn get(&self, path: &str) -> ureq::RequestBuilder<WithoutBody> {
        self.agent.get(format!("{}{path}", self.url)).header("Authorization", &self.bearer)
    }

    /// JSON to be sent to `path` there, with the key.
    pub(crate) fn post(&self, path: &str) -> ureq::RequestBuilder<WithBody> {
        self.agent.post(format!("{}{path}", self.url)).header("Authorization", &self.bearer).header("Content-Type", "application/json")
    }
}

/// Runs `step` on a thread called `name` every [`ASK_EVERY`], and at once when `wake` is sent
/// to, until every sender of `wake` is gone.
pub(crate) fn keep_up(name: &'static str, wake: Option<Receiver<()>>, step: impl Fn() + Send + 'static) {
    let run = move || {
        loop {
            step();
            match &wake {
                Some(wake) if wake.recv_timeout(ASK_EVERY) == Err(RecvTimeoutError::Disconnected) => return,
                Some(_) => {}
                None => std::thread::sleep(ASK_EVERY),
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(run) {
        fault("cannot start a thread", &format!("cannot start the {name} thread: {e}"));
    }
}
