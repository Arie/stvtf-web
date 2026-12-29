//! Starting a match, its page and timeline, and its demos.

use super::*;
use crate::web::start::demostf_link;

#[test]
fn a_start_counts_against_a_steam_id_else_an_address() {
    let user = |streamer| token::User { uid: "765".into(), name: "n".into(), streamer };
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert_eq!(counted(None, Some("1"), ip("192.0.2.1")).as_deref(), Some("steam:1"));
    assert_eq!(counted(Some(&user(false)), None, ip("192.0.2.1")).as_deref(), Some("steam:765"));
    assert_eq!(counted(Some(&user(true)), Some("1"), ip("192.0.2.1")), None, "streamers count against nobody");
    assert_eq!(counted(None, None, ip("192.0.2.1")).as_deref(), Some("ip:192.0.2.1"));
    assert_eq!(counted(None, Some("1"), ip("127.0.0.1")), None, "this machine");
}

#[test]
fn start_links_carry_every_display_toggle() {
    let toggles = "names=0&facing=0&numbers=0&score=1&panel=0.5&rotate=auto&dot=14&ui=1.5&zoom=map&side=0&bg=geometry&bgopacity=0.4&health=0&projectiles=0&beams=0&buildings=0&shots=0&deaths=0\
                   &caps=0&heals=1&hits=1&marks=1&jumps=1&pickups=1&points=0&flow=1&loadout=0&effects=0";
    assert_eq!(start_view(&asks(&format!("view=overlay&{toggles}&x=y"))), format!("overlay?{toggles}"));
    assert_eq!(start_view(&asks("at=1:02:03")), "?t=1:02:03", "a moment, as the page's t");
    assert_eq!(start_view(&asks("at=1:2:3:4")), "");
}

