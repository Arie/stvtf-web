use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime};

use stvtf::demo::Files;

use super::about::{Player, Speaker, Whom, about, catch_up};
use super::comms::{Built, By, SILENCE, Spoken, WhoNow, build, close_up, comms_key, pick, picks_file, slots_in, voice_of, voices_in};
use super::downloads::{Download, downloads};
use super::store::LiveDemos;
use super::sweep::sweep_kept;
use crate::matches::hub::tests::{player, snapshot};
use crate::matches::loads::Loads;
use crate::testing::{TempDir, server};

fn header(map: &str) -> Vec<u8> {
    stvtf::demo::Header {
        protocol: 24,
        server: String::new(),
        client: String::new(),
        map: map.into(),
        game: "tf".into(),
        seconds: 0.0,
        ticks: 0,
        frames: 0,
        signon_bytes: 0,
    }
    .bytes()
}

/// A connection's first frame, of `map` at `tick`, as a match's are: the server line, the demo
/// made, then the frame reaching the match's loads.
fn connect(demos: &LiveDemos, map: &str, tick: u32) {
    demos.note_line(&server(map));
    Write::write_all(&mut demos.create(map, tick).unwrap(), &header(map)).unwrap();
    demos.note_line(&snapshot(tick, None, Vec::new()));
}

/// Play up to `tick`.
fn play(demos: &LiveDemos, tick: u32) {
    demos.note_line(&snapshot(tick, None, Vec::new()));
}

#[test]
fn a_tick_is_found_in_the_demo_it_falls_in() {
    let dir = TempDir::new("live-demos");
    let demos = LiveDemos::new(&dir, "m");
    assert_eq!(demos.at(0, 5), None);
    connect(&demos, "cp_a", 100);
    play(&demos, 400);
    connect(&demos, "cp_a", 500);
    let (first, second) = (dir.join("live-m-0-100.dem"), dir.join("live-m-0-500.dem"));
    assert_eq!(demos.at(0, 50), Some(first.clone()), "before them all: the first");
    assert_eq!(demos.at(0, 499), Some(first.clone()));
    assert_eq!(demos.at(0, 500), Some(second.clone()));
    assert_eq!(demos.at(0, 9000), Some(second.clone()));
    assert_eq!(demos.at(1, 9000), None);
    // The next process finds them.
    assert_eq!(LiveDemos::new(&dir, "m").at(0, 9000), Some(second));
}

#[test]
fn each_load_has_its_demos_by_its_number() {
    let dir = TempDir::new("live-demos");
    let demos = LiveDemos::new(&dir, "m");
    connect(&demos, "cp_a", 100);
    play(&demos, 9000);
    connect(&demos, "cp_b", 10);
    play(&demos, 9000);
    connect(&demos, "cp_a", 20);
    assert_eq!(demos.at(0, 9000), Some(dir.join("live-m-0-100.dem")));
    assert_eq!(demos.at(1, 9000), Some(dir.join("live-m-1-10.dem")), "another map");
    assert_eq!(demos.at(2, 9000), Some(dir.join("live-m-2-20.dem")), "the same map again: its own");
    assert_eq!(demos.loads().latest(), 2);
    let next = LiveDemos::new(&dir, "m");
    assert_eq!((next.at(1, 25), next.at(2, 25)), (Some(dir.join("live-m-1-10.dem")), Some(dir.join("live-m-2-20.dem"))));
    assert_eq!(next.loads().would_be("cp_a", 30), 2, "the next process goes on from the latest");
    assert_eq!(next.loads().would_be("cp_b", 30), 3);
    demos.forget();
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
}

#[test]
fn another_map_with_its_ticks_going_on_is_another_load() {
    let dir = TempDir::new("live-demos");
    let demos = LiveDemos::new(&dir, "m");
    connect(&demos, "cp_a", 100);
    play(&demos, 9000);
    connect(&demos, "cp_b", 9100);
    assert_eq!(demos.at(1, 9100), Some(dir.join("live-m-1-9100.dem")));
}

