//! Rate limits per address: on what opens matches, uploads, and posts to rooms.

use super::*;
use crate::web::throttle::Throttle;

/// `POST path` from `from` (as the proxy says), with an empty JSON body: its status line.
fn post_from(app: &TestApp, path: &str, from: &str) -> String {
    let send =
        format!("POST {path} HTTP/1.1\r\nX-Forwarded-For: {from}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}");
    let said = request_to(app, send.as_bytes()).1;
    said.lines().next().unwrap_or_default().to_string()
}

/// A demo server behind a proxy, limited as for `people` behind each address.
fn limited_app(people: u32) -> (TestApp, TempDir) {
    let (mut app, dir) = demo_app();
    app.proxied = true;
    app.throttle = Throttle::new(people);
    (app, dir)
}

/// How many of `n` posts to `path` from `from` are answered before the first `429`.
fn taken(app: &TestApp, path: &str, from: &str, n: usize) -> usize {
    (0..n).take_while(|_| !post_from(app, path, from).starts_with("HTTP/1.1 429")).count()
}

#[test]
fn an_address_over_its_share_is_answered_429_and_others_are_not() {
    let (app, _dir) = limited_app(1);
    // Opening: 10 at once for one person.
    assert_eq!(taken(&app, "/w/demo/room", "203.0.113.9", 20), 10);
    let refused = request_to(&app, b"POST /watch HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9\r\nContent-Length: 0\r\n\r\n").1;
    assert!(refused.starts_with("HTTP/1.1 429") && refused.contains("Retry-After: ") && refused.ends_with("Slow down"), "{refused}");
    // Its body is not read: the client is told the connection closes, so it does not reuse it.
    assert!(refused.to_ascii_lowercase().contains("connection: close"), "{refused}");
    // A demo with its comms is built for a download: that counts as opening.
    let demo = request_to(&app, b"GET /w/demo/demos/x.dem HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n").1;
    assert!(demo.starts_with("HTTP/1.1 429"), "{demo}");
    // Each kind on its own, and only on what costs: a page is not held back.
    assert_ne!(post_from(&app, "/upload", "203.0.113.9"), "HTTP/1.1 429 Too Many Requests");
    let page = request_to(&app, b"GET /w/demo/room HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n").1;
    assert!(!page.starts_with("HTTP/1.1 429"), "{page}");
    // Another address, and the same one's /64 for IPv6.
    assert_ne!(post_from(&app, "/w/demo/room", "203.0.113.10"), "HTTP/1.1 429 Too Many Requests");
    assert_eq!(taken(&app, "/watch", "2001:db8::1", 20), 10);
    assert_eq!(post_from(&app, "/watch", "2001:db8::2"), "HTTP/1.1 429 Too Many Requests");
}

#[test]
fn uploads_and_room_posts_have_shares_of_their_own() {
    let (app, _dir) = limited_app(1);
    assert!((30..40).contains(&taken(&app, "/upload", "203.0.113.9", 40)), "one a second comes back");
    assert_eq!(post_from(&app, "/upload/x", "203.0.113.9"), "HTTP/1.1 429 Too Many Requests");
    // 20 a second come back: a slow machine takes some more.
    assert!((100..1000).contains(&taken(&app, "/r/abc/view", "203.0.113.9", 1000)));
    assert!(taken(&app, "/r/abc/camera", "203.0.113.9", 1000) < 1000);
    // Asking the leagues has a small share of its own.
    assert_eq!(taken(&app, "/r/abc/leagues", "203.0.113.10", 20), 4);
    // The voice bot's posts are not a room's.
    assert_ne!(post_from(&app, "/r/abc/voice", "203.0.113.9"), "HTTP/1.1 429 Too Many Requests");
}

#[test]
fn a_lan_behind_one_address_gets_the_share_of_as_many_people() {
    let (app, _dir) = limited_app(3);
    assert_eq!(taken(&app, "/w/demo/room", "203.0.113.9", 40), 30);
    let (app, _dir) = limited_app(0);
    assert_eq!(taken(&app, "/w/demo/room", "203.0.113.9", 40), 40, "0: no limits");
}

#[test]
fn an_address_reports_fewer_page_faults_than_are_taken_of_all_however_many_people_it_is() {
    let (app, _dir) = limited_app(16);
    assert_eq!(taken(&app, "/fault", "203.0.113.9", 40), 10);
    assert_eq!(post_from(&app, "/fault", "203.0.113.10"), "HTTP/1.1 204 No Content", "another's are still taken");
}

#[test]
fn this_machine_has_no_limit() {
    let (mut app, _dir) = demo_app();
    app.throttle = Throttle::new(1);
    let watch = || request_to(&app, b"POST /watch HTTP/1.1\r\nContent-Length: 0\r\n\r\n").1;
    assert!((0..20).all(|_| !watch().starts_with("HTTP/1.1 429")));
}

#[test]
fn behind_a_proxy_nobody_is_this_machine_and_a_bad_header_hides_nobody() {
    let (app, _dir) = limited_app(1);
    assert_eq!(taken(&app, "/watch", "127.0.0.1", 20), 10, "a forged loopback");
    let (app, _dir) = limited_app(1);
    assert_eq!(taken(&app, "/watch", "203.0.113.9", 20), 10);
    // What a client wrote before the proxy's entry changes nothing, an address or not.
    for before in ["x", "127.0.0.1", "198.51.100.7"] {
        assert_eq!(post_from(&app, "/watch", &format!("{before}, 203.0.113.9")), "HTTP/1.1 429 Too Many Requests", "{before}");
    }
    assert_ne!(post_from(&app, "/watch", "x, 203.0.113.10"), "HTTP/1.1 429 Too Many Requests");
}
