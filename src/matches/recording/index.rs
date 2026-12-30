//! A whole demo's recording, kept as an index beside the demo's output: reading the output into
//! a recording parses every line of it, seconds for a long match, and the index is all that the
//! parsing finds out. With it the chunks are cut from the output's lines as they are.

use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use stvtf::output::Team;

use super::Recording;
use super::lines::{Chunk, Inner, Mark};
use super::parts::{PartState, Parts, Seed};
use crate::matches::hub::{Hub, KeptHub};
use crate::matches::loads::Loads;
use crate::matches::packed;
use crate::matches::replay::Clock;
use crate::sync::lock;

/// Counts the changes to what a recording makes of a demo's lines (its chunks, marks, parts,
/// checkpoints): an index of another version is not used, and the output read anew.
///
/// 2: a line a little behind the one before it no longer turns the clock back.
const VERSION: u32 = 2;

/// What a recording that is to be indexed notes of the lines it is read from, in their order.
#[derive(Default)]
pub(super) struct Lined {
    /// Each line's play time; none for a line that was skipped.
    pub(super) ats: Vec<Option<u64>>,
    /// The number of each chunk's first line.
    pub(super) firsts: Vec<usize>,
}

/// Kept as CBOR, packed: JSON would give back floats a last bit off.
#[derive(Deserialize, Serialize)]
struct Index {
    version: u32,
    /// How many bytes the packed output it is of has.
    output: u64,
    start: u64,
    count: usize,
    rounds: Vec<u64>,
    marks: Vec<KeptMark>,
    scores: Option<(u64, [u16; 2])>,
    last_tick: Option<u32>,
    clock: Clock,
    loads: Loads,
    parts: Vec<PartState>,
    chunks: Vec<KeptChunk>,
    /// The match as it is after the last line.
    end: KeptHub,
    ats: Vec<Option<u64>>,
}

#[derive(Deserialize, Serialize)]
struct KeptChunk {
    start: u64,
    /// The number of its first line in the output.
    first: usize,
    seed: Seed,
    hub: KeptHub,
}

#[derive(Deserialize, Serialize)]
struct KeptMark {
    at: u64,
    kind: String,
    team: Team,
    who: Option<String>,
    score: Option<[u16; 2]>,
}

/// A mark's kind as marks have it.
fn kind(kept: &str) -> Result<&'static str> {
    ["win", "uber", "drop", "kill"].into_iter().find(|k| *k == kept).with_context(|| format!("no such mark: {kept}"))
}

impl Recording {
    /// A recording to read a demo's output into, which can then give its [`Recording::index`].
    pub(crate) fn indexed() -> Recording {
        let r = Recording::default();
        lock(&r.inner).lined = Some(Lined::default());
        r
    }

    /// A line of what it is read from was skipped.
    pub(super) fn skipped(&self) {
        if let Some(lined) = &mut lock(&self.inner).lined {
            lined.ats.push(None);
        }
    }

    /// Its index, to keep beside the packed output (of `output` bytes) it was read from; none if
    /// it is not all of one ([`Recording::indexed`], finished, nothing of it dropped).
    pub(crate) fn index(&self, output: u64) -> Result<Option<Vec<u8>>> {
        let inner = lock(&self.inner);
        let Some(lined) = inner.lined.as_ref().filter(|l| l.firsts.len() == inner.chunks.len()) else { return Ok(None) };
        if inner.dropped > 0 || inner.marks_dropped > 0 || !inner.open.is_empty() || self.is_live() {
            return Ok(None);
        }
        let mut before = None;
        let mut chunks = Vec::with_capacity(inner.chunks.len());
        for (c, first) in inner.chunks.iter().zip(&lined.firsts) {
            chunks.push(KeptChunk { start: c.start, first: *first, seed: c.seed.clone(), hub: c.hub.kept(before) });
            before = Some(&c.hub);
        }
        let mark = |m: &Mark| KeptMark { at: m.at, kind: m.kind.to_string(), team: m.team, who: m.who.clone(), score: m.score };
        let index = Index {
            version: VERSION,
            output,
            start: inner.start,
            count: inner.count,
            rounds: inner.rounds.clone(),
            marks: inner.marks.iter().map(mark).collect(),
            scores: inner.scores,
            last_tick: inner.last_tick,
            clock: inner.clock.clone(),
            loads: inner.parts.loads.clone(),
            parts: inner.parts.list.clone(),
            chunks,
            end: lock(&inner.scratch).kept(before),
            ats: lined.ats.clone(),
        };
        let mut packed = packed::packer()?;
        ciborium::into_writer(&index, &mut packed)?;
        Ok(Some(packed.finish()?))
    }

