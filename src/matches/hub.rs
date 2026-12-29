//! The latest state of a match and the queues of the pages watching it.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use stvtf::Line;
use stvtf::output::{Class, PlayerId, Round, Score, Status, Team, round1};
use stvtf::watch::Watch;
#[cfg(not(test))]
use stvtf::watch::watch;

use crate::sync::lock;
#[cfg(test)]
use crate::testing::watch;

/// The latest match state for browsers that join late, and a queue per browser.
#[derive(Default)]
pub(crate) struct Hub {
    status: Option<Arc<str>>,
    server: Option<Arc<str>>,
    world: Option<Arc<str>>,
    snapshot: Option<Arc<str>>,
    clients: Vec<Client>,
    pub(crate) map: Option<String>,
    /// Feed events of the current map, so a page opened late still shows kills and chat.
    pub(crate) history: VecDeque<Arc<str>>,
    /// Counts changes to `map` and `history`, so a match is saved only when they changed.
    pub(crate) changes: u64,
    /// Tick and round time of the latest snapshot, to stamp events with time into the round.
    round_clock: Option<(u32, f64)>,
    /// The latest snapshot's tick.
    tick: Option<u32>,
    /// When the latest snapshot came in, so a page opened after the stream stopped can say so.
    snapshot_at: Option<Instant>,
    /// Name and team of everyone seen on this map: the feed keeps them for players who left.
    names: HashMap<PlayerId, Seen>,
    /// Seconds per tick, from the server line.
    tick_interval: Option<f64>,
    /// Play time of a replayed recording, in milliseconds: where its shared playback is.
    pub(crate) played: u64,
    /// A room's latest lines of its own (playback, people), by type.
    room: BTreeMap<&'static str, Arc<str>>,
    /// Whether the game is paused, as its stream last said.
    paused: bool,
    /// Counts the times the stream started over (a map change, a server line): its ticks start
    /// over then.
    epoch: u64,
    /// Who is in the latest snapshot, by `SteamID`, for voice from outside the match.
    steamids: Vec<(String, PlayerId, Team, u32)>,
    /// When each speaker's last `talking` line went out.
    talked: HashMap<String, Instant>,
}

/// The least time between a speaker's `talking` lines.
const TALKING_EVERY: Duration = Duration::from_millis(200);

/// A `talking` line: for pages without voice.
#[derive(Serialize)]
struct Talking<'a> {
    r#type: &'static str,
    player: Option<PlayerId>,
    steamid: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    team: Option<Team>,
}

/// A match at a glance, read from the latest server line and snapshot when the list asks.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Summary {
    pub(crate) hostname: Option<String>,
    #[serde(flatten)]
    pub(crate) snapshot: Option<SnapshotSummary>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct SnapshotSummary {
    pub(crate) round: Round,
    pub(crate) round_time: Option<f64>,
    pub(crate) time_left: Option<f64>,
    pub(crate) match_time: Option<f64>,
    pub(crate) win_limit: Option<i64>,
    pub(crate) score: Score,
    pub(crate) players: Vec<Rostered>,
}

#[derive(Deserialize)]
struct ServerSummary {
    hostname: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Rostered {
    pub(crate) name: String,
    pub(crate) steamid: String,
    pub(crate) team: Team,
    pub(crate) class: Class,
}

/// What voice held back for the stream is timed by: the stream's tick, whether the game is paused,
/// and how many times the stream started over.
#[derive(Copy, Clone, Debug)]
pub(crate) struct VoiceClock {
    pub(crate) tick: Option<u32>,
    pub(crate) paused: bool,
    pub(crate) epoch: u64,
}

/// A player in the latest snapshot.
#[derive(Clone, Debug)]
pub(crate) struct NamedPlayer {
    pub(crate) steamid: String,
    pub(crate) name: String,
}

impl Hub {
    /// Player `id`'s name and team, as last seen on this map.
    pub(crate) fn seen(&self, id: PlayerId) -> Option<(&str, Team)> {
        self.names.get(&id).map(|s| (s.name.as_str(), s.team))
    }

    /// Seconds per server tick.
    pub(crate) fn tick_interval(&self) -> f64 {
        self.tick_interval.unwrap_or_else(default_tick_interval)
    }

    /// What voice held back for the stream is timed by.
    pub(crate) fn voice_clock(&self) -> VoiceClock {
        VoiceClock { tick: self.tick, paused: self.paused, epoch: self.epoch }
    }

