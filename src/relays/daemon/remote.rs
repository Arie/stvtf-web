//! The relay process as stv.tf sees it: a relay there for each room, each talked to from a thread
//! of its own.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use stvtf::relay::{Beam, Light, Names, Note, VoiceIn, Want};

use super::wire::{Ack, Line, Request, Response, Started, Status};
use super::{ANSWER, AWAY, MAX_VOICE_WAITING, STATUS_EVERY, VoiceLine, WantLine, beam_line};
use crate::relays::pool::Was;
use crate::sync::lock;

/// stv.tf's end: one connection, shared by its rooms, opened again when it breaks.
pub(crate) struct Remote {
    pub(super) socket: PathBuf,
    pub(super) conn: Mutex<Option<(UnixStream, BufReader<UnixStream>)>>,
    /// Not asked until then: it did not answer.
    pub(super) away: Mutex<Option<Instant>>,
}

impl Remote {
    pub(crate) fn new(socket: &Path) -> Arc<Remote> {
        Arc::new(Remote { socket: socket.to_owned(), conn: Mutex::new(None), away: Mutex::new(None) })
    }

    /// One request and its answer, in the trace of the request being answered.
    pub(super) fn call<T: DeserializeOwned>(&self, request: &Request) -> Result<Answer<T>> {
        self.call_in(request, crate::report::trace_header())
    }

    /// One request and its answer, in `trace`; after one with no answer, calls fail at once for [`AWAY`].
    pub(super) fn call_in<T: DeserializeOwned>(&self, request: &Request, trace: Option<String>) -> Result<Answer<T>> {
        let line = serde_json::to_string(&Line { request, trace })?;
        let mut conn = lock(&self.conn);
        if lock(&self.away).is_some_and(|until| Instant::now() < until) {
            bail!("cannot hear from the relays at {}", self.socket.display());
        }
        let answer = match self.exchange(&mut conn, &line) {
            Ok(a) => a,
            Err(e) => {
                *lock(&self.away) = Some(Instant::now() + AWAY);
                return Err(e);
            }
        };
        match serde_json::from_str(&answer)? {
            Response::Done(a) => Ok(Answer::Is(a)),
            Response::Gone { .. } => Ok(Answer::Gone),
            Response::Failed { error } => bail!("{error}"),
        }
    }

    /// Sends `request`, a JSON line, and reads the answer's. A broken connection is opened again once.
    pub(super) fn exchange(&self, conn: &mut Option<(UnixStream, BufReader<UnixStream>)>, request: &str) -> Result<String> {
        let mut tried = None;
        for _ in 0..2 {
            if conn.is_none() {
                let s =
                    UnixStream::connect(&self.socket).with_context(|| format!("cannot reach the relays at {}", self.socket.display()))?;
                s.set_read_timeout(Some(ANSWER))?;
                s.set_write_timeout(Some(ANSWER))?;
                *conn = Some((s.try_clone()?, BufReader::new(s)));
            }
            let Some((w, r)) = conn.as_mut() else { continue };
            let mut line = String::new();
            let sent = writeln!(w, "{request}").map_err(anyhow::Error::from).and_then(|()| Ok(r.read_line(&mut line)?));
            match sent {
                Ok(n) if n > 0 => return Ok(line),
                Ok(_) => tried = Some(anyhow::anyhow!("cannot hear from the relays: they hung up")),
                Err(e) => tried = Some(e),
            }
            *conn = None;
        }
        Err(tried.unwrap_or_else(|| anyhow::anyhow!("cannot get an answer")))
    }

    /// Room `room`'s relay, started if it has none, playing as `want` says, on what it `was` on if
    /// it can; None when every port is taken. A relay it has already plays on where it is, unless
    /// the room's place is `known`.
    pub(crate) fn start(self: &Arc<Self>, room: &str, want: &Want, was: Option<&Was>, known: bool) -> Result<Option<RemoteRelay>> {
        let start = Request::Start { room: room.to_string(), want: WantLine::of(want), was: was.cloned(), known };
        let Answer::Is(Started { line: Some(line) }) = self.call(&start)? else { return Ok(None) };
        let shared = Arc::new(Shared {
            remote: self.clone(),
            room: room.to_string(),
            inner: Mutex::new(Inner {
                clients: 0,
                stopped: false,
                line,
                want: None,
                kept: None,
                notes: None,
                names: None,
                score: None,
                voice: VecDeque::new(),
                notes_given: Vec::new(),
                light: None,
                light_given: false,
                light_due: false,
                done: None,
                trace: None,
            }),
            wake: Condvar::new(),
        });
        let tending = shared.clone();
        std::thread::spawn(move || tending.tend());
        Ok(Some(RemoteRelay(shared)))
    }
}

