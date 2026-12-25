//! HTTP/3 (QUIC) for DS requests and media fetches, with TCP as the fallback (#2357).
//!
//! Every remote read and write goes through [`Transport::execute`], which carries a ready-built
//! `reqwest::Request` either over HTTP/3 (h3 on quinn) or, exactly as before, over the shared
//! reqwest client (TCP, TLS 1.3, HTTP/2). Callers get a `reqwest::Response` either way.
//!
//! The rules:
//!
//! * **TLS.** The QUIC handshake uses `pollis-tls`'s provider, so it offers the hybrid
//!   post-quantum X25519MLKEM768 first, as every TCP connection does (#2310), and trusts the same
//!   Mozilla roots as reqwest; for a self-hosted server, the same certificate check as every TCP
//!   connection to it (#2400, [`crate::server_trust`]). TLS 1.3 only (QUIC has nothing else).
//! * **Where.** An origin gets QUIC when the caller knows it speaks HTTP/3 (the DS) or it has
//!   said so in `Alt-Svc` over TCP (anything else, e.g. the media host). `http://` never does.
//! * **Race.** A request waits a short head start for the origin's QUIC connection; if it is not
//!   up by then the request goes over TCP while QUIC carries on connecting for the next one
//!   (Chrome's connection race; a request is never sent twice to race it). How QUIC fared is
//!   remembered per network ([`memory`]): where it failed, requests go straight to TCP and QUIC
//!   is retried later with backoff, so a network that blocks UDP pays the head start once.
//! * **0-RTT** only for pure reads ([`Class::Read`]: `DsRequest::READ`, and media GETs). A write
//!   never rides early data, which an on-path attacker can replay: it waits for the handshake,
//!   even on a connection a read opened with 0-RTT. A read the server refuses as too early (425)
//!   or whose early data it rejects is re-sent after the handshake.
//! * **Migration.** One UDP socket per address family. When the network a request leaves from
//!   changes (noticed on the next request; nothing polls), the socket is rebound and every live
//!   connection migrates to the new path, so a request in flight survives a Wi-Fi/cellular
//!   switch instead of failing and being retried.
//! * **The relay overlay** (`pollis-relay`) is TCP through its SOCKS shim: with it on, nothing
//!   here dials QUIC, so traffic never bypasses it and never rides two transports.
//! * **Failure semantics** match TCP's: a request QUIC never sent (no connection, early data
//!   rejected) silently goes over TCP; one that may have reached the server comes back as a
//!   connection failure and the caller's own one-resend-if-idempotent rule applies (#1497).

mod body;
pub(crate) mod memory;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod testing;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use quinn::crypto::rustls::QuicClientConfig;
use reqwest::ResponseBuilderExt as _;
use tokio::sync::watch;

use memory::{NetworkId, PathMemory};

/// ALPN for HTTP/3 (RFC 9114).
const ALPN_H3: &[u8] = b"h3";
/// How long a request waits for QUIC on a network it has not been seen on before going over
/// TCP. About one handshake on a slow mobile link; paid at most once per network.
const HEAD_START: Duration = Duration::from_millis(400);
/// The QUIC handshake gets TCP's connect deadline, and a response TCP's per-read one.
const HANDSHAKE_TIMEOUT: Duration = pollis_relay::http::CONNECT_TIMEOUT;
const READ_TIMEOUT: Duration = pollis_relay::http::READ_TIMEOUT;
/// Idle connections close after this; no keep-alive pings (no polling, CLAUDE.md).
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// A connection unused this long by the wall clock is not reused. The idle timer cannot be trusted
/// for it: it runs on the monotonic clock, which stops while a phone sleeps, so the server has
/// long forgotten a connection this side still thinks is fresh.
const REUSE_WITHIN: Duration = Duration::from_secs(25);
/// A server that is there acknowledges a request within a round trip, however long the answer
/// takes. Nothing at all in this long means the connection is dead.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(3);

/// What a request may risk on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Changes nothing on the server: may ride 0-RTT early data.
    Read,
    /// A write that may be repeated (the caller resends once on a connection failure).
    Idempotent,
    /// A write that must not be repeated.
    Write,
}

