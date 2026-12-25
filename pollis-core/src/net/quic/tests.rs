//! The transport against local HTTP/3 + HTTPS servers (#2357), the benchmark harness, and the
//! live checks against the dev DS (`#[ignore]`; run by hand, see the bottom of this file).

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::NamedGroup;

use super::memory::{PathMemory, Verdict};
use super::testing::{Impair, Pki, Servers, TcpProxy, UdpProxy};
use super::{Class, Options, Overrides, Route, Transport};

/// A local address standing in for "the network this request leaves from".
fn network(n: u32) -> IpAddr {
    IpAddr::from((0x0a00_0000 | n).to_be_bytes())
}

struct Rig {
    transport: Arc<Transport>,
    client: reqwest::Client,
    local: Arc<Mutex<IpAddr>>,
}

fn rig(pki: &Pki, quic_to: Option<SocketAddr>, head_start: Duration) -> Rig {
    let local = Arc::new(Mutex::new(network(1)));
    let overrides = Overrides {
        quic_addr: Some(Arc::new(move |_: &str, _: u16| quic_to)),
        local_ip: Some(Arc::clone(&local)),
    };
    let opts = Options {
        head_start,
        handshake_timeout: Duration::from_secs(1),
        read_timeout: super::READ_TIMEOUT,
        enabled: true,
        roots: pki.roots.clone(),
        verifier: None,
        overrides,
    };
    Rig { transport: Arc::new(Transport::new(opts, PathMemory::ephemeral())), client: pki.tcp_client(), local }
}

const DS: Route<'static> = Route { label: "test", via_overlay: false, prior_knowledge: true };

impl Rig {
    async fn send(&self, method: reqwest::Method, url: &str, class: Class, route: Route<'_>) -> (reqwest::Response, Duration) {
        let started = Instant::now();
        let mut builder = self.client.request(method.clone(), url);
        if method == reqwest::Method::POST {
            builder = builder.body("{\"k\":1}");
        }
        let resp = self.transport.execute(&self.client, builder.build().unwrap(), class, route).await.expect("request");
        (resp, started.elapsed())
    }

    async fn read(&self, url: &str) -> (reqwest::Response, Duration) {
        self.send(reqwest::Method::POST, url, Class::Read, DS).await
    }

    async fn write(&self, url: &str) -> (reqwest::Response, Duration) {
        self.send(reqwest::Method::POST, url, Class::Write, DS).await
    }
}

