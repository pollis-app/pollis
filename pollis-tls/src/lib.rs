//! The rustls `CryptoProvider` every Pollis TLS connection uses (#2310).
//!
//! It is rustls's ring provider with one change: the hybrid post-quantum
//! key-exchange group `X25519MLKEM768` (IANA 0x11EC,
//! draft-ietf-tls-ecdhe-mlkem) is offered first, ahead of ring's classical
//! X25519, P-256 and P-384. A server that knows the hybrid (Cloudflare, which
//! fronts the DS, R2 and the website; the Pollis relay; any rustls server built
//! from [`provider`]) agrees to it; one that does not picks X25519 from the
//! same ClientHello, so the fallback costs no extra round trip.
//!
//! The group is the concatenation the draft specifies, built from two
//! primitives already in every Pollis binary: ML-KEM-768 from the RustCrypto
//! `ml-kem` crate (FIPS 203, with its encapsulation-key modulus check) and
//! X25519 from rustls's own ring group (which rejects an all-zero shared
//! secret). Nothing here is new cryptography; it is the wire layout:
//!
//! ```text
//! client share = ML-KEM-768 encapsulation key (1184) || X25519 public (32)
//! server share = ML-KEM-768 ciphertext        (1088) || X25519 public (32)
//! secret       = ML-KEM-768 shared secret     (32)   || X25519 secret (32)
//! ```
//!
//! Use it in one of two ways:
//!
//! * [`install_default`] at process start. reqwest, tokio-tungstenite (LiveKit
//!   signalling), quinn and every `rustls::ClientConfig::builder()` /
//!   `ServerConfig::builder()` read the process default.
//! * [`provider`] / [`provider_arc`] wherever a config is built with
//!   `builder_with_provider`.
//!
//! Never hand rustls `rustls::crypto::ring::default_provider()` directly: that
//! is the classical-only provider. A test in this crate fails the build if
//! shipped code does.

use std::sync::{Arc, OnceLock};

use ml_kem::{Decapsulate as _, KeyExport as _, TryKeyInit as _};
use ring::rand::SecureRandom as _;
use rustls::crypto::{
    ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
};
use rustls::ffdhe_groups::FfdheGroup;
use rustls::{
    ClientConfig, ConfigBuilder, Error, NamedGroup, PeerMisbehaved, ProtocolVersion, ServerConfig,
    SupportedProtocolVersion, WantsVerifier,
};
use zeroize::{Zeroize as _, Zeroizing};

const X25519_LEN: usize = 32;
const MLKEM768_ENCAP_KEY_LEN: usize = 1184;
const MLKEM768_CIPHERTEXT_LEN: usize = 1088;

const INVALID_KEY_SHARE: Error = Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare);

/// The hybrid `X25519MLKEM768` group, usable in any `CryptoProvider::kx_groups`.
pub static X25519MLKEM768: &dyn SupportedKxGroup = &X25519MlKem768;

/// The classical half. rustls's own ring X25519, so point validation and the
/// all-zero-secret rejection are exactly what a plain X25519 handshake gets.
fn classical() -> &'static dyn SupportedKxGroup {
    rustls::crypto::ring::kx_group::X25519
}

fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, Error> {
    let mut buf = Zeroizing::new([0u8; N]);
    ring::rand::SystemRandom::new()
        .fill(buf.as_mut())
        .map_err(|_| Error::FailedToGetRandomBytes)?;
    Ok(buf)
}

#[derive(Debug)]
struct X25519MlKem768;

