//! Event streams, and who a client is behind a proxy.

use super::*;

#[test]
fn clients_are_told_apart_by_address_or_ipv6_prefix() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert!(on_our_network(ip("172.18.0.2")) && on_our_network(ip("::1")) && on_our_network(ip("fd00::1")));
    assert!(!on_our_network(ip("141.94.96.119")) && !on_our_network(ip("2001:db8::1")) && !on_our_network(ip("::ffff:141.94.96.119")));
    assert_eq!(client_key(ip("2001:db8:1:2:aaaa::1")), client_key(ip("2001:db8:1:2:bbbb::2")));
    assert_ne!(client_key(ip("2001:db8:1:2::1")), client_key(ip("2001:db8:1:3::1")));
    assert_eq!(client_key(ip("::ffff:203.0.113.1")), ip("203.0.113.1"));
}

/// A client of `/events`, and the server it is on.
struct EventStream {
    client: BufReader<TcpStream>,
    served: Served,
}

impl EventStream {
    fn open(app: &Arc<App>, send: &str) -> Self {
        let served = Served::start(app.clone());
        let mut client = TcpStream::connect(served.at).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        client.write_all(send.as_bytes()).unwrap();
        EventStream { client: BufReader::new(client), served }
    }

    /// What came in up to and including the first line with `needle`.
    fn read_to(&mut self, needle: &str) -> String {
        read_to(&mut self.client, needle)
    }

    /// Hangs up and waits for the server to notice, which it does when writing the next lines.
    fn close(mut self, hub: &SharedHub) {
        drop(self.client);
        drop(self.served.stop.take());
        let server = self.served.server.take().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !server.is_finished() {
            assert!(Instant::now() < deadline, "the stream outlived its client");
            publish(hub, &crate::testing::server("cp_process_f12"));
            std::thread::sleep(Duration::from_millis(1));
        }
        let _ = server.join();
    }
}

/// A chunked body's bytes, without the chunks' sizes.
struct Dechunked<R> {
    from: R,
    left: usize,
}

impl<R: BufRead> Read for Dechunked<R> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            let mut size = String::new();
            // The line that ends the chunk before, then this one's size.
            while size.trim().is_empty() {
                size.clear();
                if self.from.read_line(&mut size)? == 0 {
                    return Ok(0);
                }
            }
            self.left = usize::from_str_radix(size.trim(), 16).map_err(std::io::Error::other)?;
            if self.left == 0 {
                return Ok(0);
            }
        }
        let most = into.len().min(self.left);
        let n = self.from.read(&mut into[..most])?;
        self.left -= n;
        Ok(n)
    }
}

fn read_to(reader: &mut impl BufRead, needle: &str) -> String {
    let mut seen = String::new();
    while !seen.lines().last().is_some_and(|l| l.contains(needle)) {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap_or_else(|e| panic!("waiting for {needle}: {e}, after {seen}"));
        assert!(n > 0, "the stream ended waiting for {needle}, after {seen}");
        seen.push_str(&line);
    }
    seen
}

fn one_match() -> (Arc<App>, SharedHub) {
    let hub = SharedHub::default();
    (app(Matches::One(hub.clone())).shared(), hub)
}

fn heal() -> Line {
    Line::Heal(output::Heal { tick: 1, patient: PlayerId(4), healer: Some(PlayerId(3)), amount: 20, source: output::HealSource::Medigun })
}

#[test]
fn an_event_stream_sends_what_happened_and_then_what_happens() {
    let (app, hub) = one_match();
    publish(&hub, &server("cp_process_f12"));
    let mut stream = EventStream::open(&app, "GET /events HTTP/1.1\r\n\r\n");
    let head = stream.read_to("retry: 1000");
    assert!(head.starts_with("HTTP/1.1 200") && head.contains("content-type: text/event-stream"), "{head}");
    assert!(!head.contains("content-encoding"), "{head}");
    stream.read_to("cp_process_f12");
    publish(&hub, &server("cp_badlands"));
    let live = stream.read_to("cp_badlands");
    assert!(live.lines().last().unwrap().starts_with("data: {"), "{live}");
    stream.close(&hub);
}

#[test]
fn a_gzipped_event_stream_can_be_read_after_every_batch() {
    let (app, hub) = one_match();
    publish(&hub, &server("cp_process_f12"));
    let mut stream = EventStream::open(&app, "GET /events HTTP/1.1\r\nAccept-Encoding: gzip\r\n\r\n");
    let head = stream.read_to("access-control");
    assert!(head.contains("content-encoding: gzip"), "{head}");
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        stream.client.read_line(&mut line).unwrap();
    }
    let mut events = BufReader::new(GzDecoder::new(Dechunked { from: stream.client, left: 0 }));
    assert!(read_to(&mut events, "cp_process_f12").starts_with("retry: 1000"));
    // Only got here if the first batch was flushed; so must the next, with the stream still open.
    publish(&hub, &server("cp_badlands"));
    read_to(&mut events, "cp_badlands");
}