fn via(resp: &reqwest::Response) -> String {
    resp.headers().get("x-transport").and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

/// Session tickets arrive after the handshake; give the client a moment to store them.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

/// The QUIC handshake is built on `pollis-tls`'s provider: X25519MLKEM768 offered first, the
/// classical groups behind it, and the hybrid is what a server that knows it agrees to.
#[tokio::test]
async fn quic_offers_the_hybrid_first_and_negotiates_it() {
    let pki = Pki::new();
    let config = super::rustls_client_config(pki.roots.clone(), None);
    let offered: Vec<NamedGroup> = config.crypto_provider().kx_groups.iter().map(|g| g.name()).collect();
    let pollis: Vec<NamedGroup> = pollis_tls::provider().kx_groups.iter().map(|g| g.name()).collect();
    assert_eq!(offered, pollis);
    assert_eq!(offered[0], NamedGroup::X25519MLKEM768);

    let servers = Servers::start(&pki, true, true).await;
    let r = rig(&pki, servers.udp, Duration::from_secs(2));
    let (resp, _) = r.read(&servers.url("/v1/read/devices")).await;
    assert_eq!(via(&resp), "h3");
    assert_eq!(resp.version(), reqwest::Version::HTTP_3);
    assert_eq!(*servers.groups.lock().unwrap(), vec![NamedGroup::X25519MLKEM768]);

    // A server without the hybrid still gets a classical share in the same ClientHello.
    let classical = Servers::start(&pki, true, false).await;
    let r = rig(&pki, classical.udp, Duration::from_secs(2));
    let (resp, _) = r.read(&classical.url("/v1/read/devices")).await;
    assert_eq!(via(&resp), "h3");
    assert_eq!(*classical.groups.lock().unwrap(), vec![NamedGroup::X25519]);
}

/// A write never rides 0-RTT early data, on a fresh resumed connection or on one a read opened
/// with 0-RTT; a read does. Checked on the wire (0-RTT packets through the proxy) and at the
/// server (did the request arrive before the handshake completed).
#[tokio::test]
async fn zero_rtt_carries_reads_and_never_writes() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    // An RTT, so "arrived before the handshake completed" has a full RTT of margin.
    let proxy = UdpProxy::start(servers.udp.unwrap(), Impair { rtt: Duration::from_millis(120), ..Impair::default() }).await;
    let r = rig(&pki, Some(proxy.addr), Duration::from_secs(2));
    let url = servers.url("/v1/read/devices");

    let (resp, _) = r.read(&url).await;
    assert_eq!(via(&resp), "h3");
    assert_eq!(proxy.zero_rtt.load(Ordering::SeqCst), 0, "a first connection has nothing to resume");
    settle().await;

    // A write on a resumable connection: full handshake first, nothing early.
    r.transport.close_connections();
    let (resp, _) = r.write(&servers.url("/v1/messages/send")).await;
    assert_eq!(via(&resp), "h3");
    assert_eq!(proxy.zero_rtt.load(Ordering::SeqCst), 0, "a write sent 0-RTT packets");
    assert!(!servers.seen().last().unwrap().early);
    settle().await;

    // A read on a resumed connection goes in the first flight.
    r.transport.close_connections();
    let (resp, _) = r.read(&url).await;
    assert_eq!(via(&resp), "h3");
    assert!(proxy.zero_rtt.load(Ordering::SeqCst) > 0, "the read did not use 0-RTT");
    assert!(servers.seen().last().unwrap().early);
    assert_eq!(r.transport.stats().zero_rtt_requests, 1);
    settle().await;

    // A read and a write together on a connection the read resumes with 0-RTT: the read goes
    // early, the write waits for the handshake.
    r.transport.close_connections();
    let read = r.read(&url);
    let send_url = servers.url("/v1/messages/send");
    let write = r.write(&send_url);
    let ((read, _), (write, _)) = tokio::join!(read, write);
    assert_eq!((via(&read), via(&write)), ("h3".into(), "h3".into()));
    let seen = servers.seen();
    let read_seen = seen.iter().rev().find(|s| s.path == "/v1/read/devices").unwrap();
    let write_seen = seen.iter().rev().find(|s| s.path == "/v1/messages/send").unwrap();
    assert_eq!(read_seen.connection, write_seen.connection, "one connection");
    assert!(read_seen.early, "the read rode 0-RTT");
    assert!(!write_seen.early, "the write waited for the handshake");
    assert!(write_seen.at >= read_seen.at);
}

/// A server that will not act on early data answers 425; the read is sent again once the
/// handshake completes, and the caller sees only the answer.
#[tokio::test]
async fn a_read_refused_as_too_early_is_resent_after_the_handshake() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    servers.behaviour.lock().unwrap().too_early = true;
    let proxy = UdpProxy::start(servers.udp.unwrap(), Impair { rtt: Duration::from_millis(120), ..Impair::default() }).await;
    let r = rig(&pki, Some(proxy.addr), Duration::from_secs(2));
    let url = servers.url("/v1/read/devices");
    r.read(&url).await;
    settle().await;
    r.transport.close_connections();

    let (resp, _) = r.read(&url).await;
    assert_eq!(resp.status(), 200);
    let seen = servers.seen();
    let tail: Vec<bool> = seen.iter().rev().take(2).map(|s| s.early).collect();
    assert_eq!(tail, vec![false, true], "early, refused; then again after the handshake");
    assert_eq!(r.transport.stats().early_retries, 1);
}