#[test]
fn a_demo_not_playing_plays_again_for_whoever_is_signed_in() {
    let (app, key, _dir) = site_app();
    // Signed out: sign in, then back.
    let out = get(&app, "/w/d1531482/", "");
    assert!(out.starts_with("HTTP/1.1 303") && out.contains("Location: /signin?return=%2Fw%2Fd1531482%2F\r\n"), "{out}");
    let at = get(&app, "/w/d1531482/?t=12:34", "");
    assert!(at.contains("Location: /signin?return=%2Fw%2Fd1531482%2F%3Ft%3D12%3A34\r\n"), "the moment goes along: {at}");
    assert!(!get(&app, "/w/d1531482/?t=x%0d", "").contains("%3Ft"));
    let cookie = signed_in(&app, &key, r#"{"uid":"u7","name":"n","streamer":false}"#);
    let page = get(&app, "/w/d1531482/?t=12:34", &cookie);
    assert!(page.starts_with("HTTP/1.1 200") && page.contains(HTML), "{page}");
    let listed = serde_json::json!(sessions_of(&app).list());
    assert!(listed.as_array().unwrap().iter().any(|m| m["demo"] == 1_531_482 && m["owner"] == "u7"), "{listed}");
    sessions_of(&app).stop_all();
    assert!(get(&app, "/w/d1531482/events", "").starts_with("HTTP/1.1 404"), "only the page");
    assert!(get(&app, "/w/dx/", "").starts_with("HTTP/1.1 404"));
}

#[test]
fn a_match_page_has_a_timeline() {
    let (app, _dir) = demo_app();
    let deadline = Instant::now() + Duration::from_secs(5);
    let timeline = loop {
        let t = get(&app, "/w/demo/timeline", "");
        if t.starts_with("HTTP/1.1 200") {
            break t;
        }
        assert!(t.starts_with("HTTP/1.1 202") && Instant::now() < deadline, "{t}");
        // While it is read: nothing yet, or the timeline so far.
        assert!(t.ends_with("{}") || t.contains(r#""at":0,"length":"#), "{t}");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(timeline.contains(r#""length":750"#) && timeline.contains(r#""live":false"#), "{timeline}");
    assert!(get(&app, "/w/demo/marks?from=0", "").ends_with(r#"{"all":0,"marks":[]}"#));
    let sessions = sessions_of(&app);
    let m = sessions.open("192.0.2.1:27020 tv", None, None).unwrap();
    assert!(get(&app, &format!("/w/{}/timeline", m.id), "").contains(r#""live":true"#));
    sessions.stop_all();
}

#[test]
fn a_viewer_goes_back_on_their_own() {
    let (app, _dir) = demo_app();
    assert!(post(&app, "/w/demo/rewind", "", r#"{"at":0}"#).starts_with("HTTP/1.1 409"), "the timeline is not ready yet");
    while !get(&app, "/w/demo/timeline", "").starts_with("HTTP/1.1 200") {
        std::thread::sleep(Duration::from_millis(5));
    }
    let back = post(&app, "/w/demo/rewind", "", r#"{"at":500,"speed":2,"paused":true}"#);
    assert!(back.starts_with("HTTP/1.1 201") && back.contains("Set-Cookie: stvtf_guest="), "{back}");
    let page = page_of(&back);
    let cookie = cookie_of(&back);
    assert!(get(&app, &format!("{page}me"), &cookie).contains(r#""admin":true"#), "theirs to control");
    assert_eq!(app.rooms.shared_count(), 0, "not counted as a room");
    assert!(post(&app, "/w/demo/rewind", "", r#"{"at":"soon"}"#).starts_with("HTTP/1.1 422"));
}

#[test]
fn an_ended_live_match_is_at_its_end() {
    let app = app(Matches::Many(Sessions::new(false, 2, 20.0)));
    let sessions = sessions_of(&app);
    let m = sessions.open("192.0.2.1:27020 tv", None, None).unwrap();
    let rec = m.recording().unwrap();
    let stalemate = serde_json::from_str::<Line>(r#"{"type":"stalemate","tick":500}"#).unwrap();
    while rec.length() < 50 {
        publish(&m.hub, &stalemate);
        std::thread::sleep(Duration::from_millis(5));
    }
    // The match ended: no more lines come.
    rec.end();
    let timeline = get(&app, &format!("/w/{}/timeline", m.id), "");
    let at = format!(r#""at":{}"#, rec.length());
    assert!(timeline.contains(&at) && timeline.contains(r#""live":false"#), "{timeline}");
    sessions.stop_all();
}

#[test]
fn while_the_server_changes_map_the_timeline_is_of_the_map_just_played() {
    let app = app(Matches::Many(Sessions::new(false, 2, 20.0)));
    let sessions = sessions_of(&app);
    let m = sessions.open("192.0.2.1:27020 tv", None, None).unwrap();
    let rec = m.recording().unwrap();
    publish(&m.hub, &server("cp_a"));
    publish(&m.hub, &crate::matches::hub::tests::snapshot(50, None, Vec::new()));
    publish(&m.hub, &crate::matches::hub::tests::snapshot(117, None, Vec::new()));
    let stalemate = serde_json::from_str::<Line>(r#"{"type":"stalemate","tick":500}"#).unwrap();
    while rec.length() < 50 || !rec.latest().ready {
        publish(&m.hub, &stalemate);
        std::thread::sleep(Duration::from_millis(5));
    }
    for state in ["changelevel", "map_change"] {
        publish(&m.hub, &serde_json::from_str(&format!(r#"{{"type":"status","state":"{state}"}}"#)).unwrap());
    }
    while rec.latest().changing.is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let end = rec.latest().last;
    let timeline = get(&app, &format!("/w/{}/timeline", m.id), "");
    // Still live: the page follows the match as before.
    for want in [format!(r#""at":{end}"#), format!(r#""length":{end}"#), r#""origin":0"#.into(), r#""live":true"#.into()] {
        assert!(timeline.contains(&want), "{want} in {timeline}");
    }
    sessions.stop_all();
}

#[test]
fn many_matches_start_from_a_connect_string() {
    let app = app(Matches::Many(Sessions::new(false, 4, 20.0)));
    assert!(get(&app, "/", "").contains("<form"));
    let response = post_watch(&app, "connect+192.0.2.1%3A27020%3B+password+%22tv%22");
    assert!(response.starts_with("HTTP/1.1 303"), "{response}");
    let location = response.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().to_string();
    assert!(location.starts_with("/w/") && location.ends_with('/'), "{location}");
    assert_eq!(post_watch(&app, "192.0.2.1:27020+tv").lines().find_map(|l| l.strip_prefix("Location: ")), Some(location.as_str()));
    let page = get(&app, &location, "");
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("/main.js\""), "{page}");
    let bare = get(&app, location.trim_end_matches('/'), "");
    assert!(bare.starts_with("HTTP/1.1 308"), "{bare}");
    assert!(get(&app, "/w/nope/", "").starts_with("HTTP/1.1 404"));
    // A delay after the last /, for the page and the overlay.
    for (rest, status) in [
        ("5", "200"),
        ("overlay/4.5", "200"),
        ("60", "200"),
        ("61", "404"),
        ("1.2.3", "404"),
        ("5/", "404"),
        ("overlay/", "404"),
        ("x", "404"),
    ] {
        let page = get(&app, &format!("{location}{rest}"), "");
        assert!(page.starts_with(&format!("HTTP/1.1 {status}")), "{rest}: {page}");
    }
    sessions_of(&app).stop_all();
}

#[test]
fn a_form_after_long_headers_still_starts_a_match() {
    let app = app(Matches::Many(Sessions::new(false, 4, 20.0)));
    let body = "connect=192.0.2.1%3A27020+tv";
    // Headers ending just short of MAX_REQUEST, so the body takes it over.
    let head = |cookie: &str| {
        format!(
            "POST /watch HTTP/1.1\r\nCookie: {cookie}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
    };
    let cookie = "c".repeat(MAX_REQUEST as usize - head("").len() - 10);
    let send = head(&cookie) + body;
    assert!(send.len() as u64 > MAX_REQUEST && (head(&cookie).len() as u64) < MAX_REQUEST);
    let response = request_to(&app, send.as_bytes()).1;
    assert!(response.starts_with("HTTP/1.1 303"), "{response}");
    let huge = format!("POST /watch HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n", 17 << 10);
    assert!(request_to(&app, huge.as_bytes()).1.starts_with("HTTP/1.1 413"));
    sessions_of(&app).stop_all();
}

#[test]
fn behind_a_site_matches_start_only_from_its_tokens() {
    let key = "11".repeat(32);
    let mut app = app(Matches::Many(Sessions::new(false, 4, 20.0)));
    app.base = "/live".into();
    app.keys = Some(Arc::new(token::Keys::from_hex(&key).unwrap()));
    app.home = Some("https://serveme.tf/stv".into());
    // The front page is for whoever is signed in.
    let front = get(&app, "/", "");
    assert!(front.starts_with("HTTP/1.1 200") && front.contains(r#"data-signed="""#), "{front}");
    assert!(front.contains(r#"href="signin?return=/live/""#), "{front}");
    let refused = post_watch(&app, "192.0.2.1%3A27020+tv");
    assert!(refused.starts_with("HTTP/1.1 403") && refused.contains("Sign in first"), "{refused}");
    let user = token::User { uid: "u7".into(), name: "n".into(), streamer: false };
    let cookie = format!("stvtf_user={}", app.keys.as_ref().unwrap().keep(&user, unix_now()));
    assert!(get(&app, "/", &cookie).contains(r#"data-signed="1""#));
    let started = post(&app, "/watch", &cookie, "connect=192.0.2.1%3A27020+tv");
    assert!(started.starts_with("HTTP/1.1 303") && started.contains("Location: /live/w/"), "{started}");
    assert_eq!(serde_json::json!(sessions_of(&app).list())[0]["owner"], "u7");
    // It is listed on their front page, and on nobody else's.
    let theirs = get(&app, "/", &cookie);
    assert!(theirs.contains("<h2>Yours</h2>") && theirs.contains("<b>Match</b> starting</a>"), "{theirs}");
    assert!(!get(&app, "/", "").contains("Yours"));
    sessions_of(&app).stop_all();
    assert!(!get(&app, "/", &cookie).contains("Yours"), "ended, it is gone from it");
    let exp = unix_now() + 60;
    let t = token::seal(&key, &format!(r#"{{"connect":"connect 192.0.2.1:27020; password \"tv\"","owner":"u1","exp":{exp}}}"#), [3; 12]);
    let response = get(&app, &format!("/start?t={t}"), "");
    let location = response.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap_or_default().to_string();
    assert!(location.starts_with("/live/w/") && location.ends_with('/'), "{response}");
    let page = get(&app, &location[5..], "");
    assert!(page.contains(r#"<base href="/live/">"#), "{page}");
    let overlay = get(&app, &format!("/start?t={t}&view=overlay&delay=4.5&names=1&x=y&score=%0d"), "");
    assert!(overlay.contains(&format!("Location: {location}overlay/4.5?names=1\r\n")), "{overlay}");
    let late = get(&app, &format!("/start?t={t}&delay=99"), "");
    assert!(late.contains(&format!("Location: {location}\r\n")), "{late}");
    let json = get(&app, &format!("/start?t={t}&format=json"), "");
    assert!(json.contains(&format!(r#"{{"page":"{location}"}}"#)) && json.contains("Access-Control-Allow-Origin: *"), "{json}");
    assert!(get(&app, "/start?t=bogus", "").starts_with("HTTP/1.1 400"));
    sessions_of(&app).stop_all();
}

#[test]
fn the_site_lists_the_matches_with_a_list_token() {
    let key = "11".repeat(32);
    let mut app = app(Matches::Many(Sessions::new(false, 4, 20.0)));
    assert!(get(&app, "/matches", "").starts_with("HTTP/1.1 404"), "only behind a site");
    app.keys = Some(Arc::new(token::Keys::from_hex(&key).unwrap()));
    let exp = unix_now() + 60;
    let start = token::seal(&key, &format!(r#"{{"connect":"192.0.2.1:27020 tv","reservation":5,"exp":{exp}}}"#), [4; 12]);
    assert!(get(&app, &format!("/start?t={start}"), "").starts_with("HTTP/1.1 303"));
    let list = token::seal(&key, &format!(r#"{{"list":true,"exp":{exp}}}"#), [5; 12]);
    for refused in [String::new(), format!("Authorization: Bearer {start}\r\n"), "Authorization: Bearer bogus\r\n".into()] {
        let response = request_to(&app, format!("GET /matches HTTP/1.1\r\n{refused}\r\n").as_bytes()).1;
        assert!(response.starts_with("HTTP/1.1 401"), "{refused}: {response}");
    }
    let response = request_to(&app, format!("GET /matches HTTP/1.1\r\nAuthorization: Bearer {list}\r\n\r\n").as_bytes()).1;
    assert!(response.starts_with("HTTP/1.1 200") && response.contains("Cache-Control: no-store"), "{response}");
    let body: serde_json::Value = serde_json::from_str(response.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["matches"][0]["reservation"], 5);
    assert_eq!(body["matches"][0]["server"], "192.0.2.1:27020");
    assert!(get(&app, &format!("/start?t={list}"), "").starts_with("HTTP/1.1 400"));
    sessions_of(&app).stop_all();
}

#[test]
fn a_public_server_refuses_internal_addresses() {
    let app = app(Matches::Many(Sessions::new(true, 4, 20.0)));
    let response = post_watch(&app, "192.168.1.12%3A27020+tv");
    assert!(response.starts_with("HTTP/1.1 400") && response.contains("not a public address"), "{response}");
}

#[test]
fn a_match_no_longer_watched_says_where_to_start_it_again() {
    let mut a = app(Matches::Many(Sessions::new(false, 1, 20.0)));
    let gone = |a: &TestApp| get(a, "/w/nope/", "");
    let page = gone(&a);
    assert!(page.starts_with("HTTP/1.1 404") && page.contains(HTML) && page.contains("paste its connect string"), "{page}");
    a.keys = Some(Arc::new(token::Keys::from_hex(&"00".repeat(32)).unwrap()));
    let behind = gone(&a);
    assert!(
        behind.starts_with("HTTP/1.1 404") && behind.contains("paste its connect string") && behind.contains(r#"data-signed="""#),
        "{behind}"
    );
}

#[test]
fn a_form_may_be_as_long_as_the_limit_and_no_longer() {
    let a = app(Matches::Many(Sessions::new(false, 1, 20.0)));
    let post = |len: u64| {
        let body = format!("connect={}", "+".repeat(len as usize - "connect=".len()));
        request_to(
            &a,
            format!("POST /watch HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {len}\r\n\r\n{body}")
                .as_bytes(),
        )
        .1
    };
    let fits = post(MAX_REQUEST);
    assert!(fits.starts_with("HTTP/1.1 400") && fits.contains("no server address"), "{fits}");
    assert!(post(MAX_REQUEST + 1).starts_with("HTTP/1.1 413"));
}

/// A server whose store has match `id`'s demo of `cp_a` kept with comms in it.
fn kept_app(id: &str) -> (TestApp, TempDir) {
    let dir = TempDir::new("kept-web");
    let header = stvtf::demo::Header {
        protocol: 24,
        server: String::new(),
        client: String::new(),
        map: "cp_a".into(),
        game: "tf".into(),
        seconds: 0.0,
        ticks: 0,
        frames: 0,
        signon_bytes: 0,
    };
    let file = std::fs::File::create(dir.join(format!("kept-{id}-100.dem"))).unwrap();
    let mut w = stvtf::demo::Writer::new(std::io::BufWriter::new(file), header, 0.015).unwrap();
    w.signon(b"signon").unwrap();
    w.message(100, b"game").unwrap();
    w.finish().unwrap();
    let said = r#"{"tick":100,"slot":3,"account":5,"frames":["aA=="]}"#;
    std::fs::write(dir.join(format!("kept-{id}-100.dem.voice")), format!("{said}\n")).unwrap();
    let mut sessions = Sessions::new(false, 4, 20.0);
    sessions.store = Some(sessions::Store { dir: dir.to_path_buf(), keys: None });
    (app(Matches::Many(sessions)), dir)
}

#[test]
fn a_matchs_demos_with_comms_are_listed_and_downloaded_the_match_gone_too() {
    let id = "ab".repeat(16);
    let (app, _dir) = kept_app(&id);
    let list = get(&app, &format!("/w/{id}/demos"), "");
    assert!(list.starts_with("HTTP/1.1 200"), "{list}");
    assert!(list.contains(&format!(r#""href":"/w/{id}/demos/100.dem""#)) && list.contains(r#""map":"cp_a""#), "{list}");
    let (head, body) = {
        let response = exchange(&app, format!("GET /w/{id}/demos/100.dem HTTP/1.1\r\n\r\n").as_bytes()).1;
        let (h, b) = head_and_body(&response);
        (h, b.to_vec())
    };
    assert!(
        head.starts_with("HTTP/1.1 200") && head.contains(r#"Content-Disposition: attachment; filename="cp_a-comms-100.dem""#),
        "{head}"
    );
    let demo = stvtf::demo::Reader::new(std::io::Cursor::new(&body)).unwrap();
    assert_eq!((demo.header.map.as_str(), demo.header.frames), ("cp_a", 2), "the frame and the voice");
    // Asked for with a mark, the answer carries it back in a cookie: the page then knows the demo
    // is built.
    let marked = |mark: &str| get(&app, &format!("/w/{id}/demos/100.dem?built={mark}"), "");
    let said = marked("a1b2");
    let cookie = said.lines().find(|l| l.starts_with("Set-Cookie: built=a1b2;")).unwrap_or_default();
    assert!(["; Path=/", "; Max-Age=60", "; SameSite=Lax"].iter().all(|a| cookie.contains(a)), "{said}");
    assert!(!marked("a;b").contains("Set-Cookie") && !head.contains("Set-Cookie"));
    // Asked for again soon after, it is the one built already.
    let Matches::Many(sessions) = &app.matches else { panic!() };
    let dir = &sessions.store.as_ref().unwrap().dir;
    let again = || matches::build_comms_demo(dir, &id, "100", &app.voice.who).unwrap();
    assert!(Arc::ptr_eq(&again(), &again()));
    // Nothing of another match, or by another name.
    let other = "cd".repeat(16);
    assert!(get(&app, &format!("/w/{other}/demos"), "").ends_with("[]"));
    assert!(get(&app, &format!("/w/{other}/demos/100.dem"), "").starts_with("HTTP/1.1 404"));
    assert!(get(&app, &format!("/w/{id}/demos/..%2f100.dem"), "").starts_with("HTTP/1.1 404"));
    // The match's page, gone, says what there is to download.
    let gone = get(&app, &format!("/w/{id}/"), "");
    assert!(gone.starts_with("HTTP/1.1 404") && gone.contains(&format!("/w/{id}/demos/100.dem")), "{gone}");
    // And when it was played, how much of it there is, and until when.
    let day = |at: std::time::SystemTime| {
        let at = cookie::time::OffsetDateTime::from(at);
        format!("{} {}", at.day(), &at.month().to_string()[..3])
    };
    let written = std::fs::metadata(dir.join(format!("kept-{id}-100.dem"))).unwrap().modified().unwrap();
    let month = Duration::from_hours(30 * 24);
    assert!(gone.contains(&format!("<p>{} · 1 map with comms</p>", day(written))), "{gone}");
    assert!(gone.contains(&format!("Kept until {}</p>", day(written + month))), "{gone}");
}

/// [`kept_app`] behind a site, with its key: match `id` was started by account 3; 5 and 6 played
/// in it, and 5 talked.
fn owned_app(id: &str) -> (TestApp, TempDir, String) {
    let (mut app, dir) = kept_app(id);
    let key = "42".repeat(32);
    app.keys = Some(Arc::new(token::Keys::from_hex(&key).unwrap()));
    app.home = Some("https://serveme.tf/stv".into());
    let about =
        r#"{"owner":"76561197960265731","players":[{"account":5,"name":"kx2"},{"account":6,"name":"Zesty"}],"speakers":[{"account":5}]}"#;
    std::fs::write(dir.join(format!("kept-{id}.json")), about).unwrap();
    (app, dir, key)
}

#[test]
fn someone_signed_in_has_their_recordings_listed_those_they_started_and_no_others() {
    let id = "ab".repeat(16);
    let (app, dir, key) = owned_app(&id);
    let signed = |account: u64, streamer: bool| {
        signed_in(&app, &key, &format!(r#"{{"uid":"{}","name":"n","streamer":{streamer}}}"#, 76_561_197_960_265_728 + account))
    };
    let (starter, player, opponent) = (signed(3, false), signed(5, false), signed(6, false));
    let menu = r#"<nav class="menu"><a href="comms">Recordings</a></nav>"#;
    assert!(get(&app, "/", &starter).contains(menu) && get(&app, "/", &player).contains(menu) && !get(&app, "/", "").contains(menu));
    assert!(get(&app, "/comms", "").starts_with("HTTP/1.1 403"), "nobody signed in");
    let link = format!(r#"<a href="/w/{id}/">"#);
    let list = get(&app, "/comms", &starter);
    assert!(list.starts_with("HTTP/1.1 200") && list.contains(&link) && list.contains("</b> cp_a<small>"), "{list}");
    assert!(!get(&app, "/comms", &player).contains(&link), "started by someone: not for who talked in it");
    assert!(!get(&app, "/comms", &opponent).contains(&link), "nor for who only played in it: they may be the other team");
    // One nobody is known to have started is listed for who talked in it.
    let other = "cd".repeat(16);
    for end in ["dem", "dem.voice"] {
        std::fs::copy(dir.join(format!("kept-{id}-100.{end}")), dir.join(format!("kept-{other}-100.{end}"))).unwrap();
    }
    std::fs::write(dir.join(format!("kept-{other}.json")), r#"{"players":[{"account":6,"name":"Zesty"}],"speakers":[{"account":5}]}"#)
        .unwrap();
    let theirs = format!(r#"<a href="/w/{other}/">"#);
    assert!(get(&app, "/comms", &player).contains(&theirs));
    assert!(!get(&app, "/comms", &starter).contains(&theirs) && !get(&app, "/comms", &opponent).contains(&theirs));
    // What they look for is looked for among their own.
    assert!(get(&app, "/comms?q=zesty", &player).contains(&theirs) && !get(&app, "/comms?q=zesty", &player).contains(&link));
    assert!(get(&app, "/comms?q=zesty", &opponent).contains("Nothing found"));
}

#[test]
fn a_streamer_has_every_recording_listed_and_looks_for_one_by_name_steam_id_or_map() {
    let id = "ab".repeat(16);
    let (app, dir, key) = owned_app(&id);
    let signed = |account: u64, streamer: bool| {
        signed_in(&app, &key, &format!(r#"{{"uid":"{}","name":"n","streamer":{streamer}}}"#, 76_561_197_960_265_728 + account))
    };
    // Every match with comms, whoever started it.
    let streamer = signed(9, true);
    assert!(get(&app, "/", &streamer).contains(r#"<nav class="menu"><a href="comms">Recordings</a></nav>"#));
    let list = |query: &str| get(&app, &format!("/comms{query}"), &streamer);
    let link = format!(r#"<a href="/w/{id}/">"#);
    let all = list("");
    assert!(all.starts_with("HTTP/1.1 200") && all.contains(&link) && all.contains("cp_a<small>kx2, Zesty</small>"), "{all}");
    // Looked for by a name, a Steam id as people write them, or a map.
    for found in ["zest", "KX", "%5BU%3A1%3A6%5D", "STEAM_0%3A1%3A2", "76561197960265731", "cp_a"] {
        assert!(list(&format!("?q={found}")).contains(&link), "{found}");
    }
    for none in ["nobody", "%5BU%3A1%3A8%5D", "76561197960265736"] {
        let page = list(&format!("?q={none}"));
        assert!(!page.contains(&link) && page.contains("Nothing found"), "{none}: {page}");
    }
    assert!(list("?q=%22%3E%3Cb%3E").contains(r#"value="&#34;&#62;&#60;b&#62;""#), "what was looked for is escaped");
    // Fifty a page, the latest first.
    for n in 0..51 {
        for end in ["dem", "dem.voice"] {
            std::fs::copy(dir.join(format!("kept-{id}-100.{end}")), dir.join(format!("kept-{n:032x}-100.{end}"))).unwrap();
        }
    }
    let rows = |page: &str| page.matches("<li>").count();
    let first = list("?q=cp_a");
    assert!(
        rows(&first) == 50 && first.contains(r#"<a class="older" href="comms?q=cp_a&#38;page=1">Older</a>"#) && !first.contains("Newer"),
        "{first}"
    );
    let second = list("?q=cp_a&page=1");
    assert!(
        rows(&second) == 2 && second.contains(r#"<a href="comms?q=cp_a&#38;page=0">Newer</a>"#) && !second.contains("Older"),
        "{second}"
    );
    assert!(first.contains(&format!("/w/{:032x}/", 50)) && second.contains(&link), "the first kept is the last listed");
    let past = list("?page=9");
    assert!(past.contains("Nothing found") && past.contains("comms?q=&#38;page=1"), "past the end: back to the last page: {past}");
}

#[test]
fn two_demos_with_comms_asked_for_in_turn_are_each_built_once() {
    let id = "ef".repeat(16);
    let (app, dir) = kept_app(&id);
    for end in ["dem", "dem.voice"] {
        std::fs::copy(dir.join(format!("kept-{id}-100.{end}")), dir.join(format!("kept-{id}-200.{end}"))).unwrap();
    }
    let built = |file: &str| matches::build_comms_demo(&dir, &id, file, &app.voice.who).unwrap();
    let (first, other) = (built("100"), built("200"));
    assert!(Arc::ptr_eq(&first, &built("100")) && Arc::ptr_eq(&other, &built("200")));
}

#[test]
fn a_matchs_demo_with_comms_is_watched_as_a_demo_of_its_own() {
    let id = "ab".repeat(16);
    let (app, _dir) = kept_app(&id);
    assert!(get(&app, &format!("/w/{id}/demos"), "").contains(&format!(r#""watch":"/w/{id}/watch/100""#)));
    assert!(get(&app, &format!("/w/{id}/"), "").contains(&format!(r#"href="/w/{id}/watch/100""#)), "the gone match's page too");
    // A link to a moment on that map leads to its demo.
    let moment = get(&app, &format!("/w/{id}/?map=0&t=1:02"), "");
    assert!(moment.starts_with("HTTP/1.1 303") && moment.contains(&format!("Location: /w/{id}/watch/100?t=1:02\r\n")), "{moment}");
    assert!(get(&app, &format!("/w/{id}/?map=1&t=1:02"), "").starts_with("HTTP/1.1 404"));
    let watched = get(&app, &format!("/w/{id}/watch/100"), "");
    let page = watched.split("Location: ").nth(1).and_then(|l| l.split("\r\n").next()).unwrap_or_default().to_string();
    let demo = page.strip_prefix("/w/").and_then(|p| p.strip_suffix('/')).and_then(sessions::id_demo);
    assert!(watched.starts_with("HTTP/1.1 303") && demo.is_some_and(sessions::is_own_demo), "{watched}");
    assert!(get(&app, &format!("/w/{id}/watch/100"), "").contains(&page), "the same one again");
    // Nothing of another match, or by another name.
    assert!(get(&app, &format!("/w/{}/watch/100", "cd".repeat(16)), "").starts_with("HTTP/1.1 404"));
    assert!(get(&app, &format!("/w/{id}/watch/..%2f100"), "").starts_with("HTTP/1.1 404"));
    assert!(get(&app, &format!("/w/{id}/watch/101"), "").starts_with("HTTP/1.1 404"));
    // Not playing any more, it is not one the site can play again.
    let (site, _key, _site_dir) = site_app();
    assert!(page.starts_with("/w/comms/"), "{page}");
    let gone = get(&site, &page, "");
    assert!(gone.starts_with("HTTP/1.1 404"), "{gone}");
    sessions_of(&app).stop_all();
}

#[test]
fn a_demo_with_comms_watched_here_has_its_voices_put_on_players_after_the_match() {
    let id = "ef".repeat(16);
    let dir = TempDir::new("review-web");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem"), dir.join(format!("kept-{id}-0-1.dem")))
        .unwrap();
    let said = r#"{"tick":40,"who":"discord:77","name":"kx2","frames":["aA=="]}"#;
    std::fs::write(dir.join(format!("kept-{id}-0-1.dem.voice")), format!("{said}\n")).unwrap();
    let mut sessions = Sessions::new(false, 4, 20.0);
    sessions.store = Some(sessions::Store { dir: dir.to_path_buf(), keys: None });
    let mut app = app(Matches::Many(sessions));
    let watch = |app: &TestApp| {
        let watched = get(app, &format!("/w/{id}/watch/0-1?t=1:02"), "");
        watched.split("Location: ").nth(1).and_then(|l| l.split("\r\n").next()).unwrap_or_default().to_string()
    };
    let page = watch(&app);
    assert!(page.starts_with("/w/comms/") && page.ends_with("/?t=1:02"), "the moment goes along: {page}");
    let page = page.trim_end_matches("?t=1:02").to_string();
    // Where nobody signs in, anyone says who is who.
    assert!(get(&app, &format!("{page}voice-invite"), "").ends_with(r#"{"review":true}"#));
    let voices = get(&app, &format!("{page}voices"), "");
    assert!(voices.ends_with(r#"[{"confirmed":false,"heard":true,"id":"77","linked":null,"name":"kx2","steamid":null}]"#), "{voices}");
    let put = post(&app, &format!("{page}voice-match"), "", r#"{"discord":"77","steamid":"[U:1:5]"}"#);
    assert!(put.starts_with("HTTP/1.1 200") && put.ends_with(&format!(r#"{{"watch":"/w/{id}/watch/0-1"}}"#)), "{put}");
    assert!(
        get(&app, &format!("{page}voices"), "")
            .contains(r#"{"confirmed":true,"heard":true,"id":"77","linked":null,"name":"kx2","steamid":"[U:1:5]"}"#)
    );
    assert!(post(&app, &format!("{page}voice-match"), "", r#"{"discord":"78"}"#).starts_with("HTTP/1.1 400"), "no such voice");
    assert_ne!(watch(&app).trim_end_matches("?t=1:02"), page, "built anew: another demo");
    // Behind a site, not someone who is not signed in.
    app.keys = Some(Arc::new(token::Keys::from_hex(&"42".repeat(32)).unwrap()));
    assert!(get(&app, &format!("{page}voice-invite"), "").starts_with("HTTP/1.1 204"));
    assert!(post(&app, &format!("{page}voice-match"), "", r#"{"discord":"77"}"#).starts_with("HTTP/1.1 403"));
    sessions_of(&app).stop_all();
}

#[test]
fn a_demostf_link_is_its_demo() {
    for link in ["https://demos.tf/1527264", " demos.tf/1527264/ ", "https://www.demos.tf/1527264"] {
        assert_eq!(demostf_link(link), Some(1_527_264), "{link}");
    }
    for not in ["connect 1.2.3.4:27020", "https://demos.tf/", "https://evil.example/demos.tf/1", "demos.tf/9007199254740993"] {
        assert_eq!(demostf_link(not), None, "{not}");
    }
}
