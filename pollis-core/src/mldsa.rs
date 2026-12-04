//! ML-DSA-44 signing for every key this device holds.
//!
//! Signing is **hedged** (FIPS 204 §3.4, the standard's default): each
//! signature mixes 32 fresh random bytes into the per-signature nonce, on top
//! of the key and the message. The deterministic variant uses all-zero bytes
//! there instead, so one fault during signing can be compared against a clean
//! signature of the same message; on end-user devices FIPS 204 recommends the
//! hedged form for that reason.
//!
//! Verification does not depend on those bytes, so a hedged signature is
//! checked exactly like a deterministic one by every verifier, old or new; the
//! wire format is unchanged. Nothing compares or dedupes signature bytes.
//! The context string stays empty, as before.
//!
//! The MLS signers in `patches/openmls-basic-credential` and
//! `patches/openmls-rust-crypto` do the same. `pollis-pq-kat` checks both
//! variants against the NIST vectors.

use ml_dsa::common::getrandom::SysRng;
use ml_dsa::{MlDsa44, Signature, SigningKey};

/// Sign `msg` with `key`, hedged, under the empty context.
pub(crate) fn sign(key: &SigningKey<MlDsa44>, msg: &[u8]) -> Signature<MlDsa44> {
    let expanded = key.expanded_key();
    match expanded.sign_randomized(msg, &[], &mut SysRng) {
        Ok(sig) => sig,
        // The context is empty, so only the OS RNG can fail here. Fall back
        // to the deterministic variant, which FIPS 204 equally allows, rather
        // than fail the operation.
        Err(_) => expanded.sign_deterministic(msg, &[]).expect("the empty context is valid"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ml_dsa::{Keypair as _, Signer as _, Verifier as _};

    #[test]
    fn hedged_signatures_differ_and_verify_like_deterministic_ones() {
        let key = SigningKey::<MlDsa44>::from_seed(&[3u8; 32].into());
        let vk = key.verifying_key();
        let a = sign(&key, b"m");
        let b = sign(&key, b"m");
        assert_ne!(a.encode(), b.encode(), "fresh randomness per signature");
        assert_ne!(a.encode(), key.sign(b"m").encode(), "not the deterministic signature");
        assert!(vk.verify(b"m", &a).is_ok());
        assert!(vk.verify(b"m", &b).is_ok());
        assert!(vk.verify(b"n", &a).is_err());
    }
}
