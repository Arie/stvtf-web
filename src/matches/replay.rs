//! Saved stvtf output played at game speed.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use stvtf::Line;
use stvtf::output::{Stamped, Status};

use crate::matches::hub::{SharedHub, default_tick_interval, publish};

/// A replay's pause between passes, how often a paused one checks for viewers, and the longest
/// gap it waits out between two lines (map loads and tick resets would stall it).
const REPLAY_PAUSE: Duration = if cfg!(test) { Duration::from_millis(1) } else { Duration::from_secs(3) };
const REPLAY_POLL: Duration = Duration::from_millis(250);
const MAX_REPLAY_GAP_MS: u64 = 1000;
/// A line this little behind the one before it is late, not a tick reset: the clock is not
/// turned back for it. (Voice from Discord among a demo's lines was up to 120 ms behind.)
const LATE_MS: u64 = 1000;

/// Plays a saved stvtf output (gzipped if it ends in `.gz`) on a loop, each pass as a new match,
/// holding still whenever `play` says nobody is watching.
pub(crate) fn replay(hub: &SharedHub, path: &Path, play: &dyn Fn() -> bool) -> Result<()> {
    for pass in 0.. {
        if pass > 0 {
            // A pause between passes, which also keeps a file with (almost) no timing from
            // looping flat out.
            std::thread::sleep(REPLAY_PAUSE);
            publish(hub, &Line::Status(Status::MapChange));
        }
        let skipped = play_once(hub, path, play)?;
        if pass == 0 && skipped > 0 {
            eprintln!("{}: skipped {skipped} lines this stvtf-web cannot read", path.display());
        }
    }
    Ok(())
}

/// Plays the file once at its recorded speed; returns how many lines it skipped (see
/// [`play_lines`]).
fn play_once(hub: &SharedHub, path: &Path, play: &dyn Fn() -> bool) -> Result<usize> {
    static NEVER: AtomicBool = AtomicBool::new(false);
    play_lines(hub, open(path)?, &path.display().to_string(), play, &NEVER)
}

/// A saved stvtf output's lines, gunzipped if it ends in `.gz`.
pub(crate) fn open(path: &Path) -> Result<Box<dyn Read>> {
    let file = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    Ok(if path.extension().is_some_and(|e| e == "gz") { Box::new(flate2::read::GzDecoder::new(file)) } else { Box::new(file) })
}

/// Plays saved stvtf output once at its recorded speed, until it ends or `stop`. A line that does
/// not read as a line of today's stvtf (a recording from an older one, or a non-finite number
/// written as null) is skipped; returns how many were. `name` is what errors call it.
pub(crate) fn play_lines(hub: &SharedHub, reader: impl Read, name: &str, play: &dyn Fn() -> bool, stop: &AtomicBool) -> Result<usize> {
    let (mut clock, mut skipped) = (Clock::default(), 0);
    for (n, line) in BufReader::new(reader).lines().enumerate() {
        while !play() && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(REPLAY_POLL);
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(skipped);
        }
        let Some(stamped) = read_line(&line?, name, n, &mut skipped) else { continue };
        let before = clock.play;
        std::thread::sleep(Duration::from_millis(clock.at(&stamped) - before));
        crate::sync::lock(hub).played = clock.play;
        publish(hub, &stamped.line);
    }
    // Without a timed line, `replay` would loop over the file as fast as it can, forever.
    if !clock.timed {
        bail!("cannot play {name}: no line has a time or tick");
    }
    Ok(skipped)
}

/// A saved line, or None (counted in `skipped`, the first one logged) when today's stvtf cannot
/// read it.
pub(crate) fn read_line(line: &str, name: &str, n: usize, skipped: &mut usize) -> Option<Stamped> {
    match serde_json::from_str(line) {
        Ok(s) => Some(s),
        Err(e) => {
            if *skipped == 0 {
                eprintln!("{name}:{}: {e}", n + 1);
            }
            *skipped += 1;
            None
        }
    }
}