    /// The recording `index` is of, its chunks cut from the packed `output`'s lines; an error if
    /// the index is not of that output, or of another version.
    pub(crate) fn from_index(index: &[u8], output: &[u8]) -> Result<Recording> {
        let index: Index = ciborium::from_reader(packed::unpacked(index)?).context("not an index")?;
        if index.version != VERSION || index.output != output.len() as u64 {
            bail!("of version {} and {} bytes of output, not {VERSION} and {}", index.version, index.output, output.len());
        }
        let mut chunks = Vec::with_capacity(index.chunks.len());
        let mut firsts = Vec::with_capacity(index.chunks.len());
        let mut before: Option<Hub> = None;
        for c in index.chunks {
            let hub = Hub::from_kept(c.hub, before.as_ref()).context("a checkpoint's history does not go on from the one before")?;
            before = Some(hub.checkpoint());
            firsts.push(c.first);
            chunks.push(Chunk { start: c.start, hub, seed: c.seed, lines: Vec::new() });
        }
        let end = Hub::from_kept(index.end, before.as_ref()).context("the last checkpoint's history does not go on")?;
        cut(&mut chunks, &firsts, &index.ats, output)?;
        let mut marks = Vec::with_capacity(index.marks.len());
        for m in index.marks {
            marks.push(Mark { at: m.at, kind: kind(&m.kind)?, team: m.team, who: m.who, score: m.score });
        }
        let inner = Inner {
            scratch: Arc::new(Mutex::new(end)),
            clock: index.clock,
            start: index.start,
            chunks,
            rounds: index.rounds,
            count: index.count,
            marks,
            scores: index.scores,
            parts: Parts { loads: index.loads, list: index.parts },
            last_tick: index.last_tick,
            ..Inner::default()
        };
        Ok(Recording { inner: Mutex::new(inner), ..Recording::default() })
    }
}

/// Fills each of `chunks` with its lines of the packed `output`: from the line numbered as
/// `firsts` says up to the next chunk's, each line that was not skipped behind its play time
/// (`ats`), packed.
fn cut(chunks: &mut [Chunk], firsts: &[usize], ats: &[Option<u64>], output: &[u8]) -> Result<()> {
    let mut lines = BufReader::new(packed::unpacked(output)?);
    let (mut line, mut n, mut chunk) = (String::new(), 0, 0);
    let mut open = packed::packer()?;
    loop {
        line.clear();
        if lines.read_line(&mut line)? == 0 {
            break;
        }
        let Some(at) = ats.get(n) else { bail!("the output has more lines than the {} indexed", ats.len()) };
        if firsts.get(chunk + 1) == Some(&n) {
            chunks[chunk].lines = std::mem::replace(&mut open, packed::packer()?).finish()?;
            chunk += 1;
        }
        if let Some(at) = at {
            if firsts.get(chunk).is_none_or(|first| n < *first) {
                bail!("line {n} is in no chunk");
            }
            writeln!(open, "{at}\t{}", line.trim_end_matches(['\n', '\r']))?;
        }
        n += 1;
    }
    if n != ats.len() || chunk + 1 != chunks.len() {
        bail!("the output has {n} lines of the {} indexed", ats.len());
    }
    chunks[chunk].lines = open.finish()?;
    Ok(())
}

