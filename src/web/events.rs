//! A page's event stream: a hub's lines as Server-Sent Events.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use axum::http::header::{self, HeaderName};
use axum::response::{IntoResponse, Response};
use flate2::Compression;
use flate2::write::GzEncoder;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

use super::asked::Stream;
use crate::matches::hub::{Page, SharedHub, subscribe_to};

/// The event stream's gzip level: most of the size win at little CPU.
pub(super) const STREAM_GZIP: u32 = 5;

/// An event stream with nothing to send sends a comment this often, so proxies keep it open.
pub(super) const KEEPALIVE: Duration = Duration::from_secs(15);

/// After a restart (a deploy), browsers come back after this instead of their default 3 s.
pub(super) const RECONNECT_AFTER: Duration = Duration::from_secs(1);

pub(super) fn too_many_streams() -> Response {
    (StatusCode::TOO_MANY_REQUESTS, "too many matches open from your address").into_response()
}

/// A match's events to one browser, until it goes away or `ending` (the server stops).
/// Snapshots are about 17 a second of very similar JSON: gzip, flushed after each batch so nothing
/// waits, brings a viewer from about 95 KB/s down to a few.
pub(super) fn stream(hub: &SharedHub, gzip: bool, asked: &Stream, ending: &CancellationToken, held: impl Send + 'static) -> Response {
    let Some(open) = Streaming::open() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let mut page = subscribe_to(hub, asked.detail(), asked.voice());
    let (tx, body) = tokio::sync::mpsc::channel(QUEUED);
    let ending = ending.clone();
    tokio::spawn(async move {
        let mut to = Chunks { tx, gz: gzip.then(|| GzEncoder::new(Vec::new(), Compression::new(STREAM_GZIP))), plain: Vec::new() };
        let _ = events(&mut to, &mut page, &ending).await;
        to.finish();
        // Held while it streams: its place among the streams, its viewer of the match. Leaving a
        // room locks it and tells its pages, which is for a blocking thread.
        drop(page);
        tokio::task::spawn_blocking(move || drop((open, held)));
    });
    let unbuffered = HeaderName::from_static("x-accel-buffering");
    let headers = [(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-cache"), (unbuffered, "no")];
    let body = Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(body));
    let gzipped = gzip.then_some([(header::CONTENT_ENCODING, "gzip")]);
    (headers, gzipped, body).into_response()
}

/// The lines `page` hears written as events, flushed after each batch, until the client is gone,
/// the page is dropped for falling behind (it reconnects), or `ending`.
async fn events(out: &mut Chunks, page: &mut Page, ending: &CancellationToken) -> std::io::Result<()> {
    out.write(&format!("retry: {}\n\n", RECONNECT_AFTER.as_millis()))?;
    out.flush().await?;
    loop {
        let heard = tokio::select! {
            () = ending.cancelled() => return Ok(()),
            () = out.tx.closed() => return Err(std::io::ErrorKind::BrokenPipe.into()),
            heard = tokio::time::timeout(KEEPALIVE, page.recv()) => heard,
        };
        match heard {
            // Whatever else is already queued goes out in the same flush.
            Ok(Some(line)) => {
                out.write(&format!("data: {line}\n\n"))?;
                while let Ok(line) = page.try_recv() {
                    out.write(&format!("data: {line}\n\n"))?;
                }
            }
            Ok(None) => return Ok(()),
            Err(_) => out.write(": keepalive\n\n")?,
        }
        out.flush().await?;
    }
}

/// Event streams open at once; more are refused.
pub(crate) const MAX_STREAMS: usize = 512;
/// How many flushes of events may queue for a slow client, and how long a full queue is waited on
/// before the client is dropped.
const QUEUED: usize = 64;
const SLOW_FOR: Duration = Duration::from_secs(30);

static STREAMS: AtomicUsize = AtomicUsize::new(0);

/// Counts an event stream until dropped.
struct Streaming;

impl Streaming {
    fn open() -> Option<Self> {
        if STREAMS.fetch_add(1, Ordering::Relaxed) >= MAX_STREAMS {
            STREAMS.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Streaming)
    }
}

impl Drop for Streaming {
    fn drop(&mut self) {
        STREAMS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What is written, gzipped if asked, sent on as a chunk of the body at each flush.
struct Chunks {
    tx: Sender<std::io::Result<Bytes>>,
    gz: Option<GzEncoder<Vec<u8>>>,
    plain: Vec<u8>,
}

impl Chunks {
    fn write(&mut self, text: &str) -> std::io::Result<()> {
        if let Some(gz) = &mut self.gz {
            return gz.write_all(text.as_bytes());
        }
        self.plain.extend_from_slice(text.as_bytes());
        Ok(())
    }

    /// Fails once the client is gone, or has taken nothing for [`SLOW_FOR`].
    async fn flush(&mut self) -> std::io::Result<()> {
        let chunk = match &mut self.gz {
            Some(gz) => {
                gz.flush()?;
                std::mem::take(gz.get_mut())
            }
            None => std::mem::take(&mut self.plain),
        };
        if chunk.is_empty() {
            return Ok(());
        }
        match tokio::time::timeout(SLOW_FOR, self.tx.send(Ok(Bytes::from(chunk)))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(std::io::ErrorKind::BrokenPipe.into()),
            Err(_) => Err(std::io::ErrorKind::TimedOut.into()),
        }
    }

    /// Ends the gzip stream, so the body ends complete if the client has room for it.
    fn finish(self) {
        if let Some(Ok(rest)) = self.gz.map(GzEncoder::finish)
            && !rest.is_empty()
        {
            let _ = self.tx.try_send(Ok(Bytes::from(rest)));
        }
    }
}