#[test]
fn the_same_map_loaded_again_right_away_has_demos_of_its_own() {
    let dir = TempDir::new("live-demos");
    let demos = LiveDemos::new(&dir, "m");
    connect(&demos, "cp_a", 68);
    play(&demos, 9000);
    connect(&demos, "cp_a", 68);
    assert_eq!(demos.at(0, 100), Some(dir.join("live-m-0-68.dem")));
    assert_eq!(demos.at(1, 100), Some(dir.join("live-m-1-68.dem")), "ticks started over: another load");
    assert_eq!(std::fs::read(dir.join("live-m-0-68.dem")).unwrap(), header("cp_a"), "neither overwritten");
    play(&demos, 300);
    connect(&demos, "cp_a", 400);
    assert_eq!(demos.at(1, 500), Some(dir.join("live-m-1-400.dem")), "a reconnect: the same load");
    assert_eq!(demos.at(2, 500), None);
}

#[test]
fn a_frozen_frame_then_a_reconnect_is_one_load() {
    let dir = TempDir::new("live-demos");
    let demos = LiveDemos::new(&dir, "m");
    connect(&demos, "koth_a", 100);
    play(&demos, 35084);
    // The new map's first frame, frozen; the client drops and connects again.
    connect(&demos, "koth_a", 68);
    connect(&demos, "koth_a", 244);
    assert_eq!(demos.at(1, 100), Some(dir.join("live-m-1-68.dem")));
    assert_eq!(demos.at(1, 300), Some(dir.join("live-m-1-244.dem")));
    assert_eq!(demos.at(2, 300), None);
}

#[test]
fn a_demo_named_by_the_version_before_is_the_first_load() {
    let dir = TempDir::new("live-demos");
    std::fs::write(dir.join("live-m-100.dem"), header("cp_a")).unwrap();
    assert_eq!(LiveDemos::new(&dir, "m").at(0, 150), Some(dir.join("live-m-100.dem")));
}

/// Demos on disk, some named without a load, in this order in time: (name, map).
fn on_disk(dir: &Path, demos: &[(&str, &str)]) {
    let now = SystemTime::now();
    for (i, (name, map)) in demos.iter().enumerate() {
        let path = dir.join(name);
        std::fs::write(&path, header(map)).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(now - Duration::from_secs(300 - i as u64 * 10)).unwrap();
    }
}

/// The match's recording, resumed, is at load `n` of `map`.
fn resumed_at(n: usize, map: &str) -> Loads {
    Loads::resumed(n, Some(map.into()), Some(5000))
}

#[test]
fn demos_named_by_the_version_before_are_given_loads_by_their_order_in_time() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-193.dem", "cp_a"), ("live-m-210.dem", "cp_a"), ("live-m-69.dem", "cp_a")]);
    let demos = LiveDemos::new(&dir, "m");
    assert_eq!(demos.at(0, 205), Some(dir.join("live-m-193.dem")));
    assert_eq!(demos.at(0, 9000), Some(dir.join("live-m-210.dem")), "a reconnect: the same load");
    assert_eq!(demos.at(1, 9000), Some(dir.join("live-m-69.dem")), "a lower first tick: the next");
    assert_eq!(demos.loads().would_be("cp_a", 100), 1);
    // The recording resumed is at load 4: the newest are of it, those before of the one before.
    demos.go_on_from(resumed_at(4, "cp_a"));
    assert_eq!((demos.at(3, 9000), demos.at(4, 9000)), (Some(dir.join("live-m-210.dem")), Some(dir.join("live-m-69.dem"))));
    assert_eq!(demos.loads().latest(), 4);
}

#[test]
fn a_match_on_its_second_map_at_the_deploy_has_that_maps_demo_only() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-250.dem", "cp_b")]);
    let demos = LiveDemos::new(&dir, "m");
    demos.go_on_from(resumed_at(1, "cp_b"));
    assert_eq!((demos.at(1, 300), demos.at(0, 300)), (Some(dir.join("live-m-250.dem")), None));
}

