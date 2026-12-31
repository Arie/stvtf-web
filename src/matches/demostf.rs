//! A demos.tf demo played as a match: fetched and decoded, then played through once at game
//! speed from its packed stvtf output. With a store, the output is kept there for the next play
//! of the demo (and the demo file too, where relays play it), so that neither is fetched nor
//! decoded again; the store's sweep keeps them within a budget. Downloads run side by side, to
//! disk when there is a store; decoding holds a whole file in memory, so it runs one at a time.

use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use stvtf::Line;
use stvtf::output::{Stamped, Status, Voice};

use crate::asking::{Downloads, https_host};
use crate::matches::hub::{SharedHub, publish};
use crate::matches::packed;
use crate::matches::replay::play_lines;
use crate::matches::sessions::{Store, demo_dem, demo_output};
use crate::report::fault;
use crate::sync::lock;

const API: &str = "https://api.demos.tf/demos/";
/// A whole evening on one demo is a few hundred MiB.
const MAX_DEMO: u64 = 1 << 30;

/// One demo is decoded at a time: each holds the whole file in memory meanwhile.
pub(crate) static DECODING: Mutex<()> = Mutex::new(());
/// A test holds this to keep any fetch from reaching demos.tf meanwhile.
#[cfg(test)]
pub(crate) static HELD: Mutex<()> = Mutex::new(());
/// How often the pages hear how far a download is, at most.
const SAID_EVERY: Duration = Duration::from_millis(500);
/// How long demos.tf gets to connect, and to send the next part of an answer, before we give up.
const CONNECT_FOR: Duration = Duration::from_secs(30);
const STALLED_FOR: Duration = Duration::from_secs(60);
/// How long a download may take in all: the biggest demo there may be, at 600 kB a second.
const DOWNLOAD_WITHIN: Duration = Duration::from_mins(30);

/// Where a demo's files are kept from one play to the next.
pub(crate) struct DemoFiles {
    pub(crate) store: Store,
    /// Whether the demo file is kept too (relays play it), not only what it decodes to.
    pub(crate) dem: bool,
}

/// A download: given where to write and a callback for its progress in percent, it returns whether
/// it finished (false when told to stop).
type Download<'a> = &'a dyn Fn(&mut dyn Write, &mut dyn FnMut(Option<u8>)) -> Result<bool>;

/// What demos.tf says about a demo; only where its file is.
#[derive(Deserialize)]
struct Info {
    url: String,
}

/// Whether `url` is on one of demos.tf's own hosts, over https.
fn on_demostf(url: &str) -> bool {
    https_host(url).is_some_and(|host| host == "demos.tf" || host.ends_with(".demos.tf"))
}

fn demo_url(agent: &Downloads, id: u64) -> Result<String> {
    demo_url_from(agent, API, id)
}

fn demo_url_from(agent: &Downloads, api: &str, id: u64) -> Result<String> {
    let body = agent.get(&format!("{api}{id}")).with_context(|| format!("demos.tf has no demo {id}"))?.into_body().read_to_string()?;
    file_url(id, &body)
}

/// Where demos.tf's answer `body` says demo `id` is. It must be on one of demos.tf's own hosts, so
/// that an answer cannot make us fetch from anywhere else (nor can a redirect: see [`Downloads`]).
fn file_url(id: u64, body: &str) -> Result<String> {
    let info: Info = serde_json::from_str(body).with_context(|| format!("cannot read demos.tf's answer about demo {id}"))?;
    if !on_demostf(&info.url) {
        bail!("demos.tf keeps demo {id} somewhere else: {}", info.url);
    }
    Ok(info.url)
}

/// Makes a demo that is not from demos.tf (a match's own, with its comms). Returns the demo file
/// and the voice lines that are not in the file, in tick order.
pub(crate) type Made<'a> = &'a dyn Fn() -> Result<(Vec<u8>, Vec<Voice>)>;

/// Hears a demo's lines as they are decoded: whoever plays it shows its timeline meanwhile, and
/// need not read the output back.
pub(crate) trait Decoded {
    /// Decoding starts.
    fn begin(&self);
    /// A line, and its text as kept.
    fn line(&self, line: &Stamped, text: &str);
    /// Decoding ended; `whole`: all of the demo was decoded.
    fn end(&self, whole: bool);
}

