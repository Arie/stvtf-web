//! The organiser's key (`STVTF_ADMIN_KEY`), where no site signs people in.

use super::*;

/// A server that keeps demos and takes voice, with the key `event key`.
fn keyed_app() -> (TestApp, TempDir) {
    let dir = TempDir::new("adminkey");
    let mut sessions = Sessions::new(false, 4, 20.0);
    sessions.store = Some(sessions::Store { dir: dir.to_path_buf(), keys: None });
    let mut app = app(Matches::Many(sessions));
    app.keys = Some(Arc::new(token::Keys::random()));
    app.admin_key = Some("event key".into());
    app.voice.keys.shared = Some("k".into());
    (app, dir)
}

const CAMERA: &str = r#"{"name":"Mid","pos":[735,424,1348],"aim":[0,0,428]}"#;

#[test]
fn with_an_admin_key_only_who_has_it_starts_matches_places_cameras_uploads_and_gets_invites() {
    let (app, _dir) = keyed_app();
    let front = get(&app, "/", "");
    assert!(front.contains(r#"data-signed="""#) && front.contains(r#"action="admin""#) && !front.contains("serveme"), "{front}");
    assert!(post_watch(&app, "192.0.2.1%3A27020+tv").contains("Sign in first"));
    assert!(post(&app, "/cameras/cp_gullywash_f9", "", CAMERA).starts_with("HTTP/1.1 403"));
    assert!(post(&app, "/upload", "", r#"{"size":5000}"#).starts_with("HTTP/1.1 403"));

    let wrong = post(&app, "/admin", "", "key=event+kez");
    assert!(wrong.starts_with("HTTP/1.1 403") && wrong.contains("Wrong key") && !wrong.contains("stvtf_user="), "{wrong}");
    let signed = post(&app, "/admin", "", "key=event+key");
    assert!(signed.starts_with("HTTP/1.1 303") && signed.contains("Location: /\r\n"), "{signed}");
    // Over plain http, as at a LAN.
    assert!(signed.contains("HttpOnly; SameSite=Lax") && !signed.contains("Secure"), "{signed}");
    let cookie = signed.split("stvtf_user=").nth(1).map(|c| format!("stvtf_user={}", c.split(';').next().unwrap())).unwrap();

    assert!(get(&app, "/", &cookie).contains(r#"data-signed="1""#));
    let started = post(&app, "/watch", &cookie, "connect=192.0.2.1%3A27020+tv");
    let page = started.lines().find_map(|l| l.strip_prefix("Location: ")).unwrap_or_else(|| panic!("{started}")).to_string();
    assert!(post(&app, "/cameras/cp_gullywash_f9", &cookie, CAMERA).starts_with("HTTP/1.1 204"));
    assert!(post(&app, "/upload", &cookie, r#"{"size":5000}"#).starts_with("HTTP/1.1 200"));
    let id = page.trim_matches('/').trim_start_matches("w/");
    assert!(get(&app, &format!("{page}voice-invite"), &cookie).contains(&invite_of(&app, id)));
    assert!(get(&app, &format!("{page}voice-invite"), "").starts_with("HTTP/1.1 204"));
    // Anyone still watches, and opens a room.
    assert!(get(&app, &page, "").starts_with("HTTP/1.1 200"));
    sessions_of(&app).stop_all();
}

#[test]
fn without_an_admin_key_nobody_signs_in_with_one() {
    let app = app(Matches::Many(Sessions::new(false, 4, 20.0)));
    assert!(post(&app, "/admin", "", "key=").starts_with("HTTP/1.1 404"));
    assert!(!get(&app, "/", "").contains(r#"action="admin""#));
}