/// Play time of saved lines: the gaps between them, each capped so map loads and tick resets do
/// not stall a replay.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct Clock {
    /// Milliseconds played so far.
    pub(crate) play: u64,
    last: Option<u64>,
    interval: f64,
    /// Whether any line had a time.
    pub(crate) timed: bool,
}

impl Default for Clock {
    fn default() -> Self {
        Clock { play: 0, last: None, interval: default_tick_interval(), timed: false }
    }
}

impl Clock {
    /// Resumes at `play` milliseconds: the next line adds no gap.
    pub(crate) fn resume(&mut self, play: u64) {
        (self.play, self.last, self.timed) = (play, None, true);
    }

    /// The play time of `stamped`, the next line.
    pub(crate) fn at(&mut self, stamped: &Stamped) -> u64 {
        if let Line::Server(server) = &stamped.line
            && server.tick_interval > 0.0
        {
            self.interval = server.tick_interval;
        }
        if let Some(t) = line_time(stamped, self.interval) {
            self.timed = true;
            if let Some(prev) = self.last {
                // A late line happens now. Turned back for it, the clock would count the time
                // up to the next line twice.
                if t < prev && prev - t <= LATE_MS {
                    return self.play;
                }
                self.play += t.saturating_sub(prev).min(MAX_REPLAY_GAP_MS);
            }
            self.last = Some(t);
        }
        self.play
    }
}

