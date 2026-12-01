use std::fmt::Write as _;
use std::time::SystemTime;

use super::*;
use crate::testing::{TempDir, free_port};

/// Sessions with a pinned demo rooms can play, and the folder its recording is in.
fn demo() -> (Sessions, TempDir) {
    let dir = TempDir::new("rooms");
    let path = dir.join("demo.jsonl");
    let mut lines = String::new();
    for t in 1..=100 {
        writeln!(lines, "{{\"type\":\"stalemate\",\"tick\":{t}}}").unwrap();
    }
    std::fs::write(&path, lines).unwrap();
    let sessions = Sessions::new(false, 2, 20.0);
    sessions.pin("demo", move |s| s.set_file(path));
    while !sessions.get("demo").unwrap().recordable() {
        std::thread::sleep(Duration::from_millis(1));
    }
    (sessions, dir)
}

fn store(dir: &TempDir) -> Store {
    Store { dir: dir.join("store"), keys: None }
}

#[test]
fn a_rooms_map_is_one_whose_geometry_may_be_built() {
    use crate::matches::hub::tests::snapshot;
    use crate::matches::recording::tests::push_at;
    let rec = Arc::new(Recording::live());
    push_at(&rec, &crate::testing::server("cp_a"), 1);
    push_at(&rec, &snapshot(50, None, Vec::new()), 2);
    let rooms = Rooms::new(None, None);
    assert!(!rooms.on_map("cp_a"));
    let room = Room::start("r".into(), "me", rec);
    lock(&rooms.open).insert("r".into(), Entry::new(&room, None, None));
    assert!(rooms.on_map("cp_a") && !rooms.on_map("cp_b"));
    room.stop();
}

#[test]
fn a_room_starts_where_its_opener_was_watching() {
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let there = StartAt { at: 600, speed: 1.0, paused: true };
    let r = rooms.open(&m, m.recording().unwrap(), "me", None, Some(there)).unwrap();
    let saved = serde_json::to_value(r.saved()).unwrap();
    assert_eq!((saved["at"].as_u64(), saved["paused"].as_bool()), (Some(600), Some(true)), "{saved}");
    r.stop();
}

#[test]
fn an_unwatched_room_ends_and_is_forgotten() {
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let r = rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap();
    let w = r.join("me", None, None, true);
    rooms.reap(Duration::ZERO);
    assert_eq!(rooms.count(), 1, "watched");
    drop(w);
    rooms.reap(Duration::ZERO);
    assert_eq!(rooms.count(), 0);
    assert!(!dir.join("store").join(file(&r.id)).exists());
    r.stop();
}