impl SupportedKxGroup for X25519MlKem768 {
    /// Client side: a fresh ML-KEM-768 key pair and a fresh X25519 key pair.
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let classical = classical().start()?;
        let seed = random::<64>()?;
        let seed = ml_kem::Seed::try_from(&seed[..]).map_err(|_| Error::General("ML-KEM seed length".into()))?;
        let decaps = ml_kem::ml_kem_768::DecapsulationKey::from_seed(seed);
        let encaps = decaps.encapsulation_key().to_bytes();
        let mut pub_key = Vec::with_capacity(MLKEM768_ENCAP_KEY_LEN + X25519_LEN);
        pub_key.extend_from_slice(encaps.as_slice());
        pub_key.extend_from_slice(classical.pub_key());
        Ok(Box::new(ActiveHybrid { classical, decaps: Box::new(decaps), pub_key }))
    }

    /// Server side: encapsulate to the client's ML-KEM key, answer its X25519.
    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        if client_share.len() != MLKEM768_ENCAP_KEY_LEN + X25519_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (pq_share, classical_share) = client_share.split_at(MLKEM768_ENCAP_KEY_LEN);
        // FIPS 203 §7.2 type and modulus checks happen here.
        let encaps = ml_kem::ml_kem_768::EncapsulationKey::new_from_slice(pq_share)
            .map_err(|_| INVALID_KEY_SHARE)?;
        let cl = classical().start_and_complete(classical_share)?;
        let m = random::<32>()?;
        let m = ml_kem::B32::try_from(&m[..]).map_err(|_| Error::General("ML-KEM randomness length".into()))?;
        // `encapsulate_with_rng` is exactly this with `m` drawn from its RNG; the
        // explicit form keeps the system RNG ring's, as for the rest of the handshake.
        let (ciphertext, mut pq_secret) = encaps.encapsulate_deterministic(&m);

        let mut pub_key = Vec::with_capacity(MLKEM768_CIPHERTEXT_LEN + X25519_LEN);
        pub_key.extend_from_slice(ciphertext.as_slice());
        pub_key.extend_from_slice(&cl.pub_key);
        let secret = concat_secrets(pq_secret.as_slice(), cl.secret.secret_bytes());
        pq_secret.as_mut_slice().zeroize();
        Ok(CompletedKeyExchange { group: NamedGroup::X25519MLKEM768, pub_key, secret })
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    /// A KEM-based group exists only in TLS 1.3.
    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

struct ActiveHybrid {
    classical: Box<dyn ActiveKeyExchange>,
    decaps: Box<ml_kem::ml_kem_768::DecapsulationKey>,
    pub_key: Vec<u8>,
}

impl ActiveKeyExchange for ActiveHybrid {
    fn complete(self: Box<Self>, server_share: &[u8]) -> Result<SharedSecret, Error> {
        if server_share.len() != MLKEM768_CIPHERTEXT_LEN + X25519_LEN {
            return Err(INVALID_KEY_SHARE);
        }
        let (pq_share, classical_share) = server_share.split_at(MLKEM768_CIPHERTEXT_LEN);
        let mut pq_secret = self.decaps.decapsulate_slice(pq_share).map_err(|_| INVALID_KEY_SHARE)?;
        let cl = self.classical.complete(classical_share)?;
        let secret = concat_secrets(pq_secret.as_slice(), cl.secret_bytes());
        pq_secret.as_mut_slice().zeroize();
        Ok(secret)
    }

    /// Lets rustls put a plain X25519 share in the same ClientHello, reusing this
    /// X25519 key, so a server without the hybrid needs no HelloRetryRequest.
    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        Some((self.classical.group(), self.classical.pub_key()))
    }

    fn complete_hybrid_component(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        self.classical.complete(peer_pub_key)
    }

    fn pub_key(&self) -> &[u8] {
        &self.pub_key
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

/// ML-KEM secret first, then X25519 (draft-ietf-tls-ecdhe-mlkem §3). The Vec
/// moves into `SharedSecret`, which zeroizes it on drop.
fn concat_secrets(pq: &[u8], classical: &[u8]) -> SharedSecret {
    let mut secret = Vec::with_capacity(pq.len() + classical.len());
    secret.extend_from_slice(pq);
    secret.extend_from_slice(classical);
    SharedSecret::from(secret)
}

/// rustls's ring provider with [`X25519MLKEM768`] offered first, then ring's
/// own groups (X25519, P-256, P-384) unchanged as the classical fallback.
pub fn provider() -> CryptoProvider {
    let mut provider = rustls::crypto::ring::default_provider();
    let mut groups = vec![X25519MLKEM768];
    groups.extend(provider.kx_groups.iter().copied());
    provider.kx_groups = groups;
    provider
}

/// [`provider`], built once and shared.
pub fn provider_arc() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    PROVIDER.get_or_init(|| Arc::new(provider())).clone()
}

