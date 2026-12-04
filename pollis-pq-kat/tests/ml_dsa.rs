//! ML-DSA-44 (FIPS 204) against NIST ACVP and Wycheproof vectors.
//!
//! Every Pollis signature is ML-DSA-44 with an empty context: device certs,
//! DS request auth, MLS (suite 0x0052), history transfer, App approvals and
//! the transparency log. Each wrapper does the same three things: keys come
//! from a 32-byte seed (`SigningKey::from_seed`), verification is
//! `VerifyingKey::decode` + `Signature::decode` + `Verifier::verify`, and
//! clients sign with `sign_randomized` (hedged). So those are the entry points
//! tested here, plus the MLS provider and credential themselves.

use ml_dsa::signature::{Keypair, Signer as _, Verifier as _};
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa44, Signature, SigningKey, VerifyingKey, B32};
use openmls_basic_credential::SignatureKeyPair;
use openmls_traits::crypto::OpenMlsCrypto;
use openmls_traits::signatures::Signer as MlsSigner;
use openmls_traits::types::SignatureScheme;
use pollis_pq_kat::{hexstr, load, Doc, FixedRng, Verdict};
use serde::Deserialize;

/// `μ`, 64 bytes (ml-dsa keeps its own alias crate-private).
type B64 = ml_dsa::common::array::Array<u8, ml_dsa::common::typenum::U64>;

/// Decode as every Pollis verifier does; `None` = rejected before verifying.
fn decode(pk: &[u8], sig: &[u8]) -> Option<(VerifyingKey<MlDsa44>, Signature<MlDsa44>)> {
    let pk: &EncodedVerifyingKey<MlDsa44> = pk.try_into().ok()?;
    let sig: &EncodedSignature<MlDsa44> = sig.try_into().ok()?;
    Some((VerifyingKey::decode(pk), Signature::decode(sig)?))
}

/// Pollis's verify: empty context, through the `Verifier` trait.
fn pollis_verify(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    decode(pk, sig).is_some_and(|(vk, sig)| vk.verify(msg, &sig).is_ok())
}

/// The MLS provider's verify (`openmls_rust_crypto`, as patched in).
fn mls_verify(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    openmls_rust_crypto::RustCrypto::default()
        .verify_signature(SignatureScheme::MLDSA44, msg, pk, sig)
        .is_ok()
}

fn seed(bytes: &[u8]) -> ml_dsa::Seed {
    ml_dsa::Seed::try_from(bytes).expect("32-byte seed")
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
    seed: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    pk: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    sk: Vec<u8>,
}

#[test]
fn acvp_keygen() {
    let doc: Doc<KeyGenGroup> = load("acvp/ML-DSA-keyGen-FIPS204.json");
    let mut n = 0;
    for t in doc.groups.iter().flat_map(|g| &g.tests) {
        let sk = SigningKey::<MlDsa44>::from_seed(&seed(&t.seed));
        assert_eq!(sk.verifying_key().encode().as_slice(), t.pk.as_slice(), "tc {}: pk", t.id);
        #[allow(deprecated)]
        let expanded = sk.expanded_key().to_expanded();
        assert_eq!(expanded.as_slice(), t.sk.as_slice(), "tc {}: sk", t.id);
        // The MLS credential derives the same public key from the same seed.
        let kp = SignatureKeyPair::from_raw(SignatureScheme::MLDSA44, t.seed.clone(), t.pk.clone());
        assert_eq!(kp.public(), t.pk.as_slice());
        n += 1;
    }
    assert!(n >= 10, "only {n} keyGen vectors ran");
}

// ---------------------------------------------------------------- ACVP sigGen

#[derive(Deserialize)]
struct SigGenGroup {
    #[serde(rename = "tgId")]
    id: u32,
    deterministic: bool,
    #[serde(rename = "signatureInterface")]
    interface: String,
    #[serde(rename = "externalMu")]
    external_mu: bool,
    tests: Vec<SigGenTest>,
}

#[derive(Deserialize)]
struct SigGenTest {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    message: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    mu: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    context: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    rnd: Option<Vec<u8>>,
    #[serde(deserialize_with = "hexstr::de")]
    pk: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    sk: Vec<u8>,
    #[serde(deserialize_with = "hexstr::de")]
    signature: Vec<u8>,
}

