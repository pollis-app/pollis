//! Local HTTP/3 and HTTPS servers and network impairment proxies for the transport's tests and
//! its benchmark (#2357). Test-only.
//!
//! The proxies stand in for `tc netem`, which needs root: the UDP one really delays and drops
//! datagrams, so QUIC's own loss recovery runs; the TCP one cannot drop segments from user space,
//! so it charges TCP's recovery time instead: one RTT for a loss fast retransmit repairs, two
//! (a tail-loss probe) for a loss at the end of a burst, and the 1 s SYN timeout for a lost
//! connection attempt, all with head-of-line blocking.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Buf as _, Bytes};
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, SupportedKxGroup};
use rustls::{NamedGroup, ProtocolVersion};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

pub(crate) const HOST: &str = "localhost";

/// Where to reach a UDP socket bound to the wildcard. Every test UDP socket binds the wildcard,
/// as the transport's own does: on BSD a loopback-bound socket and a wildcard-bound one can share
/// a port number, and the loopback one then takes the other's packets.
fn loopback(bound: SocketAddr) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, bound.port()))
}

/// A test CA and a `localhost` leaf it issued.
pub(crate) struct Pki {
    pub roots: rustls::RootCertStore,
    chain: pollis_relay::tls::IssuedChain,
}

impl Pki {
    pub(crate) fn new() -> Pki {
        let chain = pollis_relay::tls::generate_issued_chain(HOST).expect("test chain");
        let mut roots = rustls::RootCertStore::empty();
        roots.add(chain.ca_der.clone()).expect("test CA");
        Pki { roots, chain }
    }

    fn server_config(&self, provider: rustls::crypto::CryptoProvider, alpn: &[u8]) -> rustls::ServerConfig {
        let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("TLS 1.3")
            .with_no_client_auth()
            .with_single_cert(vec![self.chain.leaf_cert_der.clone()], self.chain.leaf_key_der.clone_key())
            .expect("leaf");
        config.alpn_protocols = vec![alpn.to_vec()];
        config
    }

    /// The reqwest client a host would use, trusting the test CA: TCP, TLS on `pollis-tls`.
    pub(crate) fn tcp_client(&self) -> reqwest::Client {
        let mut tls = pollis_tls::client_config_builder().with_root_certificates(self.roots.clone()).with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        // The shipped factory's builder (timeouts and all), trusting the test CA instead.
        pollis_relay::http::http_client_builder(None).use_preconfigured_tls(tls).build().expect("test client")
    }
}

/// Logs the key-exchange group of every handshake the server completes.
#[derive(Debug)]
struct Recording {
    inner: &'static dyn SupportedKxGroup,
    log: Arc<Mutex<Vec<NamedGroup>>>,
}

impl SupportedKxGroup for Recording {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        self.inner.start()
    }
    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, rustls::Error> {
        self.log.lock().unwrap().push(self.inner.name());
        self.inner.start_and_complete(client_share)
    }
    fn ffdhe_group(&self) -> Option<rustls::ffdhe_groups::FfdheGroup<'static>> {
        self.inner.ffdhe_group()
    }
    fn name(&self) -> NamedGroup {
        self.inner.name()
    }
    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        self.inner.usable_for_version(version)
    }
}

/// `pollis-tls`'s provider, optionally without the hybrid, logging the group each handshake used.
fn recording_provider(hybrid: bool, log: &Arc<Mutex<Vec<NamedGroup>>>) -> rustls::crypto::CryptoProvider {
    let mut provider = pollis_tls::provider();
    provider.kx_groups = provider
        .kx_groups
        .iter()
        .filter(|g| hybrid || g.name() != NamedGroup::X25519MLKEM768)
        .map(|g| -> &'static dyn SupportedKxGroup { Box::leak(Box::new(Recording { inner: *g, log: Arc::clone(log) })) })
        .collect();
    provider
}

/// One request as a test server saw it.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub via: &'static str,
    pub path: String,
    /// Arrived as 0-RTT early data, before the handshake completed (h3 only).
    pub early: bool,
    pub connection: u64,
    pub at: Instant,
}

/// What the servers answer.
#[derive(Clone, Debug)]
pub(crate) struct Behaviour {
    pub delay: Duration,
    pub body_len: usize,
    pub alt_svc: Option<String>,
    /// h3: answer 425 Too Early to a request that arrived as early data.
    pub too_early: bool,
}

impl Default for Behaviour {
    fn default() -> Self {
        Behaviour { delay: Duration::ZERO, body_len: 2, alt_svc: None, too_early: false }
    }
}