/// A network that drops UDP: the first request waits out the head start and goes over TCP; once
/// QUIC has failed there, later requests skip it. Another network tries QUIC again.
#[tokio::test]
async fn udp_blocked_falls_back_to_tcp_and_the_network_remembers() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    let blackhole = UdpProxy::start(servers.udp.unwrap(), Impair { blackhole: true, ..Impair::default() }).await;
    let head_start = Duration::from_millis(300);
    let r = rig(&pki, Some(blackhole.addr), head_start);
    let url = servers.url("/v1/read/devices");

    let (resp, took) = r.read(&url).await;
    assert_eq!((resp.status().as_u16(), via(&resp).as_str()), (200, "tcp"));
    assert!(took >= head_start, "{took:?}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while r.transport.verdict(&servers.origin()) != Some(Verdict::Broken) {
        assert!(Instant::now() < deadline, "the failed QUIC attempt was not recorded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (resp, took) = r.write(&servers.url("/v1/messages/send")).await;
    assert_eq!(via(&resp), "tcp");
    assert!(took < head_start / 2, "a known-blocked network paid the race again: {took:?}");
    let s = r.transport.stats();
    assert_eq!((s.quic_handshakes, s.skipped_blocked, s.head_starts_lost), (1, 1, 1));
    assert!(servers.seen().iter().all(|s| s.via == "tcp"));
    assert_eq!(servers.h3_connections.load(Ordering::SeqCst), 0);

    // A different network: QUIC is worth trying again.
    *r.local.lock().unwrap() = network(2);
    let (resp, _) = r.read(&url).await;
    assert_eq!(via(&resp), "tcp");
    assert_eq!(r.transport.stats().quic_handshakes, 2);
}

/// The phone's stuck launch: a push opens a connection, the device sleeps (so the idle timer
/// never fires), the server forgets the connection, and the next request goes out on it.
/// Takes up to a minute when it fails, so it is run by hand after a networking change:
/// `cargo test -p pollis-core --lib stale_connection -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn stale_connection_does_not_hang_the_next_request() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    let proxy = UdpProxy::start(servers.udp.unwrap(), Impair::default()).await;
    let r = rig(&pki, Some(proxy.addr), Duration::from_secs(1));
    r.read(&servers.url("/v1/push/fetch")).await;
    settle().await;

    proxy.forgotten.store(true, Ordering::SeqCst);
    let started = Instant::now();
    let request = r.client.post(servers.url("/v1/auth/account-probe")).body("{}").build().unwrap();
    let result = r.transport.execute(&r.client, request, Class::Write, DS).await;
    let took = started.elapsed();
    println!("silent connection: {} after {took:?}", result.map_or_else(|e| e.to_string(), |x| x.status().to_string()));
    assert!(took < Duration::from_secs(5), "hung for {took:?}");
}

/// The same sleep, with the wall clock showing it: the old connection is never tried.
#[tokio::test]
#[ignore]
async fn stale_connection_is_replaced_after_a_sleep() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    let proxy = UdpProxy::start(servers.udp.unwrap(), Impair::default()).await;
    let r = rig(&pki, Some(proxy.addr), Duration::from_secs(1));
    r.read(&servers.url("/v1/push/fetch")).await;
    settle().await;

    proxy.forgotten.store(true, Ordering::SeqCst);
    r.transport.pretend_asleep(Duration::from_secs(61));
    let (resp, took) = r.write(&servers.url("/v1/auth/account-probe")).await;
    println!("after a sleep: {} over {} in {took:?}", resp.status(), via(&resp));
    assert_eq!((resp.status().as_u16(), via(&resp).as_str()), (200, "h3"));
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(servers.h3_connections.load(Ordering::SeqCst), 2);
}

/// A slow answer is not a dead connection: the server acknowledged the request.
#[tokio::test]
#[ignore]
async fn stale_connection_check_leaves_a_slow_answer_alone() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    servers.behaviour.lock().unwrap().delay = Duration::from_secs(6);
    let r = rig(&pki, servers.udp, Duration::from_secs(1));
    let (resp, took) = r.write(&servers.url("/v1/messages/send")).await;
    println!("slow answer: {} over {} in {took:?}", resp.status(), via(&resp));
    assert_eq!((resp.status().as_u16(), via(&resp).as_str()), (200, "h3"));
}