#[test]
fn acvp_siggen_deterministic_and_hedged() {
    let doc: Doc<SigGenGroup> = load("acvp/ML-DSA-sigGen-FIPS204.json");
    let (mut det, mut hedged) = (0, 0);
    for g in &doc.groups {
        for t in &g.tests {
            let tag = format!("tg {} tc {}", g.id, t.id);
            #[allow(deprecated)]
            let esk = ml_dsa::ExpandedSigningKey::<MlDsa44>::from_expanded(
                t.sk.as_slice().try_into().expect("sk length"),
            );
            assert_eq!(esk.verifying_key().encode().as_slice(), t.pk.as_slice(), "{tag}: pk");
            let rnd = match (&t.rnd, g.deterministic) {
                (None, true) => B32::default(),
                (Some(r), false) => B32::try_from(r.as_slice()).expect("rnd"),
                _ => panic!("{tag}: rnd does not match the group's deterministic flag"),
            };
            let sig = match (g.interface.as_str(), g.external_mu) {
                ("external", false) => {
                    let msg = t.message.as_deref().expect("message");
                    let ctx = t.context.as_deref().expect("context");
                    if g.deterministic {
                        esk.sign_deterministic(msg, ctx).expect("ctx <= 255")
                    } else {
                        // The hedged API clients call, fed the vector's rnd.
                        let mut rng = FixedRng::new(&rnd);
                        let sig = esk.sign_randomized(msg, ctx, &mut rng).expect("ctx <= 255");
                        assert!(rng.is_spent(), "{tag}: rnd not fully used");
                        sig
                    }
                }
                ("internal", false) => esk.sign_internal(&[t.message.as_deref().expect("message")], &rnd),
                ("internal", true) => {
                    let mu = B64::try_from(t.mu.as_deref().expect("mu")).expect("mu");
                    if g.deterministic {
                        esk.sign_mu_deterministic(&mu)
                    } else {
                        let mut rng = FixedRng::new(&rnd);
                        esk.sign_mu_randomized(&mu, &mut rng).expect("rng")
                    }
                }
                other => panic!("{tag}: unexpected interface {other:?}"),
            };
            assert_eq!(sig.encode().as_slice(), t.signature.as_slice(), "{tag}: signature");
            if g.deterministic {
                det += 1;
            } else {
                hedged += 1;
            }
        }
    }
    assert!(det >= 15 && hedged >= 15, "only {det} deterministic / {hedged} hedged sigGen vectors ran");
}

// ---------------------------------------------------------------- ACVP sigVer

#[derive(Deserialize)]
struct SigVerGroup {
    #[serde(rename = "tgId")]
    id: u32,
    #[serde(rename = "signatureInterface")]
    interface: String,
    #[serde(rename = "externalMu")]
    external_mu: bool,
    tests: Vec<SigVerTest>,
}

#[derive(Deserialize)]
struct SigVerTest {
    #[serde(rename = "tcId")]
    id: u32,
    #[serde(rename = "testPassed")]
    passed: bool,
    #[serde(deserialize_with = "hexstr::de")]
    pk: Vec<u8>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    message: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    mu: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    context: Option<Vec<u8>>,
    #[serde(deserialize_with = "hexstr::de")]
    signature: Vec<u8>,
    reason: String,
}

#[test]
fn acvp_sigver() {
    let doc: Doc<SigVerGroup> = load("acvp/ML-DSA-sigVer-FIPS204.json");
    let (mut ok, mut bad) = (0, 0);
    for g in &doc.groups {
        for t in &g.tests {
            let tag = format!("tg {} tc {} ({})", g.id, t.id, t.reason);
            let got = decode(&t.pk, &t.signature).is_some_and(|(vk, sig)| match (g.interface.as_str(), g.external_mu) {
                ("external", false) => {
                    let msg = t.message.as_deref().expect("message");
                    let ctx = t.context.as_deref().expect("context");
                    let got = vk.verify_with_context(msg, ctx, &sig);
                    if ctx.is_empty() {
                        // Empty context is what Pollis signs with: the trait
                        // and the MLS provider must agree.
                        assert_eq!(vk.verify(msg, &sig).is_ok(), got, "{tag}: Verifier");
                        assert_eq!(mls_verify(&t.pk, msg, &t.signature), got, "{tag}: MLS provider");
                    }
                    got
                }
                ("internal", false) => vk.verify_internal(t.message.as_deref().expect("message"), &sig),
                ("internal", true) => {
                    vk.verify_mu(&B64::try_from(t.mu.as_deref().expect("mu")).expect("mu"), &sig)
                }
                other => panic!("{tag}: unexpected interface {other:?}"),
            });
            assert_eq!(got, t.passed, "{tag}");
            if t.passed {
                ok += 1;
            } else {
                bad += 1;
            }
        }
    }
    assert!(ok > 0 && bad > 0 && ok + bad >= 45, "{ok} accept / {bad} reject sigVer vectors ran");
}

