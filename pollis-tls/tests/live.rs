//! Which key-exchange group the real endpoints negotiate with the Pollis
//! provider (#2310). Network, so `#[ignore]`d; run it by hand:
//!
//! ```text
//! cargo test -p pollis-tls --test live -- --ignored --nocapture
//! ```
//!
//! Extra hosts (an R2 account endpoint, a Turso database host) can be added with
//! `POLLIS_TLS_PROBE_HOSTS=host1,host2`; they are reported, not asserted.

use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::NamedGroup;

/// Hosts the apps dial whose TLS front offers X25519MLKEM768 (Cloudflare for
/// all but `rtc`, the LiveKit host): these must negotiate the hybrid.
const HYBRID_ENDPOINTS: &[&str] = &[
    "api.pollis.com",
    "api-dev.pollis.com",
    "cdn.pollis.com",
    "relays.pollis.com",
    "rtc.pollis.com",
    "verify.pollis.com",
    "www.pollis.com",
];

async fn negotiated(host: &str) -> Result<NamedGroup, String> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(pollis_tls::provider_arc())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
    let sock = tokio::time::timeout(Duration::from_secs(10), tokio::net::TcpStream::connect((host, 443)))
        .await
        .map_err(|_| "connect timeout".to_string())?
        .map_err(|e| e.to_string())?;
    let name = ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    let tls = tokio::time::timeout(Duration::from_secs(10), connector.connect(name, sock))
        .await
        .map_err(|_| "handshake timeout".to_string())?
        .map_err(|e| e.to_string())?;
    tls.get_ref().1.negotiated_key_exchange_group().map(|g| g.name()).ok_or_else(|| "no group".into())
}

#[tokio::test]
#[ignore = "network: probes production endpoints"]
async fn production_endpoints_negotiate_the_hybrid() {
    let mut failures = Vec::new();
    for host in HYBRID_ENDPOINTS {
        let result = negotiated(host).await;
        println!("{host}: {result:?}");
        if result != Ok(NamedGroup::X25519MLKEM768) {
            failures.push(format!("{host}: {result:?}"));
        }
    }
    let extra = std::env::var("POLLIS_TLS_PROBE_HOSTS").unwrap_or_default();
    for host in extra.split(',').map(str::trim).filter(|h| !h.is_empty()) {
        println!("{host}: {:?}", negotiated(host).await);
    }
    assert!(failures.is_empty(), "not hybrid: {failures:?}");
}
