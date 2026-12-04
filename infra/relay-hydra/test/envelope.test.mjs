// The relay envelope (#2308): Ed25519 + ML-DSA-44, as the reconciler signs it and every verifier
// (this JS reference, pollis-relay, pollis-core) checks it.
//
// `node test/envelope.test.mjs --write-fixture` regenerates
// pollis-relay/tests/fixtures/envelope-node.json, which the Rust side verifies, so a Node-signed
// envelope is proven to verify under RustCrypto's ML-DSA (pollis-relay/tests/envelope_interop.rs).

import { test } from "node:test";
import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  EnvelopeRejected,
  mldsa44RawFromKey,
  mldsaMessage,
  pinnedKeySpec,
  signEnvelopeBytes,
  verifyEnvelopeSignatures,
} from "../lib/envelope.mjs";
import { verifyDirectory, DirectoryRejected } from "../lib/directory-verify.mjs";
import { verifyRevocations, RevocationRejected, REVOCATION_TYPE } from "../lib/revocation-verify.mjs";

const FIXTURE = join(dirname(fileURLToPath(import.meta.url)), "../../../pollis-relay/tests/fixtures/envelope-node.json");

function keys() {
  const ed = generateKeyPairSync("ed25519");
  const ml = generateKeyPairSync("ml-dsa-44");
  const edRaw = ed.publicKey.export({ format: "der", type: "spki" }).subarray(12);
  return {
    ed,
    ml,
    edB64: edRaw.toString("base64"),
    mlB64: mldsa44RawFromKey(ml.publicKey).toString("base64"),
  };
}

const directoryPayload = (expires) =>
  Buffer.from(JSON.stringify({ version: 1, type: "pollis-relay-directory", issued_at: 1000, expires_at: expires, relays: [{ addr: "relay.example:9444", cert_b64: "" }] }));

test("a dual-signed envelope verifies under both the old Ed25519-only spec and the new spec", () => {
  const k = keys();
  const env = signEnvelopeBytes(directoryPayload(2000), k.ed.privateKey, k.ml.privateKey);
  assert.ok(env.mldsa_signature_b64);
  verifyEnvelopeSignatures(env, pinnedKeySpec(k.edB64, ""));
  verifyEnvelopeSignatures(env, pinnedKeySpec(k.edB64, k.mlB64));
  assert.equal(verifyDirectory(JSON.stringify(env), pinnedKeySpec(k.edB64, k.mlB64), 1500).relays.length, 1);
});

test("an Ed25519-only envelope is refused once the ML-DSA key is pinned", () => {
  const k = keys();
  const env = signEnvelopeBytes(directoryPayload(2000), k.ed.privateKey);
  assert.equal(env.mldsa_signature_b64, undefined);
  verifyEnvelopeSignatures(env, k.edB64);
  assert.throws(() => verifyEnvelopeSignatures(env, pinnedKeySpec(k.edB64, k.mlB64)), EnvelopeRejected);
  assert.throws(() => verifyDirectory(JSON.stringify(env), pinnedKeySpec(k.edB64, k.mlB64), 1500), DirectoryRejected);
});

test("a wrong or misplaced ML-DSA signature is refused", () => {
  const k = keys();
  const other = keys();
  const payload = directoryPayload(2000);
  const env = signEnvelopeBytes(payload, k.ed.privateKey, other.ml.privateKey);
  assert.throws(() => verifyEnvelopeSignatures(env, pinnedKeySpec(k.edB64, k.mlB64)), /ML-DSA-44/);
  const swapped = { ...signEnvelopeBytes(payload, k.ed.privateKey, k.ml.privateKey) };
  swapped.mldsa_signature_b64 = swapped.signature_b64;
  assert.throws(() => verifyEnvelopeSignatures(swapped, pinnedKeySpec(k.edB64, k.mlB64)), /ML-DSA-44/);
  // An Ed25519-sized key where the ML-DSA-44 key belongs is refused, not accepted.
  assert.throws(() => verifyEnvelopeSignatures(swapped, pinnedKeySpec(k.edB64, k.edB64)), /ML-DSA-44 public key/);
  // The ML-DSA signature covers the domain: a signature over the bare payload fails.
  const bare = { ...swapped, mldsa_signature_b64: signEnvelopeBytes(mldsaMessage(Buffer.alloc(0)), k.ed.privateKey, k.ml.privateKey).mldsa_signature_b64 };
  assert.throws(() => verifyEnvelopeSignatures(bare, pinnedKeySpec(k.edB64, k.mlB64)), /ML-DSA-44/);
});

test("the revocation list carries the same dual signature", () => {
  const k = keys();
  const payload = Buffer.from(JSON.stringify({ version: 1, type: REVOCATION_TYPE, seq: 3, issued_at: 1000, expires_at: 2000, revoked: [] }));
  const env = signEnvelopeBytes(payload, k.ed.privateKey, k.ml.privateKey);
  assert.equal(verifyRevocations(JSON.stringify(env), pinnedKeySpec(k.edB64, k.mlB64), 1500, 0).seq, 3);
  const old = signEnvelopeBytes(payload, k.ed.privateKey);
  assert.throws(() => verifyRevocations(JSON.stringify(old), pinnedKeySpec(k.edB64, k.mlB64), 1500, 0), RevocationRejected);
});

test("the signer refuses a key that is not ML-DSA-44", () => {
  const k = keys();
  assert.throws(() => signEnvelopeBytes(Buffer.from("x"), k.ed.privateKey, k.ed.privateKey), /not ml-dsa-44/);
});

test("the committed Node-signed fixture still verifies here", () => {
  const f = JSON.parse(readFileSync(FIXTURE, "utf8"));
  verifyEnvelopeSignatures(f.envelope, f.spec);
  verifyEnvelopeSignatures(f.envelope, f.spec.split("+mldsa44:")[0]);
});

if (process.argv.includes("--write-fixture")) {
  const k = keys();
  const env = signEnvelopeBytes(directoryPayload(4102444800), k.ed.privateKey, k.ml.privateKey);
  writeFileSync(FIXTURE, JSON.stringify({ about: "Signed by infra/relay-hydra/reconciler/envelope.mjs (node:crypto); verified by pollis-relay/tests/envelope_interop.rs (#2308). Throwaway keys.", spec: pinnedKeySpec(k.edB64, k.mlB64), envelope: env }, null, 2) + "\n");
}
