//! A demo uploaded here, in parts, and played.

use super::*;

/// A server that keeps demos, and its folder.
fn upload_app() -> (TestApp, TempDir) {
    let dir = TempDir::new("uploads");
    let mut sessions = Sessions::new(false, 8, 20.0);
    sessions.store = Some(sessions::Store { dir: dir.to_path_buf(), keys: None });
    (app(Matches::Many(sessions)), dir)
}

fn put(app: &TestApp, path: &str, body: &[u8]) -> String {
    let mut send = format!("PUT {path} HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    send.extend_from_slice(body);
    request_to(app, &send).1
}

/// Sends `demo` in two parts; what the last request answers.
fn send(app: &TestApp, demo: &[u8], name: &str) -> String {
    let begun = post(app, "/upload", "", &format!(r#"{{"size":{}}}"#, demo.len()));
    assert!(begun.starts_with("HTTP/1.1 200") && begun.contains(r#""part":33554432"#), "{begun}");
    let id = begun.split(r#""id":""#).nth(1).unwrap().split('"').next().unwrap().to_string();
    let half = demo.len() / 2;
    assert!(put(app, &format!("/upload/{id}?at=0"), &demo[..half]).ends_with(&half.to_string()));
    // A part sent again (its answer was lost) is not added twice: where it is, instead.
    let again = put(app, &format!("/upload/{id}?at=0"), &demo[..half]);
    assert!(again.starts_with("HTTP/1.1 409") && again.ends_with(&half.to_string()), "{again}");
    assert!(put(app, &format!("/upload/{id}?at={half}"), &demo[half..]).ends_with(&demo.len().to_string()));
    post(app, &format!("/upload/{id}"), "", &format!(r#"{{"name":"{name}"}}"#))
}

#[test]
fn a_demo_uploaded_in_parts_plays_as_a_match_and_again_while_it_is_kept() {
    let (app, dir) = upload_app();
    assert!(get(&app, "/", "").contains(r#"data-signed="1""#), "nobody signs in here: anyone");
    assert!(get(&app, "/upload", "").contains("Location: /\r\n"), "the form is on the front page");
    assert!(get(&app, "/mumble", "").contains("<td>stv.tf-2</td>"));
    assert!(get(&app, "/discord", "").starts_with("HTTP/1.1 404"), "no bot to add here");
    let listed = get(&app, "/mumble.json", "");
    let listed: serde_json::Value = serde_json::from_str(listed.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["sha1"].as_str().unwrap().len() == 40 && c["name"].as_str().unwrap().starts_with("stv.tf"))
    );
    let demo = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem")).unwrap();
    let done = send(&app, &demo, "match.dem");
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");
    let page = page_of(&done);
    let number = sessions::id_demo(page.trim_matches('/').trim_start_matches("w/")).unwrap();
    assert!(sessions::is_own_demo(number) && page.starts_with("/w/demo/") && page.len() == "/w/demo/".len() + 14, "{page}");
    assert!(get(&app, &page, "").starts_with("HTTP/1.1 200"));
    let info = std::fs::read_to_string(dir.join(sessions::demo_info(number))).unwrap();
    assert!(info.contains(r#""pov":false"#) && info.contains(r#""map":"tc_hydro""#) && info.contains(r#""name":"match.dem""#), "{info}");
    // The same file again, from anyone, is the one kept.
    assert_eq!(page_of(&send(&app, &demo, "again.dem")), page);
    assert_eq!(std::fs::read_dir(&*dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".part")).count(), 0);
    // Its match ended, the link plays it again.
    let sessions = sessions_of(&app);
    let m = sessions.get(&sessions::demo_id(number)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !dir.join(sessions::demo_output(number)).exists() {
        assert!(Instant::now() < deadline, "never decoded");
        std::thread::sleep(Duration::from_millis(10));
    }
    sessions.stop_all();
    drop(m);
    assert!(get(&app, &page, "").starts_with("HTTP/1.1 200"), "played again from what is kept");
    sessions.stop_all();
}

#[test]
fn a_demo_sent_zipped_is_the_demo_and_someones_next_takes_the_place_of_their_last() {
    let (app, dir) = upload_app();
    let demo = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem")).unwrap();
    let plain = send(&app, &demo, "match.dem");
    let zipped = send(&app, &unpack::tests::zip_of(&[("match.dem", &demo, 8)]), "match.zip");
    assert!(zipped.starts_with("HTTP/1.1 200"), "{zipped}");
    assert_eq!(plain.split("\r\n\r\n").nth(1), zipped.split("\r\n\r\n").nth(1), "the same demo, the same link");
    let refused = send(&app, &unpack::tests::zip_of(&[("notes.txt", &[7; 2000], 0)]), "x.zip");
    assert!(refused.starts_with("HTTP/1.1 400") && refused.contains("No demo in it"), "{refused}");
    // One of each person is kept.
    let store = sessions::Store { dir: dir.to_path_buf(), keys: None };
    let keep = |bytes: &[u8], by| {
        let part = dir.join("demo-up-x.part");
        std::fs::write(&part, bytes).unwrap();
        upload::keep(&store, &part, "x.dem", Some(by), None).unwrap()
    };
    let other = [&demo[..], &[0]].concat();
    let (first, theirs) = (keep(&[&demo[..], &[9]].concat(), "steam:1"), keep(&other, "steam:2"));
    let kept = |demo| store.has(&sessions::demo_info(demo));
    assert!(kept(first) && kept(theirs));
    let second = keep(&[&demo[..], &[0, 0]].concat(), "steam:1");
    assert!(!kept(first) && kept(second) && kept(theirs), "their last went, another's stays");
    // Theirs to list: by who they count as, or by who signed in (a streamer counts as nobody).
    assert_eq!(upload::kept_by(&store, None, Some("steam:1")), [(second, "x.dem".to_string())]);
    let part = dir.join("demo-up-y.part");
    std::fs::write(&part, [&demo[..], &[1, 2, 3]].concat()).unwrap();
    let streamers = upload::keep(&store, &part, "<b>.dem", None, Some("u9")).unwrap();
    assert_eq!(upload::kept_by(&store, Some("u9"), None), [(streamers, "<b>.dem".to_string())]);
    assert_eq!(upload::kept_by(&store, None, None), []);
}

#[test]
fn what_is_no_tf2_demo_or_too_big_or_from_nobody_signed_in_is_refused() {
    let (mut app, dir) = upload_app();
    let junk = vec![7u8; 2000];
    let refused = send(&app, &junk, "x.dem");
    assert!(refused.starts_with("HTTP/1.1 400") && refused.contains("Not a TF2 demo"), "{refused}");
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0, "nothing of it is kept");
    assert!(post(&app, "/upload", "", r#"{"size":10}"#).contains("Not a demo"));
    assert!(post(&app, "/upload", "", r#"{"size":999999999999}"#).contains("Over 512 MB"));
    assert!(put(&app, &format!("/upload/{}?at=0", "ab".repeat(16)), b"x").starts_with("HTTP/1.1 404"));
    assert!(put(&app, "/upload/..%2fx?at=0", b"x").starts_with("HTTP/1.1 404"));
    // Behind a site: signed in.
    app.keys = Some(Arc::new(token::Keys::from_hex(&"42".repeat(32)).unwrap()));
    assert!(get(&app, "/", "").contains(r#"data-signed="""#));
    let refused = post(&app, "/upload", "", r#"{"size":5000}"#);
    assert!(refused.starts_with("HTTP/1.1 403") && refused.contains("Sign in first"), "{refused}");
}

#[test]
fn a_part_from_nobody_signed_in_or_of_no_upload_is_refused_before_its_body_is_read() {
    let (mut app, _dir) = upload_app();
    // The body announced never comes: an answer means it was not waited for.
    let unsent = |app: &TestApp| {
        let id = "ab".repeat(16);
        request_to(app, format!("PUT /upload/{id}?at=0 HTTP/1.1\r\nContent-Length: 1000\r\n\r\n").as_bytes()).1
    };
    let unknown = unsent(&app);
    assert!(unknown.starts_with("HTTP/1.1 404"), "{unknown}");
    app.keys = Some(Arc::new(token::Keys::from_hex(&"42".repeat(32)).unwrap()));
    let refused = unsent(&app);
    assert!(refused.starts_with("HTTP/1.1 403") && refused.contains("Sign in first"), "{refused}");
}

#[test]
fn beginning_another_upload_drops_the_one_under_way() {
    let dir = TempDir::new("uploads-under-way");
    let store = sessions::Store { dir: dir.to_path_buf(), keys: None };
    let size: upload::Begin = serde_json::from_str(r#"{"size":4096}"#).unwrap();
    let parts = || std::fs::read_dir(&dir).unwrap().count();
    let first = upload::begin(&size, &store, Some("steam:1")).unwrap();
    upload::begin(&size, &store, Some("steam:2")).unwrap();
    assert_eq!(parts(), 2);
    let second = upload::begin(&size, &store, Some("steam:1")).unwrap();
    assert_eq!(parts(), 2);
    assert_ne!(first["id"], second["id"]);
}

/// Begins an upload of `size` bytes: its id.
fn begin(app: &TestApp, size: usize) -> String {
    let begun = post(app, "/upload", "", &format!(r#"{{"size":{size}}}"#));
    begun.split(r#""id":""#).nth(1).unwrap().split('"').next().unwrap().to_string()
}

/// A part of `all` bytes for upload `id` at `at`, of which only `sent` are sent so far: the
/// connection it is on.
fn part_begun(served: &Served, id: &str, at: usize, all: usize, sent: &[u8]) -> TcpStream {
    let mut client = TcpStream::connect(served.at).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    client
        .write_all(format!("PUT /upload/{id}?at={at} HTTP/1.1\r\nConnection: close\r\nContent-Length: {all}\r\n\r\n").as_bytes())
        .unwrap();
    client.write_all(sent).unwrap();
    client
}

/// Waits until the upload's file is `len` long.
fn grown_to(dir: &TempDir, id: &str, len: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::fs::metadata(dir.join(format!("demo-up-{id}.part"))).unwrap().len() != len {
        assert!(Instant::now() < deadline, "never {len} long");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_part_is_written_as_it_comes_and_one_sent_meanwhile_waits_its_turn() {
    let (app, dir) = upload_app();
    let id = begin(&app, 4000);
    let served = Served::start(app.shared());
    let mut first = part_begun(&served, &id, 0, 2000, &[1; 1500]);
    grown_to(&dir, &id, 1500);
    // The same part again while the first is on its way in: answered once that is whole.
    let (again, its) = (app.shared(), id.clone());
    let second = std::thread::spawn(move || {
        let served = Served::start(again);
        let mut client = part_begun(&served, &its, 0, 2000, &[2; 2000]);
        let mut answer = String::new();
        let _ = client.read_to_string(&mut answer);
        answer
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(!second.is_finished(), "it waits");
    first.write_all(&[1; 500]).unwrap();
    let mut answer = String::new();
    let _ = first.read_to_string(&mut answer);
    assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("2000"), "{answer}");
    let answer = second.join().unwrap();
    assert!(answer.starts_with("HTTP/1.1 409") && answer.ends_with("2000"), "{answer}");
    assert_eq!(std::fs::read(dir.join(format!("demo-up-{id}.part"))).unwrap(), [1; 2000], "only the first was written");
}

#[test]
fn a_part_that_does_not_all_come_is_taken_off_again() {
    let (app, dir) = upload_app();
    let id = begin(&app, 4000);
    let served = Served::start(app.shared());
    // Its connection is lost.
    drop(part_begun(&served, &id, 0, 2000, &[1; 1500]));
    assert!(put(&app, &format!("/upload/{id}?at=0"), &[2; 2000]).ends_with("2000"), "sent again from where it began");
    // It stalls: dropped, so the one sent again need not wait for it.
    let stalled = part_begun(&served, &id, 2000, 2000, &[3; 100]);
    grown_to(&dir, &id, 2100);
    assert!(put(&app, &format!("/upload/{id}?at=2000"), &[4; 2000]).ends_with("4000"));
    drop(stalled);
    assert_eq!(std::fs::read(dir.join(format!("demo-up-{id}.part"))).unwrap(), [[2; 2000], [4; 2000]].concat());
}

#[test]
fn a_part_that_makes_the_demo_too_big_is_refused_and_not_kept() {
    let (app, dir) = upload_app();
    let id = begin(&app, 4000);
    let part = dir.join(format!("demo-up-{id}.part"));
    // As long as a demo may be already: the file need not be that long on disk.
    std::fs::File::options().write(true).open(&part).unwrap().set_len(upload::MAX_DEMO).unwrap();
    let refused = put(&app, &format!("/upload/{id}?at={}", upload::MAX_DEMO), b"x");
    assert!(refused.starts_with("HTTP/1.1 413") && refused.ends_with("Too big"), "{refused}");
    assert_eq!(std::fs::metadata(&part).unwrap().len(), upload::MAX_DEMO);
}

#[test]
fn a_demos_number_is_from_its_sha256_and_another_file_under_that_number_does_not_pass_for_it() {
    let dir = TempDir::new("uploads-numbers");
    let store = sessions::Store { dir: dir.to_path_buf(), keys: None };
    let demo = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../stvtf/tests/fixtures/tc_hydro.dem")).unwrap();
    let keep = |bytes: &[u8], by| {
        let part = dir.join("demo-up-x.part");
        std::fs::write(&part, bytes).unwrap();
        upload::keep(&store, &part, "x.dem", Some(by), None).unwrap()
    };
    let info = |n| std::fs::read_to_string(dir.join(sessions::demo_info(n))).unwrap();
    let first = keep(&demo, "steam:1");
    let sha = info(first).split(r#""sha256":""#).nth(1).unwrap()[..64].to_string();
    assert_eq!(u64::from_str_radix(&sha[..16], 16).unwrap() & ((1 << 50) - 1), first & ((1 << 50) - 1), "{sha}");
    assert_eq!(keep(&demo, "steam:2"), first, "the same file, the same number");
    // Another file was kept under its number (made to get it, or from before numbers were hashes):
    // the demo is kept under its next number, and from then on is known there.
    for other in [info(first).replace(&sha, &"0".repeat(64)), r#"{"by":"steam:1","name":"old.dem"}"#.to_string()] {
        std::fs::write(dir.join(sessions::demo_info(first)), other).unwrap();
        let second = keep(&demo, "steam:2");
        assert_ne!(second, first);
        assert!(info(second).contains(&sha) && !info(first).contains(&sha));
        assert_eq!(keep(&demo, "steam:3"), second);
        assert!(store.has(&sessions::demo_dem(first)), "the other stays");
    }
}
