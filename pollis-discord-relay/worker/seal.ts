// `pollis-ingest-seal-v1` (#1180): every record the relay writes is sealed to the group's newest
// ingest public key (X25519 ‖ ML-KEM-768). The relay holds no private key and can open nothing it
// wrote. The format is pinned in `pollis-core/src/commands/discord_move/seal.rs`; the two share a
// test vector (`worker-tests/seal.test.ts`).
//
//   sealed = 0x01 ‖ eph X25519 public (32) ‖ ML-KEM-768 ciphertext (1088) ‖ nonce (12) ‖ AES-256-GCM
//   k      = HKDF-SHA256(salt = DOMAIN, ikm = ss_kem ‖ ss_x,
//                        info = DOMAIN ‖ 0 ‖ key id (u64 BE) ‖ group ‖ 0 ‖ SHA-256(eph ‖ kem ct ‖ recipient key))
//   aad    = AAD_DOMAIN ‖ (0 ‖ field)… over group, record id, conversation, kind, target, quiet, sent_at_ms

import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";

export const DOMAIN = "pollis-ingest-seal-v1";
export const AAD_DOMAIN = "pollis-ingest-record-v1";
export const X25519_LEN = 32;
export const MLKEM_PUB_LEN = 1184;
export const PUBLIC_KEY_LEN = X25519_LEN + MLKEM_PUB_LEN;

export interface RecordFields {
  group_id: string;
  record_id: string;
  conversation_id: string;
  kind: "message" | "edit" | "delete" | "pin" | "reactions";
  target_id: string | null;
  quiet: boolean;
  sent_at_ms: number;
}

const enc = new TextEncoder();

function concat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export function aad(f: RecordFields): Uint8Array {
  const parts: Uint8Array[] = [enc.encode(AAD_DOMAIN)];
  for (const field of [
    f.group_id,
    f.record_id,
    f.conversation_id,
    f.kind,
    f.target_id ?? "",
    f.quiet ? "1" : "0",
    String(f.sent_at_ms),
  ]) {
    parts.push(new Uint8Array([0]), enc.encode(field));
  }
  return concat(...parts);
}

function u64be(n: number): Uint8Array {
  const out = new Uint8Array(8);
  new DataView(out.buffer).setBigUint64(0, BigInt(n));
  return out;
}

async function deriveKey(
  shared: Uint8Array,
  keyId: number,
  groupId: string,
  eph: Uint8Array,
  kemCt: Uint8Array,
  recipient: Uint8Array,
): Promise<CryptoKey> {
  // Web Crypto caps HKDF's info at 1024 bytes, so the transcript enters as its SHA-256.
  const transcript = new Uint8Array(await crypto.subtle.digest("SHA-256", concat(eph, kemCt, recipient)));
  const info = concat(enc.encode(DOMAIN), new Uint8Array([0]), u64be(keyId), enc.encode(groupId), new Uint8Array([0]), transcript);
  const ikm = await crypto.subtle.importKey("raw", shared, "HKDF", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt: enc.encode(DOMAIN), info }, ikm, 256);
  return crypto.subtle.importKey("raw", bits, { name: "AES-GCM" }, false, ["encrypt"]);
}

/** Seal `plain` to `publicKey` (ingest key `keyId`), binding every clear field in `f`. */
export async function sealRecord(publicKey: Uint8Array, keyId: number, f: RecordFields, plain: Uint8Array): Promise<Uint8Array> {
  if (publicKey.length !== PUBLIC_KEY_LEN) {
    throw new Error("ingest public key has the wrong length");
  }
  const xPub = publicKey.slice(0, X25519_LEN);
  const kemPub = publicKey.slice(X25519_LEN);
  const { cipherText: kemCt, sharedSecret: ssKem } = ml_kem768.encapsulate(kemPub);

  const eph = (await crypto.subtle.generateKey({ name: "X25519" }, true, ["deriveBits"])) as CryptoKeyPair;
  const ephPub = new Uint8Array((await crypto.subtle.exportKey("raw", eph.publicKey)) as ArrayBuffer);
  const peer = await crypto.subtle.importKey("raw", xPub, { name: "X25519" }, false, []);
  const ssX = new Uint8Array(await crypto.subtle.deriveBits({ name: "X25519", public: peer } as unknown as Parameters<typeof crypto.subtle.deriveBits>[0], eph.privateKey, 256));
  if (ssX.every((b) => b === 0)) {
    throw new Error("non-contributory key agreement");
  }
  const key = await deriveKey(concat(ssKem, ssX), keyId, f.group_id, ephPub, kemCt, publicKey);
  ssKem.fill(0);
  ssX.fill(0);
  const nonce = new Uint8Array(12);
  crypto.getRandomValues(nonce);
  const ct = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv: nonce, additionalData: aad(f) }, key, plain));
  return concat(new Uint8Array([1]), ephPub, kemCt, nonce, ct);
}

export function base64(bytes: Uint8Array): string {
  let bin = "";
  for (const b of bytes) {
    bin += String.fromCharCode(b);
  }
  return btoa(bin);
}

export function fromBase64(s: string): Uint8Array {
  return Uint8Array.from(atob(s), (c) => c.charCodeAt(0));
}