// ---------------------------------------------------------------- Wycheproof verify

#[derive(Deserialize)]
struct WpVerifyGroup {
    #[serde(rename = "publicKey", deserialize_with = "hexstr::de")]
    public_key: Vec<u8>,
    tests: Vec<WpVerifyTest>,
}

#[derive(Deserialize)]
struct WpVerifyTest {
    #[serde(rename = "tcId")]
    id: u32,
    comment: String,
    #[serde(deserialize_with = "hexstr::de")]
    msg: Vec<u8>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    ctx: Option<Vec<u8>>,
    #[serde(deserialize_with = "hexstr::de")]
    sig: Vec<u8>,
    result: Verdict,
}

#[test]
fn wycheproof_verify() {
    let doc: Doc<WpVerifyGroup> = load("wycheproof/mldsa_44_verify_test.json");
    let mut n = 0;
    for g in &doc.groups {
        for t in &g.tests {
            let tag = format!("tc {} ({})", t.id, t.comment);
            let want = match t.result {
                Verdict::Valid => true,
                Verdict::Invalid => false,
                Verdict::Acceptable => panic!("{tag}: no 'acceptable' ML-DSA verdicts expected"),
            };
            let ctx = t.ctx.as_deref().unwrap_or_default();
            let got = if ctx.len() > 255 {
                false
            } else {
                decode(&g.public_key, &t.sig).is_some_and(|(vk, sig)| vk.verify_with_context(&t.msg, ctx, &sig))
            };
            assert_eq!(got, want, "{tag}: verify_with_context");
            if ctx.is_empty() {
                assert_eq!(pollis_verify(&g.public_key, &t.msg, &t.sig), want, "{tag}: Verifier");
                assert_eq!(mls_verify(&g.public_key, &t.msg, &t.sig), want, "{tag}: MLS provider");
            }
            n += 1;
        }
    }
    assert_eq!(n, 180, "every Wycheproof ML-DSA-44 verify vector runs");
}

// ---------------------------------------------------------------- Wycheproof sign (seed)

#[derive(Deserialize)]
struct WpSignGroup {
    #[serde(rename = "privateSeed", deserialize_with = "hexstr::de")]
    seed: Vec<u8>,
    #[serde(rename = "publicKey", default, deserialize_with = "hexstr::de_opt")]
    public_key: Option<Vec<u8>>,
    tests: Vec<WpSignTest>,
}

#[derive(Deserialize)]
struct WpSignTest {
    #[serde(rename = "tcId")]
    id: u32,
    comment: String,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    msg: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    mu: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    ctx: Option<Vec<u8>>,
    #[serde(default, deserialize_with = "hexstr::de_opt")]
    rnd: Option<Vec<u8>>,
    #[serde(deserialize_with = "hexstr::de")]
    sig: Vec<u8>,
    result: Verdict,
    #[serde(default)]
    flags: Vec<String>,
}