/// Reconnect budget (#2357): a Wi-Fi/cellular switch with a request in flight costs no failed
/// request and no new handshake; the connection moves to the new path.
#[tokio::test]
async fn a_request_in_flight_survives_a_network_switch() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    let r = Arc::new(rig(&pki, servers.udp, Duration::from_secs(2)));
    let url = servers.url("/v1/read/devices");
    assert_eq!(via(&r.read(&url).await.0), "h3");

    servers.behaviour.lock().unwrap().delay = Duration::from_millis(600);
    let inflight = {
        let r = Arc::clone(&r);
        let url = url.clone();
        tokio::spawn(async move { r.read(&url).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The OS moved us: a new local address, and the old socket is gone.
    *r.local.lock().unwrap() = network(2);
    r.transport.migrate();
    let (resp, _) = inflight.await.unwrap();
    assert_eq!((resp.status().as_u16(), via(&resp).as_str()), (200, "h3"));
    assert_eq!(resp.text().await.unwrap(), "{}");

    // The next request notices the new network itself and keeps the same connection.
    servers.behaviour.lock().unwrap().delay = Duration::ZERO;
    *r.local.lock().unwrap() = network(3);
    assert_eq!(via(&r.read(&url).await.0), "h3");

    let s = r.transport.stats();
    assert_eq!(s.quic_handshakes, 1, "a switch must not cost a handshake");
    assert_eq!(s.migrations, 2);
    assert_eq!(servers.h3_connections.load(Ordering::SeqCst), 1);
    assert_eq!(s.tcp_requests, 0, "nothing failed over to TCP");
}

/// With the relay overlay on, nothing dials QUIC: one transport, through the shim.
#[tokio::test]
async fn the_relay_overlay_keeps_everything_on_tcp() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    let r = rig(&pki, servers.udp, Duration::from_secs(2));
    let overlay = Route { label: "test", via_overlay: true, prior_knowledge: true };
    for class in [Class::Read, Class::Idempotent, Class::Write] {
        let (resp, _) = r.send(reqwest::Method::POST, &servers.url("/v1/read/devices"), class, overlay).await;
        assert_eq!(via(&resp), "tcp");
    }
    assert_eq!(r.transport.stats().quic_handshakes, 0);
    assert_eq!(servers.h3_connections.load(Ordering::SeqCst), 0);
}

/// An origin without prior knowledge (the media host) moves to HTTP/3 once it advertises it, and
/// `Alt-Svc: clear` moves it back.
#[tokio::test]
async fn alt_svc_turns_http3_on_and_off_for_an_origin() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    let r = rig(&pki, servers.udp, Duration::from_secs(2));
    let media = Route { label: "r2 GET", via_overlay: false, prior_knowledge: false };
    let url = servers.url("/media/object");
    let get = || r.send(reqwest::Method::GET, &url, Class::Read, media);

    assert_eq!(via(&get().await.0), "tcp");
    assert_eq!(r.transport.stats().quic_handshakes, 0);
    servers.behaviour.lock().unwrap().alt_svc = Some(format!("h3=\":{}\"; ma=60", servers.tcp_port));
    assert_eq!(via(&get().await.0), "tcp", "learns from this answer");
    assert_eq!(via(&get().await.0), "h3");

    servers.behaviour.lock().unwrap().alt_svc = Some("clear".into());
    assert_eq!(via(&get().await.0), "h3", "learns from this answer");
    assert_eq!(via(&get().await.0), "tcp");
}