    /// The player with `steamid` in the latest snapshot, and their team.
    pub(crate) fn player_with(&self, steamid: &str) -> Option<(PlayerId, Team)> {
        self.steamids.iter().find(|(s, ..)| s == steamid).map(|(_, id, team, _)| (*id, *team))
    }

    /// The `SteamID` of player `id` in the latest snapshot.
    pub(crate) fn steamid_of_player(&self, id: PlayerId) -> Option<&str> {
        self.steamids.iter().find(|(_, p, ..)| *p == id).map(|(s, ..)| s.as_str())
    }

    /// The players in the latest snapshot, bots left out.
    pub(crate) fn players(&self) -> Vec<NamedPlayer> {
        let name = |id: &PlayerId| self.names.get(id).map_or_default(|n| n.name.clone());
        self.steamids.iter().filter(|(s, ..)| s != "BOT").map(|(s, id, ..)| NamedPlayer { steamid: s.clone(), name: name(id) }).collect()
    }

    /// The slot of the player with `steamid` in the latest snapshot: their entity less one.
    pub(crate) fn slot_of(&self, steamid: &str) -> Option<u8> {
        let ent = self.steamids.iter().find(|(s, ..)| s == steamid)?.3;
        u8::try_from(ent.checked_sub(1)?).ok()
    }

    /// Whether it shows play: a snapshot came since the latest map change or server line.
    #[cfg(test)]
    pub(crate) fn has_snapshot(&self) -> bool {
        self.snapshot.is_some()
    }

    pub(crate) fn tick(&self) -> Option<u32> {
        self.tick
    }

    /// How long ago the latest snapshot came in.
    pub(crate) fn data_age(&self) -> Option<Duration> {
        self.snapshot_at.map(|t| t.elapsed())
    }

    /// The state a page joins with, without the pages.
    pub(crate) fn checkpoint(&self) -> Hub {
        Hub {
            status: self.status.clone(),
            server: self.server.clone(),
            world: self.world.clone(),
            snapshot: self.snapshot.clone(),
            clients: Vec::new(),
            map: self.map.clone(),
            history: self.history.clone(),
            changes: self.changes,
            round_clock: self.round_clock,
            tick: self.tick,
            snapshot_at: self.snapshot_at,
            names: self.names.clone(),
            tick_interval: self.tick_interval,
            room: self.room.clone(),
            played: self.played,
            paused: self.paused,
            epoch: self.epoch,
            steamids: self.steamids.clone(),
            talked: HashMap::new(),
        }
    }

    /// This checkpoint as a file keeps it. Its feed's history is kept as what it adds to that of
    /// `before`, the checkpoint kept just before it: a chunk's history is mostly the one before's.
    pub(crate) fn kept(&self, before: Option<&Hub>) -> KeptHub {
        let text = |line: &Option<Arc<str>>| line.as_deref().map(str::to_string);
        // Where in the one before's history this one's begins, if it goes on from it: a line is
        // the same line when it is the same allocation.
        let shared = before.and_then(|b| {
            let from = b.history.iter().position(|line| self.history.front().is_some_and(|first| Arc::ptr_eq(line, first)))?;
            let same = b.history.len() - from <= self.history.len()
                && b.history.iter().skip(from).zip(&self.history).all(|(a, b)| Arc::ptr_eq(a, b));
            same.then_some((from, b.history.len() - from))
        });
        KeptHub {
            status: text(&self.status),
            server: text(&self.server),
            world: text(&self.world),
            snapshot: text(&self.snapshot),
            map: self.map.clone(),
            history_from: shared.map(|(from, _)| from),
            history: self.history.iter().skip(shared.map_or(0, |(_, had)| had)).map(ToString::to_string).collect(),
            changes: self.changes,
            round_clock: self.round_clock,
            tick: self.tick,
            names: self.names.iter().map(|(id, seen)| (*id, seen.clone())).collect::<BTreeMap<_, _>>().into_iter().collect(),
            tick_interval: self.tick_interval,
            played: self.played,
            paused: self.paused,
            epoch: self.epoch,
            steamids: self.steamids.clone(),
        }
    }