impl Class {
    pub(crate) fn of(read: bool, idempotent: bool) -> Class {
        match (read, idempotent) {
            (true, _) => Class::Read,
            (false, true) => Class::Idempotent,
            (false, false) => Class::Write,
        }
    }

    fn early_data_ok(self) -> bool {
        self == Class::Read
    }
}

/// Where a request goes and what the caller knows about it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Route<'a> {
    /// For diagnostics only: a DS path or a fixed name, never a URL (a presigned URL is a credential).
    pub label: &'a str,
    /// The relay overlay is on: TCP through its shim, never QUIC.
    pub via_overlay: bool,
    /// The origin is known to speak HTTP/3 without waiting for `Alt-Svc` (the DS).
    pub prior_knowledge: bool,
}

/// A transport failure, from whichever transport carried the request.
#[derive(Debug)]
pub(crate) enum SendError {
    Tcp(reqwest::Error),
    /// HTTP/3, after the request may have reached the server.
    Quic { message: String, timeout: bool },
}

impl SendError {
    /// The connection failed (could not open, or died before answering); not a timeout, which may
    /// still be running on the server. Same meaning as `ds_client::is_connection_failure`.
    pub(crate) fn is_connection_failure(&self) -> bool {
        match self {
            SendError::Tcp(e) => !e.is_timeout() && (e.is_connect() || e.is_request()),
            SendError::Quic { timeout, .. } => !timeout,
        }
    }

    /// Drop the URL from a TCP error, for requests whose URL is a credential.
    pub(crate) fn without_url(self) -> SendError {
        match self {
            SendError::Tcp(e) => SendError::Tcp(e.without_url()),
            quic => quic,
        }
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Tcp(e) => e.fmt(f),
            // "error sending request" so `ds_client::is_transient` classes it as TCP's twin.
            SendError::Quic { message, .. } => write!(f, "error sending request (HTTP/3): {message}"),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SendError::Tcp(e) => e.source(),
            SendError::Quic { .. } => None,
        }
    }
}

impl From<SendError> for crate::error::Error {
    fn from(e: SendError) -> Self {
        match e {
            SendError::Tcp(e) => crate::error::Error::Network(e),
            quic => crate::error::Error::Other(anyhow::anyhow!("{quic}")),
        }
    }
}

/// Counters for local-only timing (#2357): this process's totals, never sent anywhere.
#[derive(Default)]
struct Counters {
    h3_requests: AtomicU64,
    tcp_requests: AtomicU64,
    quic_handshakes: AtomicU64,
    zero_rtt_requests: AtomicU64,
    head_starts_lost: AtomicU64,
    quic_failures: AtomicU64,
    skipped_blocked: AtomicU64,
    migrations: AtomicU64,
    early_retries: AtomicU64,
    resends: AtomicU64,
}

/// A snapshot of [`Transport`]'s counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportStats {
    pub h3_requests: u64,
    pub tcp_requests: u64,
    /// QUIC connections opened (each one handshake).
    pub quic_handshakes: u64,
    pub zero_rtt_requests: u64,
    /// Requests that went over TCP because QUIC was not up within the head start.
    pub head_starts_lost: u64,
    /// QUIC connection attempts that failed.
    pub quic_failures: u64,
    /// Requests sent straight to TCP on a network where QUIC is known to fail.
    pub skipped_blocked: u64,
    pub migrations: u64,
    /// Reads re-sent after the handshake because the server refused their early data.
    pub early_retries: u64,
    /// Requests the caller re-sent after a connection failure (#1497).
    pub resends: u64,
}

#[derive(Clone)]
enum Phase {
    Connecting,
    /// Usable for reads only: the handshake is still running and the request would be 0-RTT.
    Early(Arc<Live>),
    Ready(Arc<Live>),
    Failed,
}

/// One HTTP/3 connection to an origin.
struct Live {
    conn: quinn::Connection,
    send: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    /// The handshake is confirmed: anything may be sent.
    confirmed: AtomicBool,
    /// The server rejected this connection's early data: nothing sent in it was processed.
    early_rejected: AtomicBool,
    /// When a request last used it, by the wall clock.
    last_used: StdMutex<SystemTime>,
}