/// An HTTP/3 response reads exactly like a TCP one: length, streamed chunks, the whole body.
#[tokio::test]
async fn an_h3_response_reads_like_a_tcp_one() {
    let pki = Pki::new();
    let servers = Servers::start(&pki, true, true).await;
    servers.behaviour.lock().unwrap().body_len = 300_000;
    let r = rig(&pki, servers.udp, Duration::from_secs(2));
    let url = servers.url("/media/object");

    let (mut resp, _) = r.send(reqwest::Method::GET, &url, Class::Read, DS).await;
    assert_eq!(via(&resp), "h3");
    assert_eq!(resp.content_length(), Some(300_000));
    let mut total = 0;
    while let Some(chunk) = resp.chunk().await.unwrap() {
        total += chunk.len();
    }
    assert_eq!(total, 300_000);

    // Dropping a body half-read, or unread, stops the stream; the connection carries on, and
    // nothing panics (a release build aborts on panic).
    servers.behaviour.lock().unwrap().fin_after = Duration::from_millis(300);
    let (mut resp, _) = r.send(reqwest::Method::GET, &url, Class::Read, DS).await;
    resp.chunk().await.unwrap();
    drop(resp);
    // A small body arrives with its headers while the end of the stream is held back, so h3 is
    // mid-read when the unread response is dropped (what the live edge does to an unread answer).
    servers.behaviour.lock().unwrap().body_len = 2;
    for _ in 0..5 {
        drop(r.send(reqwest::Method::GET, &url, Class::Read, DS).await);
    }
    servers.behaviour.lock().unwrap().body_len = 300_000;
    let (resp, _) = r.send(reqwest::Method::GET, &url, Class::Read, DS).await;
    assert_eq!(resp.bytes().await.unwrap().len(), 300_000);
    assert_eq!(r.transport.stats().quic_handshakes, 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(super::body::PUMP_PANICS.load(Ordering::SeqCst), 0, "a body pump panicked");
}

/// Every DS call's future, and every command future above it, embeds this one: it must stay a
/// pointer-sized box, not the HTTP/3 state machine (which overflowed a TUI test's stack).
#[test]
fn the_transport_future_stays_small() {
    let pki = Pki::new();
    let r = rig(&pki, None, Duration::from_secs(1));
    let request = r.client.get("https://localhost/").build().unwrap();
    let fut = r.transport.execute(&r.client, request, Class::Read, DS);
    let size = std::mem::size_of_val(&fut);
    assert!(size <= 512, "Transport::execute's future is {size} bytes");
}

/// Plain `http://` (the flows suite's in-process DS, a self-hosted dev DS) never tries QUIC.
#[tokio::test]
async fn plain_http_stays_on_tcp() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(|| async { "{}" });
        axum::serve(listener, app).await.unwrap();
    });
    let pki = Pki::new();
    let r = rig(&pki, None, Duration::from_secs(2));
    let (resp, _) = r.read(&format!("http://127.0.0.1:{port}/v1/read/devices")).await;
    assert_eq!(resp.status(), 200);
    let s = r.transport.stats();
    assert_eq!((s.quic_handshakes, s.tcp_requests), (0, 1));
}

// ---------------------------------------------------------------------------------------------
// Benchmark harness (#2357): a realistic session over emulated networks, TCP against QUIC.
//
//   TMPDIR=… cargo test -p pollis-core --release --lib net::quic::tests::bench -- --ignored --nocapture
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Profile {
    name: &'static str,
    rtt_ms: u64,
    loss: f64,
    switch: bool,
}

const PROFILES: &[Profile] = &[
    Profile { name: "3G (250 ms RTT, 1% loss)", rtt_ms: 250, loss: 0.01, switch: false },
    Profile { name: "lossy LTE (80 ms, 3% loss)", rtt_ms: 80, loss: 0.03, switch: false },
    Profile { name: "2% loss (40 ms)", rtt_ms: 40, loss: 0.02, switch: false },
    Profile { name: "300 ms RTT", rtt_ms: 300, loss: 0.0, switch: false },
    Profile { name: "interface switch (60 ms)", rtt_ms: 60, loss: 0.0, switch: true },
];

#[derive(Default, Clone, Copy)]
struct Session {
    first_byte: f64,
    startup: f64,
    channel_open: f64,
    send: f64,
    attachment: f64,
    warm: f64,
    resumed: f64,
    failed: u64,
    handshakes: u64,
}