/// `rustls::ClientConfig::builder()` on [`provider`], TLS 1.3 and 1.2 (as
/// rustls's safe defaults). Use this, never `ClientConfig::builder()`, which
/// reads whatever the process default happens to be.
pub fn client_config_builder() -> ConfigBuilder<ClientConfig, WantsVerifier> {
    client_config_builder_with_versions(rustls::DEFAULT_VERSIONS)
}

/// [`client_config_builder`] limited to `versions` (e.g. TLS 1.3 only).
pub fn client_config_builder_with_versions(
    versions: &[&'static SupportedProtocolVersion],
) -> ConfigBuilder<ClientConfig, WantsVerifier> {
    ClientConfig::builder_with_provider(provider_arc())
        .with_protocol_versions(versions)
        .expect("the ring provider supports every rustls protocol version")
}

/// The server-side twin of [`client_config_builder`].
pub fn server_config_builder() -> ConfigBuilder<ServerConfig, WantsVerifier> {
    server_config_builder_with_versions(rustls::DEFAULT_VERSIONS)
}

/// [`server_config_builder`] limited to `versions`.
pub fn server_config_builder_with_versions(
    versions: &[&'static SupportedProtocolVersion],
) -> ConfigBuilder<ServerConfig, WantsVerifier> {
    ServerConfig::builder_with_provider(provider_arc())
        .with_protocol_versions(versions)
        .expect("the ring provider supports every rustls protocol version")
}

/// A complete client config: [`client_config_builder`] trusting Mozilla's root
/// set (`webpki-roots`). For clients that take a finished config, e.g.
/// `ureq::AgentBuilder::tls_config`, whose own default is the classical-only
/// ring provider.
pub fn webpki_client_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| Arc::new(client_config_builder().with_root_certificates(webpki_roots()).with_no_client_auth()))
        .clone()
}

/// Mozilla's root set (`webpki-roots`): the trust anchors reqwest's `rustls-tls` compiles in,
/// for a client that builds its own config, e.g. the HTTP/3 transport (#2357).
pub fn webpki_roots() -> rustls::RootCertStore {
    rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}

/// Install [`provider`] as the process-default rustls provider. Idempotent and
/// cheap; call it at every process entry point and before building any client
/// that reads the default (reqwest, tokio-tungstenite, quinn,
/// `ClientConfig::builder()`).
///
/// Returns whether the process default now offers the hybrid group: `false`
/// only if some other code installed a different provider first, which is a
/// bug the caller should log.
pub fn install_default() -> bool {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        // Err only if a default is already set; `default_offers_hybrid` reports which.
        let _ = provider().install_default();
    });
    default_offers_hybrid()
}