/// An HTTPS (TCP) server and an HTTP/3 (UDP) server answering the same requests.
pub(crate) struct Servers {
    pub tcp_port: u16,
    pub udp: Option<SocketAddr>,
    pub seen: Arc<Mutex<Vec<Seen>>>,
    pub groups: Arc<Mutex<Vec<NamedGroup>>>,
    pub behaviour: Arc<Mutex<Behaviour>>,
    pub h3_connections: Arc<AtomicU64>,
    _endpoint: Option<quinn::Endpoint>,
}

impl Servers {
    /// `h3`: also serve HTTP/3; `hybrid`: its TLS knows X25519MLKEM768.
    pub(crate) async fn start(pki: &Pki, h3: bool, hybrid: bool) -> Servers {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let groups = Arc::new(Mutex::new(Vec::new()));
        let behaviour = Arc::new(Mutex::new(Behaviour::default()));
        let h3_connections = Arc::new(AtomicU64::new(0));

        let tcp_tls = pki.server_config(recording_provider(hybrid, &groups), b"http/1.1");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let tcp_port = listener.local_addr().unwrap().port();
        tokio::spawn(serve_tcp(listener, Arc::new(tcp_tls), Arc::clone(&seen), Arc::clone(&behaviour)));

        let (udp, endpoint) = if h3 {
            let mut tls = pki.server_config(recording_provider(hybrid, &groups), b"h3");
            tls.max_early_data_size = u32::MAX;
            let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
            let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
            let endpoint = quinn::Endpoint::server(config, (Ipv4Addr::UNSPECIFIED, 0).into()).unwrap();
            let addr = loopback(endpoint.local_addr().unwrap());
            tokio::spawn(serve_h3(endpoint.clone(), Arc::clone(&seen), Arc::clone(&behaviour), Arc::clone(&h3_connections)));
            (Some(addr), Some(endpoint))
        } else {
            (None, None)
        };
        Servers { tcp_port, udp, seen, groups, behaviour, h3_connections, _endpoint: endpoint }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("https://{HOST}:{}{path}", self.tcp_port)
    }

    pub(crate) fn origin(&self) -> String {
        format!("https://{HOST}:{}", self.tcp_port)
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn response_body(len: usize) -> Bytes {
    if len == 2 {
        return Bytes::from_static(b"{}");
    }
    Bytes::from(vec![b'x'; len])
}

async fn serve_h3(endpoint: quinn::Endpoint, seen: Arc<Mutex<Vec<Seen>>>, behaviour: Arc<Mutex<Behaviour>>, count: Arc<AtomicU64>) {
    while let Some(incoming) = endpoint.accept().await {
        let (seen, behaviour) = (Arc::clone(&seen), Arc::clone(&behaviour));
        let id = count.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::spawn(async move {
            let Ok(mut connecting) = incoming.accept() else { return };
            // The ClientHello first: until quinn has applied its transport parameters, a 0.5-RTT
            // stream open (h3 opens its control stream at once) waits for a wakeup that never comes.
            if connecting.handshake_data().await.is_err() {
                return;
            }
            let Ok((conn, done)) = connecting.into_0rtt() else { return };
            let handshake_done = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&handshake_done);
            tokio::spawn(async move {
                done.await;
                flag.store(true, Ordering::SeqCst);
            });
            let Ok(mut h3) = h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(conn)).await else { return };
            while let Ok(Some(resolver)) = h3.accept().await {
                let early = !handshake_done.load(Ordering::SeqCst);
                let (seen, behaviour) = (Arc::clone(&seen), Arc::clone(&behaviour));
                tokio::spawn(async move {
                    let Ok((req, mut stream)) = resolver.resolve_request().await else { return };
                    while let Ok(Some(mut chunk)) = stream.recv_data().await {
                        chunk.advance(chunk.remaining());
                    }
                    let b = behaviour.lock().unwrap().clone();
                    seen.lock().unwrap().push(Seen { via: "h3", path: req.uri().path().to_string(), early, connection: id, at: Instant::now() });
                    if early && b.too_early {
                        let resp = http::Response::builder().status(425).body(()).unwrap();
                        let _ = stream.send_response(resp).await;
                        let _ = stream.finish().await;
                        return;
                    }
                    tokio::time::sleep(b.delay).await;
                    let body = response_body(b.body_len);
                    let mut resp = http::Response::builder()
                        .status(200)
                        .header("content-length", body.len())
                        .header("x-transport", "h3");
                    if let Some(alt) = &b.alt_svc {
                        resp = resp.header("alt-svc", alt);
                    }
                    let resp = resp.body(()).unwrap();
                    if stream.send_response(resp).await.is_err() {
                        return;
                    }
                    let _ = stream.send_data(body).await;
                    let _ = stream.finish().await;
                });
            }
        });
    }
}

