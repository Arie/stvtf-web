use serde_json::Value;
use stvtf::output::{self, PlayerId, Team};

use super::*;
use crate::testing::{script, server};

/// The types of the lines queued for a page.
pub(crate) fn types(rx: &mut Page) -> Vec<String> {
    rx.try_iter().map(|l| serde_json::from_str::<Value>(&l).unwrap()["type"].as_str().unwrap().to_string()).collect()
}

pub(crate) fn player(id: u16, name: &str, team: Team) -> output::Player {
    output::Player {
        id: PlayerId(id),
        ent: u32::from(id),
        name: name.to_string(),
        steamid: "BOT".to_string(),
        team,
        class: Class::Scout,
        alive: true,
        hp: 125,
        max_hp: 125,
        pos: Some([0.0; 3]),
        yaw: Some(0.0),
        pitch: Some(0.0),
        uber: 0,
        ping: 0,
        conds: Vec::new(),
        ubered: None,
        medigun: None,
        weapon: None,
        flames: None,
        respawn: None,
        score: None,
        carrying: None,
    }
}

pub(crate) fn snapshot(tick: u32, round_time: Option<f64>, players: Vec<output::Player>) -> Line {
    Line::Snapshot(output::Snapshot {
        tick,
        players,
        projectiles: Vec::new(),
        buildings: Vec::new(),
        objectives: Vec::new(),
        round: Round::Running,
        round_time,
        time_left: None,
        win_limit: None,
        match_time: None,
        score: Score { red: 0, blue: 0 },
        captures: None,
        points: None,
        mvm: None,
        timers: Vec::new(),
        stopwatch: None,
    })
}

fn kill(tick: u32, attacker: u16, victim: u16) -> Line {
    Line::Kill(output::Kill {
        tick,
        victim: PlayerId(victim),
        attacker: Some(PlayerId(attacker)),
        assister: None,
        weapon: "scattergun".to_string(),
        crit: false,
        headshot: false,
        backstab: false,
        suicide: false,
        dominated: false,
        revenge: false,
        feign: false,
        airborne: false,
        victim_pos: None,
        attacker_pos: None,
    })
}

#[test]
fn the_feed_keeps_names_of_players_who_left() {
    let hub = SharedHub::default();
    publish(&hub, &snapshot(1, None, vec![player(3, "can of tuna", Team::Red), player(4, "silvo", Team::Blue)]));
    publish(&hub, &kill(2, 3, 4));
    let cap = output::PointCaptured { tick: 3, point: 0, name: "#cp".to_string(), team: Team::Red, cappers: vec![Some(PlayerId(3))] };
    publish(&hub, &Line::PointCaptured(cap));
    publish(&hub, &snapshot(4, None, Vec::new()));
    let lines: Vec<Value> = subscribe(&hub, false).try_iter().map(|l| serde_json::from_str(&l).unwrap()).collect();
    let kill = lines.iter().find(|l| l["type"] == "kill").unwrap();
    assert_eq!(kill["names"]["3"]["name"], "can of tuna");
    assert_eq!(kill["names"]["4"]["team"], "blue");
    let cap = lines.iter().find(|l| l["type"] == "point_captured").unwrap();
    assert_eq!(cap["names"]["3"]["name"], "can of tuna");
}

#[test]
fn history_entries_are_the_line_with_names_and_time_into_the_round() {
    let hub = SharedHub::default();
    publish(&hub, &snapshot(1000, Some(30.0), vec![player(3, "can of tuna", Team::Red)]));
    publish(&hub, &kill(1200, 3, 9));
    let past: Value = serde_json::from_str(&hub.lock().unwrap().history[0]).unwrap();
    let mut expected = serde_json::to_value(kill(1200, 3, 9)).unwrap();
    expected["history"] = true.into();
    expected["names"] = serde_json::json!({"3": {"name": "can of tuna", "team": "red"}});
    expected["at"] = 33.0.into();
    assert_eq!(past, expected);
}