/// The relay process's answer, when it has one: the room may have no relay there.
pub(super) enum Answer<T> {
    Is(T),
    Gone,
}

/// How a relay's thread stops.
#[derive(Copy, Clone, Eq, PartialEq)]
pub(super) enum Done {
    /// The relay plays on, for the next stv.tf.
    LetGo,
    /// The relay stops too: the room ended.
    End,
}

pub(super) struct Inner {
    pub(super) clients: usize,
    pub(super) stopped: bool,
    pub(super) line: Value,
    /// Where the room is, not sent yet.
    pub(super) want: Option<Want>,
    /// The kept beams to hand over, the latest only.
    pub(super) kept: Option<Vec<Beam>>,
    /// The notes to hand over, the latest only.
    pub(super) notes: Option<Vec<Note>>,
    /// The names to hand over, the latest only.
    pub(super) names: Option<Names>,
    /// What is added to the scores, to hand over, the latest only.
    pub(super) score: Option<[i64; 2]>,
    /// Voice to hand over, all of it, in order.
    pub(super) voice: VecDeque<VoiceLine>,
    /// The notes last given, so that the same ones are not sent again: the marker gives them with
    /// every piece it draws.
    pub(super) notes_given: Vec<Note>,
    /// The light last given (the marker gives it with every piece it draws), whether one ever was,
    /// and whether it is still to send.
    pub(super) light: Option<Light>,
    pub(super) light_given: bool,
    pub(super) light_due: bool,
    pub(super) done: Option<Done>,
    /// The trace of the last request that gave it something to send.
    pub(super) trace: Option<String>,
}

impl Inner {
    /// Nothing to send, and not done.
    fn idle(&self) -> bool {
        self.want.is_none()
            && self.kept.is_none()
            && self.notes.is_none()
            && self.names.is_none()
            && self.score.is_none()
            && self.voice.is_empty()
            && !self.light_due
            && self.done.is_none()
    }
}

pub(super) struct Shared {
    pub(super) remote: Arc<Remote>,
    pub(super) room: String,
    pub(super) inner: Mutex<Inner>,
    pub(super) wake: Condvar,
}

impl Shared {
    /// Hands the relay what its clients keep seeing, of what changed: beams, notes, names and
    /// what is added to the scores.
    pub(super) fn hand_kept<R>(
        &self,
        call: &impl Fn(&Request) -> R,
        kept: Option<Vec<Beam>>,
        notes: Option<Vec<Note>>,
        (names, score): (Option<Names>, Option<[i64; 2]>),
    ) {
        let room = || self.room.clone();
        if let Some(kept) = kept {
            call(&Request::Keep { room: room(), beams: kept.iter().map(beam_line).collect() });
        }
        if let Some(notes) = notes {
            call(&Request::Notes { room: room(), notes });
        }
        if let Some(names) = names {
            call(&Request::Names { room: room(), names });
        }
        if let Some(score) = score {
            call(&Request::Score { room: room(), score });
        }
    }

    /// Sends where the room is, and asks how the relay is, until let go of or ended.
    pub(super) fn tend(&self) {
        let mut asked = Instant::now();
        loop {
            let (want, kept, notes, names, score, voice, light, done, trace) = {
                let mut i = self.wait(asked);
                let voice: Vec<VoiceLine> = i.voice.drain(..).collect();
                (
                    i.want.take(),
                    i.kept.take(),
                    i.notes.take(),
                    i.names.take(),
                    i.score.take(),
                    voice,
                    std::mem::take(&mut i.light_due).then_some(i.light),
                    i.done,
                    i.trace.take(),
                )
            };
            let call = |request: &Request| self.remote.call_in::<Ack>(request, trace.clone());
            let room = || self.room.clone();
            match done {
                Some(Done::End) => {
                    let _ = call(&Request::Stop { room: room() });
                    return;
                }
                Some(Done::LetGo) => return,
                None => {}
            }
            if let Some(want) = want {
                let answer = call(&Request::Follow { room: room(), want: WantLine::of(&want) });
                if matches!(answer, Ok(Answer::Gone)) {
                    lock(&self.inner).stopped = true;
                }
            }
            self.hand_kept(&call, kept, notes, (names, score));
            if !voice.is_empty() {
                let _ = call(&Request::Voice { room: room(), voice });
            }
            if let Some(light) = light {
                let _ = call(&Request::Light { room: room(), light });
            }
            if asked.elapsed() >= STATUS_EVERY {
                asked = Instant::now();
                self.ask_status();
            }
        }
    }