#[test]
fn demos_of_earlier_maps_from_the_version_before_are_not_relayed() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-past-cp_a-68.dem", "cp_a"), ("kept-m-193.dem", "cp_a"), ("live-m-250.dem", "cp_b")]);
    std::fs::write(dir.join("kept-m-193.dem.voice"), "said\n").unwrap();
    let demos = LiveDemos::new(&dir, "m");
    demos.go_on_from(resumed_at(1, "cp_b"));
    assert_eq!((demos.at(1, 300), demos.at(0, 300)), (Some(dir.join("live-m-250.dem")), None));
    demos.forget();
    let mut left: Vec<String> = std::fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["kept-m-193.dem", "kept-m-193.dem.voice"], "the comms stay for downloading");
}

#[test]
fn a_reconnect_from_the_version_before_is_one_load() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-68.dem", "cp_b"), ("live-m-250.dem", "cp_b")]);
    let demos = LiveDemos::new(&dir, "m");
    demos.go_on_from(resumed_at(1, "cp_b"));
    assert_eq!((demos.at(1, 100), demos.at(1, 300)), (Some(dir.join("live-m-68.dem")), Some(dir.join("live-m-250.dem"))));
    assert_eq!(demos.at(0, 300), None);
}

#[test]
fn ticks_starting_over_before_the_deploy_are_the_load_before() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-250.dem", "cp_b"), ("live-m-68.dem", "cp_b")]);
    let demos = LiveDemos::new(&dir, "m");
    demos.go_on_from(resumed_at(2, "cp_b"));
    assert_eq!((demos.at(1, 300), demos.at(2, 300)), (Some(dir.join("live-m-250.dem")), Some(dir.join("live-m-68.dem"))));
}

#[test]
fn the_version_befores_demos_are_numbered_from_the_reconnect_after_the_deploy() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-250.dem", "cp_b"), ("live-m-1-9000.dem", "cp_b"), ("live-m-2-50.dem", "cp_c")]);
    let demos = LiveDemos::new(&dir, "m");
    assert_eq!(demos.at(1, 300), Some(dir.join("live-m-250.dem")), "a second restart");
    demos.go_on_from(resumed_at(2, "cp_c"));
    assert_eq!(demos.at(1, 300), Some(dir.join("live-m-250.dem")));
    assert_eq!(demos.at(2, 300), Some(dir.join("live-m-2-50.dem")));
}

#[test]
fn the_version_befores_demos_of_another_map_than_the_recordings_are_not_relayed() {
    let dir = TempDir::new("live-demos");
    on_disk(&dir, &[("live-m-250.dem", "cp_a")]);
    let demos = LiveDemos::new(&dir, "m");
    demos.go_on_from(resumed_at(1, "cp_b"));
    assert_eq!((demos.at(0, 300), demos.at(1, 300)), (None, None));
    demos.forget();
    assert!(!dir.join("live-m-250.dem").exists());
}

/// A demo of `map` with frames at these server ticks.
fn write_demo(file: File, map: &str, ticks: &[i32]) {
    let mut w = stvtf::demo::Writer::new(std::io::BufWriter::new(file), stvtf::demo::Header::parse(&header(map)).unwrap(), 0.015).unwrap();
    w.signon(b"signon").unwrap();
    for t in ticks {
        w.message(*t, b"game").unwrap();
    }
    w.finish().unwrap();
}

fn spoken(tick: u32) -> Spoken {
    Spoken { tick, by: By::Player { slot: 3, account: 5 }, frames: vec!["aA==".into()] }
}

