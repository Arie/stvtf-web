use std::time::{Duration, Instant};

use serde_json::json;
use stvtf::relay::{Beam, Camera, Path as CameraPath, Step, VoiceIn, Want};

use super::wire::*;
use super::*;
use crate::relays::pool::tests::want;
use crate::testing::{TempDir, free_port};

/// A path reaches the relay process unchanged; a spot from an old stv.tf becomes a path too.
#[test]
fn a_cameras_path_goes_to_the_relay_process_and_an_old_spot_is_one_too() {
    let step = |secs, x| Step { secs, pos: [x, 0.0, 900.0], aim: [0.0, 0.0, 300.0] };
    let began = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
    let path = Arc::new(CameraPath { id: 7, began, steps: vec![step(0.0, 900.0), step(4.0, 0.5)] });
    let sent = serde_json::to_string(&WantLine::of(&Want { camera: Some(Camera::Along(path.clone())), ..want() })).unwrap();
    let Some(Camera::Along(got)) = serde_json::from_str::<WantLine>(&sent).unwrap().want().camera else { panic!() };
    assert_eq!((got.id, &got.steps), (7, &path.steps));
    let age = got.began.elapsed();
    assert!(age >= Duration::from_secs(2) && age < Duration::from_secs(3), "{age:?}");
    // Handed to the next process a while later, the path is that much older too.
    let later = serde_json::from_str::<WantLine>(&sent).unwrap().aged(Duration::from_secs(5)).want();
    let Some(Camera::Along(handed)) = later.camera else { panic!() };
    assert!(handed.began.elapsed() >= Duration::from_secs(7) && later.at.elapsed() >= Duration::from_secs(5));
    // As a stv.tf from before paths says a spot: where, pitch and yaw.
    let old = |fixed: &str| {
        let line = sent.split_once(r#","path""#).unwrap().0.to_string() + &format!(r#","fixed":{fixed}}}"#);
        let Some(Camera::Along(got)) = serde_json::from_str::<WantLine>(&line).unwrap().want().camera else { panic!() };
        got
    };
    let (down, again, other) = (old("[[0,0,1500],90,0]"), old("[[0,0,1500],90,0]"), old("[[10,0,1500],90,0]"));
    assert_eq!((down.steps.len(), down.steps[0].pos), (1, [0.0, 0.0, 1500.0]));
    assert!((down.steps[0].aim[2] - 500.0).abs() < 0.01, "{:?}", down.steps[0].aim);
    assert!(down.id == again.id && down.id != other.id);
}

#[test]
fn names_go_to_the_relay_process_as_they_were() {
    let names =
        Names { players: [("[U:1:5]".to_string(), "Five".to_string())].into(), teams: [("red".to_string(), "Reds".to_string())].into() };
    let line = json!({ "op": "names", "room": "r", "names": names });
    let Ok(Request::Names { room, names: asked }) = serde_json::from_value(line) else { panic!("not a names request") };
    assert_eq!((room.as_str(), asked), ("r", names));
}

/// A request made while stv.tf answers one of its own goes in that one's trace.
#[test]
fn a_request_carries_the_trace_it_was_asked_in() {
    #[derive(Deserialize)]
    struct Asked {
        asked: Value,
    }
    crate::report::on_for_tests();
    let dir = TempDir::new("trace");
    let socket = dir.join("r.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        let mut out = conn.try_clone().unwrap();
        for line in BufReader::new(conn).lines() {
            writeln!(out, "{}", json!({ "asked": serde_json::from_str::<Value>(&line.unwrap()).unwrap() })).unwrap();
        }
    });
    let remote = Remote::new(&socket);
    let status = || Request::Status { room: "r".into() };
    let asked = |answer: Result<remote::Answer<Asked>>| match answer {
        Ok(remote::Answer::Is(Asked { asked })) => asked,
        _ => panic!("no answer"),
    };
    let header = "0123456789abcdef0123456789abcdef-0123456789abcdef-0";
    let traced = asked(crate::report::continued("t", Some(header), &[], || remote.call(&status())));
    assert!(traced["trace"].as_str().is_some_and(|t| t.starts_with("0123456789abcdef0123456789abcdef-")), "{traced}");
    assert!(asked(remote.call(&status())).get("trace").is_none());
}

