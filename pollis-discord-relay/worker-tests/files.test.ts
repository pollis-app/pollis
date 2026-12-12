// Imported files (#1180) seal exactly as the apps seal a shared object (#2109), so global dedup
// holds across relay uploads and app uploads: the ids below are `pollis-core`'s pinned vectors
// (`commands/r2/media_crypto.rs`, `VECTORS`) for the same plaintexts.

import { test } from "node:test";
import assert from "node:assert/strict";

import { CHUNK, sealFile } from "../worker/files.ts";

function data(n: number): Uint8Array {
  const out = new Uint8Array(n);
  for (let i = 0; i < n; i++) {
    out[i] = ((i % 251) ^ (i >> 16)) & 0xff;
  }
  return out;
}

const VECTORS: [number, string][] = [
  [1, "v2-001d84d458443a1716af01cc00331cac309b4c210fa8108e54a9c3f01edf5904"],
  [31, "v2-d8955a01ca23614550f40d648125b773e280f2af43e3a6d6566ad569122034b9"],
  [CHUNK + 1, "v2-f3a0575dd93384f44b69b53e845477317630ae0d7ea53b853f9eeca37d1d4dbe"],
  [2 * CHUNK, "v2-97cfe14fbbd12fef54a61ebb532e44a968585a27e09a883dac2d217d9c73a71c"],
];

test("the relay's shared objects are the apps' shared objects", async () => {
  for (const [n, id] of VECTORS) {
    const sealed = await sealFile(data(n));
    assert.equal(sealed.id, id, `plaintext of ${n} bytes`);
    assert.equal(sealed.ciphertext.length, n + Math.ceil(n / CHUNK) * 16);
  }
});

test("the id is not the key: two different files never share an id, the same file always does", async () => {
  const a = await sealFile(new TextEncoder().encode("one"));
  const b = await sealFile(new TextEncoder().encode("two"));
  const a2 = await sealFile(new TextEncoder().encode("one"));
  assert.notEqual(a.id, b.id);
  assert.equal(a.id, a2.id);
  assert.notEqual(a.id.slice(3), a.sha256, "the id hashes the ciphertext, not the plaintext");
});
