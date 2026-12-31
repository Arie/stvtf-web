//! Where matches are saved for the next process, and the files kept beside them.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::session::Session;
use crate::files::write_atomic;
use crate::matches::recording::{Recording, Save, Sink};
use crate::report::fault;
use crate::sync::lock;
use crate::web::token;

/// A file per match, so the containers of a deploy, briefly running side by side, never write
/// over each other's list. Encrypted with the token key when there is one.
///
/// The newest process owns the folder: it writes its mark to [`CURRENT`] on start, and from then
/// on the release it replaces saves only the matches it starts, for the new one to pick up when
/// their pages reconnect to it, and not the others, so it cannot bring back a match the new one
/// ended.
#[derive(Clone)]
pub struct Store {
    pub dir: PathBuf,
    pub keys: Option<Arc<token::Keys>>,
}

/// A running match as saved for the next process: what it takes to watch it again, and its feed.
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct SavedMatch {
    pub(super) server: SocketAddr,
    pub(super) password: String,
    pub(super) owner: Option<String>,
    #[serde(default)]
    pub(super) reservation: Option<u64>,
    #[serde(default)]
    pub(super) map: Option<String>,
    /// The feed's history lines, as sent to pages.
    #[serde(default)]
    pub(super) history: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) voice_invite: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::voice::mumble::saved")]
    pub(super) mumble: Vec<crate::voice::mumble::MumbleJob>,
}

/// The file in the store holding the mark of the process it belongs to.
pub(super) const CURRENT: &str = "current";

impl Store {
    pub(super) fn path(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// Takes the folder over from whichever process had it.
    pub(super) fn claim(&self, mark: &str) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(write_atomic(&self.path(CURRENT), mark.as_bytes())?)
    }

    /// Whether a newer process took the folder over from the one with `mark`.
    pub(crate) fn taken_over(&self, mark: &str) -> bool {
        std::fs::read(self.path(CURRENT)).is_ok_and(|current| current != mark.as_bytes())
    }

    /// Saves a match, unless it was stopped (ended, or all of them stopped at exit), plays a demo
    /// (the next process could not pick up where it is), or its map and feed are as last saved.
    pub(super) fn save(&self, s: &Session) -> Result<()> {
        let mut last_saved = lock(&s.saving);
        if s.stop.load(Ordering::Relaxed) || s.demo.is_some() {
            return Ok(());
        }
        let (changes, map, history) = {
            let h = lock(&s.hub);
            if *last_saved == Some(h.changes) {
                return Ok(());
            }
            (h.changes, h.map.clone(), h.history.iter().map(ToString::to_string).collect())
        };
        let saved = SavedMatch {
            server: s.server,
            password: s.password.clone(),
            owner: s.owner.clone(),
            reservation: s.reservation(),
            map,
            history,
            by: s.by.get().cloned(),
            voice_invite: s.comms.invite.get().cloned(),
            mumble: lock(&s.comms.mumble).clone(),
        };
        self.put(&s.id, &serde_json::to_vec(&saved)?)?;
        *last_saved = Some(changes);
        Ok(())
    }

    pub(crate) fn forget(&self, id: &str) {
        let _ = std::fs::remove_file(self.path(id));
    }

    /// Writes `plain` as `name`, sealed when there are keys.
    pub(crate) fn put(&self, name: &str, plain: &[u8]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let data = self.keys.as_ref().map_or_else(|| plain.to_vec(), |k| k.seal_file(plain));
        Ok(write_atomic(&self.path(name), &data)?)
    }

    /// Adds `data` to the end of `name`, as it is: not sealed (a match's lines, which `SourceTV`
    /// shows anyone).
    pub(crate) fn append(&self, name: &str, data: &[u8]) -> Result<()> {
        use std::io::Write as _;
        std::fs::create_dir_all(&self.dir)?;
        Ok(std::fs::File::options().create(true).append(true).open(self.path(name))?.write_all(data)?)
    }

    /// Writes `data` as all of `name`, not sealed, as `append` does.
    pub(crate) fn replace(&self, name: &str, data: &[u8]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        Ok(write_atomic(&self.path(name), data)?)
    }

