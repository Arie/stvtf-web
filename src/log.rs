//! Logging through `tracing`: stderr, with `--logs DIR` daily files (a week kept, each up to
//! [`DAY_MAX`]), and with
//! `OTEL_EXPORTER_OTLP_ENDPOINT` set also to an OpenTelemetry collector (`SigNoz`), which keeps them.
//! `RUST_LOG` sets the level (default `info`; `tower_http=debug` logs requests).

use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use opentelemetry::KeyValue;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::LogExporter;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt};

/// How many days' files are kept.
const KEPT: usize = 7;
/// The most bytes a day's file gets, so the files kept hold [`KEPT`] times this at most: lines
/// anyone on the internet can cause (a wrong relay password, say) cannot fill the disk.
const DAY_MAX: u64 = 256 << 20;
/// The last line of a day's file that is full.
const FULL: &[u8] = b"log full for today: what follows is not kept here\n";

/// Days since 1970 in UTC, the days the files are named after.
fn day_of(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86400)
}

/// Passes lines on to the day's file until it holds `max` bytes; the rest of that day's are
/// dropped. `tracing-appender` has no limit on a file's size.
struct Capped<W> {
    to: W,
    max: u64,
    day: u64,
    /// Bytes in the file of `day`.
    written: u64,
}

impl<W: Write> Capped<W> {
    /// `written` is what the day's file already holds.
    fn new(to: W, max: u64, written: u64) -> Self {
        Capped { to, max, day: day_of(SystemTime::now()), written }
    }
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        let day = day_of(SystemTime::now());
        if day != self.day {
            (self.day, self.written) = (day, 0);
        }
        if self.written >= self.max {
            return Ok(line.len());
        }
        self.written += line.len() as u64;
        self.to.write_all(line)?;
        if self.written >= self.max {
            self.to.write_all(FULL)?;
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

/// The size of today's file of `name` in `dir`, if it has one: the last by name, written today.
fn written_today(dir: &Path, name: &str) -> u64 {
    let Ok(files) = std::fs::read_dir(dir) else { return 0 };
    let ours = files.flatten().filter(|f| {
        let file = f.file_name();
        let file = file.to_string_lossy();
        file.starts_with(&format!("{name}.")) && file.ends_with(".log")
    });
    let last = ours.max_by_key(std::fs::DirEntry::file_name).and_then(|f| f.metadata().ok());
    let today = |m: &std::fs::Metadata| m.modified().is_ok_and(|t| day_of(t) == day_of(SystemTime::now()));
    last.filter(today).map_or(0, |m| m.len())
}

/// Sends what is left to the collector when dropped: keep it until the process ends.
pub(crate) struct Collected(Option<SdkLoggerProvider>);

impl Drop for Collected {
    fn drop(&mut self) {
        if let Some(provider) = &self.0 {
            let _ = provider.shutdown();
        }
    }
}

/// The logs' way to the collector at `OTEL_EXPORTER_OTLP_ENDPOINT`, as `name` ("web" or "relay")
/// of `region`; None without that variable, or when the exporter cannot be made.
fn collector(name: &str, region: Option<&str>) -> Result<Option<SdkLoggerProvider>, String> {
    if std::env::var_os("OTEL_EXPORTER_OTLP_ENDPOINT").is_none() {
        return Ok(None);
    }
    let exporter = LogExporter::builder().with_http().build().map_err(|e| e.to_string())?;
    let mut resource = Resource::builder()
        .with_service_name(format!("stvtf-{name}"))
        .with_attribute(KeyValue::new("deployment.environment.name", "production"));
    if let Some(region) = region {
        resource = resource.with_attribute(KeyValue::new("region", region.to_string()));
    }
    if let Ok(version) = std::env::var("SENTRY_RELEASE") {
        resource = resource.with_attribute(KeyValue::new("service.version", version));
    }
    Ok(Some(SdkLoggerProvider::builder().with_resource(resource.build()).with_batch_exporter(exporter).build()))
}

/// Starts logging: stderr, `<dir>/<name>.<date>.log` if writable, and the collector if there is one.
pub(crate) fn start(dir: Option<&Path>, name: &str, region: Option<&str>) -> Collected {
    let level = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // Plain, without colours: it is read from files and containers' logs.
    let stderr = fmt::layer().with_target(false).with_ansi(false).with_writer(std::io::stderr).with_filter(level());
    if let Some(dir) = dir {
        let _ = std::fs::create_dir_all(dir);
    }
    let daily = |dir| {
        RollingFileAppender::builder().rotation(Rotation::DAILY).filename_prefix(name).filename_suffix("log").max_log_files(KEPT).build(dir)
    };
    let (files, refused) = match dir.map(daily) {
        Some(Ok(files)) => (Some(files), None),
        Some(Err(e)) => (None, Some(e)),
        None => (None, None),
    };
    // Written unbuffered: there is little of it, and nothing is lost when the process ends.
    let files = files.map(|files| Capped::new(files, DAY_MAX, dir.map_or(0, |dir| written_today(dir, name))));
    let kept = files.map(|files| fmt::layer().with_target(false).with_ansi(false).with_writer(Mutex::new(files)).with_filter(level()));
    let (provider, unreachable) = match collector(name, region) {
        Ok(provider) => (provider, None),
        Err(e) => (None, Some(e)),
    };
    // Not what the exporter itself logs: sending a log would make another.
    let silent = |filter: EnvFilter| {
        ["hyper", "hyper_util", "reqwest", "h2", "opentelemetry", "opentelemetry_sdk", "opentelemetry_otlp"]
            .iter()
            .fold(filter, |filter, target| filter.add_directive(format!("{target}=off").parse().expect("a directive")))
    };
    let sent = provider.as_ref().map(|provider| OpenTelemetryTracingBridge::new(provider).with_filter(silent(level())));
    tracing_subscriber::registry().with(stderr).with(kept).with(sent).init();
    if let (Some(dir), Some(e)) = (dir, refused) {
        tracing::warn!("no log kept in {}: {e}", dir.display());
    }
    if let Some(e) = unreachable {
        tracing::warn!("no logs sent to the collector: {e}");
    }
    Collected(provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_days_log_file_stops_growing_at_its_cap_and_starts_again_the_next_day() {
        let mut log = Capped::new(Vec::new(), 10, 0);
        for _ in 0..1000 {
            log.write_all(b"1234\n").unwrap();
        }
        // Two lines reach the cap, then one that says so.
        assert_eq!(log.to, [b"1234\n1234\n".as_slice(), FULL].concat());
        log.day -= 1;
        log.write_all(b"next\n").unwrap();
        assert!(log.to.ends_with(b"next\n") && log.written == 5);
        // A file that was full when the process started stays as it is.
        let mut log = Capped::new(Vec::new(), 10, 10);
        log.write_all(b"1234\n").unwrap();
        assert_eq!(log.to, b"");
    }

    #[test]
    fn what_todays_file_holds_counts_from_the_start() {
        let dir = crate::testing::TempDir::new("stvtf-log-cap");
        assert_eq!(written_today(&dir.join("none"), "relay"), 0);
        std::fs::write(dir.join("relay.2020-01-01.log"), b"old").unwrap();
        std::fs::write(dir.join("relay.2020-01-02.log"), b"today").unwrap();
        std::fs::write(dir.join("web.2020-01-03.log"), b"another's").unwrap();
        assert_eq!(written_today(&dir, "relay"), 5);
    }
}
