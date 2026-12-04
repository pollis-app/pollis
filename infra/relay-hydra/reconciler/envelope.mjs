// The signed envelope shared by the relay directory and the revocation list (#616 §3, #2308).
// JS mirror of pollis-relay/src/envelope.rs; test/envelope.test.mjs pins the two to one format.
// Lives in reconciler/ because the Lambda zip is that directory alone; lib/envelope.mjs re-exports it.
//
// { payload_b64, signature_b64, mldsa_signature_b64? }: Ed25519 over the payload bytes, and
// ML-DSA-44 (FIPS 204, empty context) over MLDSA_DOMAIN ‖ the same bytes. A verifier whose pinned
// key spec includes an ML-DSA-44 key requires both; one that pins only Ed25519 ignores the extra
// field. Spec: "<ed25519 b64>" or "<ed25519 b64>+mldsa44:<ml-dsa-44 raw b64>".
//
// ML-DSA needs Node 24.7+ (node:crypto `ml-dsa-44`); signing with it fails loudly on an older Node.

import { createPublicKey, sign, verify } from "node:crypto";

export const MLDSA_DOMAIN = Buffer.from("pollis-relay-envelope-mldsa44-v1\0", "utf8");
export const MLDSA_SPEC_SEPARATOR = "+mldsa44:";
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");
// SPKI DER prefix for an ML-DSA-44 public key (id-ml-dsa-44, 2.16.840.1.101.3.4.3.17); 1312 raw bytes follow.
const MLDSA44_SPKI_PREFIX = Buffer.from("30820532300b06096086480165030403110382052100", "hex");
export const MLDSA44_PUB_LEN = 1312;

export class EnvelopeRejected extends Error {}

export function ed25519KeyFromRaw(raw) {
  if (raw.length !== 32) {
    throw new EnvelopeRejected(`expected 32-byte Ed25519 public key, got ${raw.length}`);
  }
  return createPublicKey({ key: Buffer.concat([ED25519_SPKI_PREFIX, raw]), format: "der", type: "spki" });
}

export function mldsa44KeyFromRaw(raw) {
  if (raw.length !== MLDSA44_PUB_LEN) {
    throw new EnvelopeRejected(`expected ${MLDSA44_PUB_LEN}-byte ML-DSA-44 public key, got ${raw.length}`);
  }
  return createPublicKey({ key: Buffer.concat([MLDSA44_SPKI_PREFIX, raw]), format: "der", type: "spki" });
}

// The raw ML-DSA-44 public key of a KeyObject (what clients pin).
export function mldsa44RawFromKey(publicKey) {
  const der = publicKey.export({ format: "der", type: "spki" });
  if (der.length !== MLDSA44_SPKI_PREFIX.length + MLDSA44_PUB_LEN || !der.subarray(0, MLDSA44_SPKI_PREFIX.length).equals(MLDSA44_SPKI_PREFIX)) {
    throw new Error("not an ML-DSA-44 public key");
  }
  return der.subarray(MLDSA44_SPKI_PREFIX.length);
}

export function pinnedKeySpec(ed25519B64, mldsa44B64) {
  const ml = (mldsa44B64 ?? "").trim();
  return ml ? `${ed25519B64.trim()}${MLDSA_SPEC_SEPARATOR}${ml}` : ed25519B64.trim();
}

export function mldsaMessage(payloadBytes) {
  return Buffer.concat([MLDSA_DOMAIN, payloadBytes]);
}

// Sign payload bytes into an envelope. `mldsaPrivateKey` is optional (absent: Ed25519 only, the
// pre-#2308 shape).
export function signEnvelopeBytes(payloadBytes, ed25519PrivateKey, mldsaPrivateKey) {
  const envelope = {
    payload_b64: payloadBytes.toString("base64"),
    signature_b64: sign(null, payloadBytes, ed25519PrivateKey).toString("base64"),
  };
  if (mldsaPrivateKey) {
    if (mldsaPrivateKey.asymmetricKeyType !== "ml-dsa-44") {
      throw new Error(`the ML-DSA signing key is ${mldsaPrivateKey.asymmetricKeyType}, not ml-dsa-44`);
    }
    envelope.mldsa_signature_b64 = sign(null, mldsaMessage(payloadBytes), mldsaPrivateKey).toString("base64");
  }
  return envelope;
}

// Verify the signatures (never the payload's meaning) and return the payload bytes.
export function verifyEnvelopeSignatures(envelope, pinnedSpec) {
  if (typeof envelope.payload_b64 !== "string" || typeof envelope.signature_b64 !== "string") {
    throw new EnvelopeRejected("envelope missing payload_b64/signature_b64");
  }
  const [edB64, mlB64] = pinnedSpec.trim().split(MLDSA_SPEC_SEPARATOR);
  const payloadBytes = Buffer.from(envelope.payload_b64, "base64");
  const signature = Buffer.from(envelope.signature_b64, "base64");
  if (!verify(null, payloadBytes, ed25519KeyFromRaw(Buffer.from(edB64, "base64")), signature)) {
    throw new EnvelopeRejected("bad signature");
  }
  if (mlB64 !== undefined) {
    const key = mldsa44KeyFromRaw(Buffer.from(mlB64, "base64"));
    if (typeof envelope.mldsa_signature_b64 !== "string") {
      throw new EnvelopeRejected("missing ML-DSA-44 signature");
    }
    let ok = false;
    try {
      ok = verify(null, mldsaMessage(payloadBytes), key, Buffer.from(envelope.mldsa_signature_b64, "base64"));
    } catch {
      ok = false;
    }
    if (!ok) {
      throw new EnvelopeRejected("bad ML-DSA-44 signature");
    }
  }
  return payloadBytes;
}
