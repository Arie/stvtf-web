//! The real program, started as a user would. `--replay` needs no network; started without a
//! match to play, the program would fetch and build the most played maps.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stvtf-web-smoke-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const RECORDING: &str =
    r#"{"type":"server","tick":5,"map":"cp_badlands","hostname":"SourceTV","tick_interval":0.015,"max_players":25,"spawn_count":1}"#;

/// The server, stopped when dropped, also when a test fails.
struct Server {
    child: Child,
    address: String,
    dir: PathBuf,
}

impl Server {
    fn start(name: &str) -> Self {
        let dir = temp_dir(name);
        let recording = dir.join("match.jsonl");
        std::fs::write(&recording, format!("{RECORDING}\n")).unwrap();
        Server::run(dir, &["--replay".as_ref(), recording.as_os_str()])
    }

    /// Runs the program on a free port with `dir` as its cache and backpack, until it answers.
    fn run(dir: PathBuf, args: &[&OsStr]) -> Self {
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let child = Command::new(env!("CARGO_BIN_EXE_stvtf-web"))
            .args(args)
            .args(["--listen", &address])
            .args(["--cache".as_ref(), dir.as_os_str()])
            .args(["--backpack".as_ref(), dir.as_os_str()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = Server { child, address, dir };
        let deadline = Instant::now() + Duration::from_secs(10);
        // Only a real answer counts: connecting to a free port can succeed, to itself.
        while !server.try_get("/up").is_some_and(|r| r.starts_with("HTTP/1.1 200") && r.ends_with("ok")) {
            assert!(Instant::now() < deadline, "the server did not start answering");
            sleep(Duration::from_millis(10));
        }
        server
    }

    fn connect(&self, path: &str) -> std::io::Result<TcpStream> {
        let mut s = TcpStream::connect(&self.address)?;
        s.set_read_timeout(Some(Duration::from_secs(10)))?;
        write!(s, "GET {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")?;
        Ok(s)
    }

    fn try_get(&self, path: &str) -> Option<String> {
        let mut response = String::new();
        self.connect(path).ok()?.read_to_string(&mut response).ok()?;
        Some(response)
    }

    fn get(&self, path: &str) -> String {
        self.try_get(path).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_viewer_gets_the_page_its_modules_and_the_match() {
    let server = Server::start("viewer");
    let page = server.get("/");
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    // The page asks for its code under the build's version, which the server must then have.
    let main = page.split('"').find(|s| s.starts_with("app/") && s.ends_with("/main.js")).unwrap_or_else(|| panic!("{page}"));
    assert!(!main.contains("/dev/"), "{main}");
    let module = server.get(&format!("/{main}"));
    assert!(module.starts_with("HTTP/1.1 200") && module.contains("text/javascript"), "{module}");

    let mut events = BufReader::new(server.connect("/events").unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "no match on the stream");
        let mut line = String::new();
        assert!(events.read_line(&mut line).unwrap() > 0, "the stream ended");
        if line.starts_with("data: ") && line.contains(r#""map":"cp_badlands""#) {
            break;
        }
    }
}

#[test]
fn the_command_line_is_checked_before_serving() {
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_stvtf-web")).args(args).output().unwrap();
    let help = run(&["--help"]);
    assert!(help.status.success() && String::from_utf8_lossy(&help.stdout).contains("--replay"));
    assert!(!run(&["--no-such-option"]).status.success());
    // On the internet without a key: it says why and serves nothing.
    let keyless = Command::new(env!("CARGO_BIN_EXE_stvtf-web"))
        .args(["--public", "--no-warm", "--listen", "127.0.0.1:0"])
        .env_remove("STVTF_TOKEN_KEY")
        .env_remove("STVTF_ADMIN_KEY")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&keyless.stderr);
    assert!(!keyless.status.success() && said.contains("cannot start --public without a key"), "{said}");
}

/// What a deploy does: the old process is told to stop, and the new one takes over its matches.
#[cfg(unix)]
#[test]
fn a_stopped_server_exits_cleanly_and_the_next_one_has_its_matches() {
    let dir = temp_dir("restart");
    let store = dir.join("sessions");
    let args: [&OsStr; 3] = ["--no-warm".as_ref(), "--sessions".as_ref(), store.as_os_str()];
    let mut first = Server::run(dir.clone(), &args);

    // A SourceTV server that refuses the watcher, not an unreachable one: the watcher only notices
    // a stop between its attempts, and each attempt waits up to 9 s for an answer that never comes.
    let tv = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = tv.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut packet = [0; 2048];
        while let Ok((n, from)) = tv.recv_from(&mut packet) {
            // Connectionless, "rejected", the nonce the request came with, and why.
            let reply = [b"\xff\xff\xff\xff9", &packet[5..n.max(9)][..4], b"not now\0"].concat();
            let _ = tv.send_to(&reply, from);
        }
    });
    let body = format!("connect=127.0.0.1%3A{port}");
    let mut form = TcpStream::connect(&first.address).unwrap();
    let form_type = "Content-Type: application/x-www-form-urlencoded";
    write!(form, "POST /watch HTTP/1.1\r\nConnection: close\r\n{form_type}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut started = String::new();
    form.read_to_string(&mut started).unwrap();
    assert!(started.starts_with("HTTP/1.1 303"), "{started}");
    let page = started.lines().find_map(|l| l.strip_prefix("location: ")).unwrap().to_string();
    assert!(first.get(&page).starts_with("HTTP/1.1 200"));

    let interrupted = Command::new("kill").args(["-TERM", &first.child.id().to_string()]).status().unwrap();
    assert!(interrupted.success());
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = first.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the server did not stop");
        sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(0));
    assert!(!dir.join("demostf").exists(), "--no-warm fetches no overviews");

    let saved: Vec<_> = std::fs::read_dir(&store).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(saved.len(), 4, "the match, its recording, given, and which process owns the folder: {saved:?}");

    // Forgotten, not dropped, so its files stay for the next server.
    std::mem::forget(first);
    let second = Server::run(dir, &args);
    assert!(second.get(&page).starts_with("HTTP/1.1 200"), "the same link still works");
    assert!(second.get("/w/00000000000000000000000000000000/").starts_with("HTTP/1.1 404"));
}
