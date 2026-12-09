// The sideload APK's binary-transparency leaves (#2470). ONLY `node:` built-ins: the
// publish job runs it from a bare checkout, like scripts/ota/lib.ts.

import { createHash } from "node:crypto";

import type { BinaryRecord } from "../ota/lib.ts";

// The three per-ABI APKs mobile-apk-release.yml builds, in the order it logs them.
export const APK_ABIS = ["arm64-v8a", "armeabi-v7a", "x86_64"] as const;
export type ApkAbi = (typeof APK_ABIS)[number];

const EOCD_SIG = 0x06054b50;
const CD_ENTRY_SIG = 0x02014b50;
const LOCAL_ENTRY_SIG = 0x04034b50;
const DATA_DESCRIPTOR_SIG = 0x08074b50;
const EOCD_MIN = 22;
const SIG_BLOCK_MAGIC = Buffer.from("APK Sig Block 42", "latin1");
// JAR (v1) signature files: their bytes are a signature, so an APK carrying them has no
// signature-free payload once the signing block is removed.
const JAR_SIGNATURE = /^META-INF\/[^/]+\.(SF|RSA|DSA|EC)$/i;

function sha256Hex(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function findEocd(apk: Buffer): number {
  const floor = Math.max(0, apk.length - EOCD_MIN - 0xffff);
  for (let i = apk.length - EOCD_MIN; i >= floor; i--) {
    if (apk.readUInt32LE(i) === EOCD_SIG && i + EOCD_MIN + apk.readUInt16LE(i + 20) === apk.length) {
      return i;
    }
  }
  throw new Error("not a zip: no end-of-central-directory record");
}

interface CdEntry {
  name: string;
  flags: number;
  compressedSize: number;
  localOffset: number;
}

// The central directory's entries.
function cdEntries(apk: Buffer, cdOffset: number, cdSize: number): CdEntry[] {
  const out: CdEntry[] = [];
  let p = cdOffset;
  while (p < cdOffset + cdSize) {
    if (apk.readUInt32LE(p) !== CD_ENTRY_SIG) {
      throw new Error(`malformed central directory at offset ${p}`);
    }
    const nameLen = apk.readUInt16LE(p + 28);
    const extraLen = apk.readUInt16LE(p + 30);
    const commentLen = apk.readUInt16LE(p + 32);
    out.push({
      name: apk.toString("utf8", p + 46, p + 46 + nameLen),
      flags: apk.readUInt16LE(p + 8),
      compressedSize: apk.readUInt32LE(p + 20),
      localOffset: apk.readUInt32LE(p + 42),
    });
    p += 46 + nameLen + extraLen + commentLen;
  }
  return out;
}

// Where the last entry's record (header, data and any data descriptor) ends.
function entriesEnd(apk: Buffer, entries: CdEntry[]): number {
  if (entries.length === 0) {
    return 0;
  }
  const last = entries.reduce((a, b) => (b.localOffset > a.localOffset ? b : a));
  if (apk.readUInt32LE(last.localOffset) !== LOCAL_ENTRY_SIG) {
    throw new Error(`malformed local header for ${last.name}`);
  }
  let end =
    last.localOffset +
    30 +
    apk.readUInt16LE(last.localOffset + 26) +
    apk.readUInt16LE(last.localOffset + 28) +
    last.compressedSize;
  // Bit 3: a data descriptor follows the data (crc, sizes), optionally signed.
  if (last.flags & 0x8) {
    end += apk.readUInt32LE(end) === DATA_DESCRIPTOR_SIG ? 16 : 12;
  }
  return end;
}

// The APK's signature-free payload: the shipped file with its APK Signing Block (the v2+
// signatures, inserted between the entries and the central directory) removed, along with
// any zero padding a signer put before it to page-align it, and the end-of-central-directory
// offset pointed back at the central directory. Every entry, the central directory and its
// end record are byte-for-byte the shipped ones, so anyone holding the published APK can
// recompute it, and two signatures over the same entries give the same payload.
export function apkPayload(apk: Buffer): Buffer {
  const eocd = findEocd(apk);
  const cdSize = apk.readUInt32LE(eocd + 12);
  const cdOffset = apk.readUInt32LE(eocd + 16);
  if (cdOffset === 0xffffffff || cdOffset + cdSize !== eocd) {
    throw new Error("unsupported zip layout (zip64, or data between the central directory and its end record)");
  }
  const entries = cdEntries(apk, cdOffset, cdSize);
  const jar = entries.map((e) => e.name).filter((n) => JAR_SIGNATURE.test(n));
  if (jar.length > 0) {
    throw new Error(`APK carries a JAR (v1) signature (${jar.join(", ")}), so it has no signature-free payload`);
  }
  if (cdOffset < 32 || !apk.subarray(cdOffset - 16, cdOffset).equals(SIG_BLOCK_MAGIC)) {
    throw new Error("APK has no APK Signing Block (is it signed with scheme v2 or later?)");
  }
  const size = apk.readBigUInt64LE(cdOffset - 24);
  const start = cdOffset - Number(size) - 8;
  if (start < 0 || apk.readBigUInt64LE(start) !== size) {
    throw new Error("malformed APK Signing Block (its two size fields disagree)");
  }
  const end = entriesEnd(apk, entries);
  if (end > start || apk.subarray(end, start).some((b) => b !== 0)) {
    throw new Error("unexpected bytes between the last entry and the APK Signing Block");
  }
  const eocdOut = Buffer.from(apk.subarray(eocd));
  eocdOut.writeUInt32LE(end, 16);
  return Buffer.concat([apk.subarray(0, end), apk.subarray(cdOffset, eocd), eocdOut]);
}

export interface ApkReleaseInput {
  // `mobile-v<version>`, the tag mobile-apk-release.yml releases from.
  tag: string;
  commit: string;
  sourceDateEpoch: number;
  // scripts/lib/attest-helpers.sh :: write_toolchain_manifest's output.
  toolchain: { rustc: string; node: string; pnpm: string; runner_image: string };
  apks: { abi: ApkAbi; name: string; bytes: Buffer }[];
}

// `cdn.pollis.com/releases/android/v<version>`, where the APKs and their provenance live.
export function apkReleaseBase(tag: string): string {
  const m = /^mobile-(v\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)$/.exec(tag);
  if (m === null) {
    throw new Error(`not a mobile release tag: ${tag}`);
  }
  return `cdn.pollis.com/releases/android/${m[1]}`;
}

// Two leaves per APK, the desktop installers' shape: a `payload` leaf over the
// signature-free payload, then a `signed` leaf over the shipped bytes bound to it by
// payload_sha256 (the tree refuses a `signed` leaf with no earlier payload). The
// `signed` artifact_sha256 is what `sha256sum` of the download, and the installed app
// hashing its own APK, both produce.
export function apkRecords(input: ApkReleaseInput): BinaryRecord[] {
  const base = apkReleaseBase(input.tag);
  if (!/^[0-9a-f]{40}$/.test(input.commit)) {
    throw new Error(`commit must be a 40-hex git sha, got ${input.commit}`);
  }
  for (const [k, v] of Object.entries(input.toolchain)) {
    if (!v || v === "unknown") {
      throw new Error(`toolchain.${k} is missing; a leaf is permanent, so it is not logged with a guessed recipe`);
    }
  }
  const abis = input.apks.map((a) => a.abi).join(",");
  if (abis !== APK_ABIS.join(",")) {
    throw new Error(`expected one APK per ABI in order ${APK_ABIS.join(",")}, got ${abis}`);
  }
  const toolchain = { ...input.toolchain, source_date_epoch: input.sourceDateEpoch };
  const records: BinaryRecord[] = [];
  for (const apk of input.apks) {
    const payload = sha256Hex(apkPayload(apk.bytes));
    const leaf = (layer: "payload" | "signed", artifact: string): BinaryRecord => ({
      release_tag: input.tag,
      commit: input.commit,
      platform: "android",
      arch: apk.abi,
      bundle: "apk",
      artifact_name: apk.name,
      layer,
      payload_sha256: payload,
      artifact_sha256: artifact,
      toolchain,
      provenance_uri: `${base}/${apk.name}.intoto.jsonl`,
    });
    records.push(leaf("payload", payload), leaf("signed", sha256Hex(apk.bytes)));
  }
  return records;
}