#[test]
fn the_summary_follows_the_latest_snapshot_and_map() {
    let hub = SharedHub::default();
    publish(&hub, &server("cp_process_f12"));
    publish(&hub, &snapshot(1, Some(12.0), vec![player(3, "can of tuna", Team::Red), player(4, "silvo", Team::Blue)]));
    let summary = hub.lock().unwrap().summary();
    assert_eq!(summary.hostname.as_deref(), Some("SourceTV"));
    let snapshot = summary.snapshot.unwrap();
    assert_eq!((snapshot.round, snapshot.round_time, snapshot.players.len()), (Round::Running, Some(12.0), 2));
    assert_eq!(snapshot.players[0].name, "can of tuna");
    assert!(hub.lock().unwrap().data_age().is_some());
    publish(&hub, &server("koth_product_final"));
    assert!(hub.lock().unwrap().summary().snapshot.is_none(), "a new map starts empty");
}

#[test]
fn a_page_opened_late_hears_how_old_the_data_is() {
    let hub = SharedHub::default();
    publish(&hub, &snapshot(1, None, Vec::new()));
    let last: Value = serde_json::from_str(&subscribe(&hub, false).try_iter().last().unwrap()).unwrap();
    assert_eq!(last["type"], "data_age");
    assert!(last["ms"].as_u64().is_some_and(|ms| ms < 1000), "{last}");
}

#[test]
fn a_restored_hub_reprimes_its_pages() {
    let hub = SharedHub::default();
    publish(&hub, &server("cp_process_f12"));
    publish(&hub, &kill(2, 3, 4));
    let saved = hub.lock().unwrap().checkpoint();
    let mut page = subscribe(&hub, false);
    publish(&hub, &kill(3, 4, 3));
    page.try_iter().count();
    restore(&hub, saved);
    assert_eq!(types(&mut page), ["seek", "server", "kill", "data_age"]);
    assert_eq!(hub.lock().unwrap().history.len(), 1);
}

