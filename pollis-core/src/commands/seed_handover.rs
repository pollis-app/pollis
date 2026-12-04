//! Handing the account identity seed to a new device or bot host (#2314).
//!
//! Two wrap formats, chosen by what the requester ADVERTISED in the part of its
//! request the approver already authenticates:
//!
//! - **v1 (classical):** `approver_x25519_pub ‖ nonce ‖ AES-256-GCM(seed)`, the
//!   key from X25519 alone (`device_enrollment::wrap_account_seed_v1`). What
//!   every client before #2314 requests and opens.
//! - **v2 (hybrid):** `0x02 ‖ approver_x25519_pub ‖ mlkem768_ct ‖ nonce ‖
//!   AES-256-GCM(seed)`. The key is HKDF-SHA256 over BOTH shared secrets
//!   (ML-KEM-768 and X25519, from `history_transfer::crypto`), with every public
//!   input in `info`: the context id, both requester keys, the approver's key and
//!   the ML-KEM ciphertext. A recording of the handover stays sealed unless
//!   both X25519 and ML-KEM-768 are broken.
//!
//! **The advertisement.** A new requester mints the id the approver already
//! authenticates (the enrollment `request_id`, bound by the typed code and the
//! QR link tag; the QR offer's `link_id`, carried by the scanned QR; a bot
//! host's `device_id` and `request_id`, bound by the pairing code and the
//! admin-signed host approval) as `<ULID>-PQ1-<commitment>`, where the
//! commitment is a hash of its X25519 and ML-KEM public keys. An approver that
//! sees the tag wraps v2 to an ML-KEM key matching it, and refuses if the
//! served key is missing or different: stripping or swapping it on the DS is
//! detected, not silently downgraded. An id without the tag (an older
//! requester) gets v1, which is all it can open. Older approvers treat the id
//! as opaque and wrap v1, which a new requester still opens: a classical blob
//! can only come from a device holding the seed, so the DS cannot force one.

use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::commands::history_transfer::crypto as kem;
use crate::error::{Error, Result};

/// Separates the ULID from the commitment in an advertising id.
pub(crate) const PQ_TAG: &str = "-PQ1-";
/// Domain of the key commitment carried in an advertising id.
const COMMIT_DOMAIN: &[u8] = b"pollis-enrollment-pq-commit-v1";
/// 120 bits: second preimages, not birthdays, are what a substitution needs.
const COMMIT_LEN: usize = 15;
/// `COMMIT_LEN` bytes in Crockford base32, 5 bits a character.
const COMMIT_CHARS: usize = COMMIT_LEN * 8 / 5;
const ULID_CHARS: usize = 26;
/// Crockford base32, the enrollment code's alphabet (and a ULID's).
const ALPHABET: &[u8] = crate::commands::device_enrollment::ENROLLMENT_SAS_ALPHABET.as_bytes();

/// HKDF info of the v2 wrap key; distinct from v1's `pollis-enrollment-wrap-v1`.
const WRAP_V2_INFO: &[u8] = b"pollis-enrollment-wrap-v2-hybrid";
/// First byte of a v2 blob. A v1 blob has no version byte; its length tells it apart.
pub(crate) const WRAP_V2_VERSION: u8 = 2;
const X25519_LEN: usize = kem::X25519_LEN;
const NONCE_LEN: usize = 12;
const SEED_LEN: usize = 32;
const TAG_LEN: usize = 16;
/// `version ‖ approver_pub ‖ mlkem_ct ‖ nonce ‖ ciphertext+tag` = 1181.
pub(crate) const WRAPPED_V2_LEN: usize = 1 + X25519_LEN + kem::MLKEM_CT_LEN + NONCE_LEN + SEED_LEN + TAG_LEN;
/// The requester's stored secret: X25519 secret ‖ ML-KEM-768 seed.
pub(crate) const REQUESTER_SECRET_LEN: usize = kem::KEM_SECRET_LEN;
/// Length of an ML-KEM-768 encapsulation key.
pub(crate) const MLKEM_PUB_LEN: usize = kem::MLKEM_PUB_LEN;

fn crypto_err(what: &str, e: kem::CryptoError) -> Error {
    Error::Crypto(format!("seed handover {what}: {e}"))
}