/// When a saved line happened, in milliseconds: live output has wall-clock `time`, offline output
/// (`stvtf replay`) only ticks, of `interval` seconds each. Tick 0 is a map load, not a time.
fn line_time(stamped: &Stamped, interval: f64) -> Option<u64> {
    const MS_PER_SECOND: f64 = 1000.0;
    stamped.time.or_else(|| stamped.line.tick().filter(|&t| t > 0).map(|t| (f64::from(t) * interval * MS_PER_SECOND).round() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matches::hub::{SharedHub, default_tick_interval};
    use crate::testing::{TempDir, server};

    #[test]
    fn replay_without_times_stops() {
        let dir = TempDir::new("replay");
        let path = dir.join("replay.jsonl");
        for contents in ["", "{\"type\":\"status\",\"state\":\"new\"}\n"] {
            std::fs::write(&path, contents).unwrap();
            assert!(replay(&SharedHub::default(), &path, &|| true).is_err(), "{contents:?}");
        }
    }

    /// A recording from an older stvtf (a field it did not have yet, a line type since renamed)
    /// or with a non-finite number (written as null) still plays: such a line is skipped.
    #[test]
    fn replays_skip_lines_they_cannot_read() {
        let dir = TempDir::new("skip");
        let path = dir.join("skip.jsonl");
        let good = serde_json::to_string(&server("cp_badlands")).unwrap().replace(r#""tick":0"#, r#""tick":6"#);
        let lines = [
            r#"{"type":"status","state":"new"}"#,
            r#"{"type":"server","tick":5,"map":"cp_old"}"#,
            r#"{"type":"retired_line","tick":5}"#,
            r#"{"type":"mark","tick":5,"pos":[null,0.0,0.0]}"#,
            &good,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        let hub = SharedHub::default();
        assert_eq!(play_once(&hub, &path, &|| true).unwrap(), 3, "lines skipped");
        assert_eq!(hub.lock().unwrap().map.as_deref(), Some("cp_badlands"), "the lines after them still play");
    }

    #[test]
    fn replays_keep_the_recorded_timing() {
        let live: Stamped = serde_json::from_str(r#"{"type":"round_active","tick":500,"time":1700000000123}"#).unwrap();
        let tick = default_tick_interval();
        assert_eq!(line_time(&live, tick), Some(1_700_000_000_123), "live output: its receive time");
        let offline: Stamped = serde_json::from_str(r#"{"type":"round_active","tick":500}"#).unwrap();
        assert_eq!(line_time(&offline, tick), Some(7500), "offline output: its tick, 15 ms each");
        assert_eq!(line_time(&offline, 1.0 / 128.0), Some(3906), "on a 128-tick server");
        let status: Stamped = serde_json::from_str(r#"{"type":"status","state":"map_change"}"#).unwrap();
        assert_eq!(line_time(&status, tick), None);
        let loading: Stamped = serde_json::from_str(r#"{"type":"round_active","tick":0}"#).unwrap();
        assert_eq!(line_time(&loading, tick), None, "tick 0 is a map load, not a time");
    }

    #[test]
    fn a_line_a_little_behind_does_not_lengthen_the_play_time() {
        let at =
            |clock: &mut Clock, tick: u32| clock.at(&serde_json::from_str(&format!(r#"{{"type":"round_active","tick":{tick}}}"#)).unwrap());
        let mut clock = Clock::default();
        // Ticks of 15 ms. The line at 1038 is late: it plays with the one before it, and the
        // next is 30 ms after that one, not 60.
        assert_eq!([1000, 1040, 1038, 1042].map(|tick| at(&mut clock, tick)), [0, 600, 600, 630]);
        // A new map counts its ticks from the start again: that is no late line.
        assert_eq!([100, 140].map(|tick| at(&mut clock, tick)), [630, 1230]);
    }

    fn recording(map: &str) -> String {
        serde_json::to_string(&server(map)).unwrap().replace(r#""tick":0"#, r#""tick":5"#) + "\n"
    }

    #[test]
    fn gzipped_recordings_play() {
        let dir = TempDir::new("gz");
        let path = dir.join("match.jsonl.gz");
        let mut gz = flate2::write::GzEncoder::new(std::fs::File::create(&path).unwrap(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, recording("cp_badlands").as_bytes()).unwrap();
        gz.finish().unwrap();
        let hub = SharedHub::default();
        play_once(&hub, &path, &|| true).unwrap();
        assert_eq!(hub.lock().unwrap().map.as_deref(), Some("cp_badlands"));
    }

    #[test]
    fn a_replay_holds_still_until_someone_watches() {
        let hub = SharedHub::default();
        let watching = std::cell::Cell::new(false);
        let checks = std::cell::Cell::new(0);
        let play = || {
            assert!(hub.lock().unwrap().map.is_none(), "nothing plays before anyone watches");
            checks.set(checks.get() + 1);
            watching.replace(true)
        };
        let never = AtomicBool::new(false);
        play_lines(&hub, recording("cp_badlands").as_bytes(), "test", &play, &never).unwrap();
        assert_eq!(checks.get(), 2);
        assert_eq!(hub.lock().unwrap().map.as_deref(), Some("cp_badlands"));
    }

    #[test]
    fn a_stopped_replay_plays_nothing_more() {
        let hub = SharedHub::default();
        let stopped = AtomicBool::new(true);
        assert_eq!(play_lines(&hub, recording("cp_badlands").as_bytes(), "test", &|| false, &stopped).unwrap(), 0);
        assert!(hub.lock().unwrap().map.is_none());
    }

    #[test]
    fn each_pass_of_a_replay_is_a_new_match() {
        let dir = TempDir::new("loop");
        let path = dir.join("match.jsonl");
        std::fs::write(&path, recording("cp_badlands")).unwrap();
        let hub = SharedHub::default();
        // Deletes the file during the first pass: failing to open it is the only way a replay ends.
        let play = || {
            let _ = std::fs::remove_file(&path);
            true
        };
        let err = replay(&hub, &path, &play).unwrap_err();
        assert!(format!("{err:#}").contains("cannot open"), "{err:#}");
        let status = crate::matches::hub::subscribe(&hub, false).try_recv().unwrap();
        assert!(status.contains("map_change"), "{status}");
    }
}