impl Live {
    fn touch(&self) {
        *self.last_used.lock().expect("last used") = SystemTime::now();
    }

    /// Unused for too long to trust, time asleep included. A clock set backwards counts as stale:
    /// all that costs is a handshake.
    fn stale(&self) -> bool {
        let last = *self.last_used.lock().expect("last used");
        SystemTime::now().duration_since(last).map_or(true, |idle| idle > REUSE_WITHIN)
    }

    fn datagrams_received(&self) -> u64 {
        self.conn.stats().udp_rx.datagrams
    }

    fn confirmed(&self) -> bool {
        self.confirmed.load(Ordering::Acquire)
    }
}

struct Slot {
    phase: watch::Receiver<Phase>,
    started: Instant,
}

/// `(host, port)` → the UDP address QUIC dials instead of DNS.
pub(crate) type QuicAddr = Arc<dyn Fn(&str, u16) -> Option<SocketAddr> + Send + Sync>;

/// Test hooks: where QUIC dials, and which local address a request leaves from.
#[derive(Clone, Default)]
pub(crate) struct Overrides {
    /// `(host, port)` → the UDP address to dial instead of DNS (a blackhole, a proxy).
    pub quic_addr: Option<QuicAddr>,
    /// The local address a request appears to leave from, standing in for a network switch.
    pub local_ip: Option<Arc<StdMutex<IpAddr>>>,
}

pub(crate) struct Options {
    pub head_start: Duration,
    pub handshake_timeout: Duration,
    pub read_timeout: Duration,
    pub enabled: bool,
    pub roots: rustls::RootCertStore,
    /// A self-hosted server's certificate check (#2400), used in place of `roots` when set.
    pub verifier: Option<Arc<crate::server_trust::ServerVerifier>>,
    pub overrides: Overrides,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            head_start: HEAD_START,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            read_timeout: READ_TIMEOUT,
            // `POLLIS_HTTP3=0` keeps everything on TCP: an escape hatch, not a setting.
            enabled: std::env::var("POLLIS_HTTP3").map_or(true, |v| v != "0"),
            roots: pollis_tls::webpki_roots(),
            verifier: crate::server::tls_verifier(),
            overrides: Overrides::default(),
        }
    }
}

/// The HTTP/3 side of every DS request and media fetch, with its TCP fallback.
pub(crate) struct Transport {
    client_config: quinn::ClientConfig,
    /// One client endpoint (UDP socket) per address family: `[v4, v6]`.
    endpoints: StdMutex<[Option<quinn::Endpoint>; 2]>,
    conns: StdMutex<HashMap<String, Slot>>,
    memory: StdMutex<PathMemory>,
    last_network: StdMutex<Option<NetworkId>>,
    opts: Options,
    counters: Counters,
}

/// What became of the QUIC attempt.
enum Outcome {
    Response(reqwest::Response),
    /// Nothing reached the server: TCP may carry it, whatever its class.
    NotSent,
    /// It may have reached the server: the caller decides whether to resend.
    Failed(SendError),
}

impl Transport {
    /// The process's transport, remembering paths in the data dir.
    pub(crate) fn global() -> Arc<Transport> {
        static GLOBAL: OnceLock<Arc<Transport>> = OnceLock::new();
        GLOBAL
            .get_or_init(|| {
                // Unit tests never write into a developer's real data dir.
                #[cfg(test)]
                let memory = PathMemory::ephemeral();
                #[cfg(not(test))]
                let memory = PathMemory::load(crate::db::local::dirs_path().join("net-paths.json"));
                Arc::new(Transport::new(Options::default(), memory))
            })
            .clone()
    }

    pub(crate) fn new(opts: Options, memory: PathMemory) -> Transport {
        pollis_relay::tls::ensure_crypto_provider();
        Transport {
            client_config: quic_client_config(opts.roots.clone(), opts.verifier.clone()),
            endpoints: StdMutex::new([None, None]),
            conns: StdMutex::new(HashMap::new()),
            memory: StdMutex::new(memory),
            last_network: StdMutex::new(None),
            opts,
            counters: Counters::default(),
        }
    }

