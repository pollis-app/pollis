//! Differential fuzz target: ML-DSA-44 in RustCrypto `ml-dsa` (what Pollis
//! ships: certs, DS auth, MLS, transparency log) against Cryspen's
//! independently written `libcrux-ml-dsa`, on the same inputs.
//!
//! Properties (the two must agree on every one):
//!   * **Key generation:** the same 32-byte seed gives the same public key and
//!     the same expanded private key.
//!   * **Signing:** deterministic and hedged (fuzzed `rnd`) signatures, under
//!     a fuzzed context, are byte-identical.
//!   * **Verification:** for a genuine signature with fuzzed byte edits, under
//!     a public key with fuzzed byte edits, both accept or both reject.
//!     Verification is the half Pollis depends on most: a verifier that
//!     accepts what it should not breaks authentication outright.
//!
//! The RustCrypto side is called the way Pollis calls it: `SigningKey::from_seed`,
//! `sign_randomized` / `sign_deterministic`, `VerifyingKey::decode` +
//! `Signature::decode` + `verify_with_context`.
//!
//! Teeth: `--cfg fuzz_mutant` swaps in a RustCrypto-side verifier that only
//! checks the challenge (the first 32 bytes) and accepts any `z` / hint.
#![no_main]

use std::convert::Infallible;

use arbitrary::Arbitrary;
use libcrux_ml_dsa::ml_dsa_44 as lc;
use libfuzzer_sys::fuzz_target;
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa44, Signature, SigningKey, VerifyingKey};

#[derive(Arbitrary, Debug)]
struct Input {
    seed: [u8; 32],
    msg: Vec<u8>,
    ctx: Vec<u8>,
    hedged: Option<[u8; 32]>,
    sig_edits: Vec<(u16, u8)>,
    pk_edits: Vec<(u16, u8)>,
}

/// Hands `ml-dsa` the fuzzed `rnd` through the same RNG-taking API the clients use.
struct Fixed([u8; 32], bool);

impl rand_core::TryRng for Fixed {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        unreachable!("ml-dsa draws rnd with fill_bytes")
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        unreachable!("ml-dsa draws rnd with fill_bytes")
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        assert!(!self.1 && dst.len() == 32, "rnd is drawn once, 32 bytes");
        dst.copy_from_slice(&self.0);
        self.1 = true;
        Ok(())
    }
}

impl rand_core::TryCryptoRng for Fixed {}

fn edit(bytes: &mut [u8], edits: &[(u16, u8)]) {
    for &(at, x) in edits {
        let i = usize::from(at) % bytes.len();
        bytes[i] ^= x;
    }
}

#[cfg(not(fuzz_mutant))]
fn rc_verify(pk: &[u8], msg: &[u8], ctx: &[u8], sig: &[u8], _genuine: &[u8]) -> bool {
    let Ok(pk) = <&EncodedVerifyingKey<MlDsa44>>::try_from(pk) else { return false };
    let Ok(sig) = <&EncodedSignature<MlDsa44>>::try_from(sig) else { return false };
    let Some(sig) = Signature::<MlDsa44>::decode(sig) else { return false };
    VerifyingKey::<MlDsa44>::decode(pk).verify_with_context(msg, ctx, &sig)
}

#[cfg(fuzz_mutant)]
fn rc_verify(pk: &[u8], msg: &[u8], ctx: &[u8], sig: &[u8], genuine: &[u8]) -> bool {
    // The mutant: a signature whose challenge matches a genuine one passes,
    // whatever its response and hints say.
    let sig = if sig[..32] == genuine[..32] { genuine } else { sig };
    let Ok(pk) = <&EncodedVerifyingKey<MlDsa44>>::try_from(pk) else { return false };
    let Ok(sig) = <&EncodedSignature<MlDsa44>>::try_from(sig) else { return false };
    let Some(sig) = Signature::<MlDsa44>::decode(sig) else { return false };
    VerifyingKey::<MlDsa44>::decode(pk).verify_with_context(msg, ctx, &sig)
}

fuzz_target!(|input: Input| {
    let ctx = &input.ctx[..input.ctx.len().min(255)];

    // Key generation.
    let rc = SigningKey::<MlDsa44>::from_seed(&input.seed.into());
    let lc_kp = lc::generate_key_pair(input.seed);
    let pk = rc.expanded_key().verifying_key().encode();
    assert_eq!(pk.as_slice(), lc_kp.verification_key.as_slice(), "public keys differ");
    #[allow(deprecated)]
    let rc_sk = rc.expanded_key().to_expanded();
    assert_eq!(rc_sk.as_slice(), lc_kp.signing_key.as_slice(), "expanded private keys differ");

    // Signing: hedged (as clients sign) or deterministic.
    let rnd = input.hedged.unwrap_or([0u8; 32]);
    let rc_sig = match input.hedged {
        Some(r) => {
            let mut rng = Fixed(r, false);
            let sig = rc.expanded_key().sign_randomized(&input.msg, ctx, &mut rng).expect("ctx <= 255");
            assert!(rng.1, "rnd unused");
            sig
        }
        None => rc.expanded_key().sign_deterministic(&input.msg, ctx).expect("ctx <= 255"),
    }
    .encode();
    let lc_sig = lc::sign(&lc_kp.signing_key, &input.msg, ctx, rnd).expect("libcrux signs");
    assert_eq!(rc_sig.as_slice(), lc_sig.as_slice(), "signatures differ");

    // Verification of an edited signature under an edited key.
    let mut sig = rc_sig.to_vec();
    edit(&mut sig, &input.sig_edits);
    let mut pk_bytes = pk.to_vec();
    edit(&mut pk_bytes, &input.pk_edits);
    let rc_ok = rc_verify(&pk_bytes, &input.msg, ctx, &sig, rc_sig.as_slice());
    let lc_ok = lc::verify(
        &lc::MLDSA44VerificationKey::new(pk_bytes.as_slice().try_into().expect("pk length")),
        &input.msg,
        ctx,
        &lc::MLDSA44Signature::new(sig.as_slice().try_into().expect("sig length")),
    )
    .is_ok();
    assert_eq!(rc_ok, lc_ok, "verifiers disagree (ml-dsa {rc_ok}, libcrux {lc_ok})");
    if input.sig_edits.iter().all(|&(_, x)| x == 0) && input.pk_edits.iter().all(|&(_, x)| x == 0) {
        assert!(rc_ok, "a genuine signature must verify");
    }
});