/// Nobody hears the lines.
#[cfg(test)]
pub(crate) struct Unheard;

#[cfg(test)]
impl Decoded for Unheard {
    fn begin(&self) {}
    fn line(&self, _: &Stamped, _: &str) {}
    fn end(&self, _: bool) {}
}

/// Demo `id` as packed stvtf output, with `snapshot_hz` snapshots a second; None when told to
/// `stop` meanwhile. From what is `kept` of it, else downloaded (or `made`) and decoded (and then
/// kept): the pages on `hub` hear how far that is, and `decoded` its lines if it is decoded.
fn fetch(
    hub: &SharedHub,
    id: u64,
    snapshot_hz: f32,
    stop: &AtomicBool,
    kept: Option<&DemoFiles>,
    made: Option<Made>,
    decoded: &dyn Decoded,
) -> Result<Option<Vec<u8>>> {
    #[cfg(test)]
    let _held = lock(&HELD);
    if stop.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let agent = Downloads::new(CONNECT_FOR, STALLED_FOR, DOWNLOAD_WITHIN, on_demostf);
    // A made demo is made again unless its decoded output is kept: a kept demo file alone lacks
    // the extra voice lines.
    if made.is_some()
        && let Some(k) = kept
    {
        if let Some(output) = kept_output(k, id) {
            return Ok(Some(output));
        }
        let _ = std::fs::remove_file(k.store.dir.join(demo_dem(id)));
    }
    let extra = Mutex::new(Vec::new());
    let download = |out: &mut dyn Write, said: &mut dyn FnMut(Option<u8>)| match made {
        Some(made) => {
            let (demo, lines) = made()?;
            *lock(&extra) = lines;
            out.write_all(&demo).map(|()| true).map_err(Into::into)
        }
        None => download(&agent, &demo_url(&agent, id)?, id, MAX_DEMO, out, stop, said),
    };
    fetch_with(hub, id, snapshot_hz, stop, kept, &download, &extra, decoded)
}

#[expect(clippy::too_many_arguments, reason = "a demo's fetch")]
fn fetch_with(
    hub: &SharedHub,
    id: u64,
    snapshot_hz: f32,
    stop: &AtomicBool,
    kept: Option<&DemoFiles>,
    download: Download,
    extra: &Mutex<Vec<Voice>>,
    decoded: &dyn Decoded,
) -> Result<Option<Vec<u8>>> {
    if let Some(output) = kept.and_then(|k| kept_output(k, id)) {
        return Ok(Some(output));
    }
    let started = Instant::now();
    let mut said = |percent| publish(hub, &Line::Status(Status::Fetching { percent }));
    let file = kept.map(|k| k.store.dir.join(demo_dem(id)));
    let mut in_memory = Vec::new();
    let whole = match &file {
        Some(file) => file.exists() || download_to_file(file, download, &mut said)?,
        None => download(&mut in_memory, &mut said)?,
    };
    if !whole {
        return Ok(None);
    }
    let fetched = started.elapsed();
    let _one_at_a_time = lock(&DECODING);
    if stop.load(Ordering::Relaxed) {
        return Ok(None);
    }
    publish(hub, &Line::Status(Status::Decoding));
    let waited = started.elapsed();
    let demo = match &file {
        Some(file) => std::fs::read(file)?,
        None => in_memory,
    };
    decoded.begin();
    let output = decode(id, &demo, snapshot_hz, std::mem::take(&mut *lock(extra)), decoded);
    decoded.end(output.is_ok());
    let output = keep_decoded(id, output, kept.zip(file.as_deref()))?;
    tracing::info!(
        "demo {id}: {} MiB fetched in {:.1} s, decoded to {} MiB in {:.1} s",
        demo.len() >> 20,
        fetched.as_secs_f64(),
        output.len() >> 20,
        started.elapsed().saturating_sub(waited).as_secs_f64()
    );
    Ok(Some(output))
}

