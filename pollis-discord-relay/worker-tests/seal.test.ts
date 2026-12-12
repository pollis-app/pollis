// `pollis-ingest-seal-v1` (#1180): the relay seals what only the group's members can open. The
// Rust side (`pollis-core/src/commands/discord_move/seal.rs`) opens `seal_vector.b64`, sealed by
// this code to the fixed test key below; `VECTOR_OUT=<path> node --test …` writes a fresh one.

import { test } from "node:test";
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";

import { aad, base64, PUBLIC_KEY_LEN, sealRecord, type RecordFields } from "../worker/seal.ts";

/** The test key's public half: X25519 from 32 × 0x11, ML-KEM-768 from the seed 64 × 0x22. */
export async function testPublicKey(): Promise<Uint8Array> {
  const d = new Uint8Array(32).fill(0x11);
  // Web Crypto takes a raw X25519 private key only wrapped (PKCS#8); its public half comes back as a JWK.
  const pkcs8 = new Uint8Array([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20, ...d]);
  const priv = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "X25519" }, true, ["deriveBits"]);
  const out = (await crypto.subtle.exportKey("jwk", priv)) as { x: string };
  const x = Uint8Array.from(atob(out.x.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
  const { publicKey } = ml_kem768.keygen(new Uint8Array(64).fill(0x22));
  const pk = new Uint8Array(PUBLIC_KEY_LEN);
  pk.set(x);
  pk.set(publicKey, 32);
  return pk;
}

const FIELDS: RecordFields = {
  group_id: "01JGROUP",
  record_id: "01JRECORD",
  conversation_id: "01JCHANNEL",
  kind: "message",
  target_id: null,
  quiet: true,
  sent_at_ms: 1_600_000_000_000,
};

test("a sealed record has the pinned layout and a fresh ephemeral key each time", async () => {
  const pk = await testPublicKey();
  const plain = new TextEncoder().encode('{"v":1,"content":"hello from discord"}');
  const a = await sealRecord(pk, 1, FIELDS, plain);
  const b = await sealRecord(pk, 1, FIELDS, plain);
  assert.equal(a[0], 1);
  assert.equal(a.length, 1 + 32 + 1088 + 12 + plain.length + 16);
  assert.notDeepEqual(a.slice(1, 33), b.slice(1, 33));
  if (process.env.VECTOR_OUT) {
    writeFileSync(process.env.VECTOR_OUT, base64(a));
  }
});

test("the associated data names every clear field", () => {
  const text = new TextDecoder().decode(aad({ ...FIELDS, kind: "edit", target_id: "01JT", quiet: false }));
  assert.equal(text, "pollis-ingest-record-v1\u000001JGROUP\u000001JRECORD\u000001JCHANNEL\u0000edit\u000001JT\u00000\u00001600000000000");
});

test("a key of the wrong length is refused", async () => {
  await assert.rejects(sealRecord(new Uint8Array(32), 1, FIELDS, new Uint8Array(1)));
});