    pub(crate) fn stats(&self) -> TransportStats {
        let c = &self.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        TransportStats {
            h3_requests: get(&c.h3_requests),
            tcp_requests: get(&c.tcp_requests),
            quic_handshakes: get(&c.quic_handshakes),
            zero_rtt_requests: get(&c.zero_rtt_requests),
            head_starts_lost: get(&c.head_starts_lost),
            quic_failures: get(&c.quic_failures),
            skipped_blocked: get(&c.skipped_blocked),
            migrations: get(&c.migrations),
            early_retries: get(&c.early_retries),
            resends: get(&c.resends),
        }
    }

    /// A caller re-sent a request after a connection failure.
    pub(crate) fn note_resend(&self) {
        self.counters.resends.fetch_add(1, Ordering::Relaxed);
    }

    /// Send `request`: HTTP/3 when the origin speaks it and QUIC gets through here, else `client`.
    ///
    /// Boxed: the HTTP/3 path's state machine is large, and every DS call's future (and every
    /// command future above it) would otherwise carry it inline, overflowing small stacks
    /// (tests, the mobile bridge's workers). reqwest boxes its own `Pending` for the same reason.
    pub(crate) async fn execute(
        self: &Arc<Self>,
        client: &reqwest::Client,
        request: reqwest::Request,
        class: Class,
        route: Route<'_>,
    ) -> Result<reqwest::Response, SendError> {
        Box::pin(self.execute_inline(client, request, class, route)).await
    }

    async fn execute_inline(
        self: &Arc<Self>,
        client: &reqwest::Client,
        request: reqwest::Request,
        class: Class,
        route: Route<'_>,
    ) -> Result<reqwest::Response, SendError> {
        let started = Instant::now();
        let origin = request.url().origin().ascii_serialization();
        let port = request.url().port_or_known_default();
        let learn = request.url().scheme() == "https" && !route.via_overlay;
        let mut via = "h3";
        let mut response = None;
        if let Some(target) = self.quic_target(&request, route) {
            match self.try_quic(&target, &request, class).await {
                Outcome::Response(resp) => response = Some(resp),
                Outcome::Failed(e) => {
                    crate::diag!("[net] {} → HTTP/3 failed after sending: {e}", route.label);
                    return Err(e);
                }
                Outcome::NotSent => {}
            }
        }
        let resp = match response {
            Some(resp) => resp,
            None => {
                via = "tcp";
                let resp = client.execute(request).await.map_err(SendError::Tcp)?;
                self.counters.tcp_requests.fetch_add(1, Ordering::Relaxed);
                resp
            }
        };
        if learn {
            if let (Some(alt), Some(port)) = (resp.headers().get("alt-svc").and_then(|v| v.to_str().ok()), port) {
                self.memory.lock().expect("path memory").learn_alt_svc(&origin, port, alt, crate::util::now_unix());
            }
        }
        self.note_done(route.label, via, started);
        Ok(resp)
    }

    /// A local-only `[net]` line per request when the host turned perf marks on (#2141).
    fn note_done(&self, label: &str, via: &str, started: Instant) {
        if !crate::perf::enabled() {
            return;
        }
        let s = self.stats();
        crate::diag!(
            "[net] {label} via {via}: {}ms to headers (session: {} h3 / {} tcp requests, {} handshakes, {} 0-rtt, {} fallbacks, {} resends, {} migrations)",
            started.elapsed().as_millis(),
            s.h3_requests,
            s.tcp_requests,
            s.quic_handshakes,
            s.zero_rtt_requests,
            s.head_starts_lost + s.quic_failures,
            s.resends,
            s.migrations,
        );
    }

    /// Whether this request may try HTTP/3, and where.
    fn quic_target(&self, request: &reqwest::Request, route: Route<'_>) -> Option<Target> {
        if !self.opts.enabled || route.via_overlay {
            return None;
        }
        let url = request.url();
        if url.scheme() != "https" {
            return None;
        }
        let host = url.host_str()?.to_string();
        let port = url.port_or_known_default()?;
        let origin = url.origin().ascii_serialization();
        // A streamed body (a file upload) stays on TCP: HTTP/3 here sends buffered bodies only.
        let body = match request.body() {
            None => Bytes::new(),
            Some(b) => Bytes::copy_from_slice(b.as_bytes()?),
        };
        let known = route.prior_knowledge
            || self.memory.lock().expect("path memory").advertises_h3(&origin, crate::util::now_unix());
        known.then_some(Target { host, port, origin, body })
    }

