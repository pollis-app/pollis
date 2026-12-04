//! What the transport remembers between requests and between launches (#2357): which origins
//! speak HTTP/3 (from `Alt-Svc`), and, per network, whether QUIC got through there.
//!
//! A network is named by a keyed hash of the local address the OS routes to the origin from,
//! never by the address itself: the key is random per install, so the file is not a list of
//! addresses, and nothing here is logged.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// How long a network where QUIC failed is left on TCP before QUIC is tried there again; doubles
/// per failure up to [`BROKEN_MAX`]. Checked on the next request, never by a timer.
const BROKEN_FIRST: Duration = Duration::from_secs(5 * 60);
const BROKEN_MAX: Duration = Duration::from_secs(24 * 60 * 60);
/// `Alt-Svc`'s own default lifetime (RFC 7838 §3.1), and the longest one honoured.
const ALT_SVC_DEFAULT: u64 = 24 * 60 * 60;
const ALT_SVC_MAX: u64 = 30 * 24 * 60 * 60;
/// Entries kept, so a device that roams through many networks keeps a bounded file.
const MAX_PATHS: usize = 64;

/// A network, as a keyed hash of the local address that reaches an origin from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct NetworkId([u8; 16]);

impl NetworkId {
    fn hex(&self) -> String {
        hex::encode(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Verdict {
    /// QUIC completed a handshake on this network.
    Works,
    /// QUIC failed here while TCP was available: skip it until `retry_at`.
    Broken,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PathEntry {
    verdict: Verdict,
    /// Smoothed RTT of the last QUIC connection, for the race's head start.
    rtt_ms: u32,
    failures: u32,
    /// Unix seconds; a `Broken` entry is retried from then on.
    retry_at: u64,
    /// Unix seconds, for eviction.
    seen_at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// Hex; the hash key, so a network keeps its name across launches.
    key: String,
    /// `"<network>|<origin>"` → what QUIC did there.
    paths: HashMap<String, PathEntry>,
    /// Origin → unix seconds its `h3` advertisement expires.
    alt_svc: HashMap<String, u64>,
}

pub(crate) struct PathMemory {
    key: [u8; 32],
    paths: HashMap<String, PathEntry>,
    alt_svc: HashMap<String, u64>,
    file: Option<PathBuf>,
}

impl PathMemory {
    /// An empty memory that never touches disk (tests, and a host with no data dir).
    pub(crate) fn ephemeral() -> PathMemory {
        PathMemory { key: random_key(), paths: HashMap::new(), alt_svc: HashMap::new(), file: None }
    }

    /// The memory saved at `file`, or a fresh one if it is missing or unreadable.
    pub(crate) fn load(file: PathBuf) -> PathMemory {
        let saved: Option<File> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let mut memory = PathMemory::ephemeral();
        if let Some(saved) = saved {
            if let Ok(key) = hex::decode(&saved.key) {
                if let Ok(key) = <[u8; 32]>::try_from(key.as_slice()) {
                    memory.key = key;
                    memory.paths = saved.paths;
                    memory.alt_svc = saved.alt_svc;
                }
            }
        }
        memory.file = Some(file);
        memory
    }

    fn save(&self) {
        let Some(path) = &self.file else { return };
        let file = File { key: hex::encode(self.key), paths: self.paths.clone(), alt_svc: self.alt_svc.clone() };
        let Ok(bytes) = serde_json::to_vec(&file) else { return };
        let tmp = path.with_extension("json.tmp");
        // Best-effort: losing it only costs one race on the next launch.
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    /// Name the network that reaches `origin_addr` from `local`.
    pub(crate) fn network_id(&self, local: IpAddr) -> NetworkId {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.key).expect("HMAC takes any key length");
        match local {
            IpAddr::V4(v4) => mac.update(&v4.octets()),
            IpAddr::V6(v6) => mac.update(&v6.octets()),
        }
        let digest = mac.finalize().into_bytes();
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        NetworkId(id)
    }

    fn path_key(network: NetworkId, origin: &str) -> String {
        format!("{}|{origin}", network.hex())
    }

    /// Whether QUIC is known not to get through on `network`, and it is not yet time to retry.
    pub(crate) fn quic_blocked(&self, network: NetworkId, origin: &str, now: u64) -> bool {
        self.paths
            .get(&Self::path_key(network, origin))
            .is_some_and(|e| e.verdict == Verdict::Broken && now < e.retry_at)
    }

    /// How long a request waits for QUIC before it goes over TCP instead: `unknown` on a network
    /// QUIC has not been seen on; where it has, long enough for a handshake at the RTT seen there.
    pub(crate) fn head_start(&self, network: NetworkId, origin: &str, unknown: Duration) -> Duration {
        match self.paths.get(&Self::path_key(network, origin)) {
            Some(e) if e.verdict == Verdict::Works => {
                let handshake = Duration::from_millis(u64::from(e.rtt_ms) * 3 + 100);
                handshake.clamp(unknown, unknown.max(Duration::from_millis(1500)))
            }
            _ => unknown,
        }
    }

    #[cfg(test)]
    pub(crate) fn verdict(&self, network: NetworkId, origin: &str) -> Option<Verdict> {
        self.paths.get(&Self::path_key(network, origin)).map(|e| e.verdict)
    }

    pub(crate) fn record_works(&mut self, network: NetworkId, origin: &str, rtt: Duration, now: u64) {
        let key = Self::path_key(network, origin);
        let rtt_ms = u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX);
        let changed = self.paths.get(&key).is_none_or(|e| e.verdict != Verdict::Works);
        self.paths.insert(key, PathEntry { verdict: Verdict::Works, rtt_ms, failures: 0, retry_at: 0, seen_at: now });
        self.evict();
        if changed {
            self.save();
        }
    }

    pub(crate) fn record_broken(&mut self, network: NetworkId, origin: &str, now: u64) {
        let key = Self::path_key(network, origin);
        let failures = self.paths.get(&key).map_or(0, |e| if e.verdict == Verdict::Broken { e.failures } else { 0 }) + 1;
        let backoff = BROKEN_FIRST.saturating_mul(1 << (failures - 1).min(16)).min(BROKEN_MAX);
        self.paths.insert(
            key,
            PathEntry { verdict: Verdict::Broken, rtt_ms: 0, failures, retry_at: now + backoff.as_secs(), seen_at: now },
        );
        self.evict();
        self.save();
    }

    fn evict(&mut self) {
        while self.paths.len() > MAX_PATHS {
            let oldest = self.paths.iter().min_by_key(|(_, e)| e.seen_at).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    self.paths.remove(&k);
                }
                None => break,
            }
        }
    }

    /// Whether `origin` has advertised HTTP/3 on its own port and the advertisement is current.
    pub(crate) fn advertises_h3(&self, origin: &str, now: u64) -> bool {
        self.alt_svc.get(origin).is_some_and(|&until| now < until)
    }

    /// Apply an `Alt-Svc` header `origin` sent over TCP.
    pub(crate) fn learn_alt_svc(&mut self, origin: &str, port: u16, header: &str, now: u64) {
        let before = self.alt_svc.get(origin).copied();
        match parse_alt_svc(header, port) {
            AltSvc::H3 { max_age } => {
                self.alt_svc.insert(origin.to_string(), now + max_age);
            }
            AltSvc::Clear => {
                self.alt_svc.remove(origin);
            }
            AltSvc::Other => {}
        }
        // Saved when it starts or stops, not on every refresh of the same advertisement.
        if before.is_some() != self.alt_svc.contains_key(origin) {
            self.save();
        }
    }

    #[cfg(test)]
    pub(crate) fn file_bytes(&self) -> Option<Vec<u8>> {
        self.file.as_ref().and_then(|f| std::fs::read(f).ok())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AltSvc {
    /// HTTP/3 on this same host and port, for `max_age` seconds.
    H3 { max_age: u64 },
    Clear,
    Other,
}

/// The parts of an `Alt-Svc` value (RFC 7838) the transport acts on: `h3` at the origin's own
/// host and port, or `clear`. An alternative on another host is ignored: QUIC goes only where
/// TCP would.
pub(crate) fn parse_alt_svc(header: &str, port: u16) -> AltSvc {
    if header.trim().eq_ignore_ascii_case("clear") {
        return AltSvc::Clear;
    }
    for alternative in header.split(',') {
        let mut params = alternative.split(';').map(str::trim);
        let Some((proto, authority)) = params.next().and_then(|p| p.split_once('=')) else { continue };
        if proto.trim() != "h3" {
            continue;
        }
        let authority = authority.trim().trim_matches('"');
        if authority != format!(":{port}") {
            continue;
        }
        let max_age = params
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("ma"))
            .and_then(|(_, v)| v.trim().trim_matches('"').parse::<u64>().ok())
            .unwrap_or(ALT_SVC_DEFAULT)
            .min(ALT_SVC_MAX);
        return AltSvc::H3 { max_age };
    }
    AltSvc::Other
}

/// The local address the OS would send from to reach `dest`: a connected UDP socket sends
/// nothing, it only asks the routing table.
pub(crate) fn route_source(dest: SocketAddr) -> Option<IpAddr> {
    let bind: SocketAddr = if dest.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().ok()?;
    let socket = std::net::UdpSocket::bind(bind).ok()?;
    socket.connect(dest).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

fn random_key() -> [u8; 32] {
    use rand::RngCore as _;
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_svc_is_read_for_this_port_only() {
        assert_eq!(parse_alt_svc(r#"h3=":443"; ma=86400"#, 443), AltSvc::H3 { max_age: 86400 });
        assert_eq!(parse_alt_svc(r#"h3-29=":443", h3=":443""#, 443), AltSvc::H3 { max_age: ALT_SVC_DEFAULT });
        assert_eq!(parse_alt_svc(r#"h3=":8443"; ma=60"#, 443), AltSvc::Other);
        assert_eq!(parse_alt_svc(r#"h3="other.example:443""#, 443), AltSvc::Other);
        assert_eq!(parse_alt_svc(r#"h2=":443""#, 443), AltSvc::Other);
        assert_eq!(parse_alt_svc("clear", 443), AltSvc::Clear);
        assert_eq!(parse_alt_svc(r#"h3=":443"; ma=999999999"#, 443), AltSvc::H3 { max_age: ALT_SVC_MAX });
    }

    #[test]
    fn a_broken_network_is_skipped_then_retried_with_backoff() {
        let mut m = PathMemory::ephemeral();
        let net = m.network_id(IpAddr::from(0x0a00_0001u32.to_be_bytes()));
        let other = m.network_id(IpAddr::from(0x0a00_0002u32.to_be_bytes()));
        assert_ne!(net, other);
        m.record_broken(net, "https://a", 1000);
        assert!(m.quic_blocked(net, "https://a", 1001));
        assert!(!m.quic_blocked(other, "https://a", 1001), "per network");
        assert!(!m.quic_blocked(net, "https://b", 1001), "per origin");
        assert!(!m.quic_blocked(net, "https://a", 1000 + BROKEN_FIRST.as_secs()));
        m.record_broken(net, "https://a", 2000);
        assert!(m.quic_blocked(net, "https://a", 2000 + BROKEN_FIRST.as_secs()), "the wait doubles");
        m.record_works(net, "https://a", Duration::from_millis(40), 3000);
        assert!(!m.quic_blocked(net, "https://a", 3000));
        assert_eq!(m.head_start(net, "https://a", Duration::from_millis(400)), Duration::from_millis(400));
        m.record_works(net, "https://a", Duration::from_millis(300), 3000);
        assert_eq!(m.head_start(net, "https://a", Duration::from_millis(400)), Duration::from_millis(1000));
    }

    /// Survives a restart under the same names, and the file holds no address.
    #[test]
    fn memory_persists_without_addresses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("net-paths.json");
        let local = IpAddr::from(0x0a00_004du32.to_be_bytes());
        let mut m = PathMemory::load(path.clone());
        let net = m.network_id(local);
        m.record_broken(net, "https://api.example", 100);
        m.learn_alt_svc("https://cdn.example", 443, r#"h3=":443"; ma=3600"#, 100);
        let text = String::from_utf8(m.file_bytes().unwrap()).unwrap();
        assert!(!text.contains(&local.to_string()), "{text}");

        let again = PathMemory::load(path);
        assert_eq!(again.network_id(local), net, "same name after a restart");
        assert!(again.quic_blocked(net, "https://api.example", 101));
        assert!(again.advertises_h3("https://cdn.example", 101));
        assert!(!again.advertises_h3("https://cdn.example", 100 + 3600));
    }

    #[test]
    fn memory_stays_bounded() {
        let mut m = PathMemory::ephemeral();
        for i in 0..200u32 {
            let net = m.network_id(IpAddr::from(i.to_be_bytes()));
            m.record_works(net, "https://a", Duration::from_millis(10), u64::from(i));
        }
        assert_eq!(m.paths.len(), MAX_PATHS);
    }
}