#[test]
fn a_beam_goes_to_the_relay_process_as_it_was() {
    let b = Beam { from: [1.5, -2.0, 3.0], to: [4.0, 5.0, -6.25], rgb: [255, 128, 0], life: 4.0, width: 3.0, speed: 20 };
    let line: BeamLine = serde_json::from_value(serde_json::to_value(beam_line(&b)).unwrap()).unwrap();
    assert_eq!(beam(&line), b);
}

#[test]
fn the_light_goes_to_the_relay_process_as_it_was_and_none_puts_it_out() {
    let light = Light { at: [1.0, 2.0, 3.0], rgb: [255, 128, 0], radius: 500.0, exponent: 5 };
    let line = json!({ "op": "light", "room": "r", "light": light });
    let Ok(Request::Light { room, light: got }) = serde_json::from_value(line) else { panic!("not a light request") };
    assert_eq!((room.as_str(), got), ("r", Some(light)));
    let out = json!({ "op": "light", "room": "r", "light": null });
    assert!(matches!(serde_json::from_value(out), Ok(Request::Light { light: None, .. })));
}

#[test]
fn notes_go_to_the_relay_process_as_they_were() {
    let note = Note { id: 3, text: "lobby".into(), at: [1.0, 2.0, 3.0], player: Some(7) };
    let line = json!({ "op": "notes", "room": "r", "notes": [note.clone()] });
    let Ok(Request::Notes { room, notes }) = serde_json::from_value(line) else { panic!("not a notes request") };
    assert_eq!((room.as_str(), notes), ("r", vec![note]));
}

#[test]
fn voice_goes_to_the_relay_process_as_it_was() {
    let v = VoiceIn { user: Some(7), steamid: "[U:1:5]".into(), rate: 24000, frames: vec![vec![0x68, 1, 2], vec![3]] };
    let line = json!({ "op": "voice", "room": "r", "voice": [VoiceLine::of(&v)] });
    let Ok(Request::Voice { room, voice }) = serde_json::from_value(line) else { panic!("not a voice request") };
    assert_eq!((room.as_str(), voice.iter().filter_map(VoiceLine::voice).collect::<Vec<_>>()), ("r", vec![v]));
}

/// A relay process with one port, serving on a socket in `dir` once this returns.
fn serving(dir: &TempDir, lease: Duration) -> (PathBuf, u16) {
    static NEVER: AtomicBool = AtomicBool::new(false);
    let socket = dir.join("relay.sock");
    let port = free_port();
    let relays = Relays::new("127.0.0.1", [port]);
    let s = socket.clone();
    std::thread::spawn(move || serve(&s, &relays, lease, &NEVER));
    let until = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        assert!(Instant::now() < until, "no socket");
        std::thread::sleep(Duration::from_millis(10));
    }
    (socket, port)
}

/// Room `room`'s relay, once a port is free again.
fn start_when_free(remote: &Arc<Remote>, room: &str, was: Option<&Was>) -> RemoteRelay {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(r) = remote.start(room, &want(), was, true).unwrap() {
            return r;
        }
        assert!(Instant::now() < until, "the port never came back");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_relay_process_that_does_not_answer_is_left_alone_a_while() {
    let dir = TempDir::new("relay-away");
    let socket = dir.join("relay.sock");
    // Never answers.
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let held: Vec<UnixStream> = listener.incoming().flatten().collect();
        drop(held);
    });
    let remote = Remote::new(&socket);
    let first = Instant::now();
    assert!(remote.start("r", &want(), None, true).is_err());
    assert!(first.elapsed() >= ANSWER, "waited for it once");
    let again = Instant::now();
    assert!(remote.start("r", &want(), None, true).is_err());
    assert!(again.elapsed() < Duration::from_millis(50), "not again: {:?}", again.elapsed());
}