    async fn try_quic(self: &Arc<Self>, target: &Target, request: &reqwest::Request, class: Class) -> Outcome {
        let Some(addr) = self.resolve(&target.host, target.port).await else { return Outcome::NotSent };
        let Some(network) = self.network_of(addr) else { return Outcome::NotSent };
        self.note_network(network);
        let (blocked, head_start) = {
            let memory = self.memory.lock().expect("path memory");
            (
                memory.quic_blocked(network, &target.origin, crate::util::now_unix()),
                memory.head_start(network, &target.origin, self.opts.head_start),
            )
        };
        if blocked {
            self.counters.skipped_blocked.fetch_add(1, Ordering::Relaxed);
            return Outcome::NotSent;
        }

        let (mut phase, started) = self.connection(target, addr, network, class);
        let wait = head_start.saturating_sub(started.elapsed());
        let live = match tokio::time::timeout(wait, usable(&mut phase, class)).await {
            Ok(Some(live)) => live,
            Ok(None) => return Outcome::NotSent,
            Err(_) => {
                self.counters.head_starts_lost.fetch_add(1, Ordering::Relaxed);
                return Outcome::NotSent;
            }
        };

        let early = !live.confirmed();
        match self.h3_request(&live, target, request, early).await {
            Ok(resp) if early && resp.status() == reqwest::StatusCode::TOO_EARLY => {
                // RFC 8470: the server would not act on early data. Once confirmed, send it again.
                self.counters.early_retries.fetch_add(1, Ordering::Relaxed);
                match usable(&mut phase, Class::Write).await {
                    Some(live) => match self.h3_request(&live, target, request, false).await {
                        Ok(resp) => Outcome::Response(resp),
                        Err(H3Error::NotSent) => Outcome::NotSent,
                        Err(H3Error::Sent(e)) => Outcome::Failed(e),
                    },
                    None => Outcome::NotSent,
                }
            }
            Ok(resp) => Outcome::Response(resp),
            Err(H3Error::NotSent) => {
                self.forget(&target.origin, &live);
                Outcome::NotSent
            }
            Err(H3Error::Sent(e)) => {
                if early && live.early_rejected.load(Ordering::Relaxed) {
                    // Rejected early data was never processed (RFC 9001 §4.6.2).
                    self.counters.early_retries.fetch_add(1, Ordering::Relaxed);
                    return Outcome::NotSent;
                }
                if live.conn.close_reason().is_some() {
                    self.forget(&target.origin, &live);
                }
                Outcome::Failed(e)
            }
        }
    }

