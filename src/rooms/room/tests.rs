use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use stvtf::Line;

use super::arc::ArcDraw;
use super::drawing::{Draw, Kept, MAX_KEPT_POINTS};
use super::play::{Control, wait};
use super::relay::on_course;
use super::state::{Leader, Room, Saved};
use super::view::{View, ViewPost};
use super::*;
use crate::matches::hub::subscribe;
use crate::matches::recording::Recording;
use crate::sync::lock;

/// `n` feed lines, a tick (15 ms) apart.
fn room(n: u32) -> Arc<Room> {
    let mut lines = String::new();
    for tick in 1..=n {
        writeln!(lines, "{{\"type\":\"stalemate\",\"tick\":{tick}}}").unwrap();
    }
    Room::start("r".into(), "me", Arc::new(Recording::read(lines.as_bytes(), "test").unwrap()))
}

pub(super) fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(5), "waited for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn wait_follows_the_speed() {
    assert_eq!(wait(1000, 2.0), Duration::from_millis(500));
    assert_eq!(wait(1000, 0.25), Duration::from_secs(4));
}

#[test]
fn a_room_plays_its_recording_while_watched() {
    let r = room(10);
    std::thread::sleep(Duration::from_millis(50));
    assert!(r.hub.lock().unwrap().history.is_empty(), "nobody watches yet");
    let _w = r.join("me", None, None, true);
    until("every line", || r.hub.lock().unwrap().history.len() == 10);
    r.stop();
}

#[test]
fn a_paused_room_publishes_nothing() {
    let r = room(10);
    r.control(&Control { paused: Some(true), ..Control::default() }).unwrap();
    let _w = r.join("me", None, None, true);
    std::thread::sleep(Duration::from_millis(100));
    assert!(r.hub.lock().unwrap().history.is_empty());
    r.stop();
}