#[test]
fn a_map_with_comms_is_kept_for_downloading_and_one_without_is_not() {
    let dir = TempDir::new("kept-demos");
    let demos = LiveDemos::new(&dir, "m");
    assert_eq!(downloads(&dir, "m"), []);
    demos.note_line(&server("cp_a"));
    write_demo(demos.create("cp_a", 100).unwrap(), "cp_a", &[100, 104, 110]);
    play(&demos, 100);
    demos.append_voice(&spoken(103));
    demos.append_voice(&spoken(108));
    let meta = std::fs::metadata(dir.join("live-m-0-100.dem")).unwrap();
    let live = Download { file: "0-100".into(), map: "cp_a".into(), bytes: meta.len(), seconds: 0, written: meta.modified().ok() };
    assert_eq!(downloads(&dir, "m"), std::slice::from_ref(&live), "while it is played, too");
    // The demo as TF2 plays it, the comms in it at their ticks.
    let Built { name, demo, .. } = build(&dir, "m", "0-100", &|_| None).unwrap();
    assert_eq!(name, "cp_a-comms-0-100.dem");
    let mut r = stvtf::demo::Reader::new(std::io::Cursor::new(&demo)).unwrap();
    assert_eq!((r.header.map.as_str(), r.header.frames), ("cp_a", 5), "three frames and two of voice");
    let mut ticks = Vec::new();
    while let stvtf::demo::Next::Packet(p) = r.next_packet().unwrap() {
        if let stvtf::demo::Packet::Message { tick, .. } = p {
            ticks.push(tick);
        }
    }
    // The first at its tick; the second, said 55 ms after that one ends, right behind it.
    assert_eq!(ticks, [0, 3, 4, 4, 10]);
    // The next load: this one's stays as it is, so a relay on it is not moved to another file.
    play(&demos, 110);
    demos.note_line(&server("cp_b"));
    write_demo(demos.create("cp_b", 10).unwrap(), "cp_b", &[10, 14]);
    play(&demos, 10);
    assert_eq!(demos.at(0, 105), Some(dir.join("live-m-0-100.dem")));
    assert_eq!(downloads(&dir, "m"), std::slice::from_ref(&live), "still there");
    assert!(build(&dir, "m", "0-100", &|_| None).is_ok());
    // The match gone, those with comms stay under another name; a demo nobody talked in does not.
    demos.forget();
    let kept = dir.join("kept-m-0-100.dem");
    assert!(kept.exists() && voice_of(&kept).exists() && !dir.join("live-m-0-100.dem").exists());
    assert_eq!(downloads(&dir, "m"), [live], "the match gone, its comms stay");
    assert!(!dir.join("live-m-1-10.dem").exists(), "the map nobody talked in is gone");
    assert!(
        build(&dir, "m", "1-10", &|_| None).is_err()
            && build(&dir, "other", "0-100", &|_| None).is_err()
            && build(&dir, "m", "../x", &|_| None).is_err()
    );
}

/// What a speaker said at `tick`: `frames` frames, the last of them Discord's silence if `stops`.
fn talk(tick: u32, frames: usize, stops: bool) -> Spoken {
    let mut frames = vec!["aA==".to_string(); frames];
    if stops {
        frames.push(SILENCE.into());
    }
    Spoken { tick, by: By::Player { slot: 3, account: 5 }, frames }
}

#[test]
fn speech_recorded_late_in_steps_is_put_back_to_back() {
    let ticks = |said: &[Spoken]| said.iter().map(|s| s.tick).collect::<Vec<_>>();
    // Three frames are 60 ms, four ticks: the second lot was recorded 60 ms late, the third on time
    // after that, so both go back to where the sound before them ends.
    let mut said = vec![talk(1000, 3, false), talk(1008, 3, false), talk(1012, 3, false)];
    close_up(&mut said, 0.015);
    assert_eq!(ticks(&said), [1000, 1004, 1008]);
    // One recorded before the sound ahead of it ends follows it too.
    let mut said = vec![talk(1000, 6, false), talk(1004, 3, false)];
    close_up(&mut said, 0.015);
    assert_eq!(ticks(&said), [1000, 1008]);
    // A pause stays: after the silence a speaker who stops sends, and any over 300 ms.
    let mut said = vec![talk(1000, 2, true), talk(1012, 3, false), talk(1040, 3, false)];
    close_up(&mut said, 0.015);
    assert_eq!(ticks(&said), [1000, 1012, 1040]);
    // Each speaker on their own.
    let other = |tick| Spoken { by: By::Voice { who: "discord:7".into(), name: None }, ..talk(tick, 3, false) };
    let mut said = vec![talk(1000, 3, false), other(1002), talk(1008, 3, false), other(1010)];
    close_up(&mut said, 0.015);
    assert_eq!(ticks(&said), [1000, 1002, 1004, 1006]);
}

