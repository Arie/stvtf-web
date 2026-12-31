//! The rooms' relays in a process of their own (`--relay-daemon SOCKET`), so stv.tf can be deployed
//! without the TF2 clients in a room noticing: the relays keep their ports and connections, and a
//! room picked up by the next stv.tf finds its relay again, port and password the same.
//!
//! stv.tf talks to it over a unix socket (`--relay-socket`, on a volume both see), a JSON line per
//! request and per answer:
//!
//! - `{"op": "start", "room", "want", "was", "known"}`: the room's relay, started if it has none
//!   or its own stopped (on the port and password it `was` on, if it can); its page line, null
//!   when every port is taken. A relay it has already plays on where it is, unless the room's
//!   place is `known`.
//! - `{"op": "follow", "room", "want"}`: where the room is now.
//! - `{"op": "status", "room"}`: TF2 clients in, whether it stopped, and its page line.
//! - `{"op": "keep", "room", "beams"}`: lines the TF2 clients in keep seeing, in place of those
//!   before, each `[x1, y1, z1, x2, y2, z2, r, g, b, seconds, width, speed]`.
//! - `{"op": "voice", "room", "voice"}`: voice from outside the match to send them as players'
//!   own, each `{user, steamid, rate, frames}` (frames in base64), in order.
//! - `{"op": "names", "room", "names"}`: the names they see for players and teams, in place of
//!   the game's (a [`stvtf::relay::Names`]).
//! - `{"op": "score", "room", "score"}`: what they see added to the teams' scores, BLU's then
//!   RED's.
//! - `{"op": "notes", "room", "notes"}`: text bubbles they keep seeing, in place of those before,
//!   each a [`stvtf::relay::Note`].
//! - `{"op": "light", "room", "light"}`: the light they keep seeing, in place of the one before, a
//!   [`stvtf::relay::Light`]; null puts it out.
//! - `{"op": "stop", "room"}`: the room ended.
//! - `{"op": "clients"}`: TF2 clients in, over all rooms.
//! - `{"op": "playing"}`: the demos played to TF2 clients.
//!
//! Told to stop (SIGTERM), it hands its TF2 clients to the process after it, in a file beside
//! the socket ([`handed_at`]): that one takes them in on the same ports and they play on, with
//! a short pause and no reconnect. A relay process started while another serves the socket
//! stands by until that one is gone (see [`stand_by`]).
//!
//! A `want` is a [`stvtf::relay::Want`] with `age_ms` (how long ago `tick` was wanted) for its
//! instant. Its camera is `follow` (a player's user id) or `path` (the path's id, age and steps);
//! `fixed`, a spot as a stv.tf from before paths sends it, is still read. A relay nobody asked
//! about for [`LEASE`] (its room gone with an stv.tf that crashed) is stopped.
//!
//! stv.tf never waits on it: a thread per relay talks to it, and one that does not answer is left
//! alone for [`AWAY`].

