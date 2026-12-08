//! The certificate check for a self-hosted server (#2400): a pinned leaf is accepted whatever the
//! OS trusts, a wrong pin falls back to the OS's verdict, and the OS's verdict still checks the
//! name. Real TLS handshakes against a local server; the "OS" is a root store holding a test CA.

use std::net::SocketAddr;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::*;

/// A local HTTPS/1.1 server presenting `cert`; each request gets `respond(path_and_query)`.
/// Test-only, shared with `server.rs`'s identity tests.
pub(crate) async fn spawn_https<F>(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    respond: F,
) -> SocketAddr
where
    F: Fn(&str) -> (u16, Vec<u8>) + Send + Sync + 'static,
{
    let mut config = rustls::ServerConfig::builder_with_provider(pollis_tls::provider_arc())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .expect("server cert");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let respond = Arc::new(respond);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let respond = respond.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let target = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, body) = respond(&target);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tls.write_all(reply.as_bytes()).await;
                let _ = tls.write_all(&body).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    addr
}

/// A CA standing in for what the OS trusts, and a `localhost` leaf it issued.
pub(crate) struct TestPki {
    pub ca: CertificateDer<'static>,
    pub leaf: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
}

impl TestPki {
    pub(crate) fn new(name: &str) -> Self {
        let chain = pollis_relay::tls::generate_issued_chain(name).expect("test chain");
        Self { ca: chain.ca_der, leaf: chain.leaf_cert_der, key: chain.leaf_key_der }
    }

    /// An "OS" that trusts this CA.
    pub(crate) fn os(&self) -> Arc<dyn ServerCertVerifier> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.ca.clone()).expect("test CA");
        rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), pollis_tls::provider_arc())
            .build()
            .expect("verifier")
    }
}

/// An "OS" that trusts only Mozilla's roots, so it trusts no test certificate.
pub(crate) fn os_trusting_nothing_local() -> Arc<dyn ServerCertVerifier> {
    rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(pollis_tls::webpki_roots()),
        pollis_tls::provider_arc(),
    )
    .build()
    .expect("verifier")
}

async fn get(verifier: Arc<ServerVerifier>, url: &str) -> std::result::Result<u16, reqwest::Error> {
    let client = pollis_relay::http::http_client_builder(None)
        .use_preconfigured_tls(client_config(verifier))
        .build()
        .expect("client");
    client.get(url).send().await.map(|r| r.status().as_u16())
}

async fn serving(pki: &TestPki) -> String {
    let addr = spawn_https(pki.leaf.clone(), pki.key.clone_key(), |_| (200, b"{}".to_vec())).await;
    format!("https://localhost:{}/", addr.port())
}

#[test]
fn a_fingerprint_parses_with_or_without_colons_in_either_case() {
    let hex = "AB".repeat(32);
    let colons = vec!["ab"; 32].join(":");
    let a = CertFingerprint::parse(&hex).unwrap();
    let b = CertFingerprint::parse(&colons).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.to_string(), "ab".repeat(32));
    let json = serde_json::to_string(&a).unwrap();
    assert_eq!(serde_json::from_str::<CertFingerprint>(&json).unwrap(), a);
    for bad in ["", "ab", &"ab".repeat(31), &"zz".repeat(32), &"ab".repeat(33)] {
        assert!(
            matches!(
                CertFingerprint::parse(bad),
                Err(Error::User(UserError::ServerCertificateFingerprintInvalid))
            ),
            "{bad}"
        );
    }
}

#[test]
fn the_fingerprint_is_sha256_of_the_leaf() {
    let pki = TestPki::new("localhost");
    let expected: [u8; 32] = Sha256::digest(pki.leaf.as_ref()).into();
    assert_eq!(CertFingerprint::of(pki.leaf.as_ref()).to_string(), hex::encode(expected));
}

#[tokio::test]
async fn a_pinned_certificate_is_trusted_though_the_os_does_not_know_it() {
    let pki = TestPki::new("localhost");
    let url = serving(&pki).await;
    let pin = CertFingerprint::of(pki.leaf.as_ref());
    let pinned = ServerVerifier::with_os(Some(pin), os_trusting_nothing_local());
    assert_eq!(get(pinned, &url).await.expect("pinned leaf connects"), 200);
}

#[tokio::test]
async fn a_mismatched_fingerprint_refuses_to_connect() {
    let pki = TestPki::new("localhost");
    let url = serving(&pki).await;
    let other = CertFingerprint::of(TestPki::new("localhost").leaf.as_ref());
    let wrong = ServerVerifier::with_os(Some(other), os_trusting_nothing_local());
    let err = get(wrong, &url).await.expect_err("a wrong pin must not connect");
    assert!(crate::server::is_certificate_refusal(&err), "{err:?}");
    let unpinned = ServerVerifier::with_os(None, os_trusting_nothing_local());
    assert!(get(unpinned, &url).await.is_err(), "no pin and no trust must not connect");
}

#[tokio::test]
async fn what_the_os_trusts_is_accepted_without_a_pin_and_a_wrong_pin_does_not_narrow_it() {
    let pki = TestPki::new("localhost");
    let url = serving(&pki).await;
    assert_eq!(get(ServerVerifier::with_os(None, pki.os()), &url).await.expect("OS-trusted"), 200);
    let other = CertFingerprint::of(TestPki::new("localhost").leaf.as_ref());
    assert_eq!(get(ServerVerifier::with_os(Some(other), pki.os()), &url).await.expect("OS-trusted"), 200);
}

#[tokio::test]
async fn the_os_verdict_still_checks_the_name() {
    let pki = TestPki::new("chat.acme.lan");
    let url = serving(&pki).await;
    let err = get(ServerVerifier::with_os(None, pki.os()), &url).await.expect_err("wrong name");
    assert!(crate::server::is_certificate_refusal(&err), "{err:?}");
}