async fn serve_tcp(listener: TcpListener, tls: Arc<rustls::ServerConfig>, seen: Arc<Mutex<Vec<Seen>>>, behaviour: Arc<Mutex<Behaviour>>) {
    let acceptor = tokio_rustls::TlsAcceptor::from(tls);
    let mut id = 0u64;
    while let Ok((sock, _)) = listener.accept().await {
        id += 1;
        let (acceptor, seen, behaviour) = (acceptor.clone(), Arc::clone(&seen), Arc::clone(&behaviour));
        tokio::spawn(async move {
            let Ok(mut tls) = acceptor.accept(sock).await else { return };
            let mut buf = Vec::new();
            loop {
                // One request: headers, then `content-length` bytes of body.
                let (path, consumed) = loop {
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).to_string();
                        let len = head
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                            break (path, end + 4 + len);
                        }
                    }
                    let mut chunk = [0u8; 8192];
                    match tls.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                buf.drain(..consumed);
                let b = behaviour.lock().unwrap().clone();
                seen.lock().unwrap().push(Seen { via: "tcp", path, early: false, connection: id, at: Instant::now() });
                tokio::time::sleep(b.delay).await;
                let body = response_body(b.body_len);
                let mut head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nx-transport: tcp\r\n", body.len());
                if let Some(alt) = &b.alt_svc {
                    head.push_str(&format!("alt-svc: {alt}\r\n"));
                }
                head.push_str("\r\n");
                if tls.write_all(head.as_bytes()).await.is_err() || tls.write_all(&body).await.is_err() {
                    return;
                }
                let _ = tls.flush().await;
            }
        });
    }
}

/// Network conditions for a proxy.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Impair {
    pub rtt: Duration,
    pub loss: f64,
    /// Drop everything (a network that blocks UDP).
    pub blackhole: bool,
}

fn lost(loss: f64) -> bool {
    loss > 0.0 && rand::random::<f64>() < loss
}

/// QUIC v1 long-header packets of type 0-RTT in one datagram, coalesced ones included.
pub(crate) fn zero_rtt_packets(mut d: &[u8]) -> usize {
    fn varint(d: &[u8]) -> Option<(u64, usize)> {
        let first = *d.first()?;
        let len = 1usize << (first >> 6);
        let mut v = u64::from(first & 0x3f);
        for b in d.get(1..len)? {
            v = (v << 8) | u64::from(*b);
        }
        Some((v, len))
    }
    let mut count = 0;
    while let Some(&first) = d.first() {
        if first & 0x80 == 0 {
            break;
        }
        let kind = (first >> 4) & 0x3;
        let mut i = 5;
        let Some(&dcid) = d.get(i) else { break };
        i += 1 + usize::from(dcid);
        let Some(&scid) = d.get(i) else { break };
        i += 1 + usize::from(scid);
        if kind == 0 {
            let Some((token, n)) = d.get(i..).and_then(varint) else { break };
            i += n + token as usize;
        }
        if kind == 3 {
            break;
        }
        let Some((len, n)) = d.get(i..).and_then(varint) else { break };
        if kind == 1 {
            count += 1;
        }
        let end = i + n + len as usize;
        if end > d.len() {
            break;
        }
        d = &d[end..];
    }
    count
}

/// A UDP proxy in front of an HTTP/3 server, with a separate upstream socket per client
/// address, so a client that moves shows up at the server as a new path (migration).
pub(crate) struct UdpProxy {
    pub addr: SocketAddr,
    pub zero_rtt: Arc<AtomicU64>,
}

