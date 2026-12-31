//! The Mumble channels the bot is asked into, and what it says of its channels.

use super::*;

fn bot(app: &TestApp, method: &str, key: &str, body: &str) -> String {
    let send = format!(
        "{method} /voice/mumble HTTP/1.1\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    request_to(app, send.as_bytes()).1
}

#[test]
fn a_mumble_channel_is_asked_for_on_the_page_and_the_bot_hears_of_it() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    assert!(get(&app, &format!("{page}voice-comms"), "").ends_with(r#"{"discord":null,"mumble":[]}"#), "none yet");
    assert!(bot(&app, "GET", "k", "").contains(r#""jobs":[]"#));
    let ask = r#"{"host":"mumble.example","port":64738,"password":"pw","channel":"Team A","delay":0}"#;
    assert!(post(&app, &format!("{page}voice-mumble"), "", ask).starts_with("HTTP/1.1 204"));
    // The page sees where the bot is wanted, not the password.
    let shown = get(&app, &format!("{page}voice-comms"), "");
    assert!(
        shown.contains(r#""host":"mumble.example""#)
            && shown.contains(r#""channel":"Team A""#)
            && shown.contains(r#""status":"connecting""#),
        "{shown}"
    );
    assert!(!shown.contains("pw"), "{shown}");
    // The bot, with its key, gets it all, and the invite to post voice with.
    assert!(bot(&app, "GET", "wrong", "").starts_with("HTTP/1.1 401"));
    let jobs = bot(&app, "GET", "k", "");
    for part in [
        format!(r#""match":"{id}""#),
        format!(r#""invite":"{}""#, invite_of(&app, &id)),
        r#""password":"pw""#.into(),
        r#""port":64738"#.into(),
        r#""delay":0.0"#.into(),
    ] {
        assert!(jobs.contains(&part), "{part} in {jobs}");
    }
    // The bot waits for what changes, and hears of it at once: asked again with what it has, it
    // is answered when something is asked for or taken back, not before.
    let version = jobs.split(r#""version":"#).nth(1).unwrap().trim_end_matches('}').to_string();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let started = Instant::now();
            let send = format!("GET /voice/mumble?since={version} HTTP/1.1\r\nAuthorization: Bearer k\r\n\r\n");
            (request_to(&app, send.as_bytes()).1, started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(150));
        let other = r#"{"id":1,"host":"other.example","channel":"B"}"#;
        assert!(post(&app, &format!("{page}voice-mumble"), "", other).starts_with("HTTP/1.1 204"));
        let (answer, took) = waiting.join().unwrap();
        assert!(answer.contains("other.example"), "{answer}");
        assert!(took >= Duration::from_millis(100) && took < Duration::from_secs(5), "{took:?}");
    });
    // What the bot says of it reaches the page.
    let said = r#"{"kind":"mumble","status":"In Team A with 3 people"}"#;
    assert!(status(&app, &id, "k", said).starts_with("HTTP/1.1 204"));
    assert!(status(&app, &id, "wrong", said).starts_with("HTTP/1.1 401"));
    assert!(get(&app, &format!("{page}voice-comms"), "").contains("In Team A with 3 people"));
    // Sent away: the bot hears of it no more.
    assert!(post(&app, &format!("{page}voice-mumble"), "", r#"{"leave":true}"#).starts_with("HTTP/1.1 204"));
    assert!(bot(&app, "GET", "k", "").contains(r#""jobs":[]"#));
    assert!(get(&app, &format!("{page}voice-comms"), "").contains(r#""mumble":[]"#));
}

#[test]
fn the_same_mumble_channel_asked_for_again_is_joined_anew_but_not_for_a_new_delay() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    let ask = |delay: u32| {
        let body = format!(r#"{{"host":"mumble.example","channel":"B","delay":{delay}}}"#);
        assert!(post(&app, &format!("{page}voice-mumble"), "", &body).starts_with("HTTP/1.1 204"));
    };
    let asked = || bot(&app, "GET", "k", "").split(r#""asked":"#).nth(1).unwrap().split([',', '}']).next().unwrap().to_string();
    ask(90);
    assert!(status(&app, &id, "k", r#"{"kind":"mumble","status":"B · 3"}"#).starts_with("HTTP/1.1 204"));
    let before = asked();
    // A new delay for where it sits: no joining anew, and how it goes stands.
    ask(30);
    assert!(get(&app, &format!("{page}voice-comms"), "").contains("B · 3"));
    assert_eq!(asked(), before);
    // The same asked for again: the bot is to join anew, and is on its way until it says so.
    ask(30);
    assert!(get(&app, &format!("{page}voice-comms"), "").contains(r#""status":"connecting""#));
    assert_ne!(asked(), before);
}

#[test]
fn a_mumble_server_is_somewhere_out_on_the_internet() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    assert!(post(&app, &format!("{page}voice-mumble"), "", r#"{"host":"203.0.114.7","channel":"a"}"#).starts_with("HTTP/1.1 204"));
    // Not anywhere, nor anything, for a server.
    for bad in [
        r#"{"host":"mumble.example/x","channel":"a"}"#,
        r#"{"host":"","channel":"a"}"#,
        r#"{"host":"mumble.example","channel":""}"#,
        r#"{"host":"mumble.example","port":0,"channel":"a"}"#,
        r#"{"host":"mumble.example","channel":"a","delay":900}"#,
        // Nor this machine or a network of its own.
        r#"{"host":"localhost","channel":"a"}"#,
        r#"{"host":"relay","channel":"a"}"#,
        r#"{"host":"127.0.0.1","channel":"a"}"#,
        r#"{"host":"10.0.0.5","channel":"a"}"#,
        r#"{"host":"192.168.1.1","channel":"a"}"#,
        r#"{"host":"172.17.0.1","channel":"a"}"#,
        r#"{"host":"169.254.169.254","channel":"a"}"#,
        r#"{"host":"100.64.0.1","channel":"a"}"#,
        r#"{"host":"0.0.0.0","channel":"a"}"#,
        r#"{"host":"db.internal","channel":"a"}"#,
    ] {
        assert!(post(&app, &format!("{page}voice-mumble"), "", bad).starts_with("HTTP/1.1 400"), "{bad}");
    }
}

#[test]
fn at_a_lan_a_mumble_server_may_be_on_the_network_there() {
    let (mut app, id) = voice_app();
    app.voice.mumble_anywhere = true;
    let page = format!("/w/{id}/");
    for near in [r#"{"host":"192.168.1.20","channel":"a"}"#, r#"{"host":"mumble.lan","channel":"a"}"#, r#"{"host":"mumble","channel":"a"}"#]
    {
        assert!(post(&app, &format!("{page}voice-mumble"), "", near).starts_with("HTTP/1.1 204"), "{near}");
    }
    // Still a server's name or address, and nothing else.
    assert!(post(&app, &format!("{page}voice-mumble"), "", r#"{"host":"a/b","channel":"a"}"#).starts_with("HTTP/1.1 400"));
}

#[test]
fn two_teams_channels_in_one_match_each_keep_their_own_people_and_how_it_goes() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    let says = |body: &str| assert!(status(&app, &id, "k", body).starts_with("HTTP/1.1 204"), "{body}");
    says(r#"{"kind":"discord","channel":"111","status":"Red · 1","people":[{"id":"77","name":"gummy"}]}"#);
    says(r#"{"kind":"discord","channel":"222","status":"Blu · 1","people":[{"id":"88","name":"aoki"}]}"#);
    let voices = get(&app, &format!("{page}voices"), "");
    assert!(voices.contains(r#""name":"gummy""#) && voices.contains(r#""name":"aoki""#), "{voices}");
    let comms = get(&app, &format!("{page}voice-comms"), "");
    assert!(comms.contains("Red · 1") && comms.contains("Blu · 1"), "{comms}");
    // One leaves: the other's people and how it goes stand.
    says(r#"{"kind":"discord","channel":"111","left":true}"#);
    let voices = get(&app, &format!("{page}voices"), "");
    assert!(!voices.contains("gummy") && voices.contains("aoki"), "{voices}");
    let comms = get(&app, &format!("{page}voice-comms"), "");
    assert!(!comms.contains("Red") && comms.contains("Blu · 1"), "{comms}");
}

#[test]
fn what_the_bot_says_of_a_mumble_channel_it_was_since_asked_out_of_is_not_taken() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    let ask = |channel: &str, which: &str| {
        let body = format!(r#"{{{which}"host":"mumble.example","channel":"{channel}"}}"#);
        assert!(post(&app, &format!("{page}voice-mumble"), "", &body).starts_with("HTTP/1.1 204"));
    };
    ask("A", "");
    ask("B", r#""id":1,"#);
    assert!(
        status(&app, &id, "k", r#"{"kind":"mumble","asked":1,"status":"Left: moved","people":[{"id":"77","name":"late"}]}"#)
            .starts_with("HTTP/1.1 204")
    );
    assert!(get(&app, &format!("{page}voice-comms"), "").contains(r#""status":"connecting""#));
    assert!(!get(&app, &format!("{page}voices"), "").contains("late"));
    assert!(status(&app, &id, "k", r#"{"kind":"mumble","asked":2,"status":"B · 1"}"#).starts_with("HTTP/1.1 204"));
    assert!(get(&app, &format!("{page}voice-comms"), "").contains("B · 1"));
}

#[test]
fn those_in_a_mumble_channel_the_bot_was_taken_out_of_are_no_longer_listed() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    let ask = |body: &str| assert!(post(&app, &format!("{page}voice-mumble"), "", body).starts_with("HTTP/1.1 204"));
    let there =
        r#"{"kind":"mumble","channel":"mumble:mumble.example:A","status":"A · 1","people":[{"id":"mumble:cert:a1","name":"in mumble"}]}"#;
    ask(r#"{"host":"mumble.example","channel":"A"}"#);
    assert!(status(&app, &id, "k", there).starts_with("HTTP/1.1 204"));
    assert!(
        status(&app, &id, "k", r#"{"kind":"discord","channel":"111","status":"D · 1","people":[{"id":"77","name":"in discord"}]}"#)
            .starts_with("HTTP/1.1 204")
    );
    assert!(get(&app, &format!("{page}voices"), "").contains("in mumble"));
    // Moved to another channel: those of the old one go, at once.
    ask(r#"{"id":1,"host":"mumble.example","channel":"B"}"#);
    let voices = get(&app, &format!("{page}voices"), "");
    assert!(!voices.contains("in mumble") && voices.contains("in discord"), "{voices}");
    // And taken out altogether.
    assert!(status(&app, &id, "k", &there.replace(":A", ":B")).starts_with("HTTP/1.1 204"));
    ask(r#"{"leave":true}"#);
    let voices = get(&app, &format!("{page}voices"), "");
    assert!(!voices.contains("in mumble") && voices.contains("in discord"), "{voices}");
}

#[test]
fn two_teams_are_each_in_a_mumble_channel_of_their_own_on_one_server_or_two() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    let ask = |body: &str| post(&app, &format!("{page}voice-mumble"), "", body);
    let comms = || get(&app, &format!("{page}voice-comms"), "");
    assert!(ask(r#"{"host":"mumble.example","password":"pw","channel":"Red"}"#).starts_with("HTTP/1.1 204"));
    // The other team's channel on the same server: its password is the one given already.
    assert!(ask(r#"{"host":"mumble.example","channel":"Blu"}"#).starts_with("HTTP/1.1 204"));
    assert!(ask(r#"{"host":"other.example","channel":"Casters","delay":0}"#).starts_with("HTTP/1.1 204"));
    let shown = comms();
    for part in [r#""id":1"#, r#""id":2"#, r#""id":3"#, r#""channel":"Red""#, r#""channel":"Blu""#, r#""host":"other.example""#] {
        assert!(shown.contains(part), "{part} in {shown}");
    }
    // The bot is asked into all three, each by its number, and says how each goes.
    let jobs = bot(&app, "GET", "k", "");
    assert_eq!(jobs.matches(r#""password":"pw""#).count(), 2, "{jobs}");
    assert!(jobs.contains(r#""job":1"#) && jobs.contains(r#""job":2"#) && jobs.contains(r#""job":3"#), "{jobs}");
    let says = |body: &str| assert!(status(&app, &id, "k", body).starts_with("HTTP/1.1 204"), "{body}");
    says(
        r#"{"kind":"mumble","job":1,"asked":1,"channel":"mumble:mumble.example:Red","status":"Red · 1","people":[{"id":"mumble:cert:r1","name":"on red"}]}"#,
    );
    says(
        r#"{"kind":"mumble","job":2,"asked":1,"channel":"mumble:mumble.example:Blu","status":"Blu · 1","people":[{"id":"mumble:cert:b1","name":"on blu"}]}"#,
    );
    let shown = comms();
    assert!(shown.contains("Red · 1") && shown.contains("Blu · 1") && shown.contains(r#""status":"connecting""#), "{shown}");
    let voices = get(&app, &format!("{page}voices"), "");
    assert!(voices.contains("on red") && voices.contains("on blu"), "{voices}");
    // One is taken out by its number: the others stay, and so do their people.
    assert!(ask(r#"{"leave":true,"id":1}"#).starts_with("HTTP/1.1 204"));
    let (shown, voices) = (comms(), get(&app, &format!("{page}voices"), ""));
    assert!(!shown.contains(r#""channel":"Red""#) && shown.contains("Blu · 1"), "{shown}");
    assert!(!voices.contains("on red") && voices.contains("on blu"), "{voices}");
    // One is moved by its number; a fifth is one too many; all leave together.
    assert!(ask(r#"{"id":2,"host":"mumble.example","channel":"Blu 2"}"#).starts_with("HTTP/1.1 204"));
    assert!(comms().contains(r#""channel":"Blu 2""#) && !comms().contains(r#""channel":"Blu""#));
    for n in 0..2 {
        assert!(ask(&format!(r#"{{"host":"more.example","channel":"c{n}"}}"#)).starts_with("HTTP/1.1 204"));
    }
    assert!(ask(r#"{"host":"more.example","channel":"one too many"}"#).starts_with("HTTP/1.1 400"));
    assert!(ask(r#"{"leave":true}"#).starts_with("HTTP/1.1 204"));
    assert!(comms().ends_with(r#""mumble":[]}"#), "{}", comms());
}

#[test]
fn behind_a_site_only_who_has_a_say_brings_mumble_in() {
    let (mut app, key, _dir) = site_app();
    app.voice.keys.shared = Some("k".into());
    let exp = unix_now() + 60;
    let start = format!(r#"{{"connect":"connect 192.0.2.9:27020; password \"tv\"","owner":"7656","exp":{exp}}}"#);
    let opened = get(&app, &format!("/start?t={}", token::seal(&key, &start, [3; 12])), "");
    let page = opened.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().to_string();
    let starter = signed_in(&app, &key, r#"{"uid":"7656","name":"Arie","streamer":false}"#);
    let other = signed_in(&app, &key, r#"{"uid":"1111","name":"someone","streamer":false}"#);
    let ask = r#"{"host":"mumble.example","channel":"Team A"}"#;
    assert!(post(&app, &format!("{page}voice-mumble"), &other, ask).starts_with("HTTP/1.1 403"));
    assert!(post(&app, &format!("{page}voice-mumble"), &starter, ask).starts_with("HTTP/1.1 204"));
    assert!(get(&app, &format!("{page}voice-comms"), &other).starts_with("HTTP/1.1 204"), "nor sees where it is");
    assert!(get(&app, &format!("{page}voice-comms"), &starter).contains("mumble.example"));
}

#[test]
fn a_match_page_s_voice_routes_take_the_methods_a_room_s_do() {
    let (app, id) = voice_app();
    for (path, body) in [("voice-comms", ""), ("voices", ""), ("voice-invite", "")] {
        assert!(post(&app, &format!("/w/{id}/{path}"), "", body).starts_with("HTTP/1.1 405"), "{path}");
        assert!(!get(&app, &format!("/w/{id}/{path}"), "").starts_with("HTTP/1.1 404"), "{path}");
    }
}

#[test]
fn where_the_bot_is_in_a_channel_is_what_it_says_else_what_its_status_says() {
    let (app, id) = voice_app();
    let page = format!("/w/{id}/");
    let ask = r#"{"host":"mumble.example","channel":"B"}"#;
    assert!(post(&app, &format!("{page}voice-mumble"), "", ask).starts_with("HTTP/1.1 204"));
    let state = || {
        let comms = get(&app, &format!("{page}voice-comms"), "");
        comms.split(r#""state":""#).nth(1).map(|s| s.split('"').next().unwrap().to_string())
    };
    assert_eq!(state().as_deref(), Some("connecting"), "asked in");
    for (body, now) in [
        (r#"{"kind":"mumble","state":"failed","status":"Server full"}"#, "failed"),
        (r#"{"kind":"mumble","state":"in","status":"B · 3"}"#, "in"),
        // A bot that says no state, or one not known here: its status says.
        (r#"{"kind":"mumble","status":"Could not join: no such channel"}"#, "failed"),
        (r#"{"kind":"mumble","status":"Left: kicked"}"#, "left"),
        (r#"{"kind":"mumble","state":"parked","status":"B · 2"}"#, "in"),
    ] {
        assert!(status(&app, &id, "k", body).starts_with("HTTP/1.1 204"), "{body}");
        assert_eq!(state().as_deref(), Some(now), "{body}");
    }
    assert!(post(&app, &format!("{page}voice-mumble"), "", r#"{"leave":true}"#).starts_with("HTTP/1.1 204"));
    assert!(status(&app, &id, "k", r#"{"kind":"discord","state":"in","status":"General · 2"}"#).starts_with("HTTP/1.1 204"));
    assert!(get(&app, &format!("{page}voice-comms"), "").contains(r#"{"discord":{"state":"in","status":"General · 2"}"#));
}

/// `POST /w/<id>/voice-mumble` asking for `channel`, from `from` as the proxy says: the answer.
fn ask_mumble(app: &TestApp, id: &str, from: &str, channel: &str) -> String {
    let body = format!(r#"{{"host":"mumble.example","channel":"{channel}"}}"#);
    let send = format!(
        "POST /w/{id}/voice-mumble HTTP/1.1\r\nX-Forwarded-For: {from}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    request_to(app, send.as_bytes()).1
}

/// Each asking makes the bot connect to a server someone named: a match has so many of them.
#[test]
fn the_bot_is_asked_into_mumble_channels_only_so_often_for_a_match() {
    let (app, id) = voice_app();
    for n in 0..8 {
        assert!(ask_mumble(&app, &id, "", "A").starts_with("HTTP/1.1 204"), "{n}");
    }
    let refused = ask_mumble(&app, &id, "", "A");
    assert!(refused.starts_with("HTTP/1.1 429") && refused.contains("Retry-After: ") && refused.ends_with("Slow down"), "{refused}");
    assert!(bot(&app, "GET", "k", "").contains(r#""asked":8"#), "the ninth did not reach the bot");
    // What makes no connection is not held back: an asking refused for what it says, the bot sent away.
    assert!(post(&app, &format!("/w/{id}/voice-mumble"), "", r#"{"host":"10.0.0.1","channel":"A"}"#).starts_with("HTTP/1.1 400"));
    assert!(post(&app, &format!("/w/{id}/voice-mumble"), "", r#"{"leave":true}"#).starts_with("HTTP/1.1 204"));
    // Another match has its own.
    let other = post_watch(&app, "connect+192.0.2.2%3A27020%3B+password+%22tv%22");
    let other = other.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().trim_matches('/').trim_start_matches("w/").to_string();
    assert!(ask_mumble(&app, &other, "", "A").starts_with("HTTP/1.1 204"));
}

/// And an address so many, whichever matches they are for.
#[test]
fn an_address_asks_the_bot_into_mumble_channels_only_so_often() {
    let (mut app, id) = voice_app();
    app.proxied = true;
    app.throttle = throttle::Throttle::new(16);
    let other = post_watch(&app, "connect+192.0.2.2%3A27020%3B+password+%22tv%22");
    let other = other.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap().trim_matches('/').trim_start_matches("w/").to_string();
    for n in 0..6 {
        assert!(ask_mumble(&app, [&id, &other][n % 2], "203.0.113.9", "A").starts_with("HTTP/1.1 204"), "{n}");
    }
    assert!(ask_mumble(&app, &id, "203.0.113.9", "A").starts_with("HTTP/1.1 429"), "however many people the address may be");
    assert!(ask_mumble(&app, &other, "203.0.113.9", "A").starts_with("HTTP/1.1 429"));
    assert!(ask_mumble(&app, &id, "203.0.113.10", "A").starts_with("HTTP/1.1 204"), "another address");
}
