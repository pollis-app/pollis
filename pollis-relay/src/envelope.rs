//! The signed envelope of the relay directory and the relay revocation list (#616 §3, #2308).
//!
//! `{ payload_b64, signature_b64, mldsa_signature_b64? }`. `signature_b64` is Ed25519 over the
//! decoded payload bytes, which is what every shipped client and relay checks.
//! `mldsa_signature_b64` is ML-DSA-44 (FIPS 204, empty context) over [`MLDSA_DOMAIN`] ‖ the same
//! bytes.
//!
//! **Hybrid AND.** A verifier that pins an ML-DSA-44 key requires BOTH signatures, so a forgery of
//! either algorithm alone is refused. A verifier that pins only the Ed25519 key (every build before
//! #2308, and any build made without `POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY`) ignores the extra field,
//! so the signer can add it without breaking anyone. Signatures are checked FIRST, then the payload
//! is parsed (`directory-verify.mjs`).
//!
//! **The pinned key spec.** Every verifier takes one string: the base64 Ed25519 key, optionally
//! followed by [`MLDSA_SPEC_SEPARATOR`] and the base64 raw ML-DSA-44 key ([`pinned_key_spec`]
//! builds it from the two configured values). A bare Ed25519 key, the only form before #2308,
//! still parses, so every existing config keeps meaning what it meant.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use ed25519_dalek::{Signature as EdSignature, VerifyingKey as EdVerifyingKey};
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa44, Verifier};
use serde::Deserialize;

/// Prefix of the bytes the ML-DSA-44 signature covers. It binds the signature to this envelope
/// format, so a signature the same key made for anything else never verifies here.
pub const MLDSA_DOMAIN: &[u8] = b"pollis-relay-envelope-mldsa44-v1\0";

/// Joins the Ed25519 and ML-DSA-44 keys in a pinned key spec. Not a base64 character.
pub const MLDSA_SPEC_SEPARATOR: &str = "+mldsa44:";

/// Why an envelope's signatures were refused. Each verifier maps these onto its own error type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvelopeError {
    #[error("malformed envelope JSON")]
    MalformedEnvelope,
    #[error("bad base64 in {0}")]
    BadBase64(&'static str),
    #[error("pinned Ed25519 key is not a 32-byte public key")]
    BadPinnedKey,
    #[error("pinned ML-DSA-44 key is not a 1312-byte public key")]
    BadPinnedMlDsaKey,
    #[error("signature is not 64 bytes")]
    BadSignatureLen,
    #[error("bad signature")]
    BadSignature,
    #[error("the envelope carries no ML-DSA-44 signature, and this verifier pins an ML-DSA-44 key")]
    MissingMlDsaSignature,
    #[error("bad ML-DSA-44 signature")]
    BadMlDsaSignature,
}

#[derive(Deserialize)]
struct Envelope {
    payload_b64: String,
    signature_b64: String,
    #[serde(default)]
    mldsa_signature_b64: Option<String>,
}

/// The keys a verifier pins: the Ed25519 key always, the ML-DSA-44 key once configured.
#[derive(Clone)]
pub struct PinnedKeys {
    ed25519: EdVerifyingKey,
    mldsa44: Option<ml_dsa::VerifyingKey<MlDsa44>>,
}

impl PinnedKeys {
    /// Parse a pinned key spec (see the module docs).
    pub fn parse(spec: &str) -> Result<PinnedKeys, EnvelopeError> {
        let (ed_b64, mldsa_b64) = match spec.trim().split_once(MLDSA_SPEC_SEPARATOR) {
            Some((ed, ml)) => (ed, Some(ml)),
            None => (spec.trim(), None),
        };
        let raw = B64
            .decode(ed_b64.trim().as_bytes())
            .map_err(|_| EnvelopeError::BadBase64("pinned key"))?;
        let raw: [u8; 32] = raw.try_into().map_err(|_| EnvelopeError::BadPinnedKey)?;
        let ed25519 = EdVerifyingKey::from_bytes(&raw).map_err(|_| EnvelopeError::BadPinnedKey)?;
        let mldsa44 = match mldsa_b64 {
            None => None,
            Some(b64) => {
                let raw = B64
                    .decode(b64.trim().as_bytes())
                    .map_err(|_| EnvelopeError::BadBase64("pinned ML-DSA-44 key"))?;
                let encoded: &EncodedVerifyingKey<MlDsa44> =
                    raw.as_slice().try_into().map_err(|_| EnvelopeError::BadPinnedMlDsaKey)?;
                Some(ml_dsa::VerifyingKey::<MlDsa44>::decode(encoded))
            }
        };
        Ok(PinnedKeys { ed25519, mldsa44 })
    }