    /// The checkpoint `kept` was made of, with `before` the one kept just before it; none if its
    /// history goes on from more than `before` has.
    pub(crate) fn from_kept(kept: KeptHub, before: Option<&Hub>) -> Option<Hub> {
        let line = |text: Option<String>| text.map(Arc::<str>::from);
        let mut history: VecDeque<Arc<str>> = match (kept.history_from, before) {
            (Some(from), Some(before)) if from <= before.history.len() => before.history.iter().skip(from).cloned().collect(),
            (Some(_), _) => return None,
            (None, _) => VecDeque::new(),
        };
        history.extend(kept.history.into_iter().map(Arc::<str>::from));
        let snapshot = line(kept.snapshot);
        Some(Hub {
            status: line(kept.status),
            server: line(kept.server),
            world: line(kept.world),
            // As a checkpoint has it: the snapshot came in at some time.
            snapshot_at: snapshot.is_some().then(Instant::now),
            snapshot,
            map: kept.map,
            history,
            changes: kept.changes,
            round_clock: kept.round_clock,
            tick: kept.tick,
            names: kept.names.into_iter().collect(),
            tick_interval: kept.tick_interval,
            played: kept.played,
            paused: kept.paused,
            epoch: kept.epoch,
            steamids: kept.steamids,
            ..Hub::default()
        })
    }

    /// The latest status, server, world and snapshot lines: the match's state, without its feed.
    pub(crate) fn state(&self) -> impl Iterator<Item = &Arc<str>> {
        [&self.status, &self.server, &self.world, &self.snapshot].into_iter().flatten()
    }

    pub(crate) fn summary(&self) -> Summary {
        Summary { hostname: parse(self.server.as_ref()).map(|s: ServerSummary| s.hostname), snapshot: parse(self.snapshot.as_ref()) }
    }
}

/// A [`Hub::checkpoint`] as a file keeps it (see [`Hub::kept`]): all of it but the pages, a room's
/// own lines and the times of this process.
#[derive(Deserialize, Serialize)]
pub(crate) struct KeptHub {
    status: Option<String>,
    server: Option<String>,
    world: Option<String>,
    snapshot: Option<String>,
    map: Option<String>,
    /// Its history begins with the one before's from this line on (none: with none of it), then
    /// has `history`.
    history_from: Option<usize>,
    history: Vec<String>,
    changes: u64,
    round_clock: Option<(u32, f64)>,
    tick: Option<u32>,
    names: Vec<(PlayerId, Seen)>,
    tick_interval: Option<f64>,
    played: u64,
    paused: bool,
    epoch: u64,
    steamids: Vec<(String, PlayerId, Team, u32)>,
}

/// The fields of a kept line that `T` asks for.
fn parse<T: serde::de::DeserializeOwned>(line: Option<&Arc<str>>) -> Option<T> {
    serde_json::from_str(line?).ok()
}

/// Seconds per tick of a server that has not said yet.
pub(crate) fn default_tick_interval() -> f64 {
    f64::from(stvtf::DEFAULT_TICK_INTERVAL)
}

/// A page's queue of lines.
struct Client {
    tx: Queue,
    /// Whether the page asked for detail lines.
    detail: bool,
    /// Whether it asked for the players' voice.
    voice: bool,
    /// Whether it also gets the lines that go only to the recording (it is a match's recorder).
    kept: bool,
}

/// A player's name and team, as last seen in a snapshot.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Seen {
    name: String,
    team: Team,
}

const HISTORY: usize = 1000;

/// Lines queued for a page; one that falls this far behind is dropped and reconnects.
const PAGE_QUEUE: usize = 4096;

/// A queue of lines: a page's has room for [`PAGE_QUEUE`], and is read by its event stream's
/// task. A recorder's has no end: a recorder dropped would record no more of its match, so one
/// that waits for its disk has every line once it is at them.
enum Queue {
    Page(tokio::sync::mpsc::Sender<Arc<str>>),
    Recorder(Sender<Arc<str>>),
}

/// A page's lines, until it falls [`PAGE_QUEUE`] behind: then, once it has read what was queued,
/// it hears no more.
pub(crate) struct Page(tokio::sync::mpsc::Receiver<Arc<str>>);

impl Page {
    /// The next line; None once the page was dropped.
    pub(crate) async fn recv(&mut self) -> Option<Arc<str>> {
        self.0.recv().await
    }

    /// The next line if one is queued.
    pub(crate) fn try_recv(&mut self) -> Result<Arc<str>, tokio::sync::mpsc::error::TryRecvError> {
        self.0.try_recv()
    }

