//! Logging through `tracing`: stderr, with `--logs DIR` daily files (a week kept), and with
//! `OTEL_EXPORTER_OTLP_ENDPOINT` set also to an OpenTelemetry collector (`SigNoz`), which keeps them.
//! `RUST_LOG` sets the level (default `info`; `tower_http=debug` logs requests).

use std::path::Path;
use std::sync::Mutex;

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