#[test]
fn nothing_waits_on_a_relay_in_the_relay_process() {
    let dir = TempDir::new("relay-nowait");
    let (socket, _) = serving(&dir, LEASE);
    let remote = Remote::new(&socket);
    let r = remote.start("room", &want(), None, true).unwrap().unwrap();
    // As a hung relay process would.
    let held = lock(&remote.conn);
    let t = Instant::now();
    for _ in 0..1000 {
        r.follow(&want());
        let _ = (r.clients(), r.stopped(), r.line());
    }
    assert!(t.elapsed() < Duration::from_millis(200), "{:?}", t.elapsed());
    drop(held);
    r.end();
}

#[test]
fn the_relay_process_says_how_many_tf2_clients_it_has() {
    let dir = TempDir::new("stvtf-relay-clients");
    let (socket, _) = serving(&dir, LEASE);
    let asked = || serde_json::to_string(&clients(&socket).unwrap()).unwrap();
    // bin/relays reads it so.
    assert_eq!(asked(), r#"{"clients":0}"#);
    let _relay = start_when_free(&Remote::new(&socket), "r", None);
    assert_eq!(asked(), r#"{"clients":0}"#);
}

/// A relay process started beside one that serves the socket waits for it to go (a deploy
/// starts the next first); alone, it serves at once.
#[test]
fn a_relay_process_stands_by_only_while_another_serves_the_socket() {
    let dir = TempDir::new("stvtf-relay-standby");
    assert!(stand_by(&dir.join("none.sock")).unwrap().1.is_empty(), "nobody there");
    let (socket, _) = serving(&dir, LEASE);
    assert_eq!(playing(&socket).unwrap(), Vec::<PathBuf>::new(), "no TF2 clients in");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(stand_by(&socket).is_ok()));
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "it waits for the one serving");
}

/// One that accepts and says nothing (busy, or from before the question) still serves: the next
/// waits until it is gone.
#[test]
fn a_relay_process_stands_by_behind_one_that_does_not_answer() {
    let dir = TempDir::new("stvtf-relay-silent");
    let socket = dir.join("relay.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let s = socket.clone();
    std::thread::spawn(move || tx.send(stand_by(&s).is_ok()));
    assert!(rx.recv_timeout(ANSWER * 3).is_err(), "no answer is no sign that it is gone");
    drop(listener);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true), "gone: it serves");
}

/// What a process told to stop left: a room's relay comes back on its port and password,
/// showing what it showed. Too long ago, or not readable, it is left.
#[test]
fn a_relay_handed_over_is_taken_in_on_its_port_by_the_next_process() {
    let dir = TempDir::new("stvtf-relay-handed");
    let port = free_port();
    let was = Was { port, password: "abc123".into() };
    let handed = |at_ms| Handed {
        at_ms,
        rooms: vec![HandedRoom {
            room: "r".into(),
            was: was.clone(),
            want: WantLine::of(&want()),
            beams: vec![[0.0; 12]],
            notes: Vec::new(),
            light: None,
            names: Names::default(),
            score: [0, 0],
            clients: Handover::default(),
        }],
    };
    let file = dir.join("relay.handover");
    let relays = Relays::new("127.0.0.1", [port]);
    for (left, taken) in [
        (serde_json::to_vec(&handed(now_ms())).unwrap(), true),
        (serde_json::to_vec(&handed(now_ms() - 60_000)).unwrap(), false),
        (b"{".to_vec(), false),
    ] {
        std::fs::write(&file, left).unwrap();
        let rooms: Rooms = Arc::default();
        take_over(&rooms, &relays, &file);
        assert!(!file.exists(), "read once");
        let all = lock(&rooms);
        assert_eq!(all.get("r").map(|l| (l.relay.was(), l.shows.beams.len())), taken.then(|| (was.clone(), 1)));
    }
}