/// The requester's key pairs: what it keeps (secret) and what it publishes.
pub(crate) struct RequesterKeys {
    pub secret: Zeroizing<Vec<u8>>,
    pub x25519_pub: [u8; X25519_LEN],
    pub mlkem_pub: Vec<u8>,
}

impl RequesterKeys {
    pub(crate) fn generate() -> Self {
        let k = kem::receiver_keys();
        Self { secret: k.secret, x25519_pub: k.x25519_pub, mlkem_pub: k.mlkem_pub }
    }

    pub(crate) fn from_secret(secret: &[u8]) -> Result<Self> {
        let (x25519_pub, mlkem_pub) = kem::receiver_publics(secret).map_err(|e| crypto_err("requester key", e))?;
        Ok(Self { secret: Zeroizing::new(secret.to_vec()), x25519_pub, mlkem_pub })
    }

    /// A fresh id that advertises these keys: `<ULID>-PQ1-<commitment>` (55 chars).
    pub(crate) fn tagged_id(&self) -> String {
        tagged_id(&ulid::Ulid::new().to_string(), &commitment(&self.x25519_pub, &self.mlkem_pub))
    }

    /// The X25519 half of the secret: what an older requester would hold.
    #[cfg(test)]
    pub(crate) fn x25519_secret(&self) -> [u8; X25519_LEN] {
        let mut out = [0u8; X25519_LEN];
        out.copy_from_slice(&self.secret[..X25519_LEN]);
        out
    }
}

/// `SHA-256(domain ‖ x25519_pub ‖ mlkem_pub)`, truncated.
pub(crate) fn commitment(x25519_pub: &[u8], mlkem_pub: &[u8]) -> [u8; COMMIT_LEN] {
    let mut h = Sha256::new();
    h.update(COMMIT_DOMAIN);
    h.update((x25519_pub.len() as u32).to_be_bytes());
    h.update(x25519_pub);
    h.update((mlkem_pub.len() as u32).to_be_bytes());
    h.update(mlkem_pub);
    let full: [u8; 32] = h.finalize().into();
    let mut out = [0u8; COMMIT_LEN];
    out.copy_from_slice(&full[..COMMIT_LEN]);
    out
}

fn tagged_id(ulid: &str, commit: &[u8; COMMIT_LEN]) -> String {
    let mut out = String::with_capacity(ULID_CHARS + PQ_TAG.len() + COMMIT_CHARS);
    out.push_str(ulid);
    out.push_str(PQ_TAG);
    // 120 bits read 5 at a time, most significant first.
    let mut acc: u128 = 0;
    for b in commit {
        acc = (acc << 8) | u128::from(*b);
    }
    for i in (0..COMMIT_CHARS).rev() {
        out.push(ALPHABET[((acc >> (i * 5)) & 0x1f) as usize] as char);
    }
    out
}

fn decode_commitment(s: &str) -> Option<[u8; COMMIT_LEN]> {
    if s.len() != COMMIT_CHARS {
        return None;
    }
    let mut acc: u128 = 0;
    for c in s.bytes() {
        let v = ALPHABET.iter().position(|a| *a == c)?;
        acc = (acc << 5) | v as u128;
    }
    let mut out = [0u8; COMMIT_LEN];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = (acc >> ((COMMIT_LEN - 1 - i) * 8)) as u8;
    }
    Some(out)
}

/// What a requester advertised in an authenticated id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Advertised {
    /// No tag: a requester from before #2314. Gets v1.
    Classical,
    /// Tagged: v2 only, to an ML-KEM key matching this commitment.
    Hybrid([u8; COMMIT_LEN]),
}

/// Read the advertisement from an id the approver has authenticated. An id
/// that claims the tag but does not parse is refused, never read as classical.
pub(crate) fn advertised(id: &str) -> Result<Advertised> {
    let Some((ulid, commit)) = id.split_once(PQ_TAG) else {
        return Ok(Advertised::Classical);
    };
    let ok_ulid = ulid.len() == ULID_CHARS && ulid.bytes().all(|b| ALPHABET.contains(&b));
    match decode_commitment(commit) {
        Some(c) if ok_ulid => Ok(Advertised::Hybrid(c)),
        _ => Err(Error::Crypto(format!("malformed post-quantum id {id:?}"))),
    }
}

