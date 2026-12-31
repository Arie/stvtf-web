//! The voice bot's key and the regions' key: each opens its own routes, the other's never.

use super::*;

/// What `key` gets of `path`: the status line's code.
fn asked(app: &TestApp, key: &str, method: &str, path: &str, body: &str) -> String {
    let send = format!(
        "{method} {path} HTTP/1.1\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let answer = request_to(app, send.as_bytes()).1;
    answer.split(' ').nth(1).unwrap_or_default().to_string()
}

/// What `key` gets of each route the bot asks, then of each a region asks.
fn all(app: &TestApp, id: &str, key: &str) -> [String; 8] {
    let voice = invited(app, id, r#"{"steamid":"[U:1:5]","frames":["aA=="]}"#);
    let status = invited(app, id, r#"{"kind":"discord","status":"Team · 1"}"#);
    let said = r#"{"id":"77","steamid":"[U:1:5]","name":"arie"}"#;
    [
        asked(app, key, "POST", &format!("/w/{id}/voice"), &voice),
        asked(app, key, "POST", &format!("/w/{id}/voice-status"), &status),
        asked(app, key, "GET", "/voice/mumble", ""),
        asked(app, key, "GET", "/voice/who?discord=123456789012345678", ""),
        asked(app, key, "GET", "/voice/known", ""),
        asked(app, key, "POST", "/voice/known", said),
        asked(app, key, "GET", "/cameras?since=0", ""),
        asked(app, key, "GET", "/cameras?since=9", ""),
    ]
}

fn with_keys(bot: Option<&str>, peer: Option<&str>, shared: Option<&str>) -> (TestApp, String) {
    let (mut app, id) = voice_app();
    app.voice.keys = crate::voice::keys::VoiceKeys { bot: bot.map(Into::into), peer: peer.map(Into::into), shared: shared.map(Into::into) };
    (app, id)
}

const BOTS: [&str; 4] = ["409", "204", "200", "200"];
const REGIONS: [&str; 4] = ["200", "204", "204", "200"];
const REFUSED: [&str; 4] = ["401"; 4];
const NONE: [&str; 4] = ["404"; 4];

#[test]
fn the_bots_key_opens_no_route_of_the_regions_nor_theirs_one_of_the_bots() {
    let (app, id) = with_keys(Some("b"), Some("p"), None);
    assert_eq!(all(&app, &id, "b"), [BOTS, REFUSED].concat()[..]);
    assert_eq!(all(&app, &id, "p"), [REFUSED, REGIONS].concat()[..]);
    assert_eq!(all(&app, &id, "wrong"), [REFUSED, REFUSED].concat()[..]);
}

#[test]
fn the_one_key_of_before_opens_both_for_as_long_as_it_is_set() {
    let (app, id) = with_keys(None, None, Some("old"));
    assert_eq!(all(&app, &id, "old"), [BOTS, REGIONS].concat()[..]);
    // While the new keys are rolled out: a bot or region that has the old one still gets in.
    let (app, id) = with_keys(Some("b"), Some("p"), Some("old"));
    assert_eq!(all(&app, &id, "old"), [BOTS, REGIONS].concat()[..]);
    assert_eq!(all(&app, &id, "b"), [BOTS, REFUSED].concat()[..]);
    assert_eq!(all(&app, &id, "p"), [REFUSED, REGIONS].concat()[..]);
}

#[test]
fn routes_whose_key_is_not_set_are_not_there() {
    let (app, id) = with_keys(Some("b"), None, None);
    assert_eq!(all(&app, &id, "b"), [BOTS, ["404", "404", "401", "401"]].concat()[..]);
    let (app, id) = with_keys(None, Some("p"), None);
    assert_eq!(all(&app, &id, "p"), [NONE, REGIONS].concat()[..]);
    let (app, id) = with_keys(None, None, None);
    assert_eq!(all(&app, &id, ""), [NONE, ["404", "404", "401", "401"]].concat()[..]);
}

/// Where people sign in, a change to the cameras is the streamers' and the regions'.
#[test]
fn the_bots_key_places_no_cameras() {
    let (mut app, _key, _dir) = site_app();
    app.voice.keys = crate::voice::keys::VoiceKeys { bot: Some("b".into()), peer: Some("p".into()), shared: None };
    let placed = r#"{"name":"Mid","pos":[735,424,1348],"aim":[0,0,428]}"#;
    assert_eq!(asked(&app, "b", "POST", "/cameras/cp_gullywash_f9", placed), "403");
    assert_eq!(asked(&app, "p", "POST", "/cameras/cp_gullywash_f9", placed), "204");
}
