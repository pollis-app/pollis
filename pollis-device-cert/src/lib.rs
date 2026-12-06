//! The Pollis **offline device-certificate** primitive.
//!
//! A device cert is an **ML-DSA-44** signature, made by a user's long-lived
//! *account identity key*, that binds a specific device's MLS signing public
//! keys to that account. Verifying it proves — with **zero I/O**, no database,
//! no network — that "this device's signing keys belong to the account claiming
//! `account_id_pub`".
//!
//! Shared by `pollis-core` (mints), `pollis-relay` (verifies offline, no DB) and `pollis-delivery` (re-verifies).
//!
//! # Wire format (canonical, do not reimplement elsewhere)
//!
//! [`device_cert_signed_payload`] is the exact byte string the account key signs:
//!
//! ```text
//! DEVICE_CERT_DOMAIN            (22 bytes, trailing NUL included)
//! u8  device_id_len            || device_id bytes            (UTF-8)
//! u16 ed25519_pub_len          || ed25519 device pub bytes   (big-endian prefix)
//! u16 mldsa_pub_len            || ML-DSA-44 device pub bytes  (big-endian prefix)
//! u32 identity_version         (big-endian)
//! u64 issued_at                (big-endian, unix seconds)
//! ```
//!
//! # Why v2 certifies TWO device keys (#668)
//!
//! Ed25519 (classic) and ML-DSA-44 (PQ) leaf keys share one signature so neither is ever uncertified.

use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa44, Signature, Verifier, VerifyingKey};

/// Domain separator; bump the suffix whenever the signed payload format changes.
pub const DEVICE_CERT_DOMAIN: &[u8] = b"pollis-device-cert-v2\x00";

/// Encoded length of an ML-DSA-44 public key — the account identity key, and the
/// device's PQ leaf key.
pub const MLDSA44_PUB_LEN: usize = 1312;

/// Encoded length of an ML-DSA-44 signature — i.e. of a device cert.
pub const MLDSA44_SIG_LEN: usize = 2420;

/// Errors from building or verifying a device cert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceCertError {
    /// A length-prefixed field exceeds the prefix width it must fit in.
    FieldTooLong {
        field: &'static str,
        len: usize,
    },
    /// `account_id_pub` was not [`MLDSA44_PUB_LEN`] bytes.
    BadAccountKeyLen(usize),
    /// `cert_bytes` was not [`MLDSA44_SIG_LEN`] bytes.
    BadCertLen(usize),
    /// The signature did not verify against `account_id_pub` over the payload.
    SignatureInvalid,
}

impl std::fmt::Display for DeviceCertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceCertError::FieldTooLong { field, len } => {
                write!(f, "{field} too long for cert payload ({len} bytes)")
            }
            DeviceCertError::BadAccountKeyLen(n) => {
                write!(f, "account_id_pub has wrong length: {n} (expected {MLDSA44_PUB_LEN})")
            }
            DeviceCertError::BadCertLen(n) => {
                write!(f, "device_cert has wrong length: {n} (expected {MLDSA44_SIG_LEN})")
            }
            DeviceCertError::SignatureInvalid => write!(f, "device cert signature invalid"),
        }
    }
}

impl std::error::Error for DeviceCertError {}