    /// The lines queued now.
    #[cfg(test)]
    pub(crate) fn try_iter(&mut self) -> impl Iterator<Item = Arc<str>> + '_ {
        std::iter::from_fn(|| self.0.try_recv().ok())
    }
}

impl Queue {
    /// Queues `line`. False once a page is full, or nobody reads the queue any more.
    fn send(&self, line: Arc<str>) -> bool {
        match self {
            Queue::Page(tx) => tx.try_send(line).is_ok(),
            Queue::Recorder(tx) => tx.send(line).is_ok(),
        }
    }
}

/// Where a line goes besides every page: into the latest state, the feed history, or (for the
/// high-volume detail lines) only to pages that ask for them.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum Route {
    /// Kept as the latest status, server, world or snapshot.
    State,
    /// Kept in the history, so a page opened late still shows kills and chat.
    Feed,
    /// Only for pages that ask (`?detail=1`); never kept.
    Detail,
    /// The players' voice: only for pages that ask (`?voice=1`), never kept in the history.
    Voice,
    /// Only for the recording: voice said while the game was paused.
    Kept,
    /// Passed on and not kept.
    Live,
}

#[allow(clippy::too_many_lines, clippy::match_same_arms, reason = "a table: every kind of line, and its route")]
fn route(line: &Line) -> Route {
    match line {
        Line::Status(_) | Line::Server(_) | Line::World(_) | Line::Snapshot(_) => Route::State,
        Line::Kill(_)
        | Line::Flag(_)
        | Line::Uber(_)
        | Line::UberReady(_)
        | Line::MedicDeath(_)
        | Line::CaptureBlocked(_)
        | Line::BuildingDestroyed(_)
        | Line::Banner(_)
        | Line::PointCaptured(_)
        | Line::RoundStart(_)
        | Line::RoundWin(_)
        | Line::Scores(_)
        | Line::Stalemate(_)
        | Line::Overtime(_)
        | Line::GameOver(_)
        | Line::PlayerLeave(_)
        | Line::TeamChange(_)
        | Line::Chat(_)
        | Line::CaptureBroken(_)
        | Line::KilledCapper(_)
        | Line::MedicDefended(_)
        | Line::VoteOptions(_)
        | Line::VoteCast(_)
        | Line::Tournament(_)
        | Line::Announcer(_)
        | Line::TimeRemaining(_)
        | Line::PassScore(_)
        | Line::PassStolen(_)
        | Line::PassBlocked(_)
        | Line::BallCarrierKilled(_)
        | Line::RobotKilled(_)
        | Line::SpecialScore(_)
        | Line::TeamLeaderKilled(_)
        | Line::RocketOpen(_)
        | Line::PointLocked(_)
        | Line::Sapped(_)
        | Line::VoteStarted(_)
        | Line::VotePassed(_)
        | Line::VoteFailed(_) => Route::Feed,
        Line::Heal(_)
        | Line::BlastJump(_)
        | Line::Pickup(_)
        | Line::Impact(_)
        | Line::Mark(_)
        | Line::VoiceCommand(_)
        | Line::ServerText(_)
        | Line::BuildingRepair(_)
        | Line::PassGet(_)
        | Line::PassFree(_)
        | Line::PassCaught(_)
        | Line::PointsScored(_)
        | Line::Stun(_)
        | Line::CaptureStarted(_)
        | Line::HudText(_)
        | Line::Hint(_)
        | Line::RoundSelected(_)
        | Line::Teleported(_)
        | Line::BuildingRemoved(_)
        | Line::BuildingDetonated(_)
        | Line::DetStickies(_)
        | Line::NpcDamage(_)
        | Line::Upgrade(_) => Route::Detail,
        Line::Damage(_)
        | Line::Spawn(_)
        | Line::UberEnded(_)
        | Line::ClassChange(_)
        | Line::Build(_)
        | Line::BuildingUpgrade(_)
        | Line::TimeAdded(_)
        | Line::RoundActive(_)
        | Line::SetupFinished(_)
        | Line::Shot(_)
        | Line::Explosion(_)
        | Line::SentryShot(_)
        | Line::Airblast(_)
        | Line::Reflect(_)
        | Line::Pause(_) => Route::Live,
        Line::Voice(v) if v.pause => Route::Kept,
        Line::Voice(_) => Route::Voice,
        // A kind of line newer than this table.
        _ => Route::Live,
    }
}