const ATTACHMENT: usize = 256 * 1024;

/// One session: a cold first read, the startup fan-out, opening a channel, a send, an attachment
/// fetch (the network switches halfway through it on the switch profile), a warm read, and a
/// read after the connection is gone (foreground resume).
async fn replay(quic: bool, profile: Profile, pki: &Pki) -> Session {
    let servers = Servers::start(pki, true, true).await;
    let impair = Impair { rtt: Duration::from_millis(profile.rtt_ms), loss: profile.loss, blackhole: false };
    let udp = UdpProxy::start(servers.udp.unwrap(), impair).await;
    let tcp = TcpProxy::start(servers.tcp_port, impair).await;
    let mut r = rig(pki, Some(udp.addr), Duration::from_millis(400));
    if !quic {
        Arc::get_mut(&mut r.transport).unwrap().opts.enabled = false;
    }
    let base = format!("https://{}:{}", super::testing::HOST, tcp.port);
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut s = Session::default();

    // One attempt, and the DS client's one resend on a connection failure for what may repeat.
    let call = |path: &'static str, class: Class| {
        let r = &r;
        let url = format!("{base}{path}");
        async move {
            let method = if path.starts_with("/media") { reqwest::Method::GET } else { reqwest::Method::POST };
            let build = || {
                let mut b = r.client.request(method.clone(), &url);
                if method == reqwest::Method::POST {
                    b = b.body(vec![b'x'; if class == Class::Write { 1024 } else { 64 }]);
                }
                b.build().unwrap()
            };
            let mut failed = 0;
            for _ in 0..2 {
                match r.transport.execute(&r.client, build(), class, DS).await {
                    Ok(resp) => {
                        if resp.bytes().await.is_ok() {
                            return failed;
                        }
                        failed += 1;
                    }
                    Err(_) => failed += 1,
                }
                if class == Class::Write {
                    break;
                }
            }
            failed
        }
    };

    let t = Instant::now();
    s.failed += call("/v1/read/account-status", Class::Read).await;
    s.first_byte = ms(t.elapsed());

    let t = Instant::now();
    let fan = futures_util::future::join_all(
        ["/v1/directory/bootstrap", "/v1/read/devices", "/v1/read/channel-mutes", "/v1/read/read-cursors"]
            .map(|p| call(p, Class::Read)),
    )
    .await;
    s.failed += fan.iter().sum::<u64>();
    s.startup = ms(t.elapsed());

    let t = Instant::now();
    let (a, b) = tokio::join!(call("/v1/directory/group", Class::Read), call("/v1/mls/conversation-state", Class::Read));
    s.failed += a + b;
    s.channel_open = ms(t.elapsed());

    let t = Instant::now();
    s.failed += call("/v1/messages/send", Class::Write).await;
    s.send = ms(t.elapsed());

    servers.behaviour.lock().unwrap().body_len = ATTACHMENT;
    let t = Instant::now();
    let fetch = call("/media/attachment", Class::Read);
    let switch = async {
        if profile.switch {
            tokio::time::sleep(Duration::from_millis(profile.rtt_ms * 2)).await;
            *r.local.lock().unwrap() = network(9);
            if quic {
                r.transport.migrate();
            }
            // Either way, connections on the old interface are gone.
            tcp.kill_all();
        }
    };
    let (f, ()) = tokio::join!(fetch, switch);
    s.failed += f;
    s.attachment = ms(t.elapsed());
    servers.behaviour.lock().unwrap().body_len = 2;

    let t = Instant::now();
    s.failed += call("/v1/read/devices", Class::Read).await;
    s.warm = ms(t.elapsed());

    settle().await;
    if quic {
        r.transport.close_connections();
    } else {
        tcp.kill_all();
    }
    let t = Instant::now();
    s.failed += call("/v1/read/devices", Class::Read).await;
    s.resumed = ms(t.elapsed());

    let st = r.transport.stats();
    s.handshakes = if quic { st.quic_handshakes } else { tcp_connections(&servers) };
    s
}