/// The key(s) an approver wraps to, after authenticating them.
#[derive(Clone)]
pub(crate) enum HandoverTarget {
    Classical { x25519_pub: [u8; X25519_LEN] },
    Hybrid { x25519_pub: [u8; X25519_LEN], mlkem_pub: Vec<u8> },
}

impl HandoverTarget {
    #[cfg(any(test, feature = "fuzzing", feature = "test-harness"))]
    pub(crate) fn is_hybrid(&self) -> bool {
        matches!(self, HandoverTarget::Hybrid { .. })
    }
}

/// Decide the format from the AUTHENTICATED id and the keys the DS served.
///
/// Tagged id: the served ML-KEM key must be present and match the commitment,
/// or the request was altered (a stripped or swapped key) and is refused.
/// Untagged: v1, whatever else was served, since only v1 opens on an older requester.
pub(crate) fn resolve_target(
    authenticated_id: &str,
    x25519_pub: &[u8],
    served_mlkem_pub: Option<&[u8]>,
) -> Result<HandoverTarget> {
    let x25519_pub: [u8; X25519_LEN] = x25519_pub
        .try_into()
        .map_err(|_| Error::Crypto(format!("x25519 public key has wrong length: {}", x25519_pub.len())))?;
    match advertised(authenticated_id)? {
        Advertised::Classical => Ok(HandoverTarget::Classical { x25519_pub }),
        Advertised::Hybrid(expected) => {
            let Some(mlkem_pub) = served_mlkem_pub else {
                return Err(Error::Crypto(
                    "the request advertises a post-quantum key but none was served: \
                     the request was altered in transit"
                        .to_string(),
                ));
            };
            let ok = mlkem_pub.len() == MLKEM_PUB_LEN
                && pollis_device_cert::constant_time_eq(&commitment(&x25519_pub, mlkem_pub), &expected);
            if !ok {
                return Err(Error::Crypto(
                    "the served post-quantum key does not match the one the request advertises: \
                     the request was altered in transit"
                        .to_string(),
                ));
            }
            Ok(HandoverTarget::Hybrid { x25519_pub, mlkem_pub: mlkem_pub.to_vec() })
        }
    }
}

/// HKDF-SHA256 over `ss_kem ‖ ss_x`, info = domain ‖ SHA-256(transcript).
fn derive_v2_key(
    shared: &[u8],
    context: &str,
    requester_x: &[u8],
    requester_kem: &[u8],
    approver_x: &[u8],
    kem_ct: &[u8],
) -> Zeroizing<[u8; 32]> {
    let mut t = Sha256::new();
    for field in [WRAP_V2_INFO, context.as_bytes(), requester_x, requester_kem, approver_x, kem_ct] {
        t.update((field.len() as u32).to_be_bytes());
        t.update(field);
    }
    let transcript: [u8; 32] = t.finalize().into();
    let mut info = Vec::with_capacity(WRAP_V2_INFO.len() + 32);
    info.extend_from_slice(WRAP_V2_INFO);
    info.extend_from_slice(&transcript);
    let hk = Hkdf::<Sha256>::new(None, shared);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(&info, okm.as_mut()).expect("32 bytes is a valid HKDF-SHA256 length");
    okm
}

/// Wrap `seed` to an authenticated target. `context` is the request id both
/// sides know; v2 binds it, v1 (unchanged for older requesters) does not.
pub(crate) fn wrap_seed(target: &HandoverTarget, context: &str, seed: &[u8]) -> Result<Vec<u8>> {
    let (x25519_pub, mlkem_pub) = match target {
        HandoverTarget::Classical { x25519_pub } => {
            return crate::commands::device_enrollment::wrap_account_seed_v1(x25519_pub, seed);
        }
        HandoverTarget::Hybrid { x25519_pub, mlkem_pub } => (x25519_pub, mlkem_pub),
    };
    if seed.len() != SEED_LEN {
        return Err(Error::Crypto(format!("account seed has wrong length: {}", seed.len())));
    }
    let enc = kem::encapsulate(x25519_pub, mlkem_pub).map_err(|e| crypto_err("encapsulate", e))?;
    let key = derive_v2_key(&enc.shared, context, x25519_pub, mlkem_pub, &enc.x25519_ct, &enc.mlkem_ct);
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let ct = Aes256Gcm::new(GenericArray::from_slice(key.as_ref()))
        .encrypt(GenericArray::from_slice(&nonce), Payload { msg: seed, aad: &[WRAP_V2_VERSION] })
        .map_err(|e| Error::Crypto(format!("seed handover encrypt: {e}")))?;
    let mut out = Vec::with_capacity(WRAPPED_V2_LEN);
    out.push(WRAP_V2_VERSION);
    out.extend_from_slice(&enc.x25519_ct);
    out.extend_from_slice(&enc.mlkem_ct);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    debug_assert_eq!(out.len(), WRAPPED_V2_LEN);
    Ok(out)
}