#[test]
fn only_streams_that_ask_hear_detail_lines() {
    let (app, hub) = one_match();
    let mut plain = EventStream::open(&app, "GET /events HTTP/1.1\r\n\r\n");
    let mut detail = EventStream::open(&app, "GET /events?detail=1 HTTP/1.1\r\n\r\n");
    plain.read_to("retry:");
    detail.read_to("retry:");
    // Both are subscribed once this line reaches them.
    publish(&hub, &server("cp_process_f12"));
    plain.read_to("cp_process_f12");
    detail.read_to("cp_process_f12");
    publish(&hub, &heal());
    publish(&hub, &server("cp_badlands"));
    assert!(!plain.read_to("cp_badlands").contains("\"heal\""));
    assert!(detail.read_to("cp_badlands").contains("\"heal\""));
    plain.close(&hub);
    detail.close(&hub);
}

#[test]
fn closing_a_match_stream_frees_its_viewer_and_slot() {
    let sessions = Sessions::new(false, 1, 20.0);
    sessions.pin("demo", |_| {});
    let m = sessions.get("demo").unwrap();
    let app = app(Matches::Many(sessions)).shared();
    let mut stream = EventStream::open(&app, "GET /w/demo/events HTTP/1.1\r\n\r\n");
    stream.read_to("retry:");
    assert!(m.watched());
    assert_eq!(app.streams.lock().unwrap().values().sum::<usize>(), 1);
    stream.close(&m.hub);
    // Its writer notices a moment after the connection is gone.
    let deadline = Instant::now() + Duration::from_secs(5);
    while m.watched() || !app.streams.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the stream outlived its client");
        publish(&m.hub, &server("cp_process_f12"));
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A quiet stream notices at once that its client hung up: nothing needs to be sent to it first.
#[test]
fn a_quiet_stream_whose_client_hangs_up_frees_its_slot() {
    let (app, _hub) = one_match();
    let mut stream = EventStream::open(&app, "GET /events HTTP/1.1\r\n\r\n");
    stream.read_to("retry:");
    assert_eq!(app.streams.lock().unwrap().values().sum::<usize>(), 1);
    drop(stream.client);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app.streams.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the stream outlived its client");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Told to stop (a deploy), the server ends its streams, quiet or gzipped, so it can exit.
#[test]
fn streams_end_when_the_server_stops() {
    let (app, hub) = one_match();
    for send in ["GET /events HTTP/1.1\r\n\r\n", "GET /events HTTP/1.1\r\nAccept-Encoding: gzip\r\n\r\n"] {
        let mut stream = EventStream::open(&app, send);
        stream.read_to("access-control");
        publish(&hub, &server("cp_process_f12"));
        let stopped = Instant::now();
        drop(stream.served.stop.take());
        // The body ends, and so does the server.
        let mut rest = Vec::new();
        stream.client.read_to_end(&mut rest).unwrap();
        assert!(rest.ends_with(b"0\r\n\r\n"), "{}", String::from_utf8_lossy(&rest));
        stream.served.end().unwrap();
        assert!(stopped.elapsed() < Duration::from_secs(1), "{:?}", stopped.elapsed());
    }
}

#[test]
fn too_many_streams_are_refused_and_not_counted_as_viewers() {
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    let (one, _hub) = one_match();
    let _open: Vec<_> = (0..MAX_STREAMS_PER_CLIENT).map(|_| one.stream_slot(loopback).unwrap()).collect();
    assert!(EventStream::open(&one, "GET /events HTTP/1.1\r\n\r\n").read_to("HTTP/1.1").starts_with("HTTP/1.1 429"));

    let sessions = Sessions::new(false, 1, 20.0);
    sessions.pin("demo", |_| {});
    let m = sessions.get("demo").unwrap();
    let many = app(Matches::Many(sessions)).shared();
    let _open: Vec<_> = (0..MAX_STREAMS_PER_CLIENT).map(|_| many.stream_slot(loopback).unwrap()).collect();
    assert!(EventStream::open(&many, "GET /w/demo/events HTTP/1.1\r\n\r\n").read_to("HTTP/1.1").starts_with("HTTP/1.1 429"));
    assert!(!m.watched());
}

#[test]
fn only_a_proxy_of_ours_is_believed_about_the_client() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let claimed = [ip("203.0.113.9")];
    assert_eq!(client_of(true, &claimed, ip("172.18.0.2")), ip("203.0.113.9"));
    assert_eq!(client_of(true, &claimed, ip("141.94.96.119")), ip("141.94.96.119"), "a stranger cannot choose whose streams count");
    assert_eq!(client_of(true, &[], ip("172.18.0.2")), ip("172.18.0.2"));
    // Visitor, Cloudflare, our proxy: the visitor, whatever they claimed before that.
    let via = [ip("10.0.0.1"), ip("81.2.69.160"), ip("162.158.1.2")];
    assert_eq!(client_of(true, &via, ip("172.18.0.2")), ip("81.2.69.160"));
    assert_eq!(client_of(true, &[ip("81.2.69.160"), ip("2a06:98c0::1")], ip("172.18.0.2")), ip("81.2.69.160"));
    // Straight to our proxy, claiming to be Cloudflare: themselves.
    assert_eq!(client_of(true, &[ip("81.2.69.160"), ip("162.158.1.2"), ip("89.160.20.112")], ip("172.18.0.2")), ip("89.160.20.112"));
    assert_eq!(client_of(true, &[ip("127.0.0.1"), ip("89.160.20.112")], ip("172.18.0.2")), ip("89.160.20.112"));
    assert_eq!(client_of(false, &claimed, ip("172.18.0.2")), ip("172.18.0.2"), "nobody is believed where no proxy is in front");
    assert!(is_cloudflare(ip("104.27.255.255")) && !is_cloudflare(ip("104.28.0.0")));
    assert!(is_cloudflare(ip("::ffff:173.245.63.1")) && !is_cloudflare(ip("2a06:98c8::")));
}

/// A Cloudflare Worker's requests come from a Cloudflare address, with what it wrote before it.
#[test]
fn a_second_cloudflare_hop_is_the_client_and_not_believed() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let worker = ip("2a06:98c0:3600::103");
    for forged in ["127.0.0.1", "203.0.113.9", "10.0.0.1", "162.158.9.9"] {
        assert_eq!(client_of(true, &[ip(forged), worker, ip("162.158.1.2")], ip("172.18.0.2")), ip("2a06:98c0:3600::"), "{forged}");
    }
    // Nor a second proxy of ours: a visitor at a LAN's proxy cannot be another.
    assert_eq!(client_of(true, &[ip("192.168.1.7"), ip("192.168.1.50")], ip("127.0.0.1")), ip("192.168.1.50"));
}

