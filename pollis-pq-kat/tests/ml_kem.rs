//! ML-KEM-768 (FIPS 203) against NIST ACVP and Wycheproof vectors.
//!
//! Pollis holds ML-KEM decapsulation keys only as 64-byte seeds
//! (`DecapsulationKey::from_seed`), parses peers' encapsulation keys with
//! `EncapsulationKey::new` / `new_from_slice`, encapsulates with
//! `encapsulate_deterministic` over 32 random bytes (history transfer) or the
//! RNG form inside X-Wing, and decapsulates with `decapsulate[_slice]`. The
//! history-transfer wrapper itself is checked in pollis-core
//! (`history_transfer::crypto` tests, against these same files).

use ml_kem::ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey};
use ml_kem::{Decapsulate as _, KeyExport as _, TryKeyInit as _, B32};
use pollis_pq_kat::{hexstr, load, Doc, Verdict};
use serde::Deserialize;

fn seed(d: &[u8], z: &[u8]) -> ml_kem::Seed {
    let mut s = [0u8; 64];
    s[..32].copy_from_slice(d);
    s[32..].copy_from_slice(z);
    s.into()
}

/// The expanded `dk` bytes, for comparing with ACVP (Pollis never stores them).
fn expanded(dk: &DecapsulationKey) -> Vec<u8> {
    #[allow(deprecated)]
    let bytes = ml_kem::ExpandedKeyEncoding::to_expanded_bytes(dk);
    bytes.to_vec()
}

// ---------------------------------------------------------------- ACVP keyGen

#[derive(Deserialize)]
struct KeyGenGroup {
    tests: Vec<KeyGenTest>,
}

#[derive(Deserialize)]
struct KeyGenTest {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(deserialize_with = "hexstr::de")]
    d: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    z: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    ek: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    dk: Vec<u8>,
}

#[test]
fn acvp_keygen() {
    let doc: Doc<KeyGenGroup> = load("acvp/ML-KEM-keyGen-FIPS203.json");
    let mut n = 0;
    for t in doc.groups.iter().flat_map(|g| &g.tests) {
        let dk = DecapsulationKey::from_seed(seed(&t.d, &t.z));
        assert_eq!(dk.encapsulation_key().to_bytes().as_slice(), t.ek.as_slice(), "tc {}: ek", t.id);
        assert_eq!(expanded(&dk), t.dk, "tc {}: dk", t.id);
        n += 1;
    }
    assert!(n >= 10, "only {n} keyGen vectors ran");
}

// ---------------------------------------------------------------- ACVP encapDecap

#[derive(Deserialize)]
struct EncapDecapGroup {
    #[serde(rename = "tgId")]
    id: u32,
    function: String,
    tests: Vec<EncapDecapTest>,
}

#[derive(Deserialize)]
struct EncapDecapTest {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(rename = "testPassed")]
    passed: Option<bool>,
    #[serde(deserialize_with = "hexstr::de")]
    ek: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    dk: Vec<u8>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    c: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    k: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    m: Option<Vec<u8>>,
    #[serde(default)]
    reason: String,
}

#[test]
fn acvp_encap_decap_and_key_checks() {
    let doc: Doc<EncapDecapGroup> = load("acvp/ML-KEM-encapDecap-FIPS203.json");
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    for g in &doc.groups {
        for t in &g.tests {
            let tag = format!("tg {} tc {} {} ({})", g.id, t.id, g.function, t.reason);
            match g.function.as_str() {
                "encapsulation" => {
                    let ek = EncapsulationKey::new_from_slice(&t.ek).expect("valid ek");
                    let m = B32::try_from(t.m.as_deref().expect("m")).expect("m");
                    let (c, k) = ek.encapsulate_deterministic(&m);
                    assert_eq!(c.as_slice(), t.c.as_deref().expect("c"), "{tag}: c");
                    assert_eq!(k.as_slice(), t.k.as_deref().expect("k"), "{tag}: K");
                }
                "decapsulation" => {
                    // ACVP gives the expanded dk; decapsulation (including the
                    // implicit-rejection path on modified ciphertexts) must
                    // return K either way.
                    #[allow(deprecated)]
                    let dk = <DecapsulationKey as ml_kem::ExpandedKeyEncoding>::from_expanded_bytes(
                        t.dk.as_slice().try_into().expect("dk length"),
                    )
                    .expect("valid dk");
                    let c = Ciphertext::try_from(t.c.as_deref().expect("c")).expect("c length");
                    let k = dk.decapsulate(&c);
                    assert_eq!(k.as_slice(), t.k.as_deref().expect("k"), "{tag}: K");
                    let k2 = dk.decapsulate_slice(t.c.as_deref().expect("c")).expect("c length");
                    assert_eq!(k2, k, "{tag}: decapsulate_slice");
                }
                "encapsulationKeyCheck" => {
                    let ok = EncapsulationKey::new_from_slice(&t.ek).is_ok();
                    assert_eq!(Some(ok), t.passed, "{tag}");
                }
                "decapsulationKeyCheck" => {
                    #[allow(deprecated)]
                    let ok = t.dk.as_slice().try_into().ok().is_some_and(|dk| {
                        <DecapsulationKey as ml_kem::ExpandedKeyEncoding>::from_expanded_bytes(dk).is_ok()
                    });
                    assert_eq!(Some(ok), t.passed, "{tag}");
                }
                other => panic!("{tag}: unknown function {other}"),
            }
            *seen.entry(g.function.clone()).or_default() += 1;
        }
    }
    assert_eq!(seen.len(), 4, "every ACVP function ran: {seen:?}");
    assert!(seen.values().all(|&n| n >= 10), "{seen:?}");
}

