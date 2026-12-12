//! `pollis-ingest-seal-v1` (#1180): how the Discord relay seals a record to the group's ingest
//! public key, and how members open it. Pure: no state, no I/O. The relay's TypeScript
//! (`pollis-discord-relay/worker/seal.ts`) implements the same; the two share a test vector.
//!
//! ```text
//! sealed = 0x01 ‖ eph X25519 public (32) ‖ ML-KEM-768 ciphertext (1088) ‖ nonce (12) ‖ AES-256-GCM
//! k      = HKDF-SHA256(salt = DOMAIN, ikm = ss_kem ‖ ss_x,
//!                      info = DOMAIN ‖ 0x00 ‖ key id (u64 BE) ‖ group id ‖ 0x00 ‖ SHA-256(eph ‖ kem ct ‖ recipient public key))
//! aad    = "pollis-ingest-record-v1" ‖ 0x00 ‖ group ‖ 0x00 ‖ record id ‖ 0x00 ‖ conversation ‖ 0x00
//!          ‖ kind ‖ 0x00 ‖ target or "" ‖ 0x00 ‖ "1"/"0" (quiet) ‖ 0x00 ‖ sent_at_ms (decimal)
//! ```
//!
//! The KEM is the history transfer's hybrid (X25519 and ML-KEM-768, both secrets in the
//! combiner, both ciphertexts and the recipient key in `info`: the X-Wing shape). The AAD binds
//! every field the DS stores in clear, so the DS can move nothing between records, channels or
//! groups, and cannot make a live message quiet or a quiet one live.

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use hkdf::Hkdf;
use rand::RngCore as _;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::commands::history_transfer::crypto::{self as kem, MLKEM_CT_LEN, X25519_LEN};

pub const DOMAIN: &[u8] = b"pollis-ingest-seal-v1";
pub const AAD_DOMAIN: &[u8] = b"pollis-ingest-record-v1";
pub const VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = 1 + X25519_LEN + MLKEM_CT_LEN + NONCE_LEN;

/// The fields of a record the DS stores in clear; all are bound into its seal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordFields<'a> {
    pub group_id: &'a str,
    pub record_id: &'a str,
    pub conversation_id: &'a str,
    pub kind: &'a str,
    pub target_id: Option<&'a str>,
    pub quiet: bool,
    pub sent_at_ms: i64,
}

fn aad(f: &RecordFields<'_>) -> Vec<u8> {
    let mut a = AAD_DOMAIN.to_vec();
    for part in [
        f.group_id,
        f.record_id,
        f.conversation_id,
        f.kind,
        f.target_id.unwrap_or(""),
        if f.quiet { "1" } else { "0" },
        &f.sent_at_ms.to_string(),
    ] {
        a.push(0);
        a.extend_from_slice(part.as_bytes());
    }
    a
}

