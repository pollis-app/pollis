/* scripts/apk/lib.ts (#2470): the sideload APK's signature-free payload and its transparency leaves. */

import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";

import { APK_ABIS, apkPayload, apkRecords, apkReleaseBase } from "../scripts/apk/lib.ts";
import { mergeRecords } from "../scripts/ota/lib.ts";

const sha = (b: Buffer): string => createHash("sha256").update(b).digest("hex");

// A stored-entry zip, the shape apksigner signs: entries, central directory, end record.
function zip(entries: { name: string; data: string }[]): Buffer {
  const locals: Buffer[] = [];
  const central: Buffer[] = [];
  let offset = 0;
  for (const e of entries) {
    const name = Buffer.from(e.name, "utf8");
    const data = Buffer.from(e.data, "utf8");
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    locals.push(local, name, data);
    const cd = Buffer.alloc(46);
    cd.writeUInt32LE(0x02014b50, 0);
    cd.writeUInt32LE(data.length, 20);
    cd.writeUInt32LE(data.length, 24);
    cd.writeUInt16LE(name.length, 28);
    cd.writeUInt32LE(offset, 42);
    central.push(cd, name);
    offset += 30 + name.length + data.length;
  }
  const cdBytes = Buffer.concat(central);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cdBytes.length, 12);
  eocd.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, cdBytes, eocd]);
}

// What apksigner does to it: an APK Signing Block before the central directory, after
// `pad` bytes it may add to page-align the block (zeros, unless a test says otherwise).
function sign(unsigned: Buffer, signature = "signature bytes", pad = Buffer.alloc(0)): Buffer {
  const eocd = unsigned.length - 22;
  const cdOffset = unsigned.readUInt32LE(eocd + 16);
  const pairs = Buffer.from(signature, "utf8");
  const size = BigInt(pairs.length + 8 + 16);
  const head = Buffer.alloc(8);
  head.writeBigUInt64LE(size);
  const block = Buffer.concat([pad, head, pairs, head, Buffer.from("APK Sig Block 42", "latin1")]);
  const end = Buffer.from(unsigned.subarray(eocd));
  end.writeUInt32LE(cdOffset + block.length, 16);
  return Buffer.concat([unsigned.subarray(0, cdOffset), block, unsigned.subarray(cdOffset, eocd), end]);
}

const unsigned = zip([
  { name: "AndroidManifest.xml", data: "manifest" },
  { name: "lib/arm64-v8a/libpollis-native.so", data: "core" },
]);

test("the payload is exactly the zip the signer was given", () => {
  assert.deepEqual(apkPayload(sign(unsigned)), unsigned);
});

test("two signatures over the same zip give the same payload, alignment padding or not", () => {
  const a = sha(apkPayload(sign(unsigned, "one")));
  assert.equal(a, sha(apkPayload(sign(unsigned, "another signature"))));
  assert.equal(a, sha(apkPayload(sign(unsigned, "page-aligned", Buffer.alloc(3416)))));
  assert.throws(() => apkPayload(sign(unsigned, "x", Buffer.from("junk"))), /unexpected bytes/);
});

test("refuses an unsigned zip, a JAR-signed one and a malformed block", () => {
  assert.throws(() => apkPayload(unsigned), /no APK Signing Block/);
  const jar = sign(zip([{ name: "META-INF/CERT.RSA", data: "x" }]));
  assert.throws(() => apkPayload(jar), /JAR \(v1\) signature/);
  const bad = Buffer.from(sign(unsigned));
  const cdOffset = bad.readUInt32LE(bad.length - 22 + 16);
  bad.writeBigUInt64LE(1n, cdOffset - 24);
  assert.throws(() => apkPayload(bad), /malformed APK Signing Block|disagree/);
  assert.throws(() => apkPayload(Buffer.from("not a zip at all, nothing here")), /not a zip/);
});

const toolchain = { rustc: "1.95.0", node: "22.12.0", pnpm: "10.25.0", runner_image: "ubuntu24@20261201.1" };
const commit = "a".repeat(40);
const apks = APK_ABIS.map((abi, i) => ({
  abi,
  name: `pollis-v1.0.47-android-${abi}.apk`,
  bytes: sign(unsigned, `sig ${i}`),
}));

test("each APK is a payload leaf then a signed leaf bound to it", () => {
  const records = apkRecords({ tag: "mobile-v1.0.47", commit, sourceDateEpoch: 1, toolchain, apks });
  assert.equal(records.length, 6);
  records.forEach((r, i) => {
    const apk = apks[Math.floor(i / 2)];
    assert.equal(r.release_tag, "mobile-v1.0.47");
    assert.equal(r.platform, "android");
    assert.equal(r.arch, apk.abi);
    assert.equal(r.bundle, "apk");
    assert.equal(r.layer, i % 2 === 0 ? "payload" : "signed");
    assert.equal(r.payload_sha256, sha(unsigned));
    assert.equal(r.artifact_sha256, i % 2 === 0 ? sha(unsigned) : sha(apk.bytes));
    assert.equal(r.provenance_uri, `cdn.pollis.com/releases/android/v1.0.47/${apk.name}.intoto.jsonl`);
    assert.equal(r.toolchain.source_date_epoch, 1);
  });
  // The frozen leaf encoding's field order (verifiable-log-builder/src/binaries.rs).
  assert.deepEqual(Object.keys(records[0]), [
    "release_tag", "commit", "platform", "arch", "bundle", "artifact_name", "layer",
    "payload_sha256", "artifact_sha256", "toolchain", "provenance_uri",
  ]);
  assert.deepEqual(Object.keys(records[0].toolchain), ["rustc", "node", "pnpm", "runner_image", "source_date_epoch"]);
});

test("refuses a wrong tag, commit, recipe or ABI set", () => {
  assert.throws(() => apkReleaseBase("v1.0.47"), /not a mobile release tag/);
  assert.throws(() => apkRecords({ tag: "mobile-v1.0.47", commit: "abc", sourceDateEpoch: 1, toolchain, apks }), /40-hex/);
  assert.throws(
    () => apkRecords({ tag: "mobile-v1.0.47", commit, sourceDateEpoch: 1, toolchain: { ...toolchain, rustc: "unknown" }, apks }),
    /toolchain.rustc/,
  );
  assert.throws(
    () => apkRecords({ tag: "mobile-v1.0.47", commit, sourceDateEpoch: 1, toolchain, apks: apks.slice(1) }),
    /one APK per ABI/,
  );
});

test("a re-run with the same leaves appends nothing; with different bytes it is refused", () => {
  const records = apkRecords({ tag: "mobile-v1.0.47", commit, sourceDateEpoch: 1, toolchain, apks });
  const logged = mergeRecords([], records) ?? [];
  assert.equal(mergeRecords(logged, records), null);
  const rebuilt = apkRecords({
    tag: "mobile-v1.0.47",
    commit,
    sourceDateEpoch: 1,
    toolchain,
    apks: apks.map((a) => ({ ...a, bytes: sign(unsigned, "rebuilt") })),
  });
  assert.throws(() => mergeRecords(logged, rebuilt), /already logged with different leaves/);
});
