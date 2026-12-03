//! Full TLS handshakes over loopback with the hybrid group on one side, both
//! sides, or neither: what gets negotiated, and that falling back to classical
//! never costs a HelloRetryRequest.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{HandshakeKind, NamedGroup};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const NAME: &str = "pq.pollis.test";

fn classical_only() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn hybrid_only() -> Arc<CryptoProvider> {
    let mut p = pollis_tls::provider();
    p.kx_groups = vec![pollis_tls::X25519MLKEM768];
    Arc::new(p)
}

struct Identity {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

fn identity() -> Identity {
    let key = rcgen::KeyPair::generate().expect("key");
    let cert = rcgen::CertificateParams::new(vec![NAME.to_string()])
        .expect("params")
        .self_signed(&key)
        .expect("cert");
    Identity {
        cert: cert.der().clone(),
        key: PrivateKeyDer::try_from(key.serialize_der()).expect("key der"),
    }
}

/// One handshake + one round trip; returns (client's view, server's view) of
/// the negotiated group, and the client's handshake kind.
async fn run(
    client: Arc<CryptoProvider>,
    server: Arc<CryptoProvider>,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Result<(NamedGroup, NamedGroup, HandshakeKind), String> {
    let id = identity();
    let server_cfg = rustls::ServerConfig::builder_with_provider(server)
        .with_protocol_versions(versions)
        .expect("server versions")
        .with_no_client_auth()
        .with_single_cert(vec![id.cert.clone()], id.key)
        .expect("server cert");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(id.cert).expect("root");
    let client_cfg = rustls::ClientConfig::builder_with_provider(client)
        .with_protocol_versions(versions)
        .expect("client versions")
        .with_root_certificates(roots)
        .with_no_client_auth();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
    let server_task = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut tls = acceptor.accept(sock).await.map_err(|e| e.to_string())?;
        let group = tls.get_ref().1.negotiated_key_exchange_group().map(|g| g.name());
        let mut buf = [0u8; 4];
        tls.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
        tls.write_all(&buf).await.map_err(|e| e.to_string())?;
        tls.shutdown().await.ok();
        group.ok_or_else(|| "no group".to_string())
    });

    let connector = tokio_rustls::TlsConnector::from(Arc::new(client_cfg));
    let sock = tokio::net::TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let name = ServerName::try_from(NAME).expect("name");
    let mut tls = connector.connect(name, sock).await.map_err(|e| e.to_string())?;
    tls.write_all(b"ping").await.map_err(|e| e.to_string())?;
    let mut buf = [0u8; 4];
    tls.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
    assert_eq!(&buf, b"ping");
    let conn = tls.get_ref().1;
    let client_group = conn.negotiated_key_exchange_group().expect("client group").name();
    let kind = conn.handshake_kind().expect("handshake kind");
    let server_group = server_task.await.expect("server task")?;
    Ok((client_group, server_group, kind))
}

const TLS13: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];
const BOTH: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13, &rustls::version::TLS12];
const TLS12: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS12];

#[tokio::test]
async fn both_sides_pollis_negotiate_the_hybrid() {
    let (c, s, kind) = run(pollis_tls::provider_arc(), pollis_tls::provider_arc(), BOTH).await.unwrap();
    assert_eq!((c, s), (NamedGroup::X25519MLKEM768, NamedGroup::X25519MLKEM768));
    assert_eq!(kind, HandshakeKind::Full);
}

/// The server only does the hybrid: proves the client's share is what a
/// conforming server reads, not a classical share riding along.
#[tokio::test]
async fn hybrid_only_server_accepts_the_pollis_client() {
    let (c, s, kind) = run(pollis_tls::provider_arc(), hybrid_only(), TLS13).await.unwrap();
    assert_eq!((c, s), (NamedGroup::X25519MLKEM768, NamedGroup::X25519MLKEM768));
    assert_eq!(kind, HandshakeKind::Full);
}

/// A classical-only server (every shipped relay, any non-PQ host) still
/// completes in one round trip on X25519 from the same ClientHello.
#[tokio::test]
async fn classical_server_falls_back_without_a_retry() {
    let (c, s, kind) = run(pollis_tls::provider_arc(), classical_only(), TLS13).await.unwrap();
    assert_eq!((c, s), (NamedGroup::X25519, NamedGroup::X25519));
    assert_eq!(kind, HandshakeKind::Full);
}

/// A classical-only client (a shipped desktop or mobile build) still reaches a
/// server built from the Pollis provider.
#[tokio::test]
async fn classical_client_still_reaches_a_pollis_server() {
    let (c, s, _) = run(classical_only(), pollis_tls::provider_arc(), BOTH).await.unwrap();
    assert_eq!((c, s), (NamedGroup::X25519, NamedGroup::X25519));
}

/// TLS 1.2 has no KEM groups; the provider must not break 1.2 peers.
#[tokio::test]
async fn tls12_uses_a_classical_group() {
    let (c, s, _) = run(pollis_tls::provider_arc(), pollis_tls::provider_arc(), TLS12).await.unwrap();
    assert_eq!((c, s), (NamedGroup::X25519, NamedGroup::X25519));
}

/// A hybrid-only server and a classical-only client share nothing: the
/// handshake fails cleanly rather than silently doing something else.
#[tokio::test]
async fn no_common_group_fails() {
    assert!(run(classical_only(), hybrid_only(), TLS13).await.is_err());
}