// ---------------------------------------------------------------- Wycheproof

#[derive(Deserialize)]
struct WpGroup<T> {
    tests: Vec<T>,
}

#[derive(Deserialize)]
struct WpDecapsTest {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(deserialize_with = "hexstr::de")]
    seed: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    ek: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    c: Vec<u8>,
    #[serde(rename = "K", deserialize_with = "hexstr::de")]
    k: Vec<u8>,
    result: Verdict,
    #[serde(default)]
    flags: Vec<String>,
}

/// Seed → keys → decapsulate, including the implicit-rejection edge cases
/// (a zero byte in the comparison, malleable ciphertexts).
#[test]
fn wycheproof_seed_decaps() {
    let doc: Doc<WpGroup<WpDecapsTest>> = load("wycheproof/mlkem_768_test.json");
    let mut n = 0;
    for t in doc.groups.iter().flat_map(|g| &g.tests) {
        let tag = format!("tc {} {:?}", t.id, t.flags);
        assert_eq!(t.result, Verdict::Valid, "{tag}: only valid cases are vendored");
        let dk = DecapsulationKey::from_seed(ml_kem::Seed::try_from(t.seed.as_slice()).expect("seed"));
        assert_eq!(dk.encapsulation_key().to_bytes().as_slice(), t.ek.as_slice(), "{tag}: ek");
        let k = dk.decapsulate_slice(&t.c).expect("c length");
        assert_eq!(k.as_slice(), t.k.as_slice(), "{tag}: K");
        n += 1;
    }
    assert!(n >= 29, "only {n} vectors ran");
}

#[derive(Deserialize)]
struct WpEncapsTest {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(deserialize_with = "hexstr::de")]
    ek: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    m: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    c: Vec<u8>,
    #[serde(rename = "K", deserialize_with = "hexstr::de")]
    k: Vec<u8>,
    result: Verdict,
    #[serde(default)]
    flags: Vec<String>,
}

/// Encapsulation to a peer's key, including keys whose coefficients overflow
/// the modulus: FIPS 203 §7.2 says those must be refused, and Pollis
/// encapsulates to keys it receives from the network.
#[test]
fn wycheproof_encaps_and_modulus_check() {
    let doc: Doc<WpGroup<WpEncapsTest>> = load("wycheproof/mlkem_768_encaps_test.json");
    let (mut ok, mut refused) = (0, 0);
    for t in doc.groups.iter().flat_map(|g| &g.tests) {
        let tag = format!("tc {} {:?}", t.id, t.flags);
        let ek = EncapsulationKey::new_from_slice(&t.ek);
        match t.result {
            Verdict::Valid => {
                let ek = ek.unwrap_or_else(|_| panic!("{tag}: valid ek refused"));
                let (c, k) = ek.encapsulate_deterministic(&B32::try_from(t.m.as_slice()).expect("m"));
                assert_eq!(c.as_slice(), t.c.as_slice(), "{tag}: c");
                assert_eq!(k.as_slice(), t.k.as_slice(), "{tag}: K");
                ok += 1;
            }
            Verdict::Invalid => {
                assert!(ek.is_err(), "{tag}: invalid ek accepted");
                refused += 1;
            }
            Verdict::Acceptable => panic!("{tag}: unexpected 'acceptable'"),
        }
    }
    assert!(ok >= 20 && refused >= 12, "{ok} encapsulations / {refused} refusals");
}