/// The kept output of demo `id`; None if relays play it and its demo file is not kept too.
fn kept_output(k: &DemoFiles, id: u64) -> Option<Vec<u8>> {
    let output = k.store.take(&k.store.kept_output(id)?).ok()?;
    if k.dem && !k.store.dir.join(demo_dem(id)).exists() {
        return None;
    }
    k.store.touch_demo(id);
    tracing::info!("demo {id}: as kept, {} MiB", output.len() >> 20);
    Some(output)
}

/// Downloads to a part file beside `file` and renames it once whole, so a file by that name is
/// always complete; each fetch of the same demo has its own part file. Returns whether all of it
/// came.
fn download_to_file(file: &Path, download: Download, said: &mut dyn FnMut(Option<u8>)) -> Result<bool> {
    let part = file.with_extension(format!("dem.{}.part", crate::matches::sessions::random_id()));
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    let whole = download(&mut BufWriter::new(std::fs::File::create(&part)?), said);
    if !matches!(whole, Ok(true)) {
        let _ = std::fs::remove_file(&part);
        return whole;
    }
    std::fs::rename(&part, file)?;
    Ok(true)
}

/// A demo's decoded `output` kept in `kept`'s store, its `file` too where relays play it: a file
/// that will not decode is not kept to fail again.
fn keep_decoded(id: u64, output: Result<Vec<u8>>, kept: Option<(&DemoFiles, &Path)>) -> Result<Vec<u8>> {
    if let Some((k, file)) = kept {
        if output.is_err() || !k.dem {
            let _ = std::fs::remove_file(file);
        }
        if let Ok(output) = &output
            && let Err(e) = k.store.put(&demo_output(id), output)
        {
            fault!("keeping demo {id}: {e:#}");
        }
    }
    output
}

