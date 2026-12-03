//! A relay envelope signed by the reconciler's Node code (`infra/relay-hydra/reconciler/envelope.mjs`,
//! node:crypto ML-DSA-44) verifies under this crate's RustCrypto ML-DSA, and the directory and
//! revocation verifiers enforce the dual signature (#2308). Regenerate the fixture with
//! `node infra/relay-hydra/test/envelope.test.mjs --write-fixture`.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use pollis_relay::envelope::{verify_envelope, EnvelopeError, MLDSA_SPEC_SEPARATOR};
use pollis_relay::{verify_next_hops, DirectoryError};

fn fixture() -> (String, serde_json::Value) {
    let text = include_str!("fixtures/envelope-node.json");
    let v: serde_json::Value = serde_json::from_str(text).expect("fixture json");
    (v["spec"].as_str().expect("spec").to_string(), v["envelope"].clone())
}

#[test]
fn a_node_signed_dual_envelope_verifies_with_rustcrypto() {
    let (spec, envelope) = fixture();
    let bytes = serde_json::to_vec(&envelope).unwrap();
    let payload = verify_envelope(&bytes, &spec).expect("Node's ML-DSA-44 signature verifies here");
    assert_eq!(payload, B64.decode(envelope["payload_b64"].as_str().unwrap()).unwrap());
    // The relay's next-hop verifier accepts it under the dual spec and under the old Ed25519 one.
    let hops = verify_next_hops(&bytes, &spec, 1500).expect("next hops");
    assert_eq!(hops.len(), 0, "the fixture's relay address is a hostname, which a relay never dials");
    let ed_only = spec.split(MLDSA_SPEC_SEPARATOR).next().unwrap();
    verify_next_hops(&bytes, ed_only, 1500).expect("an old relay still accepts it");
}

#[test]
fn the_dual_spec_refuses_the_same_envelope_without_its_mldsa_signature() {
    let (spec, mut envelope) = fixture();
    envelope.as_object_mut().unwrap().remove("mldsa_signature_b64");
    let bytes = serde_json::to_vec(&envelope).unwrap();
    assert_eq!(verify_envelope(&bytes, &spec), Err(EnvelopeError::MissingMlDsaSignature));
    assert!(matches!(verify_next_hops(&bytes, &spec, 1500), Err(DirectoryError::BadSignature)));
    // An old relay (Ed25519 only) still takes it: the extra field is additive.
    let ed_only = spec.split(MLDSA_SPEC_SEPARATOR).next().unwrap();
    verify_next_hops(&bytes, ed_only, 1500).expect("Ed25519-only verifier");
}