#[test]
fn pages_hear_the_playback_on_join_and_on_change() {
    let hub = SharedHub::default();
    let mut early = subscribe(&hub, false);
    announce(&hub, "playback", &r#"{"type":"playback"}"#.into());
    announce(&hub, "people", &r#"{"type":"people"}"#.into());
    announce(&hub, "playback", &r#"{"type":"playback"}"#.into());
    assert_eq!(types(&mut early), ["playback", "people", "playback"]);
    assert_eq!(types(&mut subscribe(&hub, false)), ["people", "playback"], "the latest of each");
}

#[test]
fn detail_lines_reach_only_detail_clients() {
    let hub = SharedHub::default();
    let (mut plain, mut detail) = (subscribe(&hub, false), subscribe(&hub, true));
    let heal = output::Heal { tick: 1, patient: PlayerId(4), healer: Some(PlayerId(3)), amount: 20, source: output::HealSource::Medigun };
    publish(&hub, &Line::Heal(heal));
    publish(&hub, &kill(2, 3, 4));
    assert_eq!(types(&mut plain), ["kill"]);
    assert_eq!(types(&mut detail), ["heal", "kill"]);
    assert_eq!(hub.lock().unwrap().history.len(), 1);
    assert_eq!(types(&mut subscribe(&hub, true)), ["kill"], "detail is not replayed");
}

#[test]
fn voice_reaches_only_pages_that_asked_and_is_not_kept() {
    let hub = SharedHub::default();
    let (mut plain, mut detail, mut voice) = (subscribe(&hub, false), subscribe(&hub, true), subscribe_to(&hub, false, true));
    let said = output::Voice {
        tick: 1,
        player: None,
        steamid: "[U:1:2]".into(),
        rate: 24000,
        frames: vec!["aA==".into()],
        injected: false,
        pause: false,
        team: None,
        name: None,
    };
    // Twice at once: one `talking` line.
    publish(&hub, &Line::Voice(said.clone()));
    publish(&hub, &Line::Voice(said));
    publish(&hub, &kill(2, 3, 4));
    assert_eq!(types(&mut plain), ["talking", "kill"]);
    assert_eq!(types(&mut detail), ["talking", "kill"], "detail is not voice");
    assert_eq!(types(&mut voice), ["voice", "voice", "kill"]);
    assert_eq!(types(&mut subscribe_to(&hub, false, true)), ["kill"], "voice is not replayed");
}

#[test]
fn pass_time_goals_are_kept_and_ball_pickups_are_detail() {
    let hub = SharedHub::default();
    publish(&hub, &snapshot(1, None, vec![player(3, "can of tuna", Team::Red)]));
    let (mut plain, mut detail) = (subscribe(&hub, false), subscribe(&hub, true));
    // What a page joining gets first: the snapshot and its age.
    assert_eq!((plain.try_iter().count(), detail.try_iter().count()), (2, 2));
    publish(&hub, &Line::PassGet(output::PassGet { tick: 2, player: PlayerId(3) }));
    let goal = output::PassScore { tick: 3, scorer: PlayerId(3), assister: None, points: 1 };
    publish(&hub, &Line::PassScore(goal));
    // High-volume lines the page draws nothing for only go to pages that ask for detail.
    let hit =
        output::NpcDamage { tick: 4, id: 700, attacker: Some(PlayerId(3)), amount: 20, health: 130, crit: false, weapon_id: 18, boss: 0 };
    publish(&hub, &Line::NpcDamage(hit));
    assert_eq!(types(&mut plain), ["pass_score"]);
    assert_eq!(types(&mut detail), ["pass_get", "pass_score", "npc_damage"]);
    let kept: Value = serde_json::from_str(hub.lock().unwrap().history.back().unwrap()).unwrap();
    assert_eq!((kept["type"].as_str(), &kept["names"]["3"]["name"]), (Some("pass_score"), &Value::from("can of tuna")));
}

#[test]
fn pages_hear_a_watch_and_why_it_gave_up() {
    let hub = SharedHub::default();
    let mut page = subscribe(&hub, false);
    script("hub-gives-up", vec![server("cp_process_f12")], Some("wrong password"));
    let result = watch_into(&hub, "hub-gives-up", "tv", 20.0, None, &AtomicBool::new(false));
    assert_eq!(result.unwrap_err().to_string(), "wrong password");
    let lines: Vec<Value> = page.try_iter().map(|l| serde_json::from_str(&l).unwrap()).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["map"], "cp_process_f12");
    assert_eq!(lines[1]["type"], "status");
    assert!(lines[1].to_string().contains("wrong password"), "{}", lines[1]);
}

#[test]
fn a_watch_that_was_stopped_tells_the_pages_nothing() {
    let hub = SharedHub::default();
    let mut page = subscribe(&hub, false);
    assert!(watch_into(&hub, "hub-stopped", "tv", 20.0, None, &AtomicBool::new(true)).is_ok());
    assert_eq!(types(&mut page), Vec::<String>::new());
}

#[test]
fn a_map_change_forgets_the_match_so_far() {
    let hub = SharedHub::default();
    publish(&hub, &snapshot(1, None, vec![player(3, "can of tuna", Team::Red)]));
    publish(&hub, &kill(2, 3, 3));
    let before = hub.lock().unwrap().changes;
    publish(&hub, &Line::Status(Status::MapChange));
    assert_eq!(types(&mut subscribe(&hub, false)), ["status", "data_age"], "no snapshot or kill from the old map");
    assert!(hub.lock().unwrap().changes > before, "the emptied feed is saved");
    publish(&hub, &kill(3, 3, 3));
    let mut page = subscribe(&hub, false);
    let kill = page.try_iter().map(|l| serde_json::from_str::<Value>(&l).unwrap()).find(|l| l["type"] == "kill").unwrap();
    assert!(kill.get("names").is_none(), "names from the old map are gone: {kill}");
}

#[test]
fn only_a_new_map_starts_a_new_history() {
    let hub = SharedHub::default();
    publish(&hub, &server("cp_process_f12"));
    publish(&hub, &kill(1, 3, 4));
    let saved = hub.lock().unwrap().changes;
    publish(&hub, &server("cp_process_f12"));
    assert_eq!(hub.lock().unwrap().history.len(), 1, "a signon restart keeps it");
    assert_eq!(hub.lock().unwrap().changes, saved, "and has nothing new to save");
    publish(&hub, &server("cp_badlands"));
    assert!(hub.lock().unwrap().history.is_empty());
    assert_eq!(hub.lock().unwrap().map.as_deref(), Some("cp_badlands"));
}

#[test]
fn the_history_keeps_only_the_latest_lines() {
    let hub = SharedHub::default();
    for tick in 1..=HISTORY as u32 + 1 {
        publish(&hub, &kill(tick, 3, 4));
    }
    let h = hub.lock().unwrap();
    let tick = |l: &Arc<str>| serde_json::from_str::<Value>(l).unwrap()["tick"].as_u64().unwrap();
    assert_eq!(h.history.len(), HISTORY);
    assert_eq!(tick(h.history.front().unwrap()), 2, "the oldest went");
    assert_eq!(tick(h.history.back().unwrap()), HISTORY as u64 + 1);
}

#[test]
fn a_page_that_falls_behind_is_dropped_and_others_keep_going() {
    let hub = SharedHub::default();
    let (mut slow, mut fast) = (subscribe(&hub, false), subscribe(&hub, false));
    for tick in 1..=PAGE_QUEUE as u32 + 1 {
        publish(&hub, &snapshot(tick, None, Vec::new()));
        fast.try_iter().for_each(drop);
    }
    assert_eq!(hub.lock().unwrap().clients.len(), 1);
    assert_eq!(slow.try_iter().count(), PAGE_QUEUE, "what it had queued it can still read");
    assert!(slow.try_recv().is_err_and(|e| e == tokio::sync::mpsc::error::TryRecvError::Disconnected), "and then it reconnects");
    publish(&hub, &snapshot(PAGE_QUEUE as u32 + 2, None, Vec::new()));
    assert_eq!(fast.try_iter().count(), 1);
}

#[test]
fn a_recorder_that_falls_behind_is_not_dropped() {
    let hub = SharedHub::default();
    let recorder = subscribe_all(&hub);
    for tick in 1..=PAGE_QUEUE as u32 + 10 {
        publish(&hub, &snapshot(tick, None, Vec::new()));
    }
    assert_eq!(hub.lock().unwrap().clients.len(), 1);
    assert_eq!(recorder.try_iter().count(), PAGE_QUEUE + 10, "every line, once it is at them");
}

#[test]
fn a_page_that_left_is_forgotten() {
    let hub = SharedHub::default();
    drop(subscribe(&hub, false));
    publish(&hub, &snapshot(1, None, Vec::new()));
    assert!(hub.lock().unwrap().clients.is_empty());
}

/// `testdata/lines.jsonl` is what `app/` is tested with too: a line stvtf renames or gives
/// another shape fails here, and what the page does not read from it fails there.
#[test]
fn the_sample_lines_are_what_stvtf_sends() {
    let samples = include_str!("../../../testdata/lines.jsonl");
    for sample in samples.lines() {
        let line: Line = serde_json::from_str(sample).unwrap_or_else(|e| panic!("{sample}: {e}"));
        let written: Value = serde_json::to_value(&line).unwrap();
        assert_eq!(written, serde_json::from_str::<Value>(sample).unwrap());
        let page_only = matches!(line, Line::VoiceCommand(_) | Line::ServerText(_));
        assert_eq!(route(&line), if page_only { Route::Detail } else { Route::Feed }, "{sample}");
    }
}
