//! X25519 edge cases (Wycheproof) through both x25519-dalek versions Pollis
//! links: 2.x (pollis-core's history transfer) and 3.x (inside X-Wing / HPKE).
//!
//! RFC 7748 X25519 is total, so every vector, "acceptable" ones included, must
//! give exactly the listed shared secret. The vectors with an all-zero shared
//! secret are the ones Pollis's `was_contributory()` guard exists for: it must
//! say false for exactly those.

use pollis_pq_kat::{hexstr, load, Doc, Verdict};
use serde::Deserialize;

#[derive(Deserialize)]
struct Group {
    tests: Vec<Test>,
}

#[derive(Deserialize)]
struct Test {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(deserialize_with = "hexstr::de")]
    public: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    private: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    shared: Vec<u8>,
    result: Verdict,
}

#[test]
fn wycheproof_x25519() {
    let doc: Doc<Group> = load("wycheproof/x25519_test.json");
    let (mut n, mut zero) = (0, 0);
    for t in doc.groups.iter().flat_map(|g| &g.tests) {
        let tag = format!("tc {}", t.id);
        assert_ne!(t.result, Verdict::Invalid, "{tag}: no invalid X25519 cases expected");
        let sk: [u8; 32] = t.private.as_slice().try_into().expect("private");
        let pk: [u8; 32] = t.public.as_slice().try_into().expect("public");
        let all_zero = t.shared.iter().all(|&b| b == 0);

        let ss2 = x25519_dalek::StaticSecret::from(sk).diffie_hellman(&x25519_dalek::PublicKey::from(pk));
        assert_eq!(ss2.as_bytes().as_slice(), t.shared.as_slice(), "{tag}: dalek 2");
        assert_eq!(ss2.was_contributory(), !all_zero, "{tag}: dalek 2 contributory");

        let ss3 = x25519_dalek_3::StaticSecret::from(sk).diffie_hellman(&x25519_dalek_3::PublicKey::from(pk));
        assert_eq!(ss3.as_bytes().as_slice(), t.shared.as_slice(), "{tag}: dalek 3");
        assert_eq!(ss3.was_contributory(), !all_zero, "{tag}: dalek 3 contributory");

        n += 1;
        zero += usize::from(all_zero);
    }
    assert_eq!(n, 518, "every Wycheproof X25519 vector runs");
    assert!(zero > 0, "the zero-shared-secret cases are present");
}