fn tcp_connections(servers: &Servers) -> u64 {
    let mut ids: Vec<u64> = servers.seen().iter().filter(|s| s.via == "tcp").map(|s| s.connection).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.len() as u64
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "benchmark: run by hand with --ignored --nocapture"]
async fn bench() {
    let runs: usize = std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
    let pki = Pki::new();
    println!("\n| profile | transport | first response | startup (4 reads) | channel open | send | 256 KiB attachment | warm read | resumed read | failed requests | handshakes |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    for p in PROFILES {
        for quic in [false, true] {
            let mut all = Vec::new();
            for _ in 0..runs {
                all.push(replay(quic, *p, &pki).await);
            }
            let m = |f: fn(&Session) -> f64| median(all.iter().map(f).collect());
            let failed: u64 = all.iter().map(|s| s.failed).sum();
            let handshakes = median(all.iter().map(|s| s.handshakes as f64).collect());
            println!(
                "| {} | {} | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} ms | {:.0} ms | {failed}/{} | {handshakes:.0} |",
                p.name,
                if quic { "HTTP/3" } else { "TCP+TLS" },
                m(|s| s.first_byte),
                m(|s| s.startup),
                m(|s| s.channel_open),
                m(|s| s.send),
                m(|s| s.attachment),
                m(|s| s.warm),
                m(|s| s.resumed),
                runs * 11,
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Live checks against the dev DS (network required):
//
//   cargo test -p pollis-core --release --lib net::quic::tests::live -- --ignored --nocapture
// ---------------------------------------------------------------------------------------------

const LIVE_DS: &str = "https://api-dev.pollis.com";

fn live_rig(quic_to: Option<SocketAddr>, enabled: bool) -> (Arc<Transport>, reqwest::Client) {
    let overrides = Overrides { quic_addr: quic_to.map(|a| -> super::QuicAddr { Arc::new(move |_: &str, _: u16| Some(a)) }), local_ip: None };
    let opts = Options { enabled, overrides, ..Options::default() };
    let client = pollis_relay::http::http_client_builder(None).build().unwrap();
    (Arc::new(Transport::new(opts, PathMemory::ephemeral())), client)
}

async fn live_get(t: &Arc<Transport>, client: &reqwest::Client, url: &str) -> (reqwest::Response, Duration) {
    let started = Instant::now();
    let resp = t.execute(client, client.get(url).build().unwrap(), Class::Read, DS).await.expect("live request");
    (resp, started.elapsed())
}

/// Cloudflare's trace names the protocol and key exchange the edge saw.
fn trace_field(body: &str, key: &str) -> String {
    body.lines().find_map(|l| l.strip_prefix(&format!("{key}="))).unwrap_or("").to_string()
}

#[tokio::test]
#[ignore = "live: needs the network and the dev DS"]
async fn live_dev_ds_speaks_http3_with_the_hybrid_group() {
    let (t, client) = live_rig(None, true);
    let (resp, _) = live_get(&t, &client, &format!("{LIVE_DS}/cdn-cgi/trace")).await;
    assert_eq!(resp.version(), reqwest::Version::HTTP_3);
    let body = resp.text().await.unwrap();
    println!("trace over our client: http={} tls={} kex={}", trace_field(&body, "http"), trace_field(&body, "tls"), trace_field(&body, "kex"));
    assert_eq!(trace_field(&body, "http"), "http/3");
    assert_eq!(trace_field(&body, "kex"), "X25519MLKEM768");
    let (resp, _) = live_get(&t, &client, &format!("{LIVE_DS}/version")).await;
    assert_eq!(resp.status(), 200);

    // Resume after the connection is gone: 0-RTT if the edge takes early data.
    settle().await;
    t.close_connections();
    let (resp, took) = live_get(&t, &client, &format!("{LIVE_DS}/version")).await;
    assert_eq!(resp.status(), 200);
    println!("resumed read: {took:?}, stats {:?}", t.stats());

    // A network switch: the connection migrates and the next request rides it.
    t.migrate();
    let (resp, _) = live_get(&t, &client, &format!("{LIVE_DS}/version")).await;
    assert_eq!(resp.status(), 200);
    let s = t.stats();
    println!("after migration: {s:?}");
    assert_eq!(s.tcp_requests, 0);
    assert_eq!(s.quic_handshakes, 2, "the migration cost no handshake");
}

#[tokio::test]
#[ignore = "live: needs the network and the dev DS"]
async fn live_dev_ds_falls_back_to_tcp_when_udp_is_blocked() {
    // QUIC dials a local socket that swallows everything, as a UDP-blocking firewall does.
    let sink = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let (t, client) = live_rig(Some(sink.local_addr().unwrap()), true);
    let (resp, took) = live_get(&t, &client, &format!("{LIVE_DS}/cdn-cgi/trace")).await;
    let body = resp.text().await.unwrap();
    println!("blocked UDP: http={} kex={} in {took:?}", trace_field(&body, "http"), trace_field(&body, "kex"));
    assert_eq!(trace_field(&body, "http"), "http/2");
    assert_eq!(trace_field(&body, "kex"), "X25519MLKEM768");
    tokio::time::sleep(Duration::from_secs(11)).await;
    let (_, took) = live_get(&t, &client, &format!("{LIVE_DS}/version")).await;
    let s = t.stats();
    println!("second request {took:?}, {s:?}");
    assert_eq!(s.skipped_blocked, 1);
    assert_eq!(s.h3_requests, 0);
}

/// Which media hosts take QUIC today (reported, not asserted: the edge decides).
#[tokio::test]
#[ignore = "live: needs the network"]
async fn live_media_hosts_http3_probe() {
    for host in std::env::var("PROBE_HOSTS").unwrap_or_else(|_| "cdn-dev.pollis.com".into()).split(',') {
        let (t, client) = live_rig(None, true);
        let url = format!("https://{host}/cdn-cgi/trace");
        let started = Instant::now();
        let resp = t.execute(&client, client.get(&url).build().unwrap(), Class::Read, DS).await;
        match resp {
            Ok(r) => println!("{host}: {:?} {} in {:?}; {:?}", r.version(), r.status(), started.elapsed(), t.stats()),
            Err(e) => println!("{host}: {e}"),
        }
    }
}

/// Round-trip latency against the dev DS: cold (new connection, as at app start), warm (an
/// open connection) and resumed (connection gone, session ticket kept, as on foreground).
#[tokio::test]
#[ignore = "live: needs the network and the dev DS"]
async fn live_latency() {
    let runs: usize = std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(15);
    let url = format!("{LIVE_DS}/version");
    println!("\n| transport | cold request | warm request | resumed request |");
    println!("|---|---|---|---|");
    for quic in [false, true] {
        let (mut cold, mut warm, mut resumed) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..runs {
            let (t, client) = live_rig(None, quic);
            let (r, took) = live_get(&t, &client, &url).await;
            assert_eq!(r.status(), 200);
            cold.push(took.as_secs_f64() * 1000.0);
            let (_, took) = live_get(&t, &client, &url).await;
            warm.push(took.as_secs_f64() * 1000.0);
            settle().await;
            if quic {
                t.close_connections();
                let (_, took) = live_get(&t, &client, &url).await;
                resumed.push(took.as_secs_f64() * 1000.0);
            } else {
                // A new reqwest client is a new TCP connection; its TLS has no ticket either.
                let client = pollis_relay::http::http_client_builder(None).build().unwrap();
                let (_, took) = live_get(&t, &client, &url).await;
                resumed.push(took.as_secs_f64() * 1000.0);
            }
            if quic {
                assert!(t.stats().h3_requests >= 3, "{:?}", t.stats());
            }
        }
        println!(
            "| {} | {:.0} ms | {:.0} ms | {:.0} ms |",
            if quic { "HTTP/3" } else { "TCP+TLS (before)" },
            median(cold),
            median(warm),
            median(resumed)
        );
    }
}
