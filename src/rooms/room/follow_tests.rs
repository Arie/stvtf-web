//! An admin's moves, and following again: the page's Live on a map that is over.
use serde_json::Value;
use stvtf::relay::Camera;

use super::move_tests::{decided, live_room_at_live_on, on_map, push_server, push_snapshot};
use super::part::MapChoice;
use super::part_tests::{OLD_SAVED_ROOM, playback, push, settle};
use super::play::Control;
use super::state::Room;
use super::stream_tests::a_pass;
use super::tests::until;
use super::view::{SpotPost, View, ViewPost};
use crate::cameras::Spot;
use crate::matches::hub::subscribe;
use crate::matches::hub::tests::snapshot;
use crate::sync::lock;

#[test]
fn live_on_a_map_over_follows_again_and_the_room_goes_on_when_the_next_plays() {
    let (room, rec) = live_room_at_live_on("cp_a");
    push_server(&rec, "cp_b");
    assert!(decided(&room, 0));
    room.control(&Control { paused: Some(true), speed: Some(2.0), seek: Some(100) }).unwrap();
    assert!(!lock(&room.state).follows_live, "touched");
    room.move_to_map(&MapChoice { load: 0 }).unwrap();
    let last = rec.part(0).unwrap().last;
    until("at the end", || {
        let st = lock(&room.state);
        st.seek.is_none() && st.at == last
    });
    let st = lock(&room.state);
    assert_eq!((st.paused, st.speed, st.follows_live, st.load), (false, 1.0, true, 0));
    drop(st);
    push_snapshot(&rec, 50);
    on_map(&room, 1);
    room.stop();
}

#[test]
fn live_on_a_map_going_on_is_live() {
    let (room, rec) = live_room_at_live_on("cp_a");
    room.control(&Control { paused: Some(true), speed: Some(2.0), seek: Some(50) }).unwrap();
    room.move_to_map(&MapChoice { load: 0 }).unwrap();
    until("at live", || {
        let st = lock(&room.state);
        st.seek.is_none() && st.at == rec.length()
    });
    let st = lock(&room.state);
    assert_eq!((st.paused, st.speed, st.follows_live, st.load), (false, 1.0, false, 0));
    drop(st);
    room.stop();
}

#[test]
fn a_map_with_no_play_is_no_map_to_go_to() {
    let (room, rec) = live_room_at_live_on("cp_a");
    push_server(&rec, "cp_b");
    push(&rec, &snapshot(68, None, Vec::new()), rec.length() + 50);
    assert!(!rec.part(1).unwrap().ready);
    assert_eq!(room.move_to_map(&MapChoice { load: 1 }).unwrap_err().to_string(), "Map gone");
    assert_eq!(lock(&room.state).load, 0);
    room.stop();
}

/// The last view line the room told its pages.
fn view_line(room: &Room) -> Value {
    let lines: Vec<Value> = subscribe(&room.hub, false).try_iter().map(|l| serde_json::from_str(&l).unwrap()).collect();
    lines.into_iter().rfind(|l| l["type"] == "view").expect("a view line")
}

#[test]
fn a_room_that_moves_stops_following_a_player_and_goes_back_to_the_view_before() {
    let (room, rec) = live_room_at_live_on("cp_a");
    room.set_view(&ViewPost { view: View::Auto, take: true, page: "a".into() }, "me").unwrap();
    room.set_view(&ViewPost { view: View::Follow { player: 4, w: None, h: None }, take: true, page: "a".into() }, "me").unwrap();
    assert_eq!(room.inner().camera, Some(4));
    push_server(&rec, "cp_b");
    assert!(decided(&room, 0), "a view chosen before the map ended does not count");
    push_snapshot(&rec, 50);
    on_map(&room, 1);
    settle(&room);
    let v = view_line(&room);
    assert_eq!((v["mode"].as_str(), v["page"].as_str()), (Some("auto"), Some("a")));
    assert_eq!(room.inner().camera, None);
    // An admin's move too; none chosen before: free.
    room.set_view(&ViewPost { view: View::Follow { player: 4, w: None, h: None }, take: true, page: "b".into() }, "me").unwrap();
    room.set_view(&ViewPost { view: View::Free, take: true, page: "b".into() }, "me").unwrap();
    room.set_view(&ViewPost { view: View::Follow { player: 5, w: None, h: None }, take: true, page: "b".into() }, "me").unwrap();
    room.move_to_map(&MapChoice { load: 0 }).unwrap();
    on_map(&room, 0);
    settle(&room);
    assert_eq!((view_line(&room)["mode"].as_str(), room.inner().camera), (Some("free"), None));
    room.stop();
}