    /// Does this verifier require the ML-DSA-44 signature?
    pub fn requires_mldsa(&self) -> bool {
        self.mldsa44.is_some()
    }
}

/// The pinned key spec for an Ed25519 key and an optional ML-DSA-44 key (both base64, raw bytes).
/// An empty ML-DSA value counts as absent, so an unset build variable changes nothing.
pub fn pinned_key_spec(ed25519_b64: &str, mldsa44_b64: Option<&str>) -> String {
    match mldsa44_b64.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ml) => format!("{}{MLDSA_SPEC_SEPARATOR}{ml}", ed25519_b64.trim()),
        None => ed25519_b64.trim().to_string(),
    }
}

/// The bytes the ML-DSA-44 signature covers.
pub fn mldsa_message(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(MLDSA_DOMAIN.len() + payload.len());
    out.extend_from_slice(MLDSA_DOMAIN);
    out.extend_from_slice(payload);
    out
}

/// Check the envelope's signatures against the pinned key spec and return the payload bytes.
pub fn verify_envelope(envelope_bytes: &[u8], pinned_spec: &str) -> Result<Vec<u8>, EnvelopeError> {
    let envelope: Envelope =
        serde_json::from_slice(envelope_bytes).map_err(|_| EnvelopeError::MalformedEnvelope)?;
    let payload = B64
        .decode(envelope.payload_b64.as_bytes())
        .map_err(|_| EnvelopeError::BadBase64("payload_b64"))?;
    let signature = B64
        .decode(envelope.signature_b64.as_bytes())
        .map_err(|_| EnvelopeError::BadBase64("signature_b64"))?;
    let keys = PinnedKeys::parse(pinned_spec)?;

    let signature = EdSignature::from_slice(&signature).map_err(|_| EnvelopeError::BadSignatureLen)?;
    keys.ed25519
        .verify_strict(&payload, &signature)
        .map_err(|_| EnvelopeError::BadSignature)?;

    if let Some(key) = &keys.mldsa44 {
        let b64 = envelope
            .mldsa_signature_b64
            .ok_or(EnvelopeError::MissingMlDsaSignature)?;
        let raw = B64
            .decode(b64.as_bytes())
            .map_err(|_| EnvelopeError::BadBase64("mldsa_signature_b64"))?;
        let encoded: &EncodedSignature<MlDsa44> =
            raw.as_slice().try_into().map_err(|_| EnvelopeError::BadMlDsaSignature)?;
        let sig = ml_dsa::Signature::<MlDsa44>::decode(encoded).ok_or(EnvelopeError::BadMlDsaSignature)?;
        key.verify(&mldsa_message(&payload), &sig)
            .map_err(|_| EnvelopeError::BadMlDsaSignature)?;
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};
    use ml_dsa::{Keypair, Signer as _};

    fn ed_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn ml_key(seed: u8) -> ml_dsa::SigningKey<MlDsa44> {
        ml_dsa::SigningKey::<MlDsa44>::from_seed(&[seed; 32].into())
    }

    fn ml_pub_b64(k: &ml_dsa::SigningKey<MlDsa44>) -> String {
        B64.encode(k.verifying_key().encode())
    }

    fn spec(ml: Option<&ml_dsa::SigningKey<MlDsa44>>) -> String {
        pinned_key_spec(&B64.encode(ed_key().verifying_key().to_bytes()), ml.map(ml_pub_b64).as_deref())
    }

    fn envelope(payload: &[u8], ml: Option<&ml_dsa::SigningKey<MlDsa44>>) -> Vec<u8> {
        let mut v = serde_json::json!({
            "payload_b64": B64.encode(payload),
            "signature_b64": B64.encode(ed_key().sign(payload).to_bytes()),
        });
        if let Some(k) = ml {
            let sig = k.sign(&mldsa_message(payload));
            v["mldsa_signature_b64"] = B64.encode(sig.encode()).into();
        }
        serde_json::to_vec(&v).unwrap()
    }

    const PAYLOAD: &[u8] = br#"{"version":1,"type":"pollis-relay-directory"}"#;

    #[test]
    fn an_old_ed25519_only_verifier_accepts_both_old_and_dual_signed_envelopes() {
        let old = spec(None);
        assert_eq!(verify_envelope(&envelope(PAYLOAD, None), &old).unwrap(), PAYLOAD);
        assert_eq!(verify_envelope(&envelope(PAYLOAD, Some(&ml_key(1))), &old).unwrap(), PAYLOAD);
    }

    #[test]
    fn a_verifier_pinning_mldsa_requires_a_valid_mldsa_signature() {
        let k = ml_key(1);
        let pinned = spec(Some(&k));
        assert_eq!(verify_envelope(&envelope(PAYLOAD, Some(&k)), &pinned).unwrap(), PAYLOAD);
        assert_eq!(
            verify_envelope(&envelope(PAYLOAD, None), &pinned),
            Err(EnvelopeError::MissingMlDsaSignature)
        );
        assert_eq!(
            verify_envelope(&envelope(PAYLOAD, Some(&ml_key(2))), &pinned),
            Err(EnvelopeError::BadMlDsaSignature)
        );
    }

    #[test]
    fn the_mldsa_signature_covers_the_domain_and_the_exact_payload() {
        let k = ml_key(1);
        let pinned = spec(Some(&k));
        let mut v: serde_json::Value = serde_json::from_slice(&envelope(PAYLOAD, Some(&k))).unwrap();
        // A signature over the bare payload (no domain) is refused.
        v["mldsa_signature_b64"] = B64.encode(k.sign(PAYLOAD).encode()).into();
        assert_eq!(
            verify_envelope(&serde_json::to_vec(&v).unwrap(), &pinned),
            Err(EnvelopeError::BadMlDsaSignature)
        );
        // An ML-DSA signature over other bytes is refused even with a valid Ed25519 one.
        let other = b"other";
        v["mldsa_signature_b64"] = B64.encode(k.sign(&mldsa_message(other)).encode()).into();
        assert_eq!(
            verify_envelope(&serde_json::to_vec(&v).unwrap(), &pinned),
            Err(EnvelopeError::BadMlDsaSignature)
        );
        // A truncated signature is refused, never a panic.
        v["mldsa_signature_b64"] = B64.encode([0u8; 10]).into();
        assert_eq!(
            verify_envelope(&serde_json::to_vec(&v).unwrap(), &pinned),
            Err(EnvelopeError::BadMlDsaSignature)
        );
    }

    #[test]
    fn a_valid_mldsa_signature_does_not_excuse_a_bad_ed25519_one() {
        let k = ml_key(1);
        let mut v: serde_json::Value = serde_json::from_slice(&envelope(PAYLOAD, Some(&k))).unwrap();
        v["signature_b64"] = B64.encode([0u8; 64]).into();
        assert_eq!(
            verify_envelope(&serde_json::to_vec(&v).unwrap(), &spec(Some(&k))),
            Err(EnvelopeError::BadSignature)
        );
    }

    #[test]
    fn the_key_spec_parses_both_forms_and_refuses_bad_keys() {
        let k = ml_key(1);
        assert!(!PinnedKeys::parse(&spec(None)).unwrap().requires_mldsa());
        assert!(PinnedKeys::parse(&spec(Some(&k))).unwrap().requires_mldsa());
        assert_eq!(pinned_key_spec("abc", Some("  ")), "abc");
        assert_eq!(pinned_key_spec("abc", None), "abc");
        let ed = B64.encode(ed_key().verifying_key().to_bytes());
        assert!(matches!(
            PinnedKeys::parse(&format!("{ed}{MLDSA_SPEC_SEPARATOR}{}", B64.encode([1u8; 32]))),
            Err(EnvelopeError::BadPinnedMlDsaKey)
        ));
        assert!(matches!(PinnedKeys::parse(&B64.encode([1u8; 31])), Err(EnvelopeError::BadPinnedKey)));
        // An Ed25519-sized key where the ML-DSA-44 key belongs is refused (pq_signatures_only).
        assert!(matches!(
            PinnedKeys::parse(&format!("{ed}{MLDSA_SPEC_SEPARATOR}{ed}")),
            Err(EnvelopeError::BadPinnedMlDsaKey)
        ));
    }

    #[test]
    fn an_ed25519_signature_in_the_mldsa_field_is_refused() {
        let k = ml_key(1);
        let mut v: serde_json::Value = serde_json::from_slice(&envelope(PAYLOAD, Some(&k))).unwrap();
        v["mldsa_signature_b64"] = v["signature_b64"].clone();
        assert_eq!(
            verify_envelope(&serde_json::to_vec(&v).unwrap(), &spec(Some(&k))),
            Err(EnvelopeError::BadMlDsaSignature)
        );
    }
}