#[test]
fn the_loads_dropped_by_the_recording_lose_their_demos_but_for_comms() {
    let dir = TempDir::new("kept-demos");
    let demos = LiveDemos::new(&dir, "m");
    connect(&demos, "cp_a", 100);
    demos.append_voice(&spoken(103));
    play(&demos, 9000);
    connect(&demos, "cp_b", 10);
    play(&demos, 9000);
    connect(&demos, "cp_c", 10);
    play(&demos, 9000);
    connect(&demos, "cp_c", 9100);
    let relayed = (demos.at(0, 100), demos.at(1, 100));
    assert_eq!(relayed, (Some(dir.join("live-m-0-100.dem")), Some(dir.join("live-m-1-10.dem"))), "the same files at the next load");
    demos.keep_from(2);
    let mut left: Vec<String> = std::fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["kept-m-0-100.dem", "kept-m-0-100.dem.voice", "kept-m.json", "live-m-2-10.dem", "live-m-2-9100.dem"]);
    assert_eq!((demos.at(0, 100), demos.at(1, 100)), (None, None));
    assert_eq!(demos.at(2, 9200), Some(dir.join("live-m-2-9100.dem")));
    // A restart finds the kept one as its load's demo again; the recording says it is gone.
    let next = LiveDemos::new(&dir, "m");
    assert_eq!(next.at(0, 100), Some(dir.join("kept-m-0-100.dem")));
    next.keep_from(2);
    assert!(dir.join("kept-m-0-100.dem").exists() && next.at(0, 100).is_none());
}

#[test]
fn kept_demos_go_when_old_or_over_the_budget_the_oldest_first() {
    let dir = TempDir::new("kept-sweep");
    let day = Duration::from_hours(24);
    let now = SystemTime::now();
    for (name, age) in [("kept-a-1.dem", 20), ("kept-b-1.dem", 3), ("kept-c-1.dem", 2), ("kept-d-1.dem", 1)] {
        for path in [dir.join(name), dir.join(format!("{name}.voice"))] {
            std::fs::write(&path, vec![0u8; 1000]).unwrap();
            File::options().write(true).open(&path).unwrap().set_modified(now - day * age).unwrap();
        }
    }
    std::fs::write(dir.join("live-x-1.dem"), b"not ours to sweep").unwrap();
    // Two weeks, and room for two demos with their comms.
    sweep_kept(&dir, day * 14, 4000);
    let mut left: Vec<String> = std::fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["kept-c-1.dem", "kept-c-1.dem.voice", "kept-d-1.dem", "kept-d-1.dem.voice", "live-x-1.dem"]);
}