#[test]
fn a_seek_reprimes_the_pages() {
    let r = room(10);
    r.control(&Control { paused: Some(true), ..Control::default() }).unwrap();
    let mut page = subscribe(&r.hub, false);
    r.control(&Control { seek: Some(60), ..Control::default() }).unwrap();
    until("the seek", || page.try_iter().any(|l| l.contains(r#""type":"seek""#)));
    // Ticks 1 to 4 (0 to 45 ms) are before 60 ms.
    assert_eq!(r.hub.lock().unwrap().history.len(), 4);
    r.stop();
}

#[test]
fn the_end_pauses_at_the_length() {
    let r = room(3);
    let _w = r.join("me", None, None, true);
    until("the end", || lock(&r.state).paused);
    assert_eq!(lock(&r.state).at, 30);
    r.stop();
}

#[test]
fn strokes_reach_every_page_and_stay_on_the_map() {
    let r = room(1);
    let mut page = subscribe(&r.hub, false);
    r.draw(&Draw { stroke: 7, points: vec![[1.0, 2.0, 0.0], [3.5, -4.0, 16.0]], end: false }, "me").unwrap();
    let line = page.try_iter().find(|l| l.contains(r#""type":"draw""#)).unwrap();
    assert_eq!(&*line, r#"{"by":1,"points":[[1.0,2.0,0.0],[3.5,-4.0,16.0]],"stroke":7,"type":"draw"}"#);
    assert!(r.draw(&Draw { stroke: 7, points: vec![], end: false }, "me").is_err());
    r.draw(&Draw { stroke: 7, points: vec![], end: true }, "me").expect("a stroke's end may have no points");
    assert!(r.draw(&Draw { stroke: 7, points: vec![[1e9, 0.0, 0.0]], end: false }, "me").is_err());
    assert!(r.draw(&Draw { stroke: 7, points: vec![[0.0, 0.0, -1.0]], end: false }, "me").is_err());
    assert!(r.draw(&Draw { stroke: 7, points: vec![[0.0, 0.0, 0.0]; 257], end: false }, "me").is_err());
    r.stop();
}

#[test]
fn a_marker_stroke_is_open_until_its_end() {
    let r = room(1);
    r.draw(&Draw { stroke: 1, points: vec![[1.0, 0.0, 0.0]], end: false }, "me").unwrap();
    assert!(r.current_marker()[0].open);
    r.draw(&Draw { stroke: 1, points: vec![], end: true }, "me").unwrap();
    assert!(!r.current_marker()[0].open);
    r.draw(&Draw { stroke: 9, points: vec![], end: true }, "me").unwrap();
    assert_eq!(r.current_marker().len(), 1, "an end alone is no stroke");
}

#[test]
fn a_marker_stroke_keeps_the_ink_it_was_drawn_in() {
    let r = room(1);
    r.set_ink("me", "#ff0000").unwrap();
    r.draw(&Draw { stroke: 1, points: vec![[1.0, 0.0, 0.0]], end: false }, "me").unwrap();
    r.set_ink("me", "#00ff00").unwrap();
    r.draw(&Draw { stroke: 1, points: vec![[2.0, 0.0, 0.0]], end: false }, "me").unwrap();
    r.draw(&Draw { stroke: 2, points: vec![[3.0, 0.0, 0.0]], end: false }, "me").unwrap();
    let inks: Vec<Option<String>> = r.current_marker().iter().map(|k| k.ink.clone()).collect();
    assert_eq!(inks, [Some("#ff0000".into()), Some("#00ff00".into())]);
}

#[test]
fn marker_stays_for_pages_that_join_until_cleared() {
    let r = room(1);
    let marker = |stroke, x| Draw { stroke, points: vec![[x, 0.0, 0.0]], end: false };
    r.draw(&marker(1, 1.0), "me").unwrap();
    r.draw(&marker(1, 2.0), "me").unwrap();
    let joined = |r: &Room| subscribe(&r.hub, false).try_iter().filter(|l| l.contains(r#""type":"marker""#)).collect::<Vec<_>>();
    let kept = joined(&r);
    assert_eq!(
        &*kept[0],
        r##"{"max":8000,"strokes":[{"by":1,"ink":"#ffd23f","open":true,"points":[[1.0,0.0,0.0],[2.0,0.0,0.0]],"stroke":1}],"type":"marker"}"##
    );
    // Picked up again after a restart.
    let saved: Saved = serde_json::from_str(&serde_json::to_string(&r.saved()).unwrap()).unwrap();
    let again = Room::restore("r2".into(), saved, r.recording.clone());
    assert_eq!(joined(&again), kept);
    let mut page = subscribe(&r.hub, false);
    r.clear("me");
    assert!(page.try_iter().any(|l| &*l == r#"{"by":1,"type":"clear"}"#));
    assert_eq!(&*joined(&r)[0], r#"{"max":8000,"strokes":[],"type":"marker"}"#, "nothing kept, said so");
    assert_eq!(r.current_marker().len(), 0);
    let full = Draw { stroke: 3, points: vec![[0.0, 0.0, 0.0]; 200], end: false };
    let mut drawn = 0;
    while r.draw(&full, "me").is_ok() {
        drawn += 200;
    }
    assert_eq!(drawn, MAX_KEPT_POINTS);
    r.stop();
    again.stop();
}

#[test]
fn pages_hear_who_is_in_the_room() {
    let r = room(1);
    let mut page = subscribe(&r.hub, false);
    let w = r.join("me", Some("coach"), None, true);
    let _v = r.join("you", None, None, true);
    let _overlay = r.join("cast", None, None, false);
    r.set_admin("me", 2, true).unwrap();
    drop(w);
    let people: Vec<_> = page.try_iter().filter(|l| l.contains(r#""type":"people""#)).collect();
    assert_eq!(
        &*people[people.len() - 1],
        r#"{"people":[{"admin":true,"id":2,"name":"Guest 2","owner":false,"signed":false}],"type":"people"}"#
    );
    assert!(r.is_admin("you"));
    r.stop();
}

#[test]
fn the_view_reaches_pages_that_join_later() {
    let r = room(1);
    r.set_view(&ViewPost { view: View::Follow { player: 4, w: None, h: None }, take: true, page: "a".into() }, "me").unwrap();
    let later: Vec<_> = subscribe(&r.hub, false).try_iter().filter(|l| l.contains(r#""type":"view""#)).collect();
    assert_eq!(&*later[0], r#"{"by":1,"mode":"follow","page":"a","player":4,"type":"view"}"#);
    let zoomed = View::Follow { player: 4, w: Some(3000.0), h: Some(2000.0) };
    r.set_view(&ViewPost { view: zoomed, take: false, page: "a".into() }, "me").unwrap();
    let later: Vec<_> = subscribe(&r.hub, false).try_iter().filter(|l| l.contains(r#""type":"view""#)).collect();
    assert_eq!(&*later[0], r#"{"by":1,"h":2000.0,"mode":"follow","page":"a","player":4,"type":"view","w":3000.0}"#);
    let half = View::Follow { player: 4, w: Some(3000.0), h: None };
    assert!(r.set_view(&ViewPost { view: half, take: true, page: String::new() }, "me").is_err());
    let flat = View::Admin { cx: 0.0, cy: 0.0, w: 0.0, h: 10.0, rot: 0.0 };
    assert!(r.set_view(&ViewPost { view: flat, take: true, page: String::new() }, "me").is_err());
    r.stop();
}

#[test]
fn a_camera_moving_counts_only_while_the_view_is_of_its_kind() {
    let r = room(1);
    let post = |view, take, page: &str| ViewPost { view, take, page: page.into() };
    let mine = |x: f64| View::Admin { cx: x, cy: 0.0, w: 10.0, h: 10.0, rot: 0.0 };
    let latest = || subscribe(&r.hub, false).try_iter().find(|l| l.contains(r#""type":"view""#));
    r.set_view(&post(mine(1.0), false, "a"), "me").unwrap();
    assert!(latest().is_none(), "nobody chose a view yet");
    r.set_view(&post(mine(1.0), true, "a"), "me").unwrap();
    // Any admin's page moving it leads it from then on.
    r.set_view(&post(mine(2.0), false, "c"), "you").unwrap();
    assert!(latest().unwrap().contains(r#""page":"c""#));
    // A move sent before auto zoom was chosen does not bring the admin's view back.
    r.set_view(&post(View::Auto, true, "a"), "me").unwrap();
    r.set_view(&post(mine(3.0), false, "c"), "you").unwrap();
    assert_eq!(&*latest().unwrap(), r#"{"by":1,"mode":"auto","page":"a","type":"view"}"#);
    r.stop();
}

#[test]
fn a_room_plays_on_from_one_chunk_into_the_next() {
    // 0 to 15 s of lines, 0.5 s apart: two chunks, the second from 10 s.
    let mut lines = String::new();
    for tick in (0..=1000).step_by(33) {
        writeln!(lines, "{{\"type\":\"stalemate\",\"tick\":{}}}", tick + 1).unwrap();
    }
    let rec = Arc::new(Recording::read(lines.as_bytes(), "test").unwrap());
    assert!(rec.chunks() > 1);
    let r = Room::start("r".into(), "me", rec);
    let _w = r.join("me", None, None, true);
    r.control(&Control { seek: Some(9_600), speed: Some(4.0), ..Control::default() }).unwrap();
    until("the next chunk", || lock(&r.state).at > 10_500);
    assert!(!lock(&r.state).paused, "still playing");
    r.stop();
}

/// A live match's recording of `n` lines, 100 ms apart.
fn live(n: u64) -> Arc<Recording> {
    let rec = Arc::new(Recording::live());
    let text = r#"{"type":"stalemate","tick":5}"#;
    for i in 0..n {
        let mut stamped: stvtf::output::Stamped = serde_json::from_str(text).unwrap();
        stamped.time = Some(1_700_000_000_000 + i * 100);
        rec.push(&stamped, text).unwrap();
    }
    rec
}

#[test]
fn catching_up_with_a_live_match_plays_on_at_1x() {
    let r = Room::start("r".into(), "me", live(10));
    let _w = r.join("me", None, None, true);
    r.control(&Control { seek: Some(0), speed: Some(4.0), ..Control::default() }).unwrap();
    until("live again", || lock(&r.state).at >= 900);
    until("1x", || (lock(&r.state).speed - 1.0).abs() < f64::EPSILON);
    r.stop();
}

#[test]
fn a_relay_is_told_again_only_when_the_room_changes_course() {
    use stvtf::relay::{Camera, Want};
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);
    let sent = Want { demo: "a.dem".into(), tick: 1000, at: t0, paused: false, speed: 2.0, from_start: false, camera: None };
    // A second on at 2x, 15 ms a tick: 133 ticks on.
    let now = |tick, ms| Want { tick, at: at(ms), ..sent.clone() };
    assert!(on_course(&sent, &now(1133, 1000), 0.015));
    assert!(on_course(&sent, &now(1140, 1000), 0.015), "a snapshot off");
    assert!(!on_course(&sent, &now(1000, 1000), 0.015), "held still (a live match waiting)");
    assert!(!on_course(&sent, &now(5000, 1000), 0.015), "a seek");
    assert!(!on_course(&sent, &Want { paused: true, ..now(1133, 1000) }, 0.015));
    assert!(!on_course(&sent, &Want { camera: Some(Camera::Follow { player: 3 }), ..now(1133, 1000) }, 0.015));
    assert!(!on_course(&sent, &Want { demo: "b.dem".into(), ..now(1133, 1000) }, 0.015));
    let paused = Want { paused: true, ..sent.clone() };
    assert!(on_course(&paused, &Want { at: at(5000), ..paused.clone() }, 0.015));
}

/// A paused room plays no snapshots: the tick its relay follows comes from where it went.
#[test]
fn a_seek_while_paused_moves_what_the_relay_follows() {
    let mut lines = String::new();
    for tick in (4..=4000).step_by(4) {
        writeln!(lines, "{}", serde_json::to_string(&crate::matches::hub::tests::snapshot(tick, None, Vec::new())).unwrap()).unwrap();
    }
    let room = Room::start("r".into(), "me", Arc::new(Recording::read(lines.as_bytes(), "test").unwrap()));
    room.control(&Control { paused: Some(true), ..Control::default() }).unwrap();
    room.control(&Control { seek: Some(30_000), ..Control::default() }).unwrap();
    // 30 s at 15 ms a tick.
    until("the tick of the moment sought", || lock(&room.state).tick.is_some_and(|t| t.abs_diff(2000) <= 4));
    room.stop();
}

#[test]
fn only_listed_speeds_pass() {
    let r = room(1);
    assert!(r.control(&Control { speed: Some(3.0), ..Control::default() }).is_err());
    r.control(&Control { speed: Some(0.25), ..Control::default() }).unwrap();
    r.stop();
}

#[test]
fn a_room_behind_a_live_match_that_ended_skips_to_its_end() {
    let rec = live(300);
    let r = Room::start("r".into(), "me", rec.clone());
    let _w = r.join("me", None, None, true);
    r.control(&Control { seek: Some(1_000), ..Control::default() }).unwrap();
    until("rewound", || lock(&r.state).at < 2_000 && lock(&r.state).seek.is_none());
    rec.end();
    r.control(&Control { seek: Some(rec.length()), paused: Some(false), ..Control::default() }).unwrap();
    until("the end", || lock(&r.state).at == rec.length());
    r.stop();
}

/// A room on `cp_test`, whose geometry has a floor at 0 by x 0..512 and one at 200 by x 1000..1512.
pub(super) fn arc_room() -> (Arc<Room>, crate::testing::TempDir) {
    let dir = crate::testing::TempDir::new("arcs");
    let floor = |x: f64, z: f64| serde_json::json!({ "z": z, "p": [x, 0.0, x + 512.0, 0.0, x + 512.0, 512.0, x, 512.0] });
    let geometry = serde_json::json!({ "floors": [floor(0.0, 0.0), floor(1000.0, 200.0)], "bounds": [[0, 0, -100], [1600, 600, 2000]] });
    std::fs::write(crate::maps::cache::geometry_path(&dir, "cp_test"), geometry.to_string()).unwrap();
    let r = room(1);
    r.set_maps(dir.to_path_buf());
    lock(&r.hub).map = Some("cp_test".into());
    (r, dir)
}

#[test]
fn an_arc_is_kept_with_the_marker_and_cleared_with_it() {
    let (r, _dir) = arc_room();
    r.arc(&ArcDraw { from: [256.0, 256.0], to: [1256.0, 256.0] }, "me").unwrap();
    let marker = r.current_marker();
    let arc = marker[0].arc.as_ref().expect("an arc");
    assert_eq!(arc.len(), 17);
    assert_eq!((arc[0][2], arc[16][2]), (0.0, 200.0), "from the low floor to the high one");
    r.clear("me");
    assert!(r.current_marker().is_empty());
}

#[test]
fn an_arc_off_the_floors_is_refused() {
    let (r, _dir) = arc_room();
    let e = r.arc(&ArcDraw { from: [256.0, 256.0], to: [700.0, 256.0] }, "me").unwrap_err();
    assert_eq!(e.to_string(), "Pick a spot on a floor.");
    assert!(r.current_marker().is_empty());
}

#[test]
fn an_arc_too_short_is_refused() {
    let (r, _dir) = arc_room();
    let e = r.arc(&ArcDraw { from: [256.0, 256.0], to: [260.0, 256.0] }, "me").unwrap_err();
    assert_eq!(e.to_string(), "Too short for a jump.");
}

#[test]
fn an_arc_on_a_map_not_built_is_refused() {
    let r = room(1);
    let e = r.arc(&ArcDraw { from: [256.0, 256.0], to: [1256.0, 256.0] }, "me").unwrap_err();
    assert_eq!(e.to_string(), "The map is not ready yet.");
}

#[test]
fn a_marker_saved_before_arcs_reads_as_before() {
    let kept: Kept = serde_json::from_str(r#"{"stroke":1,"by":1,"points":[[0.0,0.0,0.0]]}"#).unwrap();
    assert_eq!(kept.arc, None);
}

#[test]
fn a_room_gives_its_relay_the_injected_voice_it_plays_and_no_other() {
    use stvtf::output::{PlayerId, Voice};
    let said = |injected: bool, pause: bool| {
        Line::Voice(Voice {
            tick: 1,
            player: Some(PlayerId(7)),
            steamid: "[U:1:5]".into(),
            rate: 24000,
            frames: vec!["aAEC".into(), "not base64".into()],
            injected,
            pause,
            team: None,
            name: None,
        })
    };
    let v = relay::relay_voice(&said(true, false)).expect("injected: the relay must send it");
    assert_eq!((v.user, v.steamid.as_str(), v.rate, v.frames), (Some(7), "[U:1:5]", 24000, vec![vec![0x68, 1, 2]]));
    assert!(relay::relay_voice(&said(false, false)).is_none(), "the demo's own voice is in the demo");
    assert!(relay::relay_voice(&said(true, true)).is_none(), "pause talk is not played");
}

#[test]
fn the_play_clock_counts_all_the_time_that_passes_not_only_the_waits() {
    use super::play::Clock;
    let t0 = Instant::now();
    let ms = Duration::from_millis;
    // Set down at 5 s into the match, at 1x: a thousand lines 15 ms apart, each wait a little
    // long and a little work between them, as it goes.
    let clock = Clock::new(t0, 5000, 1.0);
    let mut now = t0;
    for i in 1..=1000u64 {
        assert_eq!(clock.due(5000 + i * 15), t0 + ms(i * 15), "when a line is due does not move with the waits before it");
        now = clock.due(5000 + i * 15) + Duration::from_micros(700);
    }
    assert!(now > t0 + ms(15_000));
    assert_eq!(clock.at(t0 + ms(15_000)), 5000 + 15_000, "15 s on, to the millisecond");
    // At 2x, twice the match in the same time.
    let fast = Clock::new(t0, 0, 2.0);
    assert_eq!((fast.at(t0 + ms(500)), fast.due(1000)), (1000, t0 + ms(500)));
}

#[test]
fn who_leads_the_view_is_saved_as_by_page_and_kind() {
    let leader: Leader = serde_json::from_str(r#"[3,"main","follow"]"#).unwrap();
    assert_eq!(leader, Leader { by: 3, page: "main".into(), kind: "follow".into() });
    assert_eq!(serde_json::to_string(&leader).unwrap(), r#"[3,"main","follow"]"#);
}

#[test]
fn the_relays_camera_is_at_the_spot_an_admin_put_it_until_a_player_is_followed() {
    use stvtf::relay::Camera;

    use super::view::SpotPost;
    let r = room(1);
    let follow = |player| ViewPost { view: View::Follow { player, w: None, h: None }, take: true, page: "a".into() };
    r.set_view(&follow(4), "me").unwrap();
    assert_eq!(r.inner().relay_camera(), Some(Camera::Follow { player: 4 }));
    let at = SpotPost { pos: Some([0, 0, 1500]), aim: Some([0, 0, 400]), path: None };
    r.set_spot(&at).unwrap();
    let Some(Camera::Along(still)) = r.inner().relay_camera() else { panic!() };
    assert_eq!((still.steps.len(), still.steps[0].pos, still.steps[0].aim), (1, [0.0, 0.0, 1500.0], [0.0, 0.0, 400.0]));
    // Put at the same spot again, it is still the same camera.
    r.set_spot(&at).unwrap();
    assert_eq!(r.inner().relay_camera(), Some(Camera::Along(still.clone())));
    // The admin's own view moving is not a player chosen.
    r.set_view(&ViewPost { view: View::Follow { player: 4, w: Some(3000.0), h: Some(2000.0) }, take: false, page: "a".into() }, "me")
        .unwrap();
    assert_eq!(r.inner().relay_camera(), Some(Camera::Along(still)));
    let told = |r: &Room| subscribe(&r.hub, false).try_iter().find(|l| l.contains(r#""type":"camera""#)).unwrap();
    assert_eq!(&*told(&r), r#"{"aim":[0,0,400],"pos":[0,0,1500],"type":"camera"}"#);
    // A path sets it off; the same path given again sets it off anew.
    let rows = vec![[0.0, 0.0, 0.0, 1500.0, 0.0, 0.0, 400.0], [4.0, 500.0, 0.0, 1500.0, 0.0, 0.0, 400.0]];
    let along = SpotPost { path: Some(rows), ..at };
    r.set_spot(&along).unwrap();
    let Some(Camera::Along(first)) = r.inner().relay_camera() else { panic!() };
    assert_eq!(first.steps.len(), 2);
    // Set off from its spot: the pages are told `moving`, and told again when it is put back.
    assert_eq!(&*told(&r), r#"{"aim":[0,0,400],"moving":true,"pos":[0,0,1500],"type":"camera"}"#);
    std::thread::sleep(Duration::from_millis(2));
    r.set_spot(&along).unwrap();
    let Some(Camera::Along(again)) = r.inner().relay_camera() else { panic!() };
    assert!(again.id != first.id && again.steps == first.steps);
    r.set_spot(&at).unwrap();
    assert_eq!(&*told(&r), r#"{"aim":[0,0,400],"pos":[0,0,1500],"type":"camera"}"#);
    r.set_view(&follow(5), "me").unwrap();
    assert_eq!(r.inner().relay_camera(), Some(Camera::Follow { player: 5 }));
    assert_eq!(&*told(&r), r#"{"type":"camera"}"#);
    assert!(r.set_spot(&SpotPost { pos: Some([0, 0, 99_999]), aim: Some([0, 0, 400]), path: None }).is_err());
    assert!(r.set_spot(&SpotPost { path: Some(Vec::new()), ..SpotPost::default() }).is_err());
    assert!(r.set_spot(&SpotPost::default()).is_ok() && !r.leave_spot());
    r.stop();
}

#[test]
fn a_rooms_own_cameras_are_on_its_map_told_to_its_pages_and_saved_with_it() {
    let r = room(1);
    let placed = serde_json::from_str(r#"{"name":"Mid","pos":[0,0,900],"aim":[0,0,0]}"#).unwrap();
    assert_eq!(r.change_cameras(&placed).unwrap_err().to_string(), "No map yet.");
    lock(&r.hub).map = Some("cp_process_f12".into());
    r.change_cameras(&placed).unwrap();
    let line = r#"{"on":{"cp_process_f12":[{"aim":[0,0,0],"id":1,"name":"Mid","pos":[0,0,900]}]},"type":"cameras"}"#;
    assert_eq!(subscribe(&r.hub, false).try_iter().find(|l| l.contains(r#""type":"cameras""#)).as_deref(), Some(line));
    let saved = serde_json::to_value(r.saved()).unwrap();
    assert_eq!(saved["cameras"]["maps"]["cp_process_f12"]["cameras"][0]["name"], "Mid");
    r.change_cameras(&serde_json::from_str(r#"{"id":1,"remove":true}"#).unwrap()).unwrap();
    assert_eq!(r.inner().cameras.by_map()["cp_process_f12"], []);
    r.stop();
}