#[test]
fn a_relay_process_told_to_stop_leaves_nothing_of_rooms_without_tf2_clients() {
    let dir = TempDir::new("stvtf-relay-none");
    let relays = Relays::new("127.0.0.1", [free_port()]);
    let rooms: Rooms = Arc::default();
    let relay = relays.start(want(), None).unwrap().unwrap();
    lock(&rooms).insert("r".into(), Leased { relay, seen: Instant::now(), shows: Shows::of(want()) });
    let file = dir.join("relay.handover");
    assert_eq!(hand_over(&mut lock(&rooms), &file).unwrap(), 0);
    let left: Handed = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert!(left.rooms.is_empty() && lock(&rooms).is_empty());
}

/// The file is the relays' own, but what is in it is not trusted: whatever it says, the next
/// process starts, removes it, and takes in only a relay on a port of its own with a password
/// safe in a console line.
#[test]
fn a_handover_file_that_says_anything_is_survived() {
    let dir = TempDir::new("stvtf-relay-hostile");
    let file = dir.join("relay.handover");
    let want = r#"{"demo":"/etc/passwd","tick":4294967295,"age_ms":18446744073709551615,"paused":false,"speed":1e308,"from_start":true,
        "path":{"id":1,"age_ms":18446744073709551615,"steps":[[1e30,-1e30,0,0,0,0,0]]}}"#;
    let client = r#"{"addr":"127.0.0.1:9","name":"a\u0000\u001b[2J","challenge":4294967295,"nonce":0,
        "out_seq":2147483647,"in_seq":-2147483648,"in_reliable":255,"out_reliable":255}"#;
    let clients = format!(
        r#"{{"clients":[{client},{client}],"backlog":[{{"bits":"AAAA","nbits":24,"gate":null}}],"map":"","build":"","split_group":-1,
        "played":{{"demo":"/etc/passwd","tick":-9223372036854775808,"laser":65535,"models":{{"next":65535,"laser":0}},"match_laser":null,
        "checkpoint":{{"tick":0,"pos":18446744073709551615,"tables":[],"key":{{"bits":"","nbits":0}},"since":[],"first":null,
        "offset":9223372036854775807,"paused":true,"round":null,"placed":{{"table":255,"at":{{}},"next":65535}}}}}}}}"#
    );
    let room = |room: &str, port: u32, password: &str, clients: &str| {
        format!(r#"{{"room":{},"was":{{"port":{port},"password":{}}},"want":{want},"clients":{clients}}}"#, json!(room), json!(password))
    };
    let handed = |at_ms: u64, rooms: &[String]| format!(r#"{{"at_ms":{at_ms},"rooms":[{}]}}"#, rooms.join(","));
    let bare = r#"{"clients":[],"backlog":[],"map":"","build":""}"#;
    let long = "r".repeat(1 << 20);
    let files = |port: u16| {
        [
            // A port that is not ours, one past any port, a password that is a console command.
            handed(now_ms(), &[room("a", 22, "abc123", bare), room("b", u32::from(port), "x\";quit;\"", bare)]),
            handed(now_ms(), &[room("c", 65536, "abc123", bare)]),
            // From the future, and with clients and a place in the demo that cannot be.
            handed(u64::MAX, &[room("ok\n\u{1b}[2J", u32::from(port), "abc123", &clients), room(&long, u32::from(port), "abc123", bare)]),
            handed(
                now_ms(),
                &[room(
                    "d",
                    u32::from(port),
                    "abc123",
                    r#"{"clients":[],"backlog":[{"bits":"!","nbits":9,"gate":250}],"map":"","build":""}"#,
                )],
            ),
            format!(r#"{{"at_ms":0,"rooms":{}{}}}"#, "[".repeat(10_000), "]".repeat(10_000)),
            "\u{0}".repeat(100_000),
            String::new(),
        ]
    };
    // A pool of one port each: a relay not taken in frees its port only once its thread is done.
    for n in 0..files(0).len() {
        let port = free_port();
        let relays = Relays::new("127.0.0.1", [port]);
        std::fs::write(&file, &files(port)[n]).unwrap();
        let rooms: Rooms = Arc::default();
        take_over(&rooms, &relays, &file);
        assert!(!file.exists(), "file {n} removed");
        let all = lock(&rooms);
        assert!(all.values().all(|l| l.relay.was() == Was { port, password: "abc123".into() }), "file {n}");
        // The one from the future has a relay to take in, once: its port is taken after. So has
        // the one whose clients do not read: it starts without them, and they retry.
        assert_eq!(all.len(), usize::from(n == 2 || n == 3), "file {n}");
    }
}

/// It holds room passwords and clients' addresses.
#[test]
fn the_handover_file_is_for_its_user_alone_and_an_old_one_goes_at_the_start() {
    let dir = TempDir::new("stvtf-relay-mode");
    let file = dir.join("relay.handover");
    // One half written by a process before, readable by all: not written into.
    std::fs::write(part_of(&file), b"old").unwrap();
    std::fs::set_permissions(part_of(&file), Permissions::from_mode(0o644)).unwrap();
    hand_over(&mut HashMap::new(), &file).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!part_of(&file).exists());
    // The next process reads it as the same user, and leaves nothing behind.
    std::fs::write(part_of(&file), b"old").unwrap();
    take_over(&Arc::default(), &Relays::new("127.0.0.1", [free_port()]), &file);
    assert!(!file.exists() && !part_of(&file).exists());
    // One that cannot be read (a directory in its place, say) is no reason to stop.
    std::fs::create_dir(&file).unwrap();
    take_over(&Arc::default(), &Relays::new("127.0.0.1", [free_port()]), &file);
}

/// The next stv.tf, picking a room up before it knows where the room is, leaves its relay
/// playing where it is.
#[test]
fn a_relay_found_again_plays_on_where_it_is_until_the_room_knows_its_place() {
    let relays = Relays::new("127.0.0.1", [free_port()]);
    let rooms: Rooms = Arc::default();
    let at = |tick| WantLine::of(&Want { tick, ..want() });
    let wanted = || lock(&rooms).get("r").map(|l| l.shows.want.tick);
    start("r".into(), at(500), true, None, &rooms, &relays);
    assert_eq!(wanted(), Some(500));
    start("r".into(), at(0), false, None, &rooms, &relays);
    assert_eq!(wanted(), Some(500), "a stand-in");
    start("r".into(), at(700), true, None, &rooms, &relays);
    assert_eq!(wanted(), Some(700));
}

#[test]
fn a_room_finds_its_relay_again_and_ends_it() {
    let dir = TempDir::new("relay-daemon");
    let (socket, port) = serving(&dir, Duration::from_secs(1));
    let remote = Remote::new(&socket);
    let a = remote.start("room-a", &want(), None, true).unwrap().unwrap();
    assert_eq!(a.line()["connect"], format!("127.0.0.1:{port}"));
    // The next stv.tf (another connection) finds the same relay, password and all.
    let next = Remote::new(&socket);
    let again = next.start("room-a", &want(), None, true).unwrap().unwrap();
    assert_eq!(again.line()["password"], a.line()["password"]);
    assert!(next.start("room-b", &want(), None, true).unwrap().is_none(), "the only port is taken");
    a.follow(&want());
    assert_eq!(a.clients(), 0);
    // Ended, its port is free for another room.
    again.end();
    let b = start_when_free(&next, "room-b", None);
    // Started again with what it was on, as after a restart of the relay process.
    let was = Was::of_line(&b.line()).unwrap();
    b.end();
    let b = start_when_free(&next, "room-b2", Some(&was));
    assert_eq!(Was::of_line(&b.line()), Some(was));
    // Not asked about for a lease, it goes.
    drop(b);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(next.start("room-c", &want(), None, true).unwrap().is_some(), "the lease ran out");
}

/// Each request as stv.tf writes it today, keys in the order it writes them; the relay process
/// reads it, and writing it again gives the same JSON. An stv.tf and a relay process of different
/// versions meet in every deploy: a change here must be one both read.
#[test]
fn requests_on_the_wire_are_as_they_were() {
    let want = r#"{"age_ms":20,"demo":"/d/a.dem","follow":3,"from_start":false,"paused":false,"speed":1.0,"tick":500}"#;
    let path = r#"{"age_ms":20,"demo":"/d/a.dem","from_start":true,"path":{"age_ms":5,"id":7,"steps":[[0.0,1.0,2.0,3.0,4.0,5.0,6.5]]},"paused":true,"speed":2.0,"tick":0}"#;
    let note = r#"{"at":[1.0,2.0,3.0],"id":3,"player":7,"text":"lobby"}"#;
    let light = r#"{"at":[1.0,2.0,3.0],"exponent":5,"radius":500.0,"rgb":[255,128,0]}"#;
    let voice = r#"{"frames":["aAEC","Aw=="],"rate":24000,"steamid":"[U:1:5]","user":7}"#;
    let lines = [
        format!(r#"{{"known":true,"op":"start","room":"r","want":{want},"was":{{"password":"abc123","port":27020}}}}"#),
        format!(r#"{{"known":false,"op":"start","room":"r","want":{want},"was":null}}"#),
        format!(r#"{{"op":"follow","room":"r","want":{path}}}"#),
        r#"{"op":"status","room":"r"}"#.into(),
        r#"{"op":"status","room":"r","trace":"0123456789abcdef0123456789abcdef-0123456789abcdef-0"}"#.into(),
        r#"{"beams":[[1.5,-2.0,3.0,4.0,5.0,-6.25,255.0,128.0,0.0,4.0,3.0,20.0]],"op":"keep","room":"r"}"#.into(),
        format!(r#"{{"notes":[{note}],"op":"notes","room":"r"}}"#),
        r#"{"names":{"players":{"[U:1:5]":"Five"},"teams":{"red":"Reds"}},"op":"names","room":"r"}"#.into(),
        r#"{"op":"score","room":"r","score":[1,-2]}"#.into(),
        format!(r#"{{"op":"voice","room":"r","voice":[{voice}]}}"#),
        format!(r#"{{"light":{light},"op":"light","room":"r"}}"#),
        r#"{"light":null,"op":"light","room":"r"}"#.into(),
        r#"{"op":"stop","room":"r"}"#.into(),
        r#"{"op":"clients"}"#.into(),
        r#"{"op":"playing"}"#.into(),
    ];
    for line in &lines {
        let read: Line<Request> = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        assert_eq!(serde_json::to_value(&read).unwrap(), serde_json::from_str::<Value>(line).unwrap(), "{line}");
    }
    // As stv.tf makes them.
    let want_line = || WantLine {
        demo: "/d/a.dem".into(),
        tick: 500,
        age_ms: 20,
        paused: false,
        speed: 1.0,
        from_start: false,
        follow: Some(3),
        path: None,
        fixed: None,
    };
    let made = [
        Request::Start { room: "r".into(), want: want_line(), was: Some(Was { port: 27020, password: "abc123".into() }), known: true },
        Request::Start { room: "r".into(), want: want_line(), was: None, known: false },
    ];
    for (request, line) in made.iter().zip(&lines) {
        let written = serde_json::to_string(&Line { request, trace: None }).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&written).unwrap(), serde_json::from_str::<Value>(line).unwrap());
    }
    // From an stv.tf before `known`, and one after with fields this one does not know.
    let older = format!(r#"{{"op":"start","room":"r","want":{want},"was":null}}"#);
    assert!(matches!(serde_json::from_str(&older), Ok(Line { request: Request::Start { known: true, .. }, .. })));
    let newer = r#"{"op":"status","room":"r","new":1}"#;
    assert!(matches!(serde_json::from_str(newer), Ok(Line { request: Request::Status { .. }, trace: None })));
    assert!(serde_json::from_str::<Line<Request>>(r#"{"op":"newer","room":"r"}"#).is_err());
}

/// `wire` read as stv.tf reads it, which writes it again as it was.
fn read<T: DeserializeOwned + Serialize>(wire: &str) -> Response<T> {
    let read: Response<T> = serde_json::from_str(wire).unwrap_or_else(|e| panic!("{wire}: {e}"));
    assert_eq!(serde_json::to_value(&read).unwrap(), serde_json::from_str::<Value>(wire).unwrap(), "{wire}");
    read
}

/// Each answer as the relay process writes it today; stv.tf reads it, and the relay process
/// writes the same JSON.
#[test]
fn answers_on_the_wire_are_as_they_were() {
    let line = r#"{"address":null,"connect":"127.0.0.1:27020","password":"abc123","port":27020,"problem":null,"type":"relay"}"#;
    let line_value = || Some(serde_json::from_str::<Value>(line).unwrap());
    let written = |answer: Response<Answer>, wire: &str| {
        assert_eq!(serde_json::to_value(answer).unwrap(), serde_json::from_str::<Value>(wire).unwrap(), "{wire}");
    };
    let started = format!(r#"{{"line":{line}}}"#);
    written(line_is(line_value()), &started);
    assert!(matches!(read::<Started>(&started), Response::Done(Started { line: Some(_) })));
    written(line_is(None), r#"{"line":null}"#);
    assert!(matches!(read::<Started>(r#"{"line":null}"#), Response::Done(Started { line: None })));

    let status = format!(r#"{{"clients":2,"line":{line},"stopped":false}}"#);
    written(Response::Done(Answer::Status(Status { clients: 2, stopped: false, line: line_value() })), &status);
    assert!(matches!(read::<Status>(&status), Response::Done(Status { clients: 2, stopped: false, line: Some(_) })));

    written(done(), "{}");
    assert!(matches!(read::<Ack>("{}"), Response::Done(Ack {})));
    written(Response::Gone { gone: true }, r#"{"gone":true}"#);
    assert!(matches!(read::<Status>(r#"{"gone":true}"#), Response::Gone { gone: true }));
    written(Response::Failed { error: "unknown variant".into() }, r#"{"error":"unknown variant"}"#);
    assert!(matches!(read::<Ack>(r#"{"error":"unknown variant"}"#), Response::Failed { .. }));

    written(Response::Done(Answer::Clients(Clients { clients: 3 })), r#"{"clients":3}"#);
    assert!(matches!(read::<Clients>(r#"{"clients":3}"#), Response::Done(Clients { clients: 3 })));
    written(Response::Done(Answer::Playing(Playing { demos: vec!["/d/a.dem".into()] })), r#"{"demos":["/d/a.dem"]}"#);
    assert!(matches!(read::<Playing>(r#"{"demos":["/d/a.dem"]}"#), Response::Done(Playing { demos }) if demos.len() == 1));

    // From a relay process with fields this one does not know.
    let newer = r#"{"clients":1,"stopped":true,"later":[1]}"#;
    assert!(matches!(serde_json::from_str(newer), Ok(Response::Done(Status { clients: 1, stopped: true, line: None }))));
}

/// A request the relay process does not know is answered with why, and the connection goes on.
#[test]
fn the_relay_process_answers_a_request_it_does_not_know() {
    let dir = TempDir::new("relay-unknown");
    let (socket, _) = serving(&dir, LEASE);
    let mut conn = UnixStream::connect(&socket).unwrap();
    let mut lines = BufReader::new(conn.try_clone().unwrap()).lines();
    writeln!(conn, r#"{{"op":"newer","room":"r"}}"#).unwrap();
    let answer: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert!(answer["error"].as_str().is_some_and(|e| e.contains("newer")), "{answer}");
    writeln!(conn, r#"{{"op":"clients"}}"#).unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), r#"{"clients":0}"#);
}