use std::collections::HashMap;
use std::fs::{File, Permissions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stvtf::relay::{Handover, Light, Names, Note, Want, Warm};

use crate::matches::sessions::logged;
use crate::relays::pool::{LocalRelay, Relays, Was};
use crate::report::fault;
use crate::sync::lock;

mod remote;
mod wire;

pub(crate) use self::remote::{Remote, RemoteRelay};
use self::wire::{Ack, Answer, BeamLine, Line, MAX_VOICE_WAITING, Playing, Request, Started, Status, VoiceLine, WantLine, beam, beam_line};
pub(crate) use self::wire::{Clients, Response};

/// A relay not asked about for this long is stopped: longer than any deploy takes.
pub(crate) const LEASE: Duration = Duration::from_mins(2);
/// How often relays whose lease ran out are stopped.
const REAP_EVERY: Duration = Duration::from_secs(1);
/// How long stv.tf waits for an answer.
const ANSWER: Duration = Duration::from_millis(500);
/// How often stv.tf asks how a relay is.
const STATUS_EVERY: Duration = Duration::from_millis(500);
/// How long a relay process that did not answer is left alone.
const AWAY: Duration = Duration::from_secs(2);
/// How long a relay gets to hand its clients over.
const HAND_OVER: Duration = Duration::from_secs(3);
/// Clients handed over longer ago are gone: TF2 gives a silent server 30 s.
const HANDED_FOR: Duration = Duration::from_secs(25);
/// How often the relay process looks whether it is told to stop.
const STOP_POLL: Duration = Duration::from_millis(50);
/// How long a relay process standing by makes checkpoints before it says it is ready anyway.
const WARM_FOR: Duration = Duration::from_secs(120);
/// How often it looks whether the process before is gone.
const GONE_POLL: Duration = Duration::from_millis(10);
/// How many times it asks the process before what it plays.
const PLAYING_TRIES: u32 = 5;
/// What it logs once it can take over: bin/relay-swap waits for this.
pub(crate) const READY: &str = "relays ready to take over";

struct Leased {
    relay: LocalRelay,
    seen: Instant,
    /// What it was last told to play and show: handed over with its clients.
    shows: Shows,
}

/// What a relay plays and its clients keep seeing.
#[derive(Clone)]
struct Shows {
    want: Want,
    beams: Vec<BeamLine>,
    notes: Vec<Note>,
    light: Option<Light>,
    names: Names,
    score: [i64; 2],
}

impl Shows {
    fn of(want: Want) -> Shows {
        Shows { want, beams: Vec::new(), notes: Vec::new(), light: None, names: Names::default(), score: [0, 0] }
    }
}

type Rooms = Arc<Mutex<HashMap<String, Leased>>>;

/// A room's relay with TF2 clients in, handed to the next process.
#[derive(Deserialize, Serialize)]
struct HandedRoom {
    room: String,
    was: Was,
    want: WantLine,
    #[serde(default)]
    beams: Vec<BeamLine>,
    #[serde(default)]
    notes: Vec<Note>,
    #[serde(default)]
    light: Option<Light>,
    #[serde(default)]
    names: Names,
    #[serde(default)]
    score: [i64; 2],
    clients: Handover,
}

/// What a relay process told to stop leaves the next.
#[derive(Deserialize, Serialize)]
struct Handed {
    /// When, in milliseconds since 1970.
    at_ms: u64,
    rooms: Vec<HandedRoom>,
}

/// Where the relay process on `socket` leaves its clients for the next.
pub(crate) fn handed_at(socket: &Path) -> PathBuf {
    socket.with_extension("handover")
}

/// Where the file at `file` is written before it gets that name.
fn part_of(file: &Path) -> PathBuf {
    file.with_extension("handover.part")
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Stops every relay and writes those with TF2 clients in to `file`. The relays hand over at the
/// same time.
fn hand_over(rooms: &mut HashMap<String, Leased>, file: &Path) -> Result<usize> {
    let all = std::mem::take(rooms);
    let handed: Vec<HandedRoom> = std::thread::scope(|s| {
        let asked: Vec<_> = all
            .iter()
            .filter(|(_, l)| l.relay.clients() > 0 && !l.relay.stopped())
            .map(|(room, l)| {
                s.spawn(move || {
                    let clients = l.relay.hand_over(HAND_OVER).filter(|h| h.clients() > 0)?;
                    let Shows { want, beams, notes, light, names, score } = l.shows.clone();
                    let want = WantLine::of(&want);
                    Some(HandedRoom { room: room.clone(), was: l.relay.was(), want, beams, notes, light, names, score, clients })
                })
            })
            .collect();
        asked.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
    });
    let clients = handed.iter().map(|r| r.clients.clients()).sum();
    let part = part_of(file);
    // Made anew, for this user alone: it holds room passwords and clients' addresses.
    let _ = std::fs::remove_file(&part);
    let mut out = File::options().write(true).create_new(true).mode(0o600).open(&part)?;
    // `at_ms` is now: each want's age counts from here.
    out.write_all(&serde_json::to_vec(&Handed { at_ms: now_ms(), rooms: handed })?)?;
    std::fs::rename(&part, file)?;
    Ok(clients)
}

/// Takes in what the process before left in `file`, if it is not too long ago: each room's relay
/// on its port again, its clients in. The file is removed, read or not, and one half written too.
fn take_over(rooms: &Rooms, relays: &Arc<Relays>, file: &Path) {
    let read = std::fs::read(file);
    let _ = std::fs::remove_file(file);
    let _ = std::fs::remove_file(part_of(file));
    let Ok(bytes) = read else { return };
    let handed: Handed = match serde_json::from_slice(&bytes) {
        Ok(h) => h,
        Err(e) => return fault!("the clients handed over do not read: {e}"),
    };
    let ago = Duration::from_millis(now_ms().saturating_sub(handed.at_ms));
    if ago > HANDED_FOR {
        return tracing::info!("clients handed over {} s ago are gone", ago.as_secs());
    }
    for HandedRoom { room, was, want, beams, notes, light, names, score, clients } in handed.rooms {
        let shows = Shows { want: want.aged(ago).want(), beams, notes, light, names, score };
        let started = relays.start_with(shows.want.clone(), Some(&was), Some(&clients));
        match started {
            Ok(Some(relay)) if relay.was() == was => {
                tracing::info!(
                    "relay of room {} taken over on port {}, {} clients, after {} ms",
                    logged(&room),
                    was.port,
                    clients.clients(),
                    ago.as_millis()
                );
                relay.keep(shows.beams.iter().map(beam).collect());
                relay.keep_notes(shows.notes.clone());
                relay.keep_light(shows.light);
                relay.keep_names(shows.names.clone());
                relay.keep_score(shows.score);
                lock(rooms).insert(room, Leased { relay, seen: Instant::now(), shows });
            }
            Ok(_) => fault!("relay of room {} not taken over: port {} is not free", logged(&room), was.port),
            Err(e) => fault!("relay of room {} not taken over: {e:#}", logged(&room)),
        }
    }
}

/// `request` and its answer, on a connection of its own to the relay process on `socket`.
fn ask<T: DeserializeOwned>(socket: &Path, request: &Request) -> Result<Response<T>> {
    let mut conn = UnixStream::connect(socket).with_context(|| format!("cannot reach the relays at {}", socket.display()))?;
    conn.set_read_timeout(Some(ANSWER))?;
    writeln!(conn, "{}", serde_json::to_string(request)?)?;
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

/// What the relay process on `socket` answers when asked for its TF2 clients: `{"clients": N}`,
/// or an error from one that does not know the question (and hands none over).
pub(crate) fn clients(socket: &Path) -> Result<Response<Clients>> {
    ask(socket, &Request::Clients {})
}

/// The demos the relay process on `socket` plays to TF2 clients; none from one that does not know
/// the question. Errors when none answers in time.
fn playing(socket: &Path) -> Result<Vec<PathBuf>> {
    Ok(match ask(socket, &Request::Playing {})? {
        Response::Done(Playing { demos }) => demos,
        Response::Failed { .. } | Response::Gone { .. } => Vec::new(),
    })
}

/// Waits while another relay process holds `socket`'s lock or accepts on it (one from before the
/// lock), making the checkpoints of the demos it plays; says when they are made ([`READY`]).
/// Returns the lock, to hold while serving, and the checkpoints.
fn stand_by(socket: &Path) -> Result<(File, Vec<Warm>)> {
    let path = socket.with_extension("lock");
    let lock = File::options().create(true).append(true).open(&path).with_context(|| format!("cannot open {}", path.display()))?;
    let (mut locked, mut asked, mut warm, mut ready) = (false, 0, None::<Vec<Warm>>, false);
    let began = Instant::now();
    loop {
        locked = locked || lock.try_lock().is_ok();
        if locked && UnixStream::connect(socket).is_err() {
            return Ok((lock, warm.unwrap_or_default()));
        }
        if warm.is_none() && asked < PLAYING_TRIES {
            asked += 1;
            // No answer in time is no sign that it is gone: it may be busy.
            if let Ok(demos) = playing(socket) {
                tracing::info!("relays standing by: the process before plays {} demos to TF2 clients", demos.len());
                warm = Some(demos.iter().map(|d| Warm::of(d)).collect());
            }
        }
        let made = warm.as_ref().is_some_and(|w| w.iter().all(Warm::ready));
        if !ready && (made || asked == PLAYING_TRIES && warm.is_none() || began.elapsed() > WARM_FOR) {
            ready = true;
            tracing::info!("{READY}, after {} ms", began.elapsed().as_millis());
        }
        std::thread::sleep(GONE_POLL);
    }
}

/// Serves relays on `socket` until told to `stop`: then its TF2 clients are handed over (see
/// [`handed_at`]) and the process ends.
pub(crate) fn serve(socket: &Path, relays: &Arc<Relays>, lease: Duration, stop: &'static AtomicBool) -> Result<()> {
    let (_serving, warm) = stand_by(socket)?;
    // A socket file left by a process before would be in the way.
    let _ = std::fs::remove_file(socket);
    let rooms: Rooms = Arc::default();
    take_over(&rooms, relays, &handed_at(socket));
    // The relays taken over hold their checkpoints once they play.
    std::thread::spawn(move || {
        std::thread::sleep(lease);
        drop(warm);
    });
    let listener = UnixListener::bind(socket).with_context(|| format!("cannot listen on {}", socket.display()))?;
    // stv.tf may run as another user, in the socket's group.
    std::fs::set_permissions(socket, Permissions::from_mode(0o660))?;
    tracing::info!("relays at {}", socket.display());
    let (leaving, file) = (rooms.clone(), handed_at(socket));
    std::thread::spawn(move || hand_over_on_stop(&leaving, &file, stop));
    let reaped = rooms.clone();
    std::thread::spawn(move || reap(&reaped, lease));
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let (rooms, relays) = (rooms.clone(), relays.clone());
        std::thread::spawn(move || {
            let _ = answer(conn, &rooms, &relays);
        });
    }
    Ok(())
}

/// Once told to `stop`, hands the TF2 clients over to `file` and ends the process.
fn hand_over_on_stop(rooms: &Rooms, file: &Path, stop: &AtomicBool) -> ! {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(STOP_POLL);
    }
    // Held until the process ends: stv.tf gets no answer meanwhile, and waits. Told its room is
    // gone, it would start another relay and stop the one handed over.
    let mut held = lock(rooms);
    match hand_over(&mut held, file) {
        Ok(clients) => tracing::info!("relays stopping: {clients} clients handed over"),
        Err(e) => fault!("relays stopping: clients not handed over: {e:#}"),
    }
    std::process::exit(0);
}

/// Every [`REAP_EVERY`], stops the relays not asked about for `lease` and drops those that stopped.
fn reap(rooms: &Rooms, lease: Duration) -> ! {
    loop {
        std::thread::sleep(REAP_EVERY);
        lock(rooms).retain(|room, l| {
            let keep = l.seen.elapsed() < lease && !l.relay.stopped();
            if !keep {
                tracing::info!("relay of room {} stopped", logged(room));
            }
            keep
        });
    }
}

/// Answers the requests on one connection.
fn answer(conn: UnixStream, rooms: &Rooms, relays: &Arc<Relays>) -> Result<()> {
    let mut out = conn.try_clone()?;
    for line in BufReader::new(conn).lines() {
        let answer = match serde_json::from_str::<Line<Request>>(&line?) {
            // In the trace of the stv.tf request that asked, tagged with its room.
            Ok(Line { request, trace }) => {
                let (op, room) = (request.op(), request.room().to_string());
                crate::report::continued(&format!("relay {op}"), trace.as_deref(), &[("room", &room)], || handle(request, rooms, relays))
            }
            Err(e) => Response::Failed { error: format!("{e}") },
        };
        writeln!(out, "{}", serde_json::to_string(&answer)?)?;
    }
    Ok(())
}

/// Logs how starting a room's relay went: its port, which tells whose the relay's own log lines
/// are (never its password), or why there is none.
fn said_of(room: &str, started: &Result<Option<LocalRelay>>) {
    match started {
        Ok(Some(relay)) => tracing::info!("relay of room {} started on port {}", logged(room), relay.was().port),
        Ok(None) => fault!("no relay for room {}: every port is taken", logged(room)),
        Err(e) => fault!("no relay for room {}: {e:#}", logged(room)),
    }
}

/// Room `room`'s relay, started if it has none or its own stopped; its page line.
fn start(room: String, want: WantLine, known: bool, mut was: Option<Was>, rooms: &Rooms, relays: &Arc<Relays>) -> Response<Answer> {
    let mut all = lock(rooms);
    if let Some(l) = all.get_mut(&room) {
        if !l.relay.stopped() {
            l.seen = Instant::now();
            if known {
                l.shows.want = want.want();
                l.relay.follow(l.shows.want.clone());
            }
            return line_is(Some(l.relay.line()));
        }
        // Stopped: a new one on its port.
        was = was.or_else(|| Some(l.relay.was()));
        all.remove(&room);
    }
    let want = want.want();
    let started = relays.start(want.clone(), was.as_ref());
    said_of(&room, &started);
    match started {
        Ok(Some(relay)) => {
            let line = relay.line();
            all.insert(room, Leased { relay, seen: Instant::now(), shows: Shows::of(want) });
            line_is(Some(line))
        }
        Ok(None) => line_is(None),
        Err(e) => Response::Failed { error: format!("{e:#}") },
    }
}

fn line_is(line: Option<Value>) -> Response<Answer> {
    Response::Done(Answer::Started(Started { line }))
}

fn done() -> Response<Answer> {
    Response::Done(Answer::Ack(Ack {}))
}

fn handle(r: Request, rooms: &Rooms, relays: &Arc<Relays>) -> Response<Answer> {
    match r {
        Request::Start { room, want, was, known } => start(room, want, known, was, rooms, relays),
        Request::Follow { room, want } => in_room(rooms, &room, |l| {
            l.seen = Instant::now();
            l.shows.want = want.want();
            l.relay.follow(l.shows.want.clone());
            done()
        }),
        Request::Status { room } => in_room(rooms, &room, |l| {
            l.seen = Instant::now();
            Response::Done(Answer::Status(Status { clients: l.relay.clients(), stopped: l.relay.stopped(), line: Some(l.relay.line()) }))
        }),
        Request::Keep { room, beams } => in_room(rooms, &room, |l| {
            l.relay.keep(beams.iter().map(beam).collect());
            l.shows.beams = beams;
            done()
        }),
        Request::Notes { room, notes } => in_room(rooms, &room, |l| {
            l.shows.notes.clone_from(&notes);
            l.relay.keep_notes(notes);
            done()
        }),
        Request::Names { room, names } => in_room(rooms, &room, |l| {
            l.shows.names.clone_from(&names);
            l.relay.keep_names(names);
            done()
        }),
        Request::Score { room, score } => in_room(rooms, &room, |l| {
            l.shows.score = score;
            l.relay.keep_score(score);
            done()
        }),
        Request::Voice { room, voice } => in_room(rooms, &room, |l| {
            for v in voice.iter().filter_map(VoiceLine::voice) {
                l.relay.voice(v);
            }
            done()
        }),
        Request::Light { room, light } => in_room(rooms, &room, |l| {
            l.shows.light = light;
            l.relay.keep_light(light);
            done()
        }),
        Request::Stop { room } => {
            lock(rooms).remove(&room);
            done()
        }
        Request::Clients {} => Response::Done(Answer::Clients(Clients { clients: lock(rooms).values().map(|l| l.relay.clients()).sum() })),
        Request::Playing {} => {
            let all = lock(rooms);
            let with_clients = all.values().filter(|l| l.relay.clients() > 0 && !l.relay.stopped());
            Response::Done(Answer::Playing(Playing { demos: with_clients.map(|l| l.shows.want.demo.clone()).collect() }))
        }
    }
}

/// `f`'s answer for relay `room`, or that it is gone.
fn in_room(rooms: &Rooms, room: &str, f: impl FnOnce(&mut Leased) -> Response<Answer>) -> Response<Answer> {
    lock(rooms).get_mut(room).map_or(Response::Gone { gone: true }, f)
}

#[cfg(test)]
mod tests;
