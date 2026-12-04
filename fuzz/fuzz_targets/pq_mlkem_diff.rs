//! Differential fuzz target: ML-KEM-768 in RustCrypto `ml-kem` (what Pollis
//! ships, inside X-Wing for MLS suite 0x0052 and directly for history
//! transfer) against Cryspen's independently written `libcrux-ml-kem`.
//!
//! Properties (the two must agree on every one):
//!   * **Key generation:** the same 64-byte seed `d ‖ z` gives the same
//!     encapsulation key and the same expanded decapsulation key.
//!   * **Encapsulation:** the same key and message give the same ciphertext
//!     and shared secret.
//!   * **Decapsulation:** a genuine ciphertext with fuzzed byte edits gives
//!     the same shared secret, including the implicit-rejection value.
//!   * **Key checks:** an encapsulation key with fuzzed byte edits is accepted
//!     by both (FIPS 203 §7.2 modulus check) or by neither, and when accepted
//!     encapsulates identically.
//!
//! Teeth: `--cfg fuzz_mutant` swaps in a RustCrypto-side decapsulation that
//! ignores the ciphertext's last 128 bytes (its `c2` half).
#![no_main]

use arbitrary::Arbitrary;
use libcrux_ml_kem::mlkem768 as lc;
use libfuzzer_sys::fuzz_target;
use ml_kem::ml_kem_768::{DecapsulationKey, EncapsulationKey};
use ml_kem::{Decapsulate as _, KeyExport as _, TryKeyInit as _, B32};

#[derive(Arbitrary, Debug)]
struct Input {
    seed: [u8; 64],
    m: [u8; 32],
    ct_edits: Vec<(u16, u8)>,
    ek_edits: Vec<(u16, u8)>,
}

fn edit(bytes: &mut [u8], edits: &[(u16, u8)]) {
    for &(at, x) in edits {
        let i = usize::from(at) % bytes.len();
        bytes[i] ^= x;
    }
}

#[cfg(not(fuzz_mutant))]
fn rc_decaps(dk: &DecapsulationKey, ct: &[u8], _genuine: &[u8]) -> Vec<u8> {
    dk.decapsulate_slice(ct).expect("ct length").to_vec()
}

#[cfg(fuzz_mutant)]
fn rc_decaps(dk: &DecapsulationKey, ct: &[u8], genuine: &[u8]) -> Vec<u8> {
    // The mutant: edits to the ciphertext's tail go unnoticed.
    let mut ct = ct.to_vec();
    ct[960..].copy_from_slice(&genuine[960..]);
    dk.decapsulate_slice(&ct).expect("ct length").to_vec()
}

fuzz_target!(|input: Input| {
    // Key generation from the seed Pollis stores.
    let dk = DecapsulationKey::from_seed(input.seed.into());
    let kp = lc::generate_key_pair(input.seed);
    let ek = dk.encapsulation_key().to_bytes();
    assert_eq!(ek.as_slice(), kp.pk().as_slice(), "encapsulation keys differ");
    #[allow(deprecated)]
    let rc_dk = ml_kem::ExpandedKeyEncoding::to_expanded_bytes(&dk);
    assert_eq!(rc_dk.as_slice(), kp.sk().as_slice(), "decapsulation keys differ");

    // Encapsulation.
    let m = B32::from(input.m);
    let (ct, ss) = dk.encapsulation_key().encapsulate_deterministic(&m);
    let (lc_ct, lc_ss) = lc::encapsulate(kp.public_key(), input.m);
    assert_eq!(ct.as_slice(), lc_ct.as_slice(), "ciphertexts differ");
    assert_eq!(ss.as_slice(), lc_ss.as_slice(), "shared secrets differ");

    // Decapsulation of an edited ciphertext (implicit rejection included).
    let mut ct_edit = ct.to_vec();
    edit(&mut ct_edit, &input.ct_edits);
    let rc_k = rc_decaps(&dk, &ct_edit, ct.as_slice());
    let lc_k = lc::decapsulate(kp.private_key(), &lc::MlKem768Ciphertext::try_from(ct_edit.as_slice()).expect("ct length"));
    assert_eq!(rc_k.as_slice(), lc_k.as_slice(), "decapsulation differs");
    if ct_edit == ct.as_slice() {
        assert_eq!(rc_k.as_slice(), ss.as_slice(), "genuine ciphertext must decapsulate to the shared secret");
    }

    // An edited encapsulation key: same accept/reject, same encapsulation.
    let mut ek_edit = ek.to_vec();
    edit(&mut ek_edit, &input.ek_edits);
    let rc_ek = EncapsulationKey::new_from_slice(&ek_edit);
    let lc_ek = lc::MlKem768PublicKey::try_from(ek_edit.as_slice()).expect("ek length");
    let lc_ok = lc::validate_public_key(&lc_ek);
    assert_eq!(rc_ek.is_ok(), lc_ok, "encapsulation-key checks disagree");
    if let Ok(rc_ek) = rc_ek {
        let (c1, k1) = rc_ek.encapsulate_deterministic(&m);
        let (c2, k2) = lc::encapsulate(&lc_ek, input.m);
        assert_eq!((c1.as_slice(), k1.as_slice()), (c2.as_slice().as_slice(), k2.as_slice()), "encapsulation to an edited key differs");
    }
});