fn key(shared: &[u8], key_id: i64, group_id: &str, eph: &[u8], kem_ct: &[u8], recipient: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut info = DOMAIN.to_vec();
    info.push(0);
    info.extend_from_slice(&(key_id as u64).to_be_bytes());
    info.extend_from_slice(group_id.as_bytes());
    info.push(0);
    // The transcript enters as its SHA-256 (Web Crypto caps HKDF's info at 1024 bytes).
    let mut h = <Sha256 as sha2::Digest>::new();
    sha2::Digest::update(&mut h, eph);
    sha2::Digest::update(&mut h, kem_ct);
    sha2::Digest::update(&mut h, recipient);
    info.extend_from_slice(&sha2::Digest::finalize(h));
    let hk = Hkdf::<Sha256>::new(Some(DOMAIN), shared);
    let mut out = Zeroizing::new([0u8; 32]);
    hk.expand(&info, out.as_mut()).expect("32 bytes is a valid HKDF length");
    out
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SealError {
    #[error("the sealed record is malformed")]
    Malformed,
    #[error("the sealed record does not open")]
    Open,
    #[error("the public key is invalid")]
    Key,
}

/// Seal `plain` to `public` (X25519 ‖ ML-KEM-768), ingest key `key_id`. The relay's job; the
/// apps use it in tests.
pub fn seal(public: &[u8], key_id: i64, f: &RecordFields<'_>, plain: &[u8]) -> Result<Vec<u8>, SealError> {
    if public.len() != X25519_LEN + kem::MLKEM_PUB_LEN {
        return Err(SealError::Key);
    }
    let enc = kem::encapsulate(&public[..X25519_LEN], &public[X25519_LEN..]).map_err(|_| SealError::Key)?;
    let k = key(&enc.shared, key_id, f.group_id, &enc.x25519_ct, &enc.mlkem_ct, public);
    let mut nonce = [0u8; NONCE_LEN];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let cipher = Aes256Gcm::new(GenericArray::from_slice(k.as_ref()));
    let ct = cipher
        .encrypt(GenericArray::from_slice(&nonce), Payload { msg: plain, aad: &aad(f) })
        .map_err(|_| SealError::Open)?;
    let mut out = Vec::with_capacity(HEADER_LEN + ct.len());
    out.push(VERSION);
    out.extend_from_slice(&enc.x25519_ct);
    out.extend_from_slice(&enc.mlkem_ct);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Open a record sealed to ingest key `key_id`, whose secret is `secret` (X25519 secret ‖
/// ML-KEM seed), checking every clear field in `f`.
pub fn open(secret: &[u8], key_id: i64, f: &RecordFields<'_>, sealed: &[u8]) -> Result<Vec<u8>, SealError> {
    if sealed.len() < HEADER_LEN + 16 || sealed[0] != VERSION {
        return Err(SealError::Malformed);
    }
    let eph = &sealed[1..1 + X25519_LEN];
    let kem_ct = &sealed[1 + X25519_LEN..1 + X25519_LEN + MLKEM_CT_LEN];
    let nonce = &sealed[HEADER_LEN - NONCE_LEN..HEADER_LEN];
    let shared = kem::decapsulate(secret, eph, kem_ct).map_err(|_| SealError::Open)?;
    let (x_pub, kem_pub) = kem::receiver_publics(secret).map_err(|_| SealError::Key)?;
    let mut recipient = x_pub.to_vec();
    recipient.extend_from_slice(&kem_pub);
    let k = key(&shared, key_id, f.group_id, eph, kem_ct, &recipient);
    let cipher = Aes256Gcm::new(GenericArray::from_slice(k.as_ref()));
    cipher
        .decrypt(GenericArray::from_slice(nonce), Payload { msg: &sealed[HEADER_LEN..], aad: &aad(f) })
        .map_err(|_| SealError::Open)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::discord_move::keys::Ring;

    fn fields<'a>() -> RecordFields<'a> {
        RecordFields {
            group_id: "01JGROUP",
            record_id: "01JREC",
            conversation_id: "01JCHAN",
            kind: "message",
            target_id: None,
            quiet: true,
            sent_at_ms: 1_600_000_000_000,
        }
    }

    #[test]
    fn a_sealed_record_opens_only_with_its_key_and_its_fields() {
        let ring = Ring::fresh(0, 1);
        let other = Ring::fresh(0, 1);
        let public = ring.public(1).unwrap();
        let sealed = seal(&public, 1, &fields(), b"hello").unwrap();
        assert_eq!(open(&ring.secret(1).unwrap(), 1, &fields(), &sealed).unwrap(), b"hello");
        assert_eq!(open(&other.secret(1).unwrap(), 1, &fields(), &sealed), Err(SealError::Open));
        assert_eq!(open(&ring.secret(1).unwrap(), 2, &fields(), &sealed), Err(SealError::Open), "the key id is bound");
        for tampered in [
            RecordFields { group_id: "01JOTHER", ..fields() },
            RecordFields { record_id: "01JREC2", ..fields() },
            RecordFields { conversation_id: "01JCHAN2", ..fields() },
            RecordFields { kind: "edit", target_id: Some("01JREC"), ..fields() },
            RecordFields { quiet: false, ..fields() },
            RecordFields { sent_at_ms: 1, ..fields() },
        ] {
            assert_eq!(open(&ring.secret(1).unwrap(), 1, &tampered, &sealed), Err(SealError::Open), "{tampered:?}");
        }
    }

    /// Sealed by the relay's own code (`pollis-discord-relay/worker-tests/seal.test.ts`, the
    /// same secret and fields): the TypeScript and Rust implementations agree.
    #[test]
    fn the_relays_seal_opens() {
        let secret = hex::decode(RELAY_VECTOR_SECRET).unwrap();
        let sealed = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, RELAY_VECTOR_SEALED).unwrap();
        let f = RecordFields {
            group_id: "01JGROUP",
            record_id: "01JRECORD",
            conversation_id: "01JCHANNEL",
            kind: "message",
            target_id: None,
            quiet: true,
            sent_at_ms: 1_600_000_000_000,
        };
        assert_eq!(open(&secret, 1, &f, &sealed).unwrap(), b"{\"v\":1,\"content\":\"hello from discord\"}");
    }

    /// X25519 secret (32 × 0x11) ‖ ML-KEM seed (64 × 0x22).
    const RELAY_VECTOR_SECRET: &str = concat!(
        "1111111111111111111111111111111111111111111111111111111111111111",
        "2222222222222222222222222222222222222222222222222222222222222222",
        "2222222222222222222222222222222222222222222222222222222222222222"
    );
    const RELAY_VECTOR_SEALED: &str = include_str!("seal_vector.b64");
}