/// A feed line as kept in the history: marked as such, with the names of the players it names
/// (they may have left by the time a page shows it) and its time into the round.
#[derive(Serialize)]
struct Past<'a> {
    #[serde(flatten)]
    line: &'a Line,
    history: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    names: BTreeMap<PlayerId, &'a Seen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<f64>,
}

/// How long ago the latest snapshot came in, for a page that joins.
#[derive(Serialize)]
#[serde(tag = "type", rename = "data_age")]
struct DataAge {
    ms: u64,
}

impl Hub {
    /// A status line: a map change forgets the old map's state and feed.
    fn on_status(&mut self, map_change: bool, json: &Arc<str>) {
        if map_change {
            self.epoch += 1;
            self.paused = false;
            self.snapshot = None;
            self.history.clear();
            self.names.clear();
            self.changes += 1;
        }
        self.status = Some(json.clone());
    }

    /// The server's line: signon restarts announce the same map again; only a new map starts a
    /// new history.
    fn on_server(&mut self, server: &stvtf::output::Server, json: &Arc<str>) {
        if self.map.as_deref() != Some(server.map.as_str()) {
            self.history.clear();
            self.names.clear();
            self.map = Some(server.map.clone());
            self.changes += 1;
        }
        (self.server, self.snapshot, self.round_clock, self.tick) = (Some(json.clone()), None, None, None);
        self.epoch += 1;
        self.paused = false;
        self.tick_interval = Some(server.tick_interval).filter(|i| *i > 0.0);
    }

    /// A snapshot: the latest state, and the names of everyone in it.
    fn on_snapshot(&mut self, snapshot: &stvtf::output::Snapshot, json: &Arc<str>) {
        self.round_clock = snapshot.round_time.map(|t| (snapshot.tick, t));
        self.tick = Some(snapshot.tick);
        self.snapshot = Some(json.clone());
        self.snapshot_at = Some(Instant::now());
        self.steamids.clear();
        self.steamids.extend(snapshot.players.iter().map(|p| (p.steamid.clone(), p.id, p.team, p.ent)));
        for p in &snapshot.players {
            // Every snapshot names everyone: reuse the string rather than allocate a new one.
            let seen = self.names.entry(p.id).or_insert_with(|| Seen { name: String::new(), team: p.team });
            seen.name.clone_from(&p.name);
            seen.team = p.team;
        }
    }

    /// A feed line, kept in the history with the names it uses and its time into the round.
    fn keep(&mut self, line: &Line) {
        let interval = self.tick_interval();
        let at = self.round_clock.zip(line.tick()).map(|((tick, time), at)| {
            let seconds = time + (f64::from(at) - f64::from(tick)) * interval;
            round1(seconds).max(0.0)
        });
        let names = line.players().filter_map(|id| Some((id, self.names.get(&id)?))).collect();
        let past = serde_json::to_string(&Past { line, history: true, names, at }).expect("internal error: a line does not serialize");
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(past.into());
        self.changes += 1;
    }
}