/// What is at `url` (demo `id`, of `limit` bytes at most) written to `out`, telling `said` how
/// far it is where the server says how much there is. Whether all of it came: not when told to
/// `stop`.
fn download(
    agent: &Downloads,
    url: &str,
    id: u64,
    limit: u64,
    out: &mut dyn Write,
    stop: &AtomicBool,
    said: &mut dyn FnMut(Option<u8>),
) -> Result<bool> {
    let answer = agent.get(url).with_context(|| format!("cannot download demo {id}"))?;
    let length = answer.headers().get("content-length").and_then(|l| l.to_str().ok());
    let all = length.and_then(|l| l.parse::<u64>().ok()).filter(|l| *l > 0);
    let (mut from, mut chunk, mut got, mut told) = (answer.into_body().into_reader(), vec![0; 64 << 10], 0u64, None::<Instant>);
    said(all.map(|_| 0));
    loop {
        let n = from.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        got += n as u64;
        // One byte over the limit tells a demo that is too big from one that just fits.
        if got > limit {
            bail!("demo {id} is over {} MiB", limit >> 20);
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        out.write_all(&chunk[..n])?;
        if told.is_none_or(|t| t.elapsed() >= SAID_EVERY) {
            told = Some(Instant::now());
            said(all.map(|all| (got.min(all) * 100 / all) as u8));
        }
    }
    out.flush()?;
    Ok(true)
}

/// A demo file as packed stvtf output, the `extra` lines among its own at their ticks;
/// `decoded` hears each line as it is written.
fn decode(id: u64, demo: &[u8], snapshot_hz: f32, mut extra: Vec<Voice>, decoded: &dyn Decoded) -> Result<Vec<u8>> {
    // They come as they were recorded, people talking at once a little out of order: one behind
    // would hold back those after it, and be written behind the lines it belongs before.
    extra.sort_by_key(|v| v.tick);
    let mut packed = packed::packer()?;
    let mut written: Result<()> = Ok(());
    // A line's text is written once, for the output and for whoever hears it.
    let mut text = Vec::new();
    let mut write = |line: Line| {
        if written.is_err() {
            return;
        }
        let stamped = Stamped { line, time: None };
        text.clear();
        written = serde_json::to_writer(&mut text, &stamped).map_err(Into::into).and_then(|()| {
            decoded.line(&stamped, std::str::from_utf8(&text)?);
            text.push(b'\n');
            Ok(packed.write_all(&text)?)
        });
    };
    let mut extra = extra.into_iter().peekable();
    stvtf::decode::demo_file(demo, snapshot_hz, &mut |line| {
        // What was said up to this line's tick goes before it; a line with no tick has none
        // put before it.
        while let Some(said) = extra.next_if(|v| line.tick().is_some_and(|t| v.tick <= t)) {
            write(Line::Voice(said));
        }
        write(line);
    })
    .with_context(|| format!("cannot decode demo {id}"))?;
    for said in extra {
        write(Line::Voice(said));
    }
    written?;
    Ok(packed.finish()?)
}

/// Plays demo `id` (demos.tf's, or the one `made`) into `hub` once, holding still while `play`
/// says nobody watches, until it ends or `stop`; its files are `kept` from one play to the next,
/// and `keep` gets the output once it is there; `decoded` hears its lines if it is decoded.
#[expect(clippy::too_many_arguments, reason = "a demo's play")]
pub(crate) fn play(
    hub: &SharedHub,
    id: u64,
    snapshot_hz: f32,
    play: &dyn Fn() -> bool,
    stop: &AtomicBool,
    kept: Option<&DemoFiles>,
    made: Option<Made>,
    decoded: &dyn Decoded,
    keep: &dyn Fn(Arc<Vec<u8>>),
) -> Result<()> {
    let played = fetch(hub, id, snapshot_hz, stop, kept, made, decoded).and_then(|output| match output {
        Some(output) => {
            let output = Arc::new(output);
            keep(output.clone());
            play_lines(hub, packed::unpacked(&output)?, &format!("demo {id}"), play, stop).map(drop)
        }
        None => Ok(()),
    });
    tell_pages(hub, &played, stop);
    played
}

/// The pages hear when a demo ended, or why it could not be played.
fn tell_pages(hub: &SharedHub, played: &Result<()>, stop: &AtomicBool) {
    match played {
        Ok(()) if stop.load(Ordering::Relaxed) => {}
        Ok(()) => {
            let ended = Status::Disconnected { reason: "the demo ended".into(), decode_errors: 0, packets: 0, lost: 0 };
            publish(hub, &Line::Status(ended));
        }
        Err(e) => publish(hub, &Line::Status(Status::GaveUp { reason: format!("{e:#}") })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::web_server;

    /// Downloads from a test's own server, giving up once an answer stalls for `stalled`.
    fn agent(stalled: Duration) -> Downloads {
        Downloads::new(CONNECT_FOR, stalled, DOWNLOAD_WITHIN, |_| true)
    }

    #[test]
    fn demos_are_fetched_only_from_demos_tf() {
        for url in ["https://demos.tf/1.dem", "https://static.demos.tf/1.dem", "https://a.b.demos.tf/x/1.dem"] {
            let body = format!(r#"{{"url":"{url}"}}"#);
            assert_eq!(file_url(1, &body).unwrap(), url);
        }
        for url in [
            "http://demos.tf/1.dem",
            "https://evil.example/1.dem",
            "https://evildemos.tf/1.dem",
            "https://demos.tf.evil.example/1.dem",
            "https://evil.example?.demos.tf/1.dem",
            "https://evil.example#.demos.tf/1.dem",
            "https://evil.example\\\\.demos.tf/1.dem",
            "https://evil.example%2f.demos.tf/1.dem",
            "https://demos.tf@evil.example/1.dem",
            "https://evil.example@static.demos.tf/1.dem",
            "https://demos.tf:8443/1.dem",
            "",
        ] {
            let body = format!(r#"{{"url":"{url}"}}"#);
            assert!(file_url(1, &body).is_err(), "{url}");
        }
        assert!(file_url(1, "not json").is_err());
        assert!(file_url(1, "{}").is_err());
    }

    #[test]
    fn a_demo_stopped_before_its_turn_is_not_fetched_and_says_nothing() {
        let hub = SharedHub::default();
        // Kept already, so nothing is asked of demos.tf: told to stop, it plays none of it.
        let dir = crate::testing::TempDir::new("demostf-stopped");
        let kept = DemoFiles { store: Store { dir: dir.join("store"), keys: None }, dem: false };
        kept.store.put(&demo_output(1), &decode(1, &recorded(), 20.0, Vec::new(), &Unheard).unwrap()).unwrap();
        play(&hub, 1, 20.0, &|| true, &AtomicBool::new(true), Some(&kept), None, &Unheard, &drop).unwrap();
        assert_eq!(crate::matches::hub::subscribe(&hub, false).try_iter().count(), 0);
    }

    /// A demo from stvtf's own tests, which CI checks out next to this repository.
    fn recorded() -> Vec<u8> {
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem")).unwrap()
    }

    fn lines(output: &[u8]) -> Vec<Stamped> {
        let mut text = String::new();
        packed::unpacked(output).unwrap().read_to_string(&mut text).unwrap();
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn a_demo_is_recorded_as_it_is_decoded_just_as_its_output_reads() {
        use crate::matches::recording::Recording;
        struct Heard(Recording);
        impl Decoded for Heard {
            fn begin(&self) {}
            fn line(&self, line: &Stamped, text: &str) {
                self.0.push(line, text).unwrap();
            }
            fn end(&self, _: bool) {}
        }
        let heard = Heard(Recording::default());
        let output = decode(1, &recorded(), 20.0, Vec::new(), &heard).unwrap();
        heard.0.finish("demo 1").unwrap();
        let read = Recording::read(packed::unpacked(&output).unwrap(), "demo 1").unwrap();
        assert!(read.count() > 100 && heard.0.count() == read.count());
        assert_eq!(serde_json::json!(heard.0.marks(0)), serde_json::json!(read.marks(0)));
        let (a, b) = (heard.0.watchable(), read.watchable());
        assert_eq!((a.load, a.start, a.last, a.origin), (b.load, b.start, b.last, b.origin));
        assert_eq!(heard.0.rounds_in(a.load), read.rounds_in(b.load));
    }

    #[test]
    fn a_demos_recording_comes_from_its_kept_index_as_it_was_read() {
        use crate::matches::recording::Recording;
        struct Heard(Recording);
        impl Decoded for Heard {
            fn begin(&self) {}
            fn line(&self, line: &Stamped, text: &str) {
                self.0.push(line, text).unwrap();
            }
            fn end(&self, _: bool) {}
        }
        let dir = crate::testing::TempDir::new("demostf-index");
        let store = Store { dir: dir.join("store"), keys: None };
        // Recorded as it is decoded: nothing is kept of a demo whose output is not.
        let heard = Heard(Recording::indexed());
        let output = decode(1, &recorded(), 20.0, Vec::new(), &heard).unwrap();
        heard.0.finish("demo 1").unwrap();
        store.keep_index(1, &heard.0, output.len());
        assert!(store.demo_recording(1, &output).is_none());
        store.put(&demo_output(1), &output).unwrap();
        store.keep_index(1, &heard.0, output.len());
        let kept = store.demo_recording(1, &output).unwrap();
        assert!(kept.chunks() > 1 && kept.count() > 100, "{} chunks of {} lines", kept.chunks(), kept.count());
        assert_eq!(kept.told(), heard.0.told());
        // And one read from the output, likewise. (The two differ in a float's last bit, which
        // the output's JSON does not keep, so each is compared with its own.)
        let read = Recording::indexed();
        read.read_from(packed::unpacked(&output).unwrap(), "demo 1").unwrap();
        store.keep_index(1, &read, output.len());
        let kept = store.demo_recording(1, &output).unwrap();
        assert_eq!(kept.told(), read.told());
        for at in [0, kept.length() / 3, kept.length() - 1, kept.length() + 5] {
            let ((a, ai, an), (b, bi, bn)) = (kept.seek(at, None), read.seek(at, None));
            assert_eq!((ai, an, a.state().collect::<Vec<_>>(), &a.history), (bi, bn, b.state().collect::<Vec<_>>(), &b.history));
        }
        // The index goes with the demo's other files.
        assert!(crate::matches::sessions::demo_files(1).iter().any(|name| name == "demo-1.idx" && store.has(name)));
    }

    #[test]
    fn extra_voice_lines_are_among_a_demos_lines_in_tick_order_whatever_theirs() {
        let said = |tick: u32, who: &str| Voice {
            tick,
            player: None,
            steamid: who.into(),
            rate: 24_000,
            frames: vec!["aA==".into()],
            injected: true,
            pause: false,
            team: None,
            name: None,
        };
        // Two people talking at once, as recorded: the second a little behind the first.
        let own = lines(&decode(1, &recorded(), 20.0, Vec::new(), &Unheard).unwrap());
        let ticks: Vec<u32> = own.iter().filter_map(|l| l.line.tick()).filter(|t| *t > 0).collect();
        let (first, last) = (ticks[0], *ticks.last().unwrap());
        let extra = vec![
            said(first + 400, "discord:1"),
            said(first + 396, "discord:2"),
            said(first + 404, "discord:1"),
            said(last + 9, "discord:2"),
        ];
        let with = lines(&decode(1, &recorded(), 20.0, extra, &Unheard).unwrap());
        assert_eq!(with.len(), own.len() + 4);
        let voices: Vec<u32> = with.iter().filter_map(|l| if let Line::Voice(v) = &l.line { Some(v.tick) } else { None }).collect();
        assert_eq!(voices, [first + 396, first + 400, first + 404, last + 9]);
        // No voice line is behind the line before it, so the match plays as long as without.
        let mut before = 0;
        for l in &with {
            let Some(tick) = l.line.tick().filter(|t| *t > 0) else { continue };
            assert!(!matches!(l.line, Line::Voice(_)) || tick >= before, "voice at {tick} after {before}");
            before = tick;
        }
        let played = |lines: &[Stamped]| {
            let mut clock = crate::matches::replay::Clock::default();
            lines.iter().map(|l| clock.at(l)).last().unwrap()
        };
        assert_eq!(played(&with[..with.len() - 1]), played(&own));
    }

    #[test]
    fn an_output_kept_gzipped_before_still_plays() {
        let dir = crate::testing::TempDir::new("demostf-gz");
        let kept = DemoFiles { store: Store { dir: dir.join("store"), keys: None }, dem: false };
        let mut text = String::new();
        packed::unpacked(&decode(1, &recorded(), 20.0, Vec::new(), &Unheard).unwrap()).unwrap().read_to_string(&mut text).unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(text.as_bytes()).unwrap();
        kept.store.put("demo-1.gz", &gz.finish().unwrap()).unwrap();
        let download: Download = &|_, _| panic!("kept: not downloaded");
        let got = fetch_with(&SharedHub::default(), 1, 20.0, &AtomicBool::new(false), Some(&kept), download, &Mutex::default(), &Unheard);
        let mut played = String::new();
        let got = got.unwrap().unwrap();
        packed::unpacked(&got).unwrap().read_to_string(&mut played).unwrap();
        assert!(played == text && text.lines().count() > 100);
        // And has its index kept, once read.
        let read = crate::matches::recording::Recording::indexed();
        read.read_from(packed::unpacked(&got).unwrap(), "demo 1").unwrap();
        kept.store.keep_index(1, &read, got.len());
        assert_eq!(kept.store.demo_recording(1, &got).unwrap().told(), read.told());
    }

    #[test]
    fn a_demo_is_kept_as_packed_lines_that_play_as_a_match() {
        let output = decode(1, &recorded(), 20.0, Vec::new(), &Unheard).unwrap();
        let lines = lines(&output);
        assert!(lines.iter().any(|l| matches!(&l.line, Line::Server(s) if s.map == "tc_hydro")));
        assert!(lines.iter().any(|l| matches!(l.line, Line::Snapshot(_))));
        assert!(lines.iter().all(|l| l.time.is_none()), "timed by its ticks");

        // Stops once the map is known: at game speed the whole demo would take minutes.
        let hub = SharedHub::default();
        let stop = AtomicBool::new(false);
        let until_the_map = || {
            stop.store(lock(&hub).map.is_some(), Ordering::Relaxed);
            true
        };
        assert_eq!(play_lines(&hub, packed::unpacked(&output).unwrap(), "demo 1", &until_the_map, &stop).unwrap(), 0);
        assert_eq!(lock(&hub).map.as_deref(), Some("tc_hydro"));
    }

    #[test]
    fn the_snapshot_rate_reaches_the_decoder() {
        let snapshots = |hz| {
            lines(&decode(1, &recorded(), hz, Vec::new(), &Unheard).unwrap()).iter().filter(|l| matches!(l.line, Line::Snapshot(_))).count()
        };
        assert_eq!(snapshots(0.0), 0);
        assert!(snapshots(5.0) < snapshots(20.0));
    }

    #[test]
    fn a_file_that_is_no_demo_is_an_error() {
        let err = decode(7, b"not a demo", 20.0, Vec::new(), &Unheard).unwrap_err();
        assert!(format!("{err:#}").contains("cannot decode demo 7"), "{err:#}");
    }

    #[test]
    fn demos_tf_is_asked_where_the_demo_is() {
        let (base, asked) = web_server(vec![("/7", br#"{"url":"https://static.demos.tf/7.dem"}"#.to_vec())]);
        assert_eq!(demo_url_from(&agent(STALLED_FOR), &base, 7).unwrap(), "https://static.demos.tf/7.dem");
        assert_eq!(*lock(&asked), ["/7"]);
        let err = demo_url_from(&agent(STALLED_FOR), &base, 8).unwrap_err();
        assert!(format!("{err:#}").contains("demos.tf has no demo 8"), "{err:#}");
    }

    #[test]
    fn a_download_stops_at_the_limit_or_when_told_to_and_says_how_far_it_is() {
        let (base, _) = web_server(vec![("/fits", vec![1; 10]), ("/big", vec![1; 11])]);
        let running = AtomicBool::new(false);
        let (mut out, mut said) = (Vec::new(), Vec::new());
        assert!(download(&agent(STALLED_FOR), &format!("{base}fits"), 7, 10, &mut out, &running, &mut |p| said.push(p)).unwrap());
        assert_eq!((out.len(), said.first(), said.last()), (10, Some(&Some(0)), Some(&Some(100))));
        let err = download(&agent(STALLED_FOR), &format!("{base}big"), 7, 10, &mut Vec::new(), &running, &mut |_| {}).unwrap_err();
        assert!(err.to_string().contains("demo 7 is over"));
        assert!(download(&agent(STALLED_FOR), &format!("{base}gone"), 7, 10, &mut Vec::new(), &running, &mut |_| {}).is_err());
        let mut out = Vec::new();
        assert!(!download(&agent(STALLED_FOR), &format!("{base}fits"), 7, 10, &mut out, &AtomicBool::new(true), &mut |_| {}).unwrap());
        assert_eq!(out, Vec::<u8>::new());
    }

    #[test]
    fn a_download_that_stalls_is_given_up_on() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/7.dem", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (_quiet, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(5));
        });
        let started = Instant::now();
        let running = AtomicBool::new(false);
        assert!(download(&agent(Duration::from_millis(200)), &url, 7, 10, &mut Vec::new(), &running, &mut |_| {}).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// A store in `dir`, and whether relays play its demos.
    fn kept(dir: &crate::testing::TempDir, dem: bool) -> DemoFiles {
        DemoFiles { store: Store { dir: dir.join("store"), keys: None }, dem }
    }

    #[test]
    fn a_demo_played_before_is_neither_fetched_nor_decoded_again() {
        let dir = crate::testing::TempDir::new("demostf-kept");
        let (hub, running, fetched) = (SharedHub::default(), AtomicBool::new(false), Mutex::new(0));
        let download = |out: &mut dyn Write, said: &mut dyn FnMut(Option<u8>)| {
            *lock(&fetched) += 1;
            said(Some(50));
            out.write_all(&recorded())?;
            Ok(true)
        };
        // No relay plays it: only what it decodes to is kept.
        let k = kept(&dir, false);
        let first = fetch_with(&hub, 5, 20.0, &running, Some(&k), &download, &Mutex::default(), &Unheard).unwrap().unwrap();
        assert!(k.store.has(&demo_output(5)) && !k.store.has(&demo_dem(5)));
        let states: Vec<String> = told(&hub).iter().map(|l| l["state"].as_str().unwrap_or_default().to_string()).collect();
        assert_eq!(states.last().map(String::as_str), Some("decoding"), "the pages hear how far it is: {states:?}");
        assert_eq!(fetch_with(&hub, 5, 20.0, &running, Some(&k), &download, &Mutex::default(), &Unheard).unwrap().unwrap(), first);
        assert_eq!(*lock(&fetched), 1);
        // A relay plays it: the demo file is wanted too, fetched once more and then kept.
        let k = kept(&dir, true);
        assert_eq!(fetch_with(&hub, 5, 20.0, &running, Some(&k), &download, &Mutex::default(), &Unheard).unwrap().unwrap(), first);
        assert!(k.store.has(&demo_dem(5)));
        fetch_with(&hub, 5, 20.0, &running, Some(&k), &download, &Mutex::default(), &Unheard).unwrap();
        assert_eq!(*lock(&fetched), 2);
    }

    #[test]
    fn a_download_that_fails_or_a_file_that_is_no_demo_leaves_nothing_kept() {
        let dir = crate::testing::TempDir::new("demostf-bad");
        let (hub, running, k) = (SharedHub::default(), AtomicBool::new(false), kept(&dir, true));
        let fails = |_: &mut dyn Write, _: &mut dyn FnMut(Option<u8>)| anyhow::bail!("down");
        assert!(fetch_with(&hub, 6, 20.0, &running, Some(&k), &fails, &Mutex::default(), &Unheard).is_err());
        let junk = |out: &mut dyn Write, _: &mut dyn FnMut(Option<u8>)| {
            out.write_all(b"not a demo")?;
            Ok(true)
        };
        assert!(fetch_with(&hub, 6, 20.0, &running, Some(&k), &junk, &Mutex::default(), &Unheard).is_err());
        let left: Vec<_> = std::fs::read_dir(&k.store.dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_demo_fetched_twice_at_once_comes_in_whole_though_the_first_fetch_stops() {
        let dir = crate::testing::TempDir::new("demostf-twice");
        let (k, running) = (kept(&dir, true), AtomicBool::new(false));
        let (both, first_done) = (std::sync::Barrier::new(2), AtomicBool::new(false));
        let stops = |out: &mut dyn Write, _: &mut dyn FnMut(Option<u8>)| {
            out.write_all(&recorded()[..1000])?;
            out.flush()?;
            both.wait();
            both.wait();
            Ok(false)
        };
        let whole = |out: &mut dyn Write, _: &mut dyn FnMut(Option<u8>)| {
            both.wait();
            out.write_all(&recorded())?;
            both.wait();
            while !first_done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(true)
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert!(
                    fetch_with(&SharedHub::default(), 4, 20.0, &running, Some(&k), &stops, &Mutex::default(), &Unheard).unwrap().is_none()
                );
                first_done.store(true, Ordering::Relaxed);
            });
            assert!(fetch_with(&SharedHub::default(), 4, 20.0, &running, Some(&k), &whole, &Mutex::default(), &Unheard).unwrap().is_some());
        });
        assert_eq!(std::fs::read(k.store.dir.join(demo_dem(4))).unwrap(), recorded());
    }

    fn told(hub: &SharedHub) -> Vec<serde_json::Value> {
        crate::matches::hub::subscribe(hub, false).try_iter().map(|l| serde_json::from_str(&l).unwrap()).collect()
    }

    #[test]
    fn pages_hear_how_a_demo_ended() {
        let stopped = AtomicBool::new(true);
        let running = AtomicBool::new(false);

        let hub = SharedHub::default();
        tell_pages(&hub, &Ok(()), &stopped);
        assert_eq!(told(&hub), Vec::<serde_json::Value>::new(), "nobody is left to tell");

        let hub = SharedHub::default();
        tell_pages(&hub, &Ok(()), &running);
        let said = told(&hub);
        assert_eq!((said[0]["state"].as_str(), said[0]["reason"].as_str()), (Some("disconnected"), Some("the demo ended")));

        let hub = SharedHub::default();
        tell_pages(&hub, &Err(anyhow::anyhow!("demos.tf has no demo 7")), &running);
        let said = told(&hub);
        assert_eq!((said[0]["state"].as_str(), said[0]["reason"].as_str()), (Some("gave_up"), Some("demos.tf has no demo 7")));
    }
}