/// The canonical bytes a device cert signs (layout in the module docs); the single definition of the format.
pub fn device_cert_signed_payload(
    device_id: &str,
    ed25519_device_pub: &[u8],
    mldsa_device_pub: &[u8],
    identity_version: u32,
    issued_at: u64,
) -> Result<Vec<u8>, DeviceCertError> {
    if device_id.len() > u8::MAX as usize {
        return Err(DeviceCertError::FieldTooLong {
            field: "device_id",
            len: device_id.len(),
        });
    }
    if ed25519_device_pub.len() > u16::MAX as usize {
        return Err(DeviceCertError::FieldTooLong {
            field: "ed25519_device_pub",
            len: ed25519_device_pub.len(),
        });
    }
    if mldsa_device_pub.len() > u16::MAX as usize {
        return Err(DeviceCertError::FieldTooLong {
            field: "mldsa_device_pub",
            len: mldsa_device_pub.len(),
        });
    }

    let mut out = Vec::with_capacity(
        DEVICE_CERT_DOMAIN.len()
            + 1
            + device_id.len()
            + 2
            + ed25519_device_pub.len()
            + 2
            + mldsa_device_pub.len()
            + 4
            + 8,
    );
    out.extend_from_slice(DEVICE_CERT_DOMAIN);
    out.push(device_id.len() as u8);
    out.extend_from_slice(device_id.as_bytes());
    out.extend_from_slice(&(ed25519_device_pub.len() as u16).to_be_bytes());
    out.extend_from_slice(ed25519_device_pub);
    out.extend_from_slice(&(mldsa_device_pub.len() as u16).to_be_bytes());
    out.extend_from_slice(mldsa_device_pub);
    out.extend_from_slice(&identity_version.to_be_bytes());
    out.extend_from_slice(&issued_at.to_be_bytes());
    Ok(out)
}

/// Verify a device cert against a user's published `account_id_pub`.
pub fn verify_device_cert(
    account_id_pub: &[u8],
    device_id: &str,
    ed25519_device_pub: &[u8],
    mldsa_device_pub: &[u8],
    identity_version: u32,
    issued_at: u64,
    cert_bytes: &[u8],
) -> Result<(), DeviceCertError> {
    let encoded_key: &EncodedVerifyingKey<MlDsa44> = account_id_pub
        .try_into()
        .map_err(|_| DeviceCertError::BadAccountKeyLen(account_id_pub.len()))?;
    let encoded_sig: &EncodedSignature<MlDsa44> = cert_bytes
        .try_into()
        .map_err(|_| DeviceCertError::BadCertLen(cert_bytes.len()))?;

    // Infallible: every 1312-byte string is a well-formed ML-DSA-44 key.
    let verifying_key = VerifyingKey::<MlDsa44>::decode(encoded_key);
    // A malformed signature hint counts as an invalid signature.
    let signature =
        Signature::<MlDsa44>::decode(encoded_sig).ok_or(DeviceCertError::SignatureInvalid)?;

    let payload = device_cert_signed_payload(
        device_id,
        ed25519_device_pub,
        mldsa_device_pub,
        identity_version,
        issued_at,
    )?;

    verifying_key
        .verify(&payload, &signature)
        .map_err(|_| DeviceCertError::SignatureInvalid)
}

/// Whether `signature` is a valid ML-DSA-44 signature over `message` under the
/// raw 1312-byte `public_key`. A key or signature of the wrong length, or a
/// malformed signature, is `false`. Shared by `pollis-core` (admin-signed
/// approvals) and `pollis-delivery` (the same approvals, #2394).
pub fn mldsa44_verifies(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let Ok(encoded_key) = <&EncodedVerifyingKey<MlDsa44>>::try_from(public_key) else {
        return false;
    };
    let Ok(encoded_sig) = <&EncodedSignature<MlDsa44>>::try_from(signature) else {
        return false;
    };
    let Some(signature) = Signature::<MlDsa44>::decode(encoded_sig) else {
        return false;
    };
    VerifyingKey::<MlDsa44>::decode(encoded_key).verify(message, &signature).is_ok()
}

