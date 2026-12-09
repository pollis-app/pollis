//! Which TLS certificates a self-hosted server may present (#2400).
//!
//! Pollis cloud is untouched: none of this is installed for it, and every connection keeps the
//! bundled Mozilla roots it has always used. For a self-hosted server ([`crate::server`]) the
//! process trusts, for every first-party connection (DS requests over TCP and HTTP/3, storage,
//! LiveKit signalling on desktop):
//!
//! - **the certificate pinned by its join link**, by SHA-256 of the leaf certificate
//!   ([`CertFingerprint`]): how a server with a self-made certificate is trusted. The pin is
//!   exact, so neither the name nor the dates on that one certificate are checked, as with an SSH
//!   host key; the handshake signature still is;
//! - **otherwise, any certificate the device's operating system trusts**, an organisation's own
//!   CA included: the platform verifier on macOS, iOS, Windows and Linux, and Android's own
//!   trust store (system and user-installed CAs) through [`android`].
//!
//! A pin adds one certificate; it never narrows what the OS trusts, so a server that moves from
//! a self-made certificate to a public or company one keeps working. Telling a different server
//! at the same address apart is the identity pin's job ([`crate::server`]), not this module's.

use std::fmt;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::error::{Error, Result, UserError};

#[cfg(target_os = "android")]
mod android;

/// SHA-256 of a server's leaf certificate (DER), as a join link carries it. Written as 64
/// lowercase hex digits; parsed from that with or without `:` between bytes, in either case.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CertFingerprint([u8; 32]);

impl CertFingerprint {
    /// `raw` as a fingerprint, or [`UserError::ServerCertificateFingerprintInvalid`].
    pub fn parse(raw: &str) -> Result<Self> {
        let hex_digits: String = raw.trim().chars().filter(|c| *c != ':').collect();
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(&hex_digits, &mut bytes)
            .map_err(|_| Error::User(UserError::ServerCertificateFingerprintInvalid))?;
        Ok(Self(bytes))
    }

    /// The fingerprint whose SHA-256 is `bytes`, as a join link carries it (#2401).
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The fingerprint of `cert`.
    pub fn of(cert: &[u8]) -> Self {
        Self(Sha256::digest(cert).into())
    }

    fn matches(&self, cert: &[u8]) -> bool {
        pollis_device_cert::constant_time_eq(&Self::of(cert).0, &self.0)
    }
}

impl fmt::Display for CertFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for CertFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CertFingerprint({self})")
    }
}

impl TryFrom<String> for CertFingerprint {
    type Error = Error;
    fn try_from(raw: String) -> Result<Self> {
        Self::parse(&raw)
    }
}

impl From<CertFingerprint> for String {
    fn from(fp: CertFingerprint) -> String {
        fp.to_string()
    }
}

/// The chain half of a certificate check: does this leaf, with these intermediates, lead to
/// something trusted for this name? [`ServerVerifier`] does the handshake-signature half itself,
/// once, whichever check answers this.
pub trait ChainVerifier: fmt::Debug + Send + Sync {
    fn verify_chain(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error>;
}

/// Any rustls verifier (the platform verifier, Mozilla's roots) answers the chain question.
impl<T: ServerCertVerifier> ChainVerifier for T {
    fn verify_chain(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        self.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }
}

/// A self-hosted server's certificate check: the pinned leaf, or else whatever the OS trusts.
#[derive(Debug)]
pub struct ServerVerifier {
    pin: Option<CertFingerprint>,
    os: Arc<dyn ChainVerifier>,
    provider: Arc<CryptoProvider>,
}

impl ServerVerifier {
    /// The verifier for a server pinned by `pin` (or not pinned), on top of the OS's trust.
    pub fn new(pin: Option<CertFingerprint>) -> Arc<Self> {
        let provider = pollis_tls::provider_arc();
        Arc::new(Self { pin, os: os_verifier(provider.clone()), provider })
    }

    /// The same check with `os` in place of the OS's trust; for tests.
    #[cfg(test)]
    pub(crate) fn with_os(pin: Option<CertFingerprint>, os: Arc<dyn ChainVerifier>) -> Arc<Self> {
        Arc::new(Self { pin, os, provider: pollis_tls::provider_arc() })
    }
}

impl ServerCertVerifier for ServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if self.pin.is_some_and(|pin| pin.matches(end_entity)) {
            return Ok(ServerCertVerified::assertion());
        }
        self.os.verify_chain(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// What the device's operating system trusts.
#[cfg(not(target_os = "android"))]
fn os_verifier(provider: Arc<CryptoProvider>) -> Arc<dyn ChainVerifier> {
    match rustls_platform_verifier::Verifier::new(provider.clone()) {
        Ok(verifier) => Arc::new(verifier),
        Err(e) => {
            // The platform verifier builds its state lazily, so this is not expected; Mozilla's
            // roots are the safe floor (what Pollis cloud uses), never "trust anything".
            crate::diag!("[server-trust] OS trust store unavailable, using Mozilla's roots: {e}");
            webpki_verifier(provider)
        }
    }
}

/// What the device's operating system trusts: Android's system and user CA store.
#[cfg(target_os = "android")]
fn os_verifier(_provider: Arc<CryptoProvider>) -> Arc<dyn ChainVerifier> {
    Arc::new(android::AndroidVerifier)
}

/// Mozilla's roots: what Pollis cloud trusts.
#[cfg(not(target_os = "android"))]
fn webpki_verifier(provider: Arc<CryptoProvider>) -> Arc<dyn ChainVerifier> {
    rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(pollis_tls::webpki_roots()), provider)
        .build()
        .expect("Mozilla's roots are a non-empty root store")
}

/// A complete client config for `verifier`, offering HTTP/2 and HTTP/1.1 as reqwest's own does.
pub fn client_config(verifier: Arc<ServerVerifier>) -> rustls::ClientConfig {
    let mut config = pollis_tls::client_config_builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    config
}

#[cfg(test)]
pub(crate) mod tests;