/// Open a wrapped seed with the requester's secret: v2 by its version byte
/// and length, v1 by its length. `requester_secret` is the full
/// [`REQUESTER_SECRET_LEN`] secret, or a bare 32-byte X25519 secret (v1 only).
pub(crate) fn unwrap_seed(wrapped: &[u8], requester_secret: &[u8], context: &str) -> Result<Zeroizing<Vec<u8>>> {
    if wrapped.len() == crate::commands::device_enrollment::WRAPPED_ACCOUNT_KEY_LEN {
        let x = requester_secret
            .get(..X25519_LEN)
            .filter(|_| requester_secret.len() == X25519_LEN || requester_secret.len() == REQUESTER_SECRET_LEN)
            .ok_or_else(|| Error::Crypto(format!("requester secret has wrong length: {}", requester_secret.len())))?;
        return crate::commands::device_enrollment::unwrap_account_key_v1(wrapped, x).map(Zeroizing::new);
    }
    if wrapped.len() != WRAPPED_V2_LEN || wrapped[0] != WRAP_V2_VERSION {
        return Err(Error::Crypto(format!("wrapped account key has an unknown format ({} bytes)", wrapped.len())));
    }
    if requester_secret.len() != REQUESTER_SECRET_LEN {
        return Err(Error::Crypto(
            "a post-quantum wrap arrived for a request that published no post-quantum key".to_string(),
        ));
    }
    let keys = RequesterKeys::from_secret(requester_secret)?;
    let approver_x = &wrapped[1..1 + X25519_LEN];
    let kem_ct = &wrapped[1 + X25519_LEN..1 + X25519_LEN + kem::MLKEM_CT_LEN];
    let nonce = &wrapped[1 + X25519_LEN + kem::MLKEM_CT_LEN..1 + X25519_LEN + kem::MLKEM_CT_LEN + NONCE_LEN];
    let ct = &wrapped[1 + X25519_LEN + kem::MLKEM_CT_LEN + NONCE_LEN..];
    let shared = kem::decapsulate(requester_secret, approver_x, kem_ct).map_err(|e| crypto_err("decapsulate", e))?;
    let key = derive_v2_key(&shared, context, &keys.x25519_pub, &keys.mlkem_pub, approver_x, kem_ct);
    let pt = Aes256Gcm::new(GenericArray::from_slice(key.as_ref()))
        .decrypt(GenericArray::from_slice(nonce), Payload { msg: ct, aad: &[WRAP_V2_VERSION] })
        .map_err(|e| Error::Crypto(format!("seed handover decrypt: {e}")))?;
    let pt = Zeroizing::new(pt);
    if pt.len() != SEED_LEN {
        return Err(Error::Crypto(format!("decrypted account seed has wrong length: {}", pt.len())));
    }
    Ok(pt)
}

/// The pure surface the fuzz crate and the flows harness drive: untrusted ids
/// and blobs, plus the v1 wrap an older approver makes.
#[cfg(any(feature = "fuzzing", feature = "test-harness"))]
pub mod test_surface {
    use super::*;

    /// What an approver from before #2314 sends: the v1 wrap, to X25519 alone.
    pub fn wrap_v1(x25519_pub: &[u8], seed: &[u8]) -> Option<Vec<u8>> {
        crate::commands::device_enrollment::wrap_account_seed_v1(x25519_pub, seed).ok()
    }

    /// The code an enrollment request shows, as `start_device_enrollment` derives it.
    pub fn verification_code(x25519_pub: &[u8], request_id: &str, user_id: &str, created_at: &str) -> String {
        crate::commands::device_enrollment::derive_verification_code(x25519_pub, request_id, user_id, created_at)
    }