/// Whether the process-default provider offers [`X25519MLKEM768`] first.
pub fn default_offers_hybrid() -> bool {
    CryptoProvider::get_default()
        .and_then(|p| p.kx_groups.first().map(|g| g.name() == NamedGroup::X25519MLKEM768))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake(client_groups: &[&dyn SupportedKxGroup], server: &dyn SupportedKxGroup) -> (NamedGroup, Vec<u8>, Vec<u8>) {
        let client = client_groups[0].start().expect("client start");
        let done = server.start_and_complete(client.pub_key()).expect("server complete");
        let server_secret = done.secret.secret_bytes().to_vec();
        let client_secret = client.complete(&done.pub_key).expect("client complete").secret_bytes().to_vec();
        (done.group, client_secret, server_secret)
    }

    #[test]
    fn both_sides_agree_on_a_64_byte_secret() {
        let (group, c, s) = handshake(&[X25519MLKEM768], X25519MLKEM768);
        assert_eq!(group, NamedGroup::X25519MLKEM768);
        assert_eq!(c, s);
        assert_eq!(c.len(), 64);
    }

    #[test]
    fn shares_have_the_draft_sizes() {
        let client = X25519MLKEM768.start().unwrap();
        assert_eq!(client.pub_key().len(), 1184 + 32);
        let done = X25519MLKEM768.start_and_complete(client.pub_key()).unwrap();
        assert_eq!(done.pub_key.len(), 1088 + 32);
    }

    /// The trailing 32 bytes are the X25519 halves: a client and server that
    /// fall back to plain X25519 on those same keys get the secret's tail.
    #[test]
    fn classical_half_is_the_last_32_bytes() {
        let client = X25519MLKEM768.start().unwrap();
        let (group, x_pub) = client.hybrid_component().expect("hybrid component");
        assert_eq!(group, NamedGroup::X25519);
        assert_eq!(x_pub, &client.pub_key()[1184..]);
        let done = classical().start_and_complete(x_pub).unwrap();
        let secret = client.complete_hybrid_component(&done.pub_key).unwrap();
        assert_eq!(secret.secret_bytes(), done.secret.secret_bytes());
    }

    #[test]
    fn wrong_lengths_are_rejected() {
        let client = X25519MLKEM768.start().unwrap();
        let share = client.pub_key().to_vec();
        assert!(X25519MLKEM768.start_and_complete(&share[..share.len() - 1]).is_err());
        assert!(X25519MLKEM768.start_and_complete(&[share.clone(), vec![0]].concat()).is_err());
        let done = X25519MLKEM768.start_and_complete(&share).unwrap();
        assert!(client.complete(&done.pub_key[..done.pub_key.len() - 1]).is_err());
    }

    /// An encapsulation key whose coefficients are out of range fails the FIPS
    /// 203 modulus check instead of being used.
    #[test]
    fn invalid_encapsulation_key_is_rejected() {
        let client = X25519MLKEM768.start().unwrap();
        let mut share = client.pub_key().to_vec();
        for b in &mut share[..384] {
            *b = 0xff;
        }
        assert!(matches!(X25519MLKEM768.start_and_complete(&share), Err(e) if e == INVALID_KEY_SHARE));
    }

    /// A low-order X25519 point (all zeros) yields an all-zero DH output, which
    /// ring refuses; the hybrid must refuse it too, on both sides.
    #[test]
    fn all_zero_x25519_share_is_rejected() {
        let client = X25519MLKEM768.start().unwrap();
        let mut share = client.pub_key().to_vec();
        share[1184..].fill(0);
        assert!(X25519MLKEM768.start_and_complete(&share).is_err());

        let client = X25519MLKEM768.start().unwrap();
        let mut done = X25519MLKEM768.start_and_complete(client.pub_key()).unwrap();
        done.pub_key[1088..].fill(0);
        assert!(client.complete(&done.pub_key).is_err());
    }

    /// A tampered ciphertext decapsulates (implicit rejection) to a different
    /// secret, so the handshake's Finished check fails instead of agreeing.
    #[test]
    fn tampered_ciphertext_gives_a_different_secret() {
        let client = X25519MLKEM768.start().unwrap();
        let mut done = X25519MLKEM768.start_and_complete(client.pub_key()).unwrap();
        done.pub_key[0] ^= 1;
        let client_secret = client.complete(&done.pub_key).unwrap();
        assert_ne!(client_secret.secret_bytes(), done.secret.secret_bytes());
    }

    #[test]
    fn provider_offers_the_hybrid_first_and_keeps_the_classical_groups() {
        let names: Vec<NamedGroup> = provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(
            names,
            vec![NamedGroup::X25519MLKEM768, NamedGroup::X25519, NamedGroup::secp256r1, NamedGroup::secp384r1]
        );
        assert!(!X25519MLKEM768.usable_for_version(ProtocolVersion::TLSv1_2));
        assert!(X25519MLKEM768.usable_for_version(ProtocolVersion::TLSv1_3));
    }

    #[test]
    fn install_default_installs_the_hybrid() {
        assert!(install_default());
        assert!(install_default());
        assert!(default_offers_hybrid());
    }
}