/// Shared by `pollis-core` (enrollment codes, device links, the media-server token) and
/// `pollis-delivery` (OTP and link verifiers): the one leaf both already depend on.
/// Compare two secrets without an early exit on the first differing byte, so
/// the time taken does not reveal how much of a guess matched. Unequal lengths
/// return `false` straight away (a length is not secret here).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_matches_regular_eq() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }
    use ml_dsa::{Keypair, Signer, SigningKey};

    fn account_key(seed: u8) -> SigningKey<MlDsa44> {
        SigningKey::<MlDsa44>::from_seed(&[seed; 32].into())
    }

    /// A stand-in device leaf key pair: 32 bytes of Ed25519 pub, 1312 of ML-DSA.
    fn device_pubs(seed: u8) -> ([u8; 32], Vec<u8>) {
        let mldsa = account_key(seed).verifying_key().encode().to_vec();
        ([seed; 32], mldsa)
    }

    #[test]
    fn encoded_lengths_match_the_ml_dsa_types() {
        assert_eq!(EncodedVerifyingKey::<MlDsa44>::default().len(), MLDSA44_PUB_LEN);
        assert_eq!(EncodedSignature::<MlDsa44>::default().len(), MLDSA44_SIG_LEN);
    }

    #[test]
    fn roundtrip_verifies() {
        let acct = account_key(3);
        let device_id = "01HXABCDEFGHJKMNPQRSTVWXYZ";
        let (ed_pub, pq_pub) = device_pubs(9);
        let payload =
            device_cert_signed_payload(device_id, &ed_pub, &pq_pub, 1, 1_700_000_000).unwrap();
        let sig = acct.sign(&payload);
        verify_device_cert(
            &acct.verifying_key().encode(),
            device_id,
            &ed_pub,
            &pq_pub,
            1,
            1_700_000_000,
            &sig.encode(),
        )
        .expect("must verify with matching inputs");
    }

    /// No Ed25519 account key or signature can certify a device where ML-DSA-44 is required (#2308).
    #[test]
    fn pq_signatures_only_an_ed25519_account_key_or_cert_is_refused() {
        let acct = account_key(3);
        let device_id = "01HXABCDEFGHJKMNPQRSTVWXYZ";
        let (ed_pub, pq_pub) = device_pubs(9);
        let payload =
            device_cert_signed_payload(device_id, &ed_pub, &pq_pub, 1, 1_700_000_000).unwrap();
        let good_sig = acct.sign(&payload);
        // A 32-byte (Ed25519-sized) account key.
        assert_eq!(
            verify_device_cert(&[5u8; 32], device_id, &ed_pub, &pq_pub, 1, 1_700_000_000, &good_sig.encode()),
            Err(DeviceCertError::BadAccountKeyLen(32))
        );
        // A 64-byte (Ed25519-sized) certificate under the real account key.
        assert_eq!(
            verify_device_cert(&acct.verifying_key().encode(), device_id, &ed_pub, &pq_pub, 1, 1_700_000_000, &[5u8; 64]),
            Err(DeviceCertError::BadCertLen(64))
        );
    }

    #[test]
    fn wrong_account_key_rejected() {
        let acct = account_key(3);
        let attacker = account_key(4);
        let device_id = "01HXABCDEFGHJKMNPQRSTVWXYZ";
        let (ed_pub, pq_pub) = device_pubs(9);
        let payload = device_cert_signed_payload(device_id, &ed_pub, &pq_pub, 1, 1).unwrap();
        let sig = attacker.sign(&payload);
        assert_eq!(
            verify_device_cert(
                &acct.verifying_key().encode(),
                device_id,
                &ed_pub,
                &pq_pub,
                1,
                1,
                &sig.encode()
            ),
            Err(DeviceCertError::SignatureInvalid)
        );
    }

    #[test]
    fn tampered_fields_rejected() {
        let acct = account_key(3);
        let device_id = "01HXABCDEFGHJKMNPQRSTVWXYZ";
        let (ed_pub, pq_pub) = device_pubs(9);
        let payload =
            device_cert_signed_payload(device_id, &ed_pub, &pq_pub, 1, 1_700_000_000).unwrap();
        let sig = acct.sign(&payload).encode();
        let acct_pub = acct.verifying_key().encode();

        // Wrong identity_version.
        assert!(
            verify_device_cert(&acct_pub, device_id, &ed_pub, &pq_pub, 2, 1_700_000_000, &sig)
                .is_err()
        );
        // Wrong issued_at.
        assert!(
            verify_device_cert(&acct_pub, device_id, &ed_pub, &pq_pub, 1, 1_700_000_001, &sig)
                .is_err()
        );
        // Wrong device_id.
        assert!(
            verify_device_cert(&acct_pub, "other", &ed_pub, &pq_pub, 1, 1_700_000_000, &sig)
                .is_err()
        );
        // Substituted Ed25519 leaf key — the classic-suite half of the binding.
        let (other_ed, _) = device_pubs(11);
        assert!(
            verify_device_cert(&acct_pub, device_id, &other_ed, &pq_pub, 1, 1_700_000_000, &sig)
                .is_err()
        );
        // Substituted ML-DSA leaf key — the PQ-suite half.
        let (_, other_pq) = device_pubs(11);
        assert!(
            verify_device_cert(&acct_pub, device_id, &ed_pub, &other_pq, 1, 1_700_000_000, &sig)
                .is_err()
        );
    }

    /// Golden vector freezing the wire format across all three crates; the ML-DSA signature is deterministic.
    #[test]
    fn golden_vector_is_frozen() {
        let account = SigningKey::<MlDsa44>::from_seed(&[42u8; 32].into());
        let device_id = "01HXGOLDENVECTORDEVICE0001";
        let ed_pub = [7u8; 32];
        let pq_pub = SigningKey::<MlDsa44>::from_seed(&[8u8; 32].into())
            .verifying_key()
            .encode()
            .to_vec();
        let identity_version = 3;
        let issued_at = 1_800_000_000;

        let payload = device_cert_signed_payload(
            device_id,
            &ed_pub,
            &pq_pub,
            identity_version,
            issued_at,
        )
        .unwrap();
        assert_eq!(payload.len(), 1409, "payload layout changed — bump the domain");

        // Pin the payload by digest rather than by 1409 literal bytes; the
        // signature below pins it a second time, end to end.
        assert_eq!(
            hex_encode(&fnv1a_128(&payload)),
            "38079e5dfb626a4a98a6496e5f381233",
            "canonical payload bytes changed — format drift"
        );

        let sig = account.sign(&payload).encode().to_vec();
        assert_eq!(
            hex_encode(&fnv1a_128(&sig)),
            "6a63116689699b97746e47352a07d857",
            "signature over the canonical payload changed — format drift"
        );

        verify_device_cert(
            &account.verifying_key().encode(),
            device_id,
            &ed_pub,
            &pq_pub,
            identity_version,
            issued_at,
            &sig,
        )
        .expect("golden cert must verify");
    }

    /// 128-bit FNV-1a fingerprint, not a security hash.
    fn fnv1a_128(bytes: &[u8]) -> [u8; 16] {
        const OFFSET: u128 = 0x6c62272e07bb014262b821756295c58d;
        const PRIME: u128 = 0x0000000001000000000000000000013b;
        let mut hash = OFFSET;
        for b in bytes {
            hash ^= u128::from(*b);
            hash = hash.wrapping_mul(PRIME);
        }
        hash.to_be_bytes()
    }

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn bad_lengths_rejected() {
        assert_eq!(
            verify_device_cert(
                &[0u8; MLDSA44_PUB_LEN - 1],
                "d",
                &[0u8; 32],
                &[0u8; MLDSA44_PUB_LEN],
                1,
                1,
                &[0u8; MLDSA44_SIG_LEN]
            ),
            Err(DeviceCertError::BadAccountKeyLen(MLDSA44_PUB_LEN - 1))
        );
        assert_eq!(
            verify_device_cert(
                &[0u8; MLDSA44_PUB_LEN],
                "d",
                &[0u8; 32],
                &[0u8; MLDSA44_PUB_LEN],
                1,
                1,
                &[0u8; MLDSA44_SIG_LEN - 1]
            ),
            Err(DeviceCertError::BadCertLen(MLDSA44_SIG_LEN - 1))
        );
    }
}
