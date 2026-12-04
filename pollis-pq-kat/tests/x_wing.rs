//! X-Wing (draft-connolly-cfrg-xwing-kem-06) against the draft's test vectors,
//! directly and through the HPKE backend that runs it for MLS suite 0x0052.

use hpke_rs_crypto::types::KemAlgorithm;
use hpke_rs_crypto::HpkeCrypto;
use hpke_rs_rust_crypto::HpkeRustCrypto;
use pollis_pq_kat::{hexstr, load, FixedRng};
use serde::Deserialize;
use x_wing::{Decapsulate as _, Encapsulate as _, KeyExport as _, TryKeyInit as _};

#[derive(Deserialize)]
struct Vector {
    #[serde(deserialize_with = "hexstr::de")]
    seed: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    eseed: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    ss: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    sk: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    pk: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    ct: Vec<u8>,
}

fn vectors() -> Vec<Vector> {
    let v: Vec<Vector> = load("xwing/test-vectors.json");
    assert!(v.len() >= 3, "only {} X-Wing vectors", v.len());
    v
}

#[test]
fn draft_vectors_through_x_wing() {
    for (i, v) in vectors().iter().enumerate() {
        let sk: [u8; 32] = v.seed.as_slice().try_into().expect("seed");
        assert_eq!(v.sk, v.seed, "vector {i}: draft-06 sk is the seed");
        let dk = x_wing::DecapsulationKey::from(sk);
        let ek = x_wing::kem::Decapsulator::encapsulation_key(&dk);
        assert_eq!(ek.to_bytes().as_slice(), v.pk.as_slice(), "vector {i}: pk");

        // The encapsulation hpke-rs performs (RNG form), fed the vector's eseed.
        let peer = x_wing::EncapsulationKey::new_from_slice(&v.pk).expect("pk");
        let mut rng = FixedRng::new(&v.eseed);
        let (ct, ss) = peer.encapsulate_with_rng(&mut rng);
        assert!(rng.is_spent(), "vector {i}: eseed not fully used");
        assert_eq!(ct.as_slice(), v.ct.as_slice(), "vector {i}: ct");
        assert_eq!(ss.as_slice(), v.ss.as_slice(), "vector {i}: ss");

        let eseed = ml_kem::array::Array::try_from(v.eseed.as_slice()).expect("eseed");
        let (ct2, ss2) = peer.encapsulate_deterministic(&eseed);
        assert_eq!((ct2.as_slice(), ss2.as_slice()), (v.ct.as_slice(), v.ss.as_slice()), "vector {i}: deterministic");

        let ct = x_wing::Ciphertext::try_from(v.ct.as_slice()).expect("ct");
        assert_eq!(dk.decapsulate(&ct).as_slice(), v.ss.as_slice(), "vector {i}: decapsulate");
    }
}

/// `hpke-rs-rust-crypto` is what `openmls_rust_crypto` hands X-Wing to. Its
/// key derivation from a seed and its decapsulation must give the draft's
/// values. (Its encapsulation draws from its own internal PRNG, so the vector
/// cannot be injected there; the test above runs the same `x_wing` call.)
#[test]
fn draft_vectors_through_hpke_backend() {
    for (i, v) in vectors().iter().enumerate() {
        let (pk, sk) = HpkeRustCrypto::kem_key_gen_derand(KemAlgorithm::XWingDraft06, &v.seed).expect("derive");
        assert_eq!(pk, v.pk, "vector {i}: pk");
        assert_eq!(sk, v.sk, "vector {i}: sk");
        let ss = HpkeRustCrypto::kem_decaps(KemAlgorithm::XWingDraft06, &v.ct, &sk).expect("decaps");
        assert_eq!(ss, v.ss, "vector {i}: ss");
    }
    assert!(HpkeRustCrypto::kem_decaps(KemAlgorithm::XWingDraft06, &[0u8; 1119], &[0u8; 32]).is_err());
    assert!(HpkeRustCrypto::kem_decaps(KemAlgorithm::XWingDraft06, &[0u8; 1120], &[0u8; 31]).is_err());
}