#[test]
fn no_address_from_a_header_is_this_machine() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let nobody = ip("0.0.0.0");
    assert_eq!(client_of(true, &[ip("127.0.0.1")], ip("172.18.0.2")), nobody);
    assert_eq!(client_of(true, &[ip("::1")], ip("172.18.0.2")), nobody);
    assert_eq!(client_of(true, &[ip("::ffff:127.0.0.1"), ip("162.158.1.2")], ip("172.18.0.2")), nobody);
    assert_eq!(client_of(true, &[], ip("127.0.0.1")), nobody, "behind a proxy, nor is who connected");
    assert!(counted(None, None, nobody).is_some());
    assert_eq!(client_of(false, &[], ip("127.0.0.1")), ip("127.0.0.1"));
}

#[test]
fn forwarded_addresses_are_read_from_the_end_up_to_the_first_that_is_none() {
    let forwarded = |value: &str| asked::forwarded(value).iter().map(ToString::to_string).collect::<Vec<_>>().join(" ");
    assert_eq!(forwarded("203.0.113.9"), "203.0.113.9");
    assert_eq!(forwarded("198.51.100.7, 203.0.113.9"), "198.51.100.7 203.0.113.9");
    assert_eq!(forwarded("2001:db8::1"), "2001:db8::1");
    assert_eq!(forwarded("203.0.113.9, nonsense"), "");
    assert_eq!(forwarded("x, 203.0.113.9"), "203.0.113.9");
    assert_eq!(forwarded("198.51.100.7, , 81.2.69.160,162.158.1.2"), "81.2.69.160 162.158.1.2");
    assert_eq!(forwarded(""), "");
}

#[test]
fn streams_behind_a_proxy_are_capped_per_forwarded_client() {
    let hub = SharedHub::default();
    let mut app = app(Matches::One(hub.clone()));
    app.proxied = true;
    let app = app.shared();
    let full: IpAddr = "203.0.113.9".parse().unwrap();
    let _open: Vec<_> = (0..MAX_STREAMS_PER_CLIENT).map(|_| app.stream_slot(full).unwrap()).collect();
    let mut refused = EventStream::open(&app, "GET /events HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n");
    assert!(refused.read_to("HTTP/1.1").starts_with("HTTP/1.1 429"));
    let mut other = EventStream::open(&app, "GET /events HTTP/1.1\r\nX-Forwarded-For: 203.0.113.10\r\n\r\n");
    other.read_to("retry:");
    other.close(&hub);
}

/// At a LAN everyone has a private address: none of them is a proxy unless the server is told so.
#[test]
fn x_forwarded_for_counts_only_behind_a_proxy() {
    let claimed: IpAddr = "203.0.113.9".parse().unwrap();
    let asks = "GET /events HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9\r\n\r\n";
    for (proxied, answer) in [(false, "HTTP/1.1 200"), (true, "HTTP/1.1 429")] {
        let mut one = app(Matches::One(SharedHub::default()));
        one.proxied = proxied;
        let one = one.shared();
        let _open: Vec<_> = (0..MAX_STREAMS_PER_CLIENT).map(|_| one.stream_slot(claimed).unwrap()).collect();
        let said = EventStream::open(&one, asks).read_to("HTTP/1.1");
        assert!(said.starts_with(answer), "proxied {proxied}: {said}");
    }
}