    /// What `append` or `replace` wrote as `name`.
    pub(crate) fn read(&self, name: &str) -> Result<Vec<u8>> {
        Ok(std::fs::read(self.path(name))?)
    }

    /// What was added to `name` after its first `read` bytes, and from where: all of it, from 0, if
    /// it no longer begins with `head` (written anew).
    pub(crate) fn read_on(&self, name: &str, read: usize, head: &[u8]) -> Result<(usize, Vec<u8>)> {
        use std::io::{Read as _, Seek as _};
        let mut file = std::fs::File::open(self.path(name))?;
        let mut start = vec![0; head.len()];
        let same = file.metadata()?.len() >= read as u64 && file.read_exact(&mut start).is_ok() && start == head;
        let from = if same { read } else { 0 };
        file.seek(std::io::SeekFrom::Start(from as u64))?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        Ok((from, data))
    }

    /// When `name` was last written or touched.
    pub(crate) fn written(&self, name: &str) -> Option<SystemTime> {
        std::fs::metadata(self.path(name)).and_then(|m| m.modified()).ok()
    }

    /// Whether there is a `name`.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    /// Forgets the files `which` names that were not written or touched for `max_age`.
    pub(crate) fn forget_older_than(&self, max_age: Duration, which: impl Fn(&str) -> bool) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if which(&name) && age(&entry).is_ok_and(|a| a > max_age) {
                self.forget(&name);
            }
        }
    }

    /// Marks `name` as in use now, so a sweep of old files leaves it.
    pub(crate) fn touch(&self, name: &str) {
        let _ = std::fs::File::options().write(true).open(self.path(name)).and_then(|f| f.set_modified(SystemTime::now()));
    }

    /// What `put` wrote as `name`.
    pub(crate) fn take(&self, name: &str) -> Result<Vec<u8>> {
        let data = std::fs::read(self.path(name))?;
        Ok(match &self.keys {
            Some(k) => k.open_file(&data)?,
            None => data,
        })
    }

    /// The name of the output kept of `demo`, if any: today's, else one from before.
    pub(crate) fn kept_output(&self, demo: u64) -> Option<String> {
        [demo_output(demo), demo_output_gz(demo)].into_iter().find(|name| self.has(name))
    }

    /// The recording of `demo`'s packed `output`, from the index kept beside it; none if there
    /// is no index of that output (then it is to be read: [`Recording::indexed`]).
    pub(crate) fn demo_recording(&self, demo: u64, output: &[u8]) -> Option<Recording> {
        let index = self.take(&demo_index(demo)).ok()?;
        Recording::from_index(&index, output).inspect_err(|e| tracing::info!("demo {demo}: its index is not used: {e:#}")).ok()
    }

    /// Keeps the index of `recording`, read from `demo`'s kept output of `output` bytes, if it
    /// has one, for [`Store::demo_recording`].
    pub(crate) fn keep_index(&self, demo: u64, recording: &Recording, output: usize) {
        if self.kept_output(demo).is_none() {
            return;
        }
        match recording.index(output as u64) {
            Ok(Some(index)) => {
                if let Err(e) = self.put(&demo_index(demo), &index) {
                    fault!("keeping the index of demo {demo}: {e:#}");
                }
            }
            Ok(None) => {}
            Err(e) => fault!("indexing demo {demo}: {e:#}"),
        }
    }

    /// Marks all that is kept of `demo` as in use now.
    pub(crate) fn touch_demo(&self, demo: u64) {
        for name in demo_files(demo) {
            self.touch(&name);
        }
    }

    /// The match `save` wrote as `id`.
    pub(super) fn load(&self, id: &str) -> Result<SavedMatch> {
        Ok(serde_json::from_slice(&self.take(id)?)?)
    }
}

/// The `.dem` a recorded match's file was made from, if it was put beside it: `x.dem` for
/// `x.jsonl.gz` or `x.jsonl`.
pub(super) fn dem_beside(file: &std::path::Path) -> PathBuf {
    let name = file.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
    let stem = name.strip_suffix(".gz").unwrap_or(&name);
    let stem = stem.strip_suffix(".jsonl").unwrap_or(stem);
    file.with_file_name(format!("{stem}.dem"))
}