#[test]
fn wycheproof_sign_from_seed() {
    let doc: Doc<WpSignGroup> = load("wycheproof/mldsa_44_sign_seed_test.json");
    let (mut n, mut through_mls) = (0, 0);
    for g in &doc.groups {
        if g.seed.len() != 32 {
            // Wrong-length seeds: every Pollis caller converts with
            // `Seed::try_from`, so these never reach the signer.
            assert!(ml_dsa::Seed::try_from(g.seed.as_slice()).is_err());
            assert!(g.tests.iter().all(|t| t.result == Verdict::Invalid));
            n += g.tests.len();
            continue;
        }
        let sk = SigningKey::<MlDsa44>::from_seed(&seed(&g.seed));
        let pk = sk.verifying_key().encode();
        if let Some(want) = &g.public_key {
            assert_eq!(pk.as_slice(), want.as_slice(), "group public key");
        }
        let esk = sk.expanded_key();
        for t in &g.tests {
            let tag = format!("tc {} ({})", t.id, t.comment);
            let ctx = t.ctx.as_deref().unwrap_or_default();
            let rnd = t.rnd.as_deref().map(|r| B32::try_from(r).expect("rnd")).unwrap_or_default();
            let hedged = t.rnd.is_some();
            assert_eq!(hedged, t.flags.iter().any(|f| f == "Randomized"), "{tag}: rnd vs flag");
            let got = match (&t.msg, &t.mu) {
                (None, Some(mu)) => Some(esk.sign_mu_randomized(&B64::try_from(mu.as_slice()).expect("mu"), &mut FixedRng::new(&rnd)).expect("rng")),
                (Some(msg), None) if hedged => esk.sign_randomized(msg, ctx, &mut FixedRng::new(&rnd)).ok(),
                (Some(msg), None) => esk.sign_deterministic(msg, ctx).ok(),
                (Some(msg), Some(mu)) => {
                    let s = esk.sign_mu_randomized(&B64::try_from(mu.as_slice()).expect("mu"), &mut FixedRng::new(&rnd)).expect("rng");
                    let by_msg = if hedged {
                        esk.sign_randomized(msg, ctx, &mut FixedRng::new(&rnd)).ok()
                    } else {
                        esk.sign_deterministic(msg, ctx).ok()
                    };
                    assert_eq!(by_msg.as_ref().map(|s| s.encode()), Some(s.encode()), "{tag}: mu and msg disagree");
                    Some(s)
                }
                (None, None) => panic!("{tag}: no message"),
            };
            match t.result {
                Verdict::Valid => {
                    let sig = got.unwrap_or_else(|| panic!("{tag}: refused to sign"));
                    assert_eq!(sig.encode().as_slice(), t.sig.as_slice(), "{tag}: signature");
                }
                Verdict::Invalid => assert!(got.is_none(), "{tag}: signed an invalid input"),
                Verdict::Acceptable => panic!("{tag}: unexpected 'acceptable'"),
            }
            // A deterministic, empty-context, message-signing case is exactly
            // what `Signer::sign` and the MLS credential produce pre-hedging;
            // check both keep producing the reference bytes.
            if t.result == Verdict::Valid && !hedged && ctx.is_empty() {
                if let Some(msg) = &t.msg {
                    assert_eq!(sk.sign(msg).encode().as_slice(), t.sig.as_slice(), "{tag}: Signer");
                    let mls = openmls_rust_crypto::RustCrypto::default();
                    assert!(mls_verify(&pk, msg, &t.sig), "{tag}: MLS provider rejects the reference");
                    // The provider signs hedged, so check it verifies, not its bytes.
                    let hedged_sig = mls.sign(SignatureScheme::MLDSA44, msg, &g.seed).expect("provider signs");
                    assert!(mls_verify(&pk, msg, &hedged_sig), "{tag}: provider signature does not verify");
                    let kp = SignatureKeyPair::from_raw(SignatureScheme::MLDSA44, g.seed.clone(), pk.to_vec());
                    let cred_sig = MlsSigner::sign(&kp, msg).expect("credential signs");
                    assert!(pollis_verify(&pk, msg, &cred_sig), "{tag}: credential signature does not verify");
                    through_mls += 1;
                }
            }
            n += 1;
        }
    }
    assert_eq!(n, 86, "every Wycheproof ML-DSA-44 seed-signing vector runs");
    assert!(through_mls > 40, "only {through_mls} vectors went through the MLS signers");
}

// ---------------------------------------------------------------- hedged signing

/// Hedged signatures from one key differ run to run, all verify everywhere a
/// deterministic one does, and the deterministic one is unchanged. This is the
/// compatibility argument for switching clients to hedged signing: FIPS 204
/// verification does not depend on `rnd`.
#[test]
fn hedged_signatures_verify_like_deterministic_ones() {
    let sk = SigningKey::<MlDsa44>::from_seed(&seed(&[7u8; 32]));
    let pk = sk.verifying_key().encode();
    let msg = b"pollis hedged signing";
    let det = sk.sign(msg);
    let mut sigs = Vec::new();
    for _ in 0..4 {
        let kp = SignatureKeyPair::from_raw(SignatureScheme::MLDSA44, vec![7u8; 32], pk.to_vec());
        sigs.push(MlsSigner::sign(&kp, msg).expect("credential signs"));
        sigs.push(
            openmls_rust_crypto::RustCrypto::default()
                .sign(SignatureScheme::MLDSA44, msg, &[7u8; 32])
                .expect("provider signs"),
        );
    }
    for s in &sigs {
        assert!(pollis_verify(&pk, msg, s));
        assert!(mls_verify(&pk, msg, s));
        assert!(!pollis_verify(&pk, b"another message", s));
    }
    let distinct: std::collections::HashSet<_> = sigs.iter().collect();
    assert_eq!(distinct.len(), sigs.len(), "hedged signatures must not repeat");
    assert!(!sigs.contains(&det.encode().to_vec()), "a hedged signature equals the deterministic one");
}