#[test]
fn the_next_process_picks_a_room_up_where_it_was() {
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let r = rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap();
    let _w = r.join("me", Some("coach"), None, true);
    r.control(&crate::rooms::room::Control { paused: Some(true), speed: Some(2.0), seek: Some(600) }).unwrap();
    rooms.persist();
    r.stop();

    let next = Rooms::new(Some(store(&dir)), None);
    let again = next.get(&r.id, &sessions).expect("picked up");
    let saved = again.saved();
    assert_eq!((saved_at(&saved), again.me("me")), (600, (1, true)));
    assert!(serde_json::to_string(&saved).unwrap().contains(r#""name":"coach""#));
    assert!(next.get(&"0".repeat(32), &sessions).is_none());
    again.stop();
}

#[test]
fn a_room_s_files_are_written_only_as_they_change_and_its_marker_apart() {
    use std::os::unix::fs::MetadataExt;
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let r = rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap();
    r.control(&crate::rooms::room::Control { paused: Some(true), ..Default::default() }).unwrap();
    r.draw(&crate::rooms::room::Draw { stroke: 1, points: vec![[5.0, 5.0, 0.0]; 100], end: false }, "me").unwrap();
    rooms.persist();
    let file_of = |name: String| dir.join("store").join(name);
    let inode = |name: String| std::fs::metadata(file_of(name)).unwrap().ino();
    let (room, marker) = (inode(file(&r.id)), inode(marker_file(&r.id)));
    assert!(!std::fs::read_to_string(file_of(file(&r.id))).unwrap().contains("points"), "the marker is apart");
    // Nothing changed: only touched.
    let old = SystemTime::now() - Duration::from_secs(600);
    std::fs::File::options().write(true).open(file_of(file(&r.id))).unwrap().set_modified(old).unwrap();
    rooms.persist();
    assert_eq!((inode(file(&r.id)), inode(marker_file(&r.id))), (room, marker));
    let touched = std::fs::metadata(file_of(file(&r.id))).unwrap().modified().unwrap();
    assert!(touched > old + Duration::from_secs(60));
    // More is drawn: only the marker's file is written.
    r.draw(&crate::rooms::room::Draw { stroke: 2, points: vec![[6.0, 6.0, 0.0]], end: false }, "me").unwrap();
    rooms.persist();
    assert_eq!(inode(file(&r.id)), room);
    assert_ne!(inode(marker_file(&r.id)), marker);
    r.stop();

    let next = Rooms::new(Some(store(&dir)), None);
    assert_eq!(
        next.get(&r.id, &sessions).expect("picked up").saved().markers.values().map(Vec::len).sum::<usize>(),
        2,
        "the marker came along"
    );
}

#[test]
fn a_marker_file_from_before_maps_is_the_latest_maps() {
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let recording = m.recording().unwrap();
    let r = rooms.open(&m, recording.clone(), "me", None, None).unwrap();
    rooms.persist();
    r.stop();
    let old = br#"[{"stroke":1,"by":1,"points":[[0.0,0.0,0.0]]}]"#;
    std::fs::write(dir.join("store").join(marker_file(&r.id)), old).unwrap();
    let next = Rooms::new(Some(store(&dir)), None);
    let again = next.get(&r.id, &sessions).expect("picked up");
    let markers = again.saved().markers;
    assert_eq!(markers.keys().collect::<Vec<_>>(), [&recording.latest().load]);
    assert_eq!(markers.values().next().map(Vec::len), Some(1));
    again.stop();
}

#[test]
fn a_relayed_room_is_picked_up_once_no_process_plays_it() {
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let (relayed, plain) = (
        rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap(),
        rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap(),
    );
    rooms.persist();
    let path = |id: &str| dir.join("store").join(file(id));
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(path(&relayed.id)).unwrap()).unwrap();
    v["room"]["relay"] = serde_json::json!({ "port": 28100, "password": "pw" });
    std::fs::write(path(&relayed.id), v.to_string()).unwrap();
    relayed.stop();
    plain.stop();
    let port = free_port();
    let pool = Some(Arc::new(Pool::Local(crate::relays::pool::Relays::new("127.0.0.1", [port]))));
    let next = Rooms::new(Some(store(&dir)), pool);
    next.pick_up_relayed(&sessions);
    assert_eq!(next.count(), 0, "still played by the process before");
    let quiet = SystemTime::now() - Duration::from_secs(10);
    for id in [&relayed.id, &plain.id] {
        std::fs::File::options().write(true).open(path(id)).unwrap().set_modified(quiet).unwrap();
    }
    next.pick_up_relayed(&sessions);
    assert_eq!(next.count(), 1, "the relayed one only");
    assert!(lock(&next.open).contains_key(&relayed.id));
    for r in next.rooms() {
        r.stop();
    }
}

#[test]
fn one_person_s_third_room_ends_their_oldest_unwatched_and_fourth_playback_their_oldest() {
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let open = |by| rooms.open(&m, m.recording().unwrap(), "me", Some(by), None);
    let (a, b) = (open("ip:192.0.2.9").unwrap(), open("ip:192.0.2.9").unwrap());
    let _in_b = b.join("me", None, None, true);
    assert!(open("ip:192.0.2.9").err().unwrap().to_string().contains("close one first"), "both just opened");
    assert!(open("steam:7").is_ok(), "someone else");
    lock(&a.inner).idle_since = Some(Instant::now().checked_sub(crate::matches::sessions::MAKES_ROOM).unwrap());
    let c = open("ip:192.0.2.9").unwrap();
    assert!(rooms.get(&a.id, &sessions).is_none(), "the unwatched one went");
    assert!(rooms.get(&b.id, &sessions).is_some() && rooms.get(&c.id, &sessions).is_some());
    // Private playbacks: the oldest goes, watched or not.
    let private = || {
        rooms.open_private(&m, m.recording().unwrap(), "me", StartAt { at: 0, speed: 1.0, paused: false }, Some("ip:192.0.2.9")).unwrap()
    };
    let first = private();
    let _watching = first.join("me", None, None, false);
    let (_, _) = (private(), private());
    private();
    assert!(!lock(&rooms.open).contains_key(&first.id));
    assert_eq!(lock(&rooms.open).values().filter(|e| e.is_private()).count(), 3);
    for r in rooms.rooms() {
        r.stop();
    }
}

#[test]
fn a_live_match_is_recorded_from_the_start_and_a_room_on_it_starts_at_live() {
    let sessions = Sessions::new(false, 4, 20.0);
    let m = sessions.open("192.0.2.1:27020 tv", None, None).unwrap();
    let recording = m.recording().unwrap();
    // A while of the match (play time goes by the wall clock).
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(30));
        crate::matches::hub::publish(&m.hub, &serde_json::from_str(r#"{"type":"stalemate","tick":5}"#).unwrap());
    }
    while recording.length() == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let rooms = Rooms::default();
    let room = rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap();
    assert!(saved_at(&room.saved()) > 0, "starts at live");
    assert!(m.watched(), "the room keeps the match watched");
    rooms.reap(Duration::ZERO);
    assert!(!m.watched());
    room.stop();
    sessions.stop_all();
}

#[test]
fn a_demo_s_files_stay_for_the_next_to_play_it_within_an_age_and_a_budget() {
    let dir = TempDir::new("demos-kept");
    let aged = |name: &str, bytes: usize, hours: u64| {
        let path = dir.join(name);
        std::fs::write(&path, vec![0; bytes]).unwrap();
        let at = SystemTime::now() - Duration::from_hours(hours);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
    };
    aged("demo-1.gz", 10, 0);
    aged("demo-2.gz", 10, 2);
    aged("demo-2.dem", 100, 2);
    aged("demo-3.dem", 100, 5);
    aged("demo-4.gz", 10, 100);
    aged("room-x", 10, 100);
    let left = || {
        let mut names: Vec<String> =
            std::fs::read_dir(&*dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    };
    // Too old goes; so does the longest unplayed past the budget. Others' files are left.
    sweep_demos(&dir, Duration::from_hours(48), 150, STALE);
    assert_eq!(left(), ["demo-1.gz", "demo-2.dem", "demo-2.gz", "room-x"]);
    // One played within the hour stays, whatever the budget.
    sweep_demos(&dir, Duration::from_hours(48), 0, STALE);
    assert_eq!(left(), ["demo-1.gz", "room-x"]);
}

#[test]
fn a_demo_s_files_are_swept_together() {
    let dir = TempDir::new("demos-together");
    for (name, bytes, hours) in [("demo-1.dem", 100, 5), ("demo-1.gz", 10, 2), ("demo-1.up", 1, 2), ("demo-2.gz", 10, 3)] {
        let path = dir.join(name);
        std::fs::write(&path, vec![0; bytes]).unwrap();
        let at = SystemTime::now() - Duration::from_hours(hours);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
    }
    // Over the budget by the older `.dem` alone: the demo longest unplayed goes, whole.
    sweep_demos(&dir, Duration::from_hours(48), 115, STALE);
    let mut left: Vec<String> = std::fs::read_dir(&*dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["demo-1.dem", "demo-1.gz", "demo-1.up"]);
}

#[test]
fn the_sweep_leaves_the_demos_of_a_match_still_running() {
    let dir = TempDir::new("sweep-live");
    let store = store(&dir);
    std::fs::create_dir_all(&store.dir).unwrap();
    let hours_ago = SystemTime::now() - Duration::from_hours(4);
    for name in ["live-aaaa-0-100.dem", "live-aaaa-0-100.dem.voice", "live-bbbb-0-100.dem", "live-bbbb-0-100.dem.voice"] {
        std::fs::write(store.dir.join(name), b"x").unwrap();
        std::fs::File::options().write(true).open(store.dir.join(name)).unwrap().set_modified(hours_ago).unwrap();
    }
    Rooms::new(Some(store.clone()), None).sweep(&["aaaa".to_string()].into());
    let mut left: Vec<String> =
        std::fs::read_dir(&store.dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["live-aaaa-0-100.dem", "live-aaaa-0-100.dem.voice"], "a map played hours ago, the match still on");
}

fn saved_at(s: &Saved) -> u64 {
    serde_json::to_value(s).unwrap()["at"].as_u64().unwrap()
}

#[test]
fn a_room_the_next_process_picked_up_is_saved_by_that_one_only() {
    use crate::rooms::room::{Control, Draw};
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let r = rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap();
    // A deploy: the next process runs, and the pages are still on this one.
    let next = Rooms::new(Some(store(&dir)), None);
    r.control(&Control { paused: Some(true), seek: Some(300), ..Default::default() }).unwrap();
    rooms.persist();
    let again = next.get(&r.id, &sessions).expect("picked up");
    assert_eq!(saved_at(&again.saved()), 300, "what was done here until its pages went over");
    again.control(&Control { seek: Some(600), ..Default::default() }).unwrap();
    again.draw(&Draw { stroke: 1, points: vec![[5.0, 5.0, 0.0]], end: false }, "me").unwrap();
    next.persist();
    // This one saves once more as it stops, and its room, nobody in it, ends.
    r.control(&Control { seek: Some(100), ..Default::default() }).unwrap();
    rooms.persist();
    rooms.reap(Duration::ZERO);
    again.stop();

    let after = Rooms::new(Some(store(&dir)), None);
    let saved = after.get(&r.id, &sessions).expect("its files are the next process's").saved();
    assert_eq!((saved_at(&saved), saved.markers.values().map(Vec::len).sum::<usize>()), (600, 1));
}

#[test]
fn a_room_picked_up_is_saved_again_after_an_unmarked_process_writes_it() {
    use crate::rooms::room::Control;
    let (sessions, dir) = demo();
    let rooms = Rooms::new(Some(store(&dir)), None);
    let m = sessions.get("demo").unwrap();
    let r = rooms.open(&m, m.recording().unwrap(), "me", None, None).unwrap();
    rooms.persist();
    let next = Rooms::new(Some(store(&dir)), None);
    let again = next.get(&r.id, &sessions).expect("picked up");
    again.control(&Control { paused: Some(true), seek: Some(600), ..Default::default() }).unwrap();
    next.persist();
    // The process before, from before the marks, saves its own copy as it stops.
    let s = store(&dir);
    let mut old: serde_json::Value = serde_json::from_slice(&s.take(&file(&r.id)).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("mark");
    old["room"]["at"] = 100.into();
    s.put(&file(&r.id), &serde_json::to_vec(&old).unwrap()).unwrap();
    next.persist();

    let after = Rooms::new(Some(store(&dir)), None);
    assert_eq!(saved_at(&after.get(&r.id, &sessions).expect("still saved").saved()), 600);
}

#[test]
fn the_sweep_leaves_the_recording_of_a_match_still_running() {
    let dir = TempDir::new("sweep-recording");
    let store = store(&dir);
    std::fs::create_dir_all(&store.dir).unwrap();
    let hours_ago = SystemTime::now() - Duration::from_hours(2);
    for name in ["live-aaaa.gz", "live-aaaa.given", "live-bbbb.gz", "live-bbbb.given"] {
        std::fs::write(store.dir.join(name), b"x").unwrap();
        std::fs::File::options().write(true).open(store.dir.join(name)).unwrap().set_modified(hours_ago).unwrap();
    }
    Rooms::new(Some(store.clone()), None).sweep(&["aaaa".to_string()].into());
    let mut left: Vec<String> =
        std::fs::read_dir(&store.dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["live-aaaa.given", "live-aaaa.gz"], "its watcher gave up hours ago, a page still on it");
}