impl Hub {
    /// A `talking` line for `v`, unless one just went out.
    fn talking(&mut self, v: &stvtf::output::Voice) -> Option<Arc<str>> {
        let now = Instant::now();
        if v.pause || v.frames.is_empty() || self.talked.get(&v.steamid).is_some_and(|at| now.duration_since(*at) < TALKING_EVERY) {
            return None;
        }
        self.talked.retain(|_, at| now.duration_since(*at) < Duration::from_mins(1));
        self.talked.insert(v.steamid.clone(), now);
        let known = self.player_with(&v.steamid);
        let (player, team) = (v.player.or(known.map(|k| k.0)), known.map(|k| k.1).or(v.team));
        let said = Talking { r#type: "talking", player, steamid: &v.steamid, team };
        Some(serde_json::to_string(&said).expect("internal error: a line does not serialize").into())
    }
}

pub(crate) type SharedHub = Arc<Mutex<Hub>>;

pub(crate) fn publish(hub: &SharedHub, line: &Line) {
    let json: Arc<str> = serde_json::to_string(line).expect("internal error: a line does not serialize").into();
    let route = route(line);
    let mut h = lock(hub);
    match line {
        Line::Status(status) => h.on_status(*status == Status::MapChange, &json),
        Line::Server(server) => h.on_server(server, &json),
        Line::World(_) => h.world = Some(json.clone()),
        Line::Snapshot(snapshot) => h.on_snapshot(snapshot, &json),
        Line::Pause(p) => h.paused = p.paused,
        _ if route == Route::Feed => h.keep(line),
        _ => {}
    }
    // A browser that cannot keep up is dropped; it reconnects and resyncs from the latest state.
    let (detail, voice, kept) = (route == Route::Detail, route == Route::Voice, route == Route::Kept);
    h.clients.retain(|c| (detail && !c.detail) || (voice && !c.voice) || (kept && !c.kept) || c.tx.send(json.clone()));
    // Pages without voice get a `talking` line.
    if let Line::Voice(v) = line
        && let Some(talking) = h.talking(v)
    {
        h.clients.retain(|c| c.voice || c.kept || c.tx.send(talking.clone()));
    }
}

/// Watches a `SourceTV` server into `hub` until `stop`, recording it as `demos` if given; a watch
/// that gives up says so to the pages.
pub(crate) fn watch_into(
    hub: &SharedHub,
    target: &str,
    password: &str,
    hz: f32,
    demos: Option<Arc<dyn stvtf::demo::Files>>,
    stop: &AtomicBool,
) -> Result<(), stvtf::watch::WatchError> {
    let mut w = Watch::new(target, password);
    w.snapshot_hz = hz;
    w.demos = demos;
    let result = watch(&w, stop, &mut |line| publish(hub, &line));
    if let Err(e) = &result {
        publish(hub, &Line::Status(Status::GaveUp { reason: e.to_string() }));
    }
    result
}

#[cfg(test)]
pub(crate) fn subscribe(hub: &SharedHub, detail: bool) -> Page {
    subscribe_to(hub, detail, false)
}

/// A page's lines, with the detail lines and the players' voice if it asks for them.
pub(crate) fn subscribe_to(hub: &SharedHub, detail: bool, voice: bool) -> Page {
    let (tx, rx) = tokio::sync::mpsc::channel(PAGE_QUEUE);
    join(hub, Client { tx: Queue::Page(tx), detail, voice, kept: false });
    Page(rx)
}

/// Every line, also those that go only to the recording: for a match's recorder.
pub(crate) fn subscribe_all(hub: &SharedHub) -> Receiver<Arc<str>> {
    let (tx, rx) = channel();
    join(hub, Client { tx: Queue::Recorder(tx), detail: true, voice: true, kept: true });
    rx
}

/// Starts `client` with what a page joins with.
fn join(hub: &SharedHub, client: Client) {
    let mut h = lock(hub);
    for line in join_lines(&h) {
        client.tx.send(line);
    }
    h.clients.push(client);
}

/// What a page joins with.
fn join_lines(h: &Hub) -> Vec<Arc<str>> {
    // The snapshot goes before the history so the page knows the players' names.
    let mut lines: Vec<Arc<str>> = h.state().chain(&h.history).cloned().collect();
    if let Some(age) = h.data_age() {
        let age = DataAge { ms: age.as_millis() as u64 };
        lines.push(serde_json::to_string(&age).expect("internal error: a number does not serialize").into());
    }
    lines.extend(h.room.values().cloned());
    lines
}

/// Puts `from` (a [`Hub::checkpoint`] played on) in place, keeping the pages and the room's lines,
/// and starts the pages over from it.
pub(crate) fn restore(hub: &SharedHub, mut from: Hub) {
    let mut h = lock(hub);
    from.clients = std::mem::take(&mut h.clients);
    from.room = std::mem::take(&mut h.room);
    from.snapshot_at = Some(Instant::now());
    *h = from;
    let mut lines = join_lines(&h);
    lines.insert(0, r#"{"type":"seek"}"#.into());
    h.clients.retain(|c| lines.iter().all(|l| c.tx.send(l.clone())));
}

/// A line to every page now; joiners get `kept` as the room's `kind` line instead.
pub(crate) fn send_keeping(hub: &SharedHub, json: &Arc<str>, kind: &'static str, kept: Arc<str>) {
    let mut h = lock(hub);
    h.room.insert(kind, kept);
    h.clients.retain(|c| c.tx.send(json.clone()));
}

/// A room's line of type `kind`, to every page now and (the latest of each kind) on join.
pub(crate) fn announce(hub: &SharedHub, kind: &'static str, json: &Arc<str>) {
    send_keeping(hub, json, kind, json.clone());
}

#[cfg(test)]
pub(crate) mod tests;