/// What the names of a demos.tf demo's files in the store start with.
pub(crate) const DEMO_PREFIX: &str = "demo-";
/// What the names of a live match's files in the store start with.
pub(crate) const LIVE_PREFIX: &str = "live-";

/// A demos.tf demo's file in the store, kept for its next play where relays play demos.
pub(crate) fn demo_dem(demo: u64) -> String {
    format!("{DEMO_PREFIX}{demo}.dem")
}

/// What a demos.tf demo decodes to (stvtf output, packed with zstd), kept for its next play.
pub(crate) fn demo_output(demo: u64) -> String {
    format!("{DEMO_PREFIX}{demo}.zst")
}

/// That output as kept before 2026-12-30, gzipped: still played, and gone with the demo.
fn demo_output_gz(demo: u64) -> String {
    format!("{DEMO_PREFIX}{demo}.gz")
}

/// What its output's recording is rebuilt from without reading every line (see
/// [`Recording::from_index`]), kept beside the output.
fn demo_index(demo: u64) -> String {
    format!("{DEMO_PREFIX}{demo}.idx")
}

/// Every file the store may keep of a demo.
pub(crate) fn demo_files(demo: u64) -> [String; 5] {
    [demo_dem(demo), demo_output(demo), demo_output_gz(demo), demo_index(demo), demo_info(demo)]
}

/// What is known of a demo uploaded here (who by, and whether it is a player's own), kept with
/// its files.
pub(crate) fn demo_info(demo: u64) -> String {
    format!("{DEMO_PREFIX}{demo}.up")
}

/// How long ago a file in the store was written or touched.
pub(crate) fn age(entry: &std::fs::DirEntry) -> std::io::Result<Duration> {
    entry.metadata()?.modified().map(|t| SystemTime::now().duration_since(t).unwrap_or_default())
}

/// Whether `name` is a kept file of a demos.tf demo, not one half fetched.
pub(crate) fn is_kept_demo(name: &str) -> bool {
    name.starts_with(DEMO_PREFIX) && std::path::Path::new(name).extension().is_none_or(|e| e != "part")
}

/// Drops the demos in `dir` not played for `max_age`, and the longest unplayed past `budget`
/// bytes; not one played within `fresh`. A demo's files go together.
pub(crate) fn sweep_demos(dir: &std::path::Path, max_age: Duration, budget: u64, fresh: Duration) {
    let mut demos: BTreeMap<String, (Duration, u64, Vec<PathBuf>)> = BTreeMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let (Ok(age), Ok(meta)) = (age(&e), e.metadata()) else { continue };
        if !is_kept_demo(&name) {
            continue;
        }
        let demo = demos.entry(name.split('.').next().unwrap_or_default().to_string()).or_insert((age, 0, Vec::new()));
        demo.0 = demo.0.min(age);
        demo.1 += meta.len();
        demo.2.push(e.path());
    }
    let mut kept: Vec<_> = demos.into_values().collect();
    kept.sort_by_key(|(age, ..)| *age);
    let mut total = 0;
    for (age, bytes, files) in kept {
        total += bytes;
        if age > fresh && (total > budget || age > max_age) {
            total -= bytes;
            for file in files {
                let _ = std::fs::remove_file(file);
            }
        }
    }
}

/// The name of a live match's recording in the store, beside the match's saved file.
pub(crate) fn live_file(id: &str) -> String {
    format!("{LIVE_PREFIX}{id}.gz")
}

/// A sink that adds chunks to the end of file `name`, or writes all of it anew; only its first
/// failure is reported.
pub(crate) fn to_file(store: &Store, name: &str) -> Sink {
    let (store, name, mut said) = (store.clone(), name.to_string(), false);
    Box::new(move |save: &Save| {
        let saved = match save {
            Save::Add(gz) => store.append(&name, gz),
            Save::All(gz) => store.replace(&name, gz),
        };
        if let Err(e) = saved
            && !std::mem::replace(&mut said, true)
        {
            fault!("saving {name}: {e:#}");
        }
    })
}