    /// An older requester's X25519 public key, from its 32-byte secret.
    pub fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
        x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(*secret)).to_bytes()
    }

    pub const WRAPPED_V1_LEN: usize = crate::commands::device_enrollment::WRAPPED_ACCOUNT_KEY_LEN;
    pub const WRAPPED_V2_LEN: usize = super::WRAPPED_V2_LEN;

    /// A requester's keys and an id advertising them.
    pub struct Requester {
        pub secret: Vec<u8>,
        pub x25519_pub: [u8; 32],
        pub mlkem_pub: Vec<u8>,
        pub id: String,
    }

    pub fn requester() -> Requester {
        let k = RequesterKeys::generate();
        let id = k.tagged_id();
        Requester { secret: k.secret.to_vec(), x25519_pub: k.x25519_pub, mlkem_pub: k.mlkem_pub, id }
    }

    /// `Some(true)` hybrid, `Some(false)` classical, `None` refused.
    pub fn resolve(id: &str, x25519_pub: &[u8], mlkem_pub: Option<&[u8]>) -> Option<bool> {
        resolve_target(id, x25519_pub, mlkem_pub).ok().map(|t| t.is_hybrid())
    }

    pub fn wrap(id: &str, x25519_pub: &[u8], mlkem_pub: Option<&[u8]>, context: &str, seed: &[u8; 32]) -> Option<Vec<u8>> {
        let target = resolve_target(id, x25519_pub, mlkem_pub).ok()?;
        wrap_seed(&target, context, seed).ok()
    }

    pub fn unwrap(wrapped: &[u8], secret: &[u8], context: &str) -> Option<Vec<u8>> {
        unwrap_seed(wrapped, secret, context).ok().map(|z| z.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: [u8; 32] = [0x5a; 32];

    fn hybrid_target(k: &RequesterKeys) -> HandoverTarget {
        resolve_target(&k.tagged_id(), &k.x25519_pub, Some(&k.mlkem_pub)).expect("resolves")
    }

    #[test]
    fn a_hybrid_wrap_round_trips() {
        let k = RequesterKeys::generate();
        let blob = wrap_seed(&hybrid_target(&k), "req", &SEED).unwrap();
        assert_eq!(blob.len(), WRAPPED_V2_LEN);
        assert_eq!(blob[0], WRAP_V2_VERSION);
        assert_eq!(unwrap_seed(&blob, &k.secret, "req").unwrap().as_slice(), &SEED);
    }

    #[test]
    fn a_classical_target_gets_the_v1_format_an_older_requester_opens() {
        let k = RequesterKeys::generate();
        let legacy_id = ulid::Ulid::new().to_string();
        let target = resolve_target(&legacy_id, &k.x25519_pub, Some(&k.mlkem_pub)).unwrap();
        assert!(!target.is_hybrid(), "an untagged id never gets v2, whatever the DS served");
        let blob = wrap_seed(&target, &legacy_id, &SEED).unwrap();
        assert_eq!(blob.len(), crate::commands::device_enrollment::WRAPPED_ACCOUNT_KEY_LEN);
        // An older requester holds only the 32-byte X25519 secret.
        let old = crate::commands::device_enrollment::unwrap_account_key_v1(&blob, &k.x25519_secret()).unwrap();
        assert_eq!(old.as_slice(), &SEED);
        // And a new requester whose approver was old opens it with its full secret.
        assert_eq!(unwrap_seed(&blob, &k.secret, "ignored").unwrap().as_slice(), &SEED);
    }

    #[test]
    fn the_id_round_trips_its_commitment_and_fits_every_id_rule() {
        let k = RequesterKeys::generate();
        let id = k.tagged_id();
        assert_eq!(id.len(), 55);
        assert!(crate::util::is_safe_id(&id), "{id}");
        assert!(!id.contains(':'), "the QR offer payload splits on ':'");
        assert_eq!(advertised(&id).unwrap(), Advertised::Hybrid(commitment(&k.x25519_pub, &k.mlkem_pub)));
        assert_eq!(advertised(&ulid::Ulid::new().to_string()).unwrap(), Advertised::Classical);
    }

    #[test]
    fn a_malformed_tag_is_refused_not_read_as_classical() {
        let k = RequesterKeys::generate();
        let id = k.tagged_id();
        for bad in [
            format!("{id}X"),
            id[..id.len() - 1].to_string(),
            id.replacen("-PQ1-", "-PQ1-I", 1),
            format!("short{}", &id[26..]),
            id.to_lowercase().replace("-pq1-", "-PQ1-"),
        ] {
            assert!(advertised(&bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn stripping_the_post_quantum_key_is_detected() {
        let k = RequesterKeys::generate();
        let err = resolve_target(&k.tagged_id(), &k.x25519_pub, None).err().expect("refused");
        assert!(err.to_string().contains("altered in transit"), "{err}");
    }

    #[test]
    fn swapping_the_post_quantum_key_is_detected() {
        let k = RequesterKeys::generate();
        let attacker = RequesterKeys::generate();
        assert!(resolve_target(&k.tagged_id(), &k.x25519_pub, Some(&attacker.mlkem_pub)).is_err());
        // Nor does a swapped X25519 key pass under the same commitment.
        assert!(resolve_target(&k.tagged_id(), &attacker.x25519_pub, Some(&k.mlkem_pub)).is_err());
        assert!(resolve_target(&k.tagged_id(), &k.x25519_pub, Some(&k.mlkem_pub[..100])).is_err());
    }

    #[test]
    fn every_tampered_byte_of_a_hybrid_blob_is_refused() {
        let k = RequesterKeys::generate();
        let blob = wrap_seed(&hybrid_target(&k), "req", &SEED).unwrap();
        // One byte in each region: version, approver key, KEM ciphertext, nonce, ciphertext, tag.
        for i in [0, 1, 20, 33, 600, 1120, 1121, 1135, 1140, 1180] {
            let mut t = blob.clone();
            t[i] ^= 0x01;
            assert!(unwrap_seed(&t, &k.secret, "req").is_err(), "flip at {i} must not open");
        }
        assert!(unwrap_seed(&blob[..blob.len() - 1], &k.secret, "req").is_err());
    }

    #[test]
    fn the_wrap_is_bound_to_its_context_and_requester() {
        let k = RequesterKeys::generate();
        let blob = wrap_seed(&hybrid_target(&k), "req-a", &SEED).unwrap();
        assert!(unwrap_seed(&blob, &k.secret, "req-b").is_err(), "a replay under another request id");
        let other = RequesterKeys::generate();
        assert!(unwrap_seed(&blob, &other.secret, "req-a").is_err());
        // A v2 blob needs the ML-KEM half: a bare X25519 secret cannot open it.
        assert!(unwrap_seed(&blob, &k.x25519_secret(), "req-a").is_err());
    }

    #[test]
    fn a_low_order_x25519_key_is_refused_on_both_sides() {
        let k = RequesterKeys::generate();
        let target = HandoverTarget::Hybrid { x25519_pub: [0u8; 32], mlkem_pub: k.mlkem_pub.clone() };
        assert!(wrap_seed(&target, "req", &SEED).is_err());
        let mut blob = wrap_seed(&hybrid_target(&k), "req", &SEED).unwrap();
        blob[1..33].copy_from_slice(&[0u8; 32]);
        assert!(unwrap_seed(&blob, &k.secret, "req").is_err());
    }

    #[test]
    fn the_v2_key_binds_every_transcript_field() {
        let ss = [1u8; 64];
        let base = derive_v2_key(&ss, "c", &[2; 32], &[3; 8], &[4; 32], &[5; 8]);
        assert_ne!(*base, *derive_v2_key(&[9u8; 64], "c", &[2; 32], &[3; 8], &[4; 32], &[5; 8]));
        assert_ne!(*base, *derive_v2_key(&ss, "d", &[2; 32], &[3; 8], &[4; 32], &[5; 8]));
        assert_ne!(*base, *derive_v2_key(&ss, "c", &[6; 32], &[3; 8], &[4; 32], &[5; 8]));
        assert_ne!(*base, *derive_v2_key(&ss, "c", &[2; 32], &[6; 8], &[4; 32], &[5; 8]));
        assert_ne!(*base, *derive_v2_key(&ss, "c", &[2; 32], &[3; 8], &[6; 32], &[5; 8]));
        assert_ne!(*base, *derive_v2_key(&ss, "c", &[2; 32], &[3; 8], &[4; 32], &[6; 8]));
    }
}