/// A room saved at the end of a map over, following, with nothing of whether that was decided,
/// picked up in the gap.
#[test]
fn a_room_saved_in_the_gap_with_nothing_decided_opens_and_decides_where_it_is() {
    let (room, rec) = live_room_at_live_on("cp_a");
    push_server(&rec, "cp_b");
    room.stop();
    let last = rec.part(0).unwrap().last;
    let mut saved: Value = serde_json::from_str(OLD_SAVED_ROOM).unwrap();
    (saved["part"], saved["at"], saved["paused"], saved["follows"]) = (0.into(), last.into(), false.into(), true.into());
    let again = Room::restore("r".into(), serde_json::from_value(saved).unwrap(), rec.clone());
    assert!(decided(&again, 0), "at the end, playing: it follows");
    a_pass(&again);
    assert_eq!(playback(&again)["load"].as_u64(), Some(0));
    push_snapshot(&rec, 50);
    on_map(&again, 1);
    again.stop();
}

#[test]
fn live_on_a_map_over_with_the_next_playing_goes_there_at_once() {
    let (room, rec) = live_room_at_live_on("cp_a");
    push_server(&rec, "cp_b");
    assert!(decided(&room, 0));
    room.clear("me");
    push_snapshot(&rec, 50);
    a_pass(&room);
    assert_eq!(lock(&room.state).load, 0, "touched: it waits");
    let mut page = subscribe(&room.hub, false);
    let _joined: Vec<_> = page.try_iter().collect();
    room.move_to_map(&MapChoice { load: 0 }).unwrap();
    on_map(&room, 1);
    settle(&room);
    let seeks = page.try_iter().filter(|l| l.contains(r#""type":"seek""#)).count();
    assert_eq!(seeks, 1, "one move, not to the old map's end first");
    room.stop();
}

/// The next process picks a room up with the relay's camera where it was: on the player followed,
/// at its spot, or at the end of the path it was on.
#[test]
fn a_room_picked_up_keeps_the_relay_camera() {
    let picked_up = |room: &std::sync::Arc<Room>, rec| {
        let saved = serde_json::to_string(&room.saved()).unwrap();
        room.stop();
        Room::restore("r".into(), serde_json::from_str(&saved).unwrap(), rec)
    };
    let (room, rec) = live_room_at_live_on("cp_a");
    let follow = ViewPost { view: View::Follow { player: 4, w: None, h: None }, take: true, page: "a".into() };
    room.set_view(&follow, "me").unwrap();
    let again = picked_up(&room, rec.clone());
    assert_eq!(again.inner().relay_camera(), Some(Camera::Follow { player: 4 }));

    again.set_spot(&SpotPost { pos: Some([10, 20, 30]), aim: Some([40, 50, 60]), path: None }).unwrap();
    let again = picked_up(&again, rec.clone());
    let at = again.inner().spot.as_ref().map(|s| s.spot);
    assert_eq!(at, Some(Spot { pos: [10, 20, 30], aim: [40, 50, 60] }), "at its spot, not on the player");

    let path = vec![[0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0], [5.0, 100.0, 200.0, 300.0, 400.0, 500.0, 600.0]];
    again.set_spot(&SpotPost { pos: Some([10, 20, 30]), aim: Some([40, 50, 60]), path: Some(path) }).unwrap();
    let again = picked_up(&again, rec.clone());
    let at = again.inner().spot.as_ref().map(|s| s.spot);
    assert_eq!(at, Some(Spot { pos: [100, 200, 300], aim: [400, 500, 600] }), "where its path ends");

    again.set_spot(&SpotPost::default()).unwrap();
    again.set_view(&ViewPost { view: View::Free, take: true, page: "a".into() }, "me").unwrap();
    let again = picked_up(&again, rec);
    assert_eq!(again.inner().relay_camera(), None, "with the director");
    again.stop();
}