impl UdpProxy {
    pub(crate) async fn start(upstream: SocketAddr, impair: Impair) -> UdpProxy {
        let front = Arc::new(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap());
        let addr = loopback(front.local_addr().unwrap());
        let impair = Arc::new(Mutex::new(impair));
        let zero_rtt = Arc::new(AtomicU64::new(0));
        let (imp, zr) = (Arc::clone(&impair), Arc::clone(&zero_rtt));
        tokio::spawn(async move {
            let mut paths: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
            let mut buf = vec![0u8; 65536];
            while let Ok((n, client)) = front.recv_from(&mut buf).await {
                let i = *imp.lock().unwrap();
                zr.fetch_add(zero_rtt_packets(&buf[..n]) as u64, Ordering::SeqCst);
                if i.blackhole || lost(i.loss) {
                    continue;
                }
                let up = match paths.get(&client) {
                    Some(up) => Arc::clone(up),
                    None => {
                        let up = Arc::new(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap());
                        up.connect(upstream).await.unwrap();
                        let (up2, front2, imp2) = (Arc::clone(&up), Arc::clone(&front), Arc::clone(&imp));
                        tokio::spawn(async move {
                            let mut buf = vec![0u8; 65536];
                            while let Ok(n) = up2.recv(&mut buf).await {
                                let i = *imp2.lock().unwrap();
                                if i.blackhole || lost(i.loss) {
                                    continue;
                                }
                                let (front, data) = (Arc::clone(&front2), buf[..n].to_vec());
                                tokio::spawn(async move {
                                    tokio::time::sleep(i.rtt / 2).await;
                                    let _ = front.send_to(&data, client).await;
                                });
                            }
                        });
                        paths.insert(client, Arc::clone(&up));
                        up
                    }
                };
                let data = buf[..n].to_vec();
                tokio::spawn(async move {
                    tokio::time::sleep(i.rtt / 2).await;
                    let _ = up.send(&data).await;
                });
            }
        });
        UdpProxy { addr, zero_rtt }
    }
}

/// A TCP proxy in front of the HTTPS server, charging TCP's recovery time for each loss.
pub(crate) struct TcpProxy {
    pub port: u16,
    conns: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
}

impl TcpProxy {
    pub(crate) async fn start(upstream_port: u16, impair: Impair) -> TcpProxy {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let impair = Arc::new(Mutex::new(impair));
        let conns: Arc<Mutex<Vec<tokio::task::AbortHandle>>> = Arc::default();
        let (imp, cs) = (Arc::clone(&impair), Arc::clone(&conns));
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let imp = Arc::clone(&imp);
                let task = tokio::spawn(async move {
                    let i = *imp.lock().unwrap();
                    // The SYN (and its answer) take a one-way trip each; a lost one waits the 1 s RTO.
                    let syn = if lost(i.loss) { Duration::from_secs(1) } else { Duration::ZERO };
                    tokio::time::sleep(i.rtt + syn).await;
                    let Ok(server) = TcpStream::connect((Ipv4Addr::LOCALHOST, upstream_port)).await else { return };
                    let _ = client.set_nodelay(true);
                    let _ = server.set_nodelay(true);
                    let (cr, cw) = client.into_split();
                    let (sr, sw) = server.into_split();
                    let up = tokio::spawn(pipe(cr, sw, Arc::clone(&imp)));
                    let down = tokio::spawn(pipe(sr, cw, imp));
                    let _ = tokio::join!(up, down);
                });
                cs.lock().unwrap().push(task.abort_handle());
            }
        });
        TcpProxy { port, conns }
    }

    /// Drop every connection, as an interface switch does to TCP.
    pub(crate) fn kill_all(&self) {
        for c in self.conns.lock().unwrap().drain(..) {
            c.abort();
        }
    }
}

const SEGMENT: usize = 1400;

async fn pipe(mut from: tokio::net::tcp::OwnedReadHalf, mut to: tokio::net::tcp::OwnedWriteHalf, impair: Arc<Mutex<Impair>>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
    let writer = tokio::spawn(async move {
        while let Some((at, data)) = rx.recv().await {
            tokio::time::sleep_until(at).await;
            if to.write_all(&data).await.is_err() {
                return;
            }
        }
        let _ = to.shutdown().await;
    });
    let mut last = tokio::time::Instant::now();
    let mut buf = vec![0u8; 65536];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let i = *impair.lock().unwrap();
        let segments: Vec<&[u8]> = buf[..n].chunks(SEGMENT).collect();
        let total = segments.len();
        for (k, seg) in segments.into_iter().enumerate() {
            let mut at = tokio::time::Instant::now() + i.rtt / 2;
            if lost(i.loss) {
                // Three later segments trigger fast retransmit (one RTT); otherwise a tail-loss probe (two).
                at += if total - k > 3 { i.rtt } else { i.rtt * 2 };
            }
            last = last.max(at);
            if tx.send((last, seg.to_vec())).is_err() {
                return;
            }
        }
    }
    drop(tx);
    let _ = writer.await;
}