#[test]
fn a_voice_that_was_no_players_is_the_players_it_is_said_to_be_when_the_demo_is_built() {
    let dir = TempDir::new("unmatched-voice");
    let demo = dir.join("kept-m-0-1.dem");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem"), &demo).unwrap();
    // Someone playing in it, a while in.
    let slots = slots_in(&std::fs::read(&demo).unwrap());
    let (tick, players) = slots.iter().rev().find(|(_, p)| !p.is_empty()).expect("players in the demo");
    let (account, slot) = players[0];
    let said = |who: &str| Spoken { tick: *tick, by: By::Voice { who: who.into(), name: Some("kx2".into()) }, frames: vec!["aA==".into()] };
    let lines: Vec<String> = [said("discord:77"), said("discord:78")].iter().map(|s| serde_json::to_string(s).unwrap()).collect();
    assert_eq!(lines[0], format!(r#"{{"tick":{tick},"who":"discord:77","name":"kx2","frames":["aA=="]}}"#));
    std::fs::write(voice_of(&demo), lines.join("\n") + "\n").unwrap();
    let nobodys = |who: WhoNow| build(&dir, "m", "0-1", who).unwrap().nobodys.into_iter().map(|v| (v.steamid, v.name)).collect::<Vec<_>>();
    let voices = |who: WhoNow| {
        let built = build(&dir, "m", "0-1", who).unwrap().demo;
        let mut voices = Vec::new();
        stvtf::decode::demo_file(&built, 0.0, &mut |line| {
            if let stvtf::Line::Voice(v) = line {
                voices.push(v.steamid);
            }
        })
        .unwrap();
        voices
    };
    assert_eq!(voices(&|_| None), Vec::<String>::new(), "nobody's still: not in it");
    let now = |who: &str| (who == "discord:77").then_some(account);
    assert_eq!(voices(&now), [format!("[U:1:{account}]")], "theirs, on slot {slot}");
    // Not someone who was not playing then.
    assert_eq!(voices(&|_| Some(account + 1_000_000)), Vec::<String>::new());
    // Nobody's still: lines of their own, by the name they talked under.
    let kx2 = |who: &str| (who.to_string(), Some("kx2".to_string()));
    assert_eq!(nobodys(&|_| None), [kx2("discord:77"), kx2("discord:78")]);
    assert_eq!(nobodys(&now), [kx2("discord:78")]);
    assert_eq!(voices_in(&dir, "m", "0-1"), [("discord:77".to_string(), "kx2".to_string()), ("discord:78".to_string(), "kx2".to_string())]);
    // What is said of this demo's voices holds for it, whatever is known elsewhere.
    pick(&dir, "m", "0-1", "discord:78", Some(&format!("[U:1:{account}]"))).unwrap();
    pick(&dir, "m", "0-1", "discord:77", None).unwrap();
    assert_eq!(nobodys(&now), [kx2("discord:77")], "77 nobody here, 78 the player");
    assert!(pick(&dir, "m", "9-9", "discord:78", None).is_err(), "no such demo");
    std::fs::remove_file(picks_file(&dir, "m", "0-1")).unwrap();
    // Said to be another, it is another demo to play.
    assert_ne!(comms_key(&dir, "m", "0-1", &|_| None), comms_key(&dir, "m", "0-1", &now));
    assert_eq!(comms_key(&dir, "m", "0-1", &now), comms_key(&dir, "m", "0-1", &now));
}

#[test]
fn whose_a_matchs_comms_are_is_written_down_from_the_first_word_said() {
    let dir = TempDir::new("about");
    // Started by the one with account 3.
    let demos = LiveDemos::started_by(&dir, "m", Some("76561197960265731".into()));
    let playing = |tick: u32, players: &[(u32, &str)]| {
        let players = players.iter().map(|(account, name)| stvtf::output::Player {
            steamid: format!("[U:1:{account}]"),
            ..player(1, name, stvtf::output::Team::Red)
        });
        demos.note_line(&snapshot(tick, None, players.collect()));
    };
    demos.note_line(&server("cp_a"));
    write_demo(demos.create("cp_a", 100).unwrap(), "cp_a", &[100, 104]);
    playing(100, &[(5, "scout"), (6, "medic")]);
    assert_eq!(about(&dir, "m"), None, "nobody talked: nothing to keep");
    demos.append_voice(&spoken(103));
    let known = about(&dir, "m").unwrap();
    assert_eq!(known.owner.as_deref(), Some("76561197960265731"));
    assert_eq!(known.speakers, [Speaker { whom: Whom::Account { account: 5 }, name: String::new() }]);
    let mut players = known.players.clone();
    players.sort_by_key(|p| p.account);
    assert_eq!(players, [Player { account: 5, name: "scout".into() }, Player { account: 6, name: "medic".into() }]);
    // Someone who is no player talks, and a player joins later.
    let coach = Spoken { tick: 104, by: By::Voice { who: "discord:77".into(), name: Some("coach".into()) }, frames: vec!["aA==".into()] };
    demos.append_voice(&coach);
    demos.append_voice(&coach);
    playing(110, &[(5, "scout"), (7, "sub")]);
    let known = about(&dir, "m").unwrap();
    assert_eq!(known.speakers.len(), 2, "each speaker once");
    let mut names = known.names();
    names.sort_unstable();
    assert_eq!(names, ["coach", "medic", "scout", "sub"]);
    // It is the match of who started it and who talked in it, not of the others who played.
    assert!(known.of(3, &|_| None) && known.of(5, &|_| None) && ![6, 7, 8].iter().any(|a| known.of(*a, &|_| None)));
    assert!([5, 6, 7].iter().all(|a| known.played(*a)) && !known.played(8));
    assert!(known.of(8, &|who| (who == "discord:77").then_some(8)), "the coach, once known as a player");
    assert!(known.started_by("76561197960265731") && !known.started_by("76561197960265733"));
    // Listed for who started it alone; with nobody known to have, for those who talked in it.
    let listed =
        |known: &super::About, account: u32| known.listed_for(&(76_561_197_960_265_728 + u64::from(account)).to_string(), Some(account));
    assert!(listed(&known, 3) && !listed(&known, 5) && !listed(&known, 6));
    let mut unowned = known.clone();
    unowned.owner = None;
    assert!(listed(&unowned, 5) && !listed(&unowned, 3) && !listed(&unowned, 6));
    assert!(!unowned.listed_for("organiser", None));
    // The next process goes on from it.
    let next = LiveDemos::started_by(&dir, "m", None);
    next.append_voice(&spoken(105));
    next.note_line(&snapshot(
        120,
        None,
        vec![stvtf::output::Player { steamid: "[U:1:9]".into(), ..player(1, "late", stvtf::output::Team::Blue) }],
    ));
    let known = about(&dir, "m").unwrap();
    assert!(known.started_by("76561197960265731") && known.speakers.len() == 2 && known.played(9) && known.played(6));
    // Kept with the demos, and gone with the last of them.
    next.forget();
    let day = Duration::from_hours(24);
    sweep_kept(&dir, day, 1 << 30);
    assert!(dir.join("kept-m-0-100.dem").exists() && about(&dir, "m").is_some());
    std::fs::remove_file(dir.join("kept-m-0-100.dem")).unwrap();
    sweep_kept(&dir, day, 1 << 30);
    assert_eq!(about(&dir, "m"), None);
}

#[test]
fn a_match_kept_before_it_was_written_down_whose_it_is_gets_that_from_its_files() {
    let dir = TempDir::new("about-before");
    let demo = dir.join("kept-m-0-1.dem");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem"), &demo).unwrap();
    let slots = slots_in(&std::fs::read(&demo).unwrap());
    let (tick, players) = slots.iter().rev().find(|(_, p)| p.len() > 1).expect("players in the demo");
    let ((talker, slot), (silent, _)) = (players[0], players[1]);
    let said = [
        Spoken { tick: *tick, by: By::Player { slot, account: talker }, frames: vec!["aA==".into()] },
        Spoken { tick: *tick, by: By::Voice { who: "discord:77".into(), name: Some("kx2".into()) }, frames: vec!["aA==".into()] },
    ];
    let lines: Vec<String> = said.iter().map(|s| serde_json::to_string(s).unwrap()).collect();
    std::fs::write(voice_of(&demo), lines.join("\n") + "\n").unwrap();
    // A demo nobody talked in, of another match: none of this is said of it.
    std::fs::copy(&demo, dir.join("live-x-0-1.dem")).unwrap();
    catch_up(&dir);
    assert_eq!(about(&dir, "x"), None);
    let known = about(&dir, "m").unwrap();
    assert_eq!(known.owner, None, "who started it is nowhere on disk");
    assert_eq!(known.speakers.len(), 2);
    assert!(known.heard(talker, &|_| None) && !known.heard(silent, &|_| None));
    assert!(known.played(silent) && !known.of(silent, &|_| None), "who played in it, from the demo");
    assert!(known.players.iter().all(|p| !p.name.is_empty()) && known.names().contains(&"kx2"));
    // Its demos are read once.
    let written = std::fs::read(dir.join("kept-m.json")).unwrap();
    assert!(String::from_utf8_lossy(&written).contains(r#""complete":true"#));
    catch_up(&dir);
    assert_eq!(std::fs::read(dir.join("kept-m.json")).unwrap(), written);
    // A voice said to be a player makes it that player's match too, until said otherwise.
    assert!(!known.of(4_000_000_000, &|_| None));
    pick(&dir, "m", "0-1", "discord:77", Some("[U:1:4000000000]")).unwrap();
    let known = about(&dir, "m").unwrap();
    assert!(known.of(4_000_000_000, &|_| None) && known.played(silent));
    assert!(known.listed_for("7", Some(4_000_000_000)), "picked in this match: listed for them");
    let elsewhere = |who: &str| (who == "discord:77").then_some(9);
    assert!(known.heard(9, &elsewhere) && !known.listed_for("7", Some(9)), "not by what is known of a voice elsewhere");
    pick(&dir, "m", "0-1", "discord:77", None).unwrap();
    assert!(!about(&dir, "m").unwrap().of(4_000_000_000, &|_| None));
}