#[cfg(test)]
impl Recording {
    /// All it holds, as text: two recordings that tell the same play, seek and show the same.
    pub(crate) fn told(&self) -> String {
        use std::fmt::Write as _;
        use std::io::Read as _;
        let inner = lock(&self.inner);
        let json = |v: &dyn erased::Json| v.json();
        let mut told = format!(
            "start {} count {} rounds {:?} scores {:?} last tick {:?} dropped {} {} open {}\nmarks {:?}\nclock {}\nloads {}\nparts {}\nend {}\n",
            inner.start,
            inner.count,
            inner.rounds,
            inner.scores,
            inner.last_tick,
            inner.dropped,
            inner.marks_dropped,
            inner.open.len(),
            inner.marks,
            json(&inner.clock),
            json(&inner.parts.loads),
            json(&inner.parts.list),
            json(&lock(&inner.scratch).kept(None)),
        );
        for c in &inner.chunks {
            let mut lines = String::new();
            packed::unpacked(&c.lines).unwrap().read_to_string(&mut lines).unwrap();
            writeln!(told, "chunk at {}\nseed {}\nhub {}\n{lines}", c.start, json(&c.seed), json(&c.hub.kept(None))).unwrap();
        }
        told
    }
}

#[cfg(test)]
mod erased {
    pub(super) trait Json {
        fn json(&self) -> String;
    }

    impl<T: serde::Serialize> Json for T {
        fn json(&self) -> String {
            serde_json::to_string(self).unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::script;
    use super::*;

    fn output(text: &str) -> Vec<u8> {
        packed::pack(text.as_bytes()).unwrap()
    }

    #[test]
    fn a_recording_from_its_index_is_the_one_that_was_read() {
        // 0 to 24 s of play in three chunks, with a line that does not read and is skipped.
        let text = script(1650).replacen("{\"type\":\"stalemate\",\"tick\":800}", "not a line", 1);
        let output = output(&text);
        let read = Recording::indexed();
        read.read_from(text.as_bytes(), "test").unwrap();
        let index = read.index(output.len() as u64).unwrap().unwrap();
        let again = Recording::from_index(&index, &output).unwrap();
        assert_eq!(again.told(), read.told());
        // The skipped line's time is not played: 23.5 s.
        assert_eq!((again.chunks(), again.count(), again.length()), (3, 32, 23_500));
        assert_eq!(again.rounds_in(0), [13_000]);
        let ((hub, i, played), (read_hub, read_i, read_played)) = (again.seek(15_000, None), read.seek(15_000, None));
        assert_eq!((hub.history.len(), i, played), (read_hub.history.len(), read_i, read_played));
        assert_eq!((hub.history.len(), i, again.chunk(i).unwrap()[played].0), (20, 1, 15_250));
    }

    #[test]
    fn an_index_of_another_output_or_version_is_not_used() {
        let text = script(1650);
        let read = Recording::indexed();
        read.read_from(text.as_bytes(), "test").unwrap();
        let index = read.index(output(&text).len() as u64).unwrap().unwrap();
        assert!(Recording::from_index(&index, &output(&script(1700))).is_err(), "another output");
        // As long, but a line less: found out as its lines are cut.
        let mut index_of: Index = ciborium::from_reader(packed::unpacked(&index).unwrap()).unwrap();
        let again = |index_of: &Index| {
            let mut cbor = Vec::new();
            ciborium::into_writer(index_of, &mut cbor).unwrap();
            packed::pack(&cbor).unwrap()
        };
        let shorter = output(&script(1600));
        index_of.output = shorter.len() as u64;
        assert!(Recording::from_index(&again(&index_of), &shorter).is_err(), "fewer lines");
        index_of.output = output(&text).len() as u64;
        assert!(Recording::from_index(&again(&index_of), &output(&text)).is_ok());
        index_of.version = VERSION + 1;
        assert!(Recording::from_index(&again(&index_of), &output(&text)).is_err(), "another version");
        assert!(Recording::from_index(b"junk", &output(&text)).is_err());
    }

    #[test]
    fn only_a_whole_recording_read_to_be_indexed_has_an_index() {
        let text = script(1650);
        assert!(Recording::read(text.as_bytes(), "test").unwrap().index(1).unwrap().is_none(), "not read to be indexed");
        let unfinished = Recording::indexed();
        for line in text.lines() {
            unfinished.push(&serde_json::from_str(line).unwrap(), line).unwrap();
        }
        assert!(unfinished.index(1).unwrap().is_none(), "its last chunk is open");
        unfinished.finish("test").unwrap();
        assert!(unfinished.index(1).unwrap().is_some());
    }
}