    /// Waits until there is something to send, or it is time to ask the status again (last asked
    /// at `asked`).
    fn wait(&self, asked: Instant) -> MutexGuard<'_, Inner> {
        let mut i = lock(&self.inner);
        while i.idle() {
            let left = STATUS_EVERY.saturating_sub(asked.elapsed());
            if left.is_zero() {
                break;
            }
            i = self.wake.wait_timeout(i, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        i
    }

    /// Asks the relay process how the relay is.
    pub(super) fn ask_status(&self) {
        let answer = self.remote.call::<Status>(&Request::Status { room: self.room.clone() });
        let mut i = lock(&self.inner);
        match answer {
            Ok(Answer::Gone) => i.stopped = true,
            Ok(Answer::Is(Status { clients, stopped, line })) => {
                i.clients = clients;
                i.stopped = stopped;
                if let Some(line) = line {
                    i.line = line;
                }
            }
            // The relay process is away (restarting): what was last known stands.
            Err(_) => {}
        }
    }

    /// Wakes the thread to send what `i` was given, in the trace of the request that gave it.
    fn send(&self, mut i: MutexGuard<'_, Inner>) {
        traced(&mut i);
        drop(i);
        self.wake.notify_all();
    }

    pub(super) fn finish(&self, done: Done) {
        lock(&self.inner).done.get_or_insert(done);
        self.wake.notify_all();
    }
}

/// A room's relay in the relay process, tended by a thread of its own. Dropped, it plays on (for
/// the next stv.tf); [`RemoteRelay::end`] stops it.
pub(crate) struct RemoteRelay(Arc<Shared>);

impl RemoteRelay {
    /// Where the room is now; only the latest is sent.
    pub(crate) fn follow(&self, want: &Want) {
        let mut i = lock(&self.0.inner);
        i.want = Some(want.clone());
        self.0.send(i);
    }

    /// Beams the TF2 clients in keep seeing, in place of those before; only the latest is sent.
    pub(crate) fn keep(&self, beams: Vec<Beam>) {
        let mut i = lock(&self.0.inner);
        i.kept = Some(beams);
        self.0.send(i);
    }

    /// The light the TF2 clients in keep seeing, in place of the one before; only the latest is
    /// sent, and not the same one again.
    pub(crate) fn keep_light(&self, light: Option<Light>) {
        let mut i = lock(&self.0.inner);
        if i.light_given && i.light == light {
            return;
        }
        i.light = light;
        i.light_given = true;
        i.light_due = true;
        self.0.send(i);
    }

    /// Notes the TF2 clients in keep seeing, in place of those before; only the latest is sent,
    /// and not the same ones again.
    pub(crate) fn keep_notes(&self, notes: Vec<Note>) {
        let mut i = lock(&self.0.inner);
        if i.notes_given == notes {
            return;
        }
        i.notes_given.clone_from(&notes);
        i.notes = Some(notes);
        self.0.send(i);
    }

    /// The names the TF2 clients in see for players and teams; only the latest is sent.
    pub(crate) fn keep_names(&self, names: Names) {
        let mut i = lock(&self.0.inner);
        i.names = Some(names);
        self.0.send(i);
    }

    /// What the TF2 clients in see added to the teams' scores; only the latest is sent.
    pub(crate) fn keep_score(&self, add: [i64; 2]) {
        let mut i = lock(&self.0.inner);
        i.score = Some(add);
        self.0.send(i);
    }

    /// Voice from outside the match for the TF2 clients in; all of it goes, in order.
    pub(crate) fn voice(&self, v: &VoiceIn) {
        let mut i = lock(&self.0.inner);
        if i.voice.len() >= MAX_VOICE_WAITING {
            i.voice.pop_front();
        }
        i.voice.push_back(VoiceLine::of(v));
        self.0.send(i);
    }

    /// TF2 clients in, as of the last status asked.
    pub(crate) fn clients(&self) -> usize {
        lock(&self.0.inner).clients
    }

    pub(crate) fn stopped(&self) -> bool {
        lock(&self.0.inner).stopped
    }

    pub(crate) fn line(&self) -> Value {
        lock(&self.0.inner).line.clone()
    }

    /// The room ended: so does its relay.
    pub(crate) fn end(&self) {
        self.0.finish(Done::End);
    }
}

/// What is to send goes in the trace of the request that gave it, if one did.
pub(super) fn traced(i: &mut Inner) {
    if let Some(t) = crate::report::trace_header() {
        i.trace = Some(t);
    }
}

impl Drop for RemoteRelay {
    fn drop(&mut self) {
        self.0.finish(Done::LetGo);
    }
}