    async fn resolve(&self, host: &str, port: u16) -> Option<SocketAddr> {
        if let Some(f) = &self.opts.overrides.quic_addr {
            return f(host, port);
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await.ok()?.collect();
        // IPv4 first: the v6 path is the one more often half-broken, and TCP races both families.
        addrs.iter().find(|a| a.is_ipv4()).or_else(|| addrs.first()).copied()
    }

    fn network_of(&self, addr: SocketAddr) -> Option<NetworkId> {
        let local = match &self.opts.overrides.local_ip {
            Some(ip) => *ip.lock().expect("local ip"),
            None => memory::route_source(addr)?,
        };
        Some(self.memory.lock().expect("path memory").network_id(local))
    }

    /// The device moved to another network since the last request: move QUIC with it.
    fn note_network(&self, network: NetworkId) {
        let changed = {
            let mut last = self.last_network.lock().expect("last network");
            let changed = last.is_some_and(|l| l != network);
            *last = Some(network);
            changed
        };
        if changed {
            self.migrate();
        }
    }

    /// Rebind every QUIC socket to a fresh one; live connections continue on the new path.
    pub(crate) fn migrate(&self) {
        let endpoints = self.endpoints.lock().expect("endpoints");
        let mut moved = false;
        for (i, endpoint) in endpoints.iter().enumerate() {
            let Some(endpoint) = endpoint else { continue };
            let bind = if i == 0 { "0.0.0.0:0" } else { "[::]:0" };
            match std::net::UdpSocket::bind(bind).and_then(|s| endpoint.rebind(s)) {
                Ok(()) => moved = true,
                Err(e) => crate::diag!("[net] could not move QUIC to the new network: {e}"),
            }
        }
        if moved {
            self.counters.migrations.fetch_add(1, Ordering::Relaxed);
            crate::diag!("[net] network changed; QUIC connections migrated");
        }
    }

    fn endpoint(&self, addr: SocketAddr) -> std::io::Result<quinn::Endpoint> {
        let mut endpoints = self.endpoints.lock().expect("endpoints");
        let i = usize::from(addr.is_ipv6());
        if let Some(e) = &endpoints[i] {
            return Ok(e.clone());
        }
        let bind: SocketAddr = if i == 0 { "0.0.0.0:0" } else { "[::]:0" }.parse().expect("literal parses");
        let endpoint = quinn::Endpoint::client(bind)?;
        endpoints[i] = Some(endpoint.clone());
        Ok(endpoint)
    }

    /// The origin's connection: the live one, or a new attempt that outlives this request.
    fn connection(
        self: &Arc<Self>,
        target: &Target,
        addr: SocketAddr,
        network: NetworkId,
        class: Class,
    ) -> (watch::Receiver<Phase>, Instant) {
        let mut conns = self.conns.lock().expect("connections");
        if let Some(slot) = conns.get(&target.origin) {
            let alive = match &*slot.phase.borrow() {
                Phase::Connecting => true,
                Phase::Early(l) | Phase::Ready(l) => l.conn.close_reason().is_none() && !l.stale(),
                Phase::Failed => false,
            };
            if alive {
                return (slot.phase.clone(), slot.started);
            }
        }
        let (tx, rx) = watch::channel(Phase::Connecting);
        let started = Instant::now();
        conns.insert(target.origin.clone(), Slot { phase: rx.clone(), started });
        drop(conns);
        let this = Arc::clone(self);
        let dial = Dial { host: target.host.clone(), origin: target.origin.clone(), addr, network, early: class.early_data_ok() };
        tokio::spawn(async move { this.dial(dial, tx).await });
        (rx, started)
    }

    async fn dial(self: Arc<Self>, d: Dial, tx: watch::Sender<Phase>) {
        let started = Instant::now();
        match self.handshake(&d, &tx).await {
            Ok((conn, early)) => {
                if early {
                    crate::diag!("[net] {}: HTTP/3 connected with 0-RTT in {}ms", d.host, started.elapsed().as_millis());
                } else {
                    crate::diag!("[net] {}: HTTP/3 connected in {}ms", d.host, started.elapsed().as_millis());
                }
                self.memory.lock().expect("path memory").record_works(d.network, &d.origin, conn.rtt(), crate::util::now_unix());
            }
            Err(e) => {
                self.counters.quic_failures.fetch_add(1, Ordering::Relaxed);
                crate::diag!("[net] {}: HTTP/3 unavailable on this network, using TCP ({e})", d.host);
                let _ = tx.send(Phase::Failed);
                self.memory.lock().expect("path memory").record_broken(d.network, &d.origin, crate::util::now_unix());
            }
        }
    }

    /// Open the connection and publish it on `tx`: [`Phase::Early`] first when it resumes with
    /// 0-RTT for a read, [`Phase::Ready`] once the handshake is confirmed. Returns whether it
    /// came up through 0-RTT.
    async fn handshake(&self, d: &Dial, tx: &watch::Sender<Phase>) -> anyhow::Result<(quinn::Connection, bool)> {
        let endpoint = self.endpoint(d.addr)?;
        let connecting = endpoint.connect_with(self.client_config.clone(), d.addr, &d.host)?;
        self.counters.quic_handshakes.fetch_add(1, Ordering::Relaxed);
        let timeout = self.opts.handshake_timeout;
        let (conn, accepted) = if d.early {
            match connecting.into_0rtt() {
                Ok((conn, accepted)) => (conn, Some(accepted)),
                Err(connecting) => (tokio::time::timeout(timeout, connecting).await??, None),
            }
        } else {
            (tokio::time::timeout(timeout, connecting).await??, None)
        };
        let (mut driver, send) =
            tokio::time::timeout(timeout, h3::client::new(h3_quinn::Connection::new(conn.clone()))).await??;
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });
        let live = Arc::new(Live {
            conn: conn.clone(),
            send,
            confirmed: AtomicBool::new(accepted.is_none()),
            early_rejected: AtomicBool::new(false),
            last_used: StdMutex::new(SystemTime::now()),
        });
        match accepted {
            None => {
                let _ = tx.send(Phase::Ready(live));
                Ok((conn, false))
            }
            Some(accepted) => {
                let _ = tx.send(Phase::Early(Arc::clone(&live)));
                let took = tokio::time::timeout(timeout, accepted).await.unwrap_or(false);
                if let Some(reason) = conn.close_reason() {
                    anyhow::bail!("{reason}");
                }
                if !took {
                    // Rejected early data poisons the h3 control stream it carried: retire this
                    // connection; the next request opens a fresh (1-RTT) one.
                    live.early_rejected.store(true, Ordering::Relaxed);
                    let _ = tx.send(Phase::Failed);
                    conn.close(0u32.into(), b"");
                    return Ok((conn, false));
                }
                live.confirmed.store(true, Ordering::Release);
                let _ = tx.send(Phase::Ready(live));
                Ok((conn, true))
            }
        }
    }

    fn forget(&self, origin: &str, live: &Arc<Live>) {
        let mut conns = self.conns.lock().expect("connections");
        let same = conns.get(origin).is_some_and(|slot| match &*slot.phase.borrow() {
            Phase::Early(l) | Phase::Ready(l) => Arc::ptr_eq(l, live),
            _ => false,
        });
        if same {
            conns.remove(origin);
        }
    }

    /// Close every QUIC connection (tests: the next request resumes, as after an app restart
    /// that kept the process's session tickets).
    #[cfg(test)]
    pub(crate) fn close_connections(&self) {
        let slots: Vec<Slot> = self.conns.lock().expect("connections").drain().map(|(_, s)| s).collect();
        for slot in slots {
            if let Phase::Early(l) | Phase::Ready(l) = &*slot.phase.borrow() {
                l.conn.close(0u32.into(), b"");
            }
        }
    }

    /// Age every connection's last use, as a sleeping device does.
    #[cfg(test)]
    pub(crate) fn pretend_asleep(&self, slept: Duration) {
        for slot in self.conns.lock().expect("connections").values() {
            if let Phase::Early(l) | Phase::Ready(l) = &*slot.phase.borrow() {
                *l.last_used.lock().expect("last used") -= slept;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn verdict(&self, origin: &str) -> Option<memory::Verdict> {
        let net = (*self.last_network.lock().unwrap())?;
        self.memory.lock().unwrap().verdict(net, origin)
    }

    async fn h3_request(
        &self,
        live: &Live,
        target: &Target,
        request: &reqwest::Request,
        early: bool,
    ) -> Result<reqwest::Response, H3Error> {
        let mut builder = http::Request::builder().method(request.method().clone()).uri(request.url().as_str());
        for (name, value) in request.headers() {
            // Connection-specific headers are forbidden in HTTP/3 (RFC 9114 §4.2).
            if !matches!(name.as_str(), "host" | "connection" | "keep-alive" | "transfer-encoding" | "upgrade" | "proxy-connection") {
                builder = builder.header(name, value);
            }
        }
        if !target.body.is_empty() || request.method() == reqwest::Method::POST || request.method() == reqwest::Method::PUT {
            builder = builder.header(http::header::CONTENT_LENGTH, target.body.len());
        }
        let req = builder.body(()).map_err(|e| H3Error::sent(format!("request: {e}"), false))?;

        live.touch();
        let heard_before = live.datagrams_received();
        let mut send = live.send.clone();
        // Opening the stream failed: nothing left this device.
        let mut stream = send.send_request(req).await.map_err(|_| H3Error::NotSent)?;
        if early {
            self.counters.zero_rtt_requests.fetch_add(1, Ordering::Relaxed);
        }
        let read_timeout = self.opts.read_timeout;
        if !target.body.is_empty() {
            stream.send_data(target.body.clone()).await.map_err(|e| H3Error::sent(e.to_string(), false))?;
        }
        stream.finish().await.map_err(|e| H3Error::sent(e.to_string(), false))?;
        let silence = SILENCE_TIMEOUT.max(live.conn.rtt() * 4).min(read_timeout);
        let mut response = Box::pin(stream.recv_response());
        let head = match tokio::time::timeout(silence, &mut response).await {
            Err(_) if live.datagrams_received() == heard_before => {
                drop(response);
                live.conn.close(0u32.into(), b"");
                return Err(H3Error::sent("the connection went silent".into(), false));
            }
            Err(_) => tokio::time::timeout(read_timeout.saturating_sub(silence), &mut response).await,
            answered => answered,
        };
        drop(response);
        live.touch();
        let head = match head {
            Ok(Ok(head)) => head,
            Ok(Err(e)) => return Err(H3Error::sent(e.to_string(), false)),
            Err(_) => return Err(H3Error::sent("response timed out".into(), true)),
        };
        self.counters.h3_requests.fetch_add(1, Ordering::Relaxed);
        let (parts, ()) = head.into_parts();
        let length = parts
            .headers
            .get(http::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let body = body::pump(stream, length, read_timeout);
        let mut response = http::Response::builder().status(parts.status).version(http::Version::HTTP_3).url(request.url().clone());
        if let Some(headers) = response.headers_mut() {
            *headers = parts.headers;
        }
        let response = response.body(reqwest::Body::wrap(body)).map_err(|e| H3Error::sent(format!("response: {e}"), false))?;
        Ok(reqwest::Response::from(response))
    }
}

struct Target {
    host: String,
    port: u16,
    origin: String,
    body: Bytes,
}

struct Dial {
    host: String,
    origin: String,
    addr: SocketAddr,
    network: NetworkId,
    early: bool,
}

enum H3Error {
    NotSent,
    Sent(SendError),
}

impl H3Error {
    fn sent(message: String, timeout: bool) -> H3Error {
        H3Error::Sent(SendError::Quic { message, timeout })
    }
}

/// Wait for the connection to be usable for `class`: early data is enough for a read; anything
/// else waits for the confirmed handshake. `None` when it failed.
async fn usable(phase: &mut watch::Receiver<Phase>, class: Class) -> Option<Arc<Live>> {
    loop {
        match &*phase.borrow_and_update() {
            Phase::Ready(l) => return Some(Arc::clone(l)),
            Phase::Early(l) if class.early_data_ok() => return Some(Arc::clone(l)),
            Phase::Failed => return None,
            Phase::Connecting | Phase::Early(_) => {}
        }
        phase.changed().await.ok()?;
    }
}

/// The QUIC client config: `pollis-tls`'s provider (hybrid X25519MLKEM768 first), TLS 1.3,
/// `roots`, ALPN h3, and session resumption with early data (used only for reads, above).
fn quic_client_config(
    roots: rustls::RootCertStore,
    verifier: Option<Arc<crate::server_trust::ServerVerifier>>,
) -> quinn::ClientConfig {
    let mut tls = rustls_client_config(roots, verifier);
    tls.alpn_protocols = vec![ALPN_H3.to_vec()];
    tls.enable_early_data = true;
    let crypto = QuicClientConfig::try_from(tls).expect("a TLS 1.3 config with the ring provider is QUIC-capable");
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(IDLE_TIMEOUT.try_into().expect("idle timeout fits")));
    transport.keep_alive_interval(None);
    config.transport_config(Arc::new(transport));
    config
}

fn rustls_client_config(
    roots: rustls::RootCertStore,
    verifier: Option<Arc<crate::server_trust::ServerVerifier>>,
) -> rustls::ClientConfig {
    let builder = pollis_tls::client_config_builder_with_versions(&[&rustls::version::TLS13]);
    match verifier {
        Some(verifier) => builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth(),
        None => builder.with_root_certificates(roots).with_no_client_auth(),
    }
}
