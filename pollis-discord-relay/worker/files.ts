// Imported files (#1180): the relay downloads each attachment from Discord's CDN while its
// signed link is valid, seals it exactly as the apps seal a shared object (#2109) and stores it
// through the DS as the group's ingest writer. Global dedup holds: identical files seal to one
// object, which is uploaded only when the DS has none.
//
//   h      = SHA-256(plaintext), carried only inside the sealed record
//   key    = HKDF-SHA256(salt "pollis-shared-file-v2", ikm h, info "pollis-file-key-v2")
//   nonce  = HKDF-SHA256(salt "pollis-shared-file-v2", ikm h, info "pollis-file-nonce-v2") (12 bytes)
//   chunks = 4 MiB of plaintext each, AES-256-GCM, nonce = base nonce XOR the chunk index (u32 LE)
//   id     = "v2-" ‖ hex(SHA-256(ciphertext))
//
// Key derivation is not id derivation: the id is a hash of ciphertext and yields no key.
// Pinned by `pollis-core/src/commands/r2/media_crypto.rs` (`VECTORS`) and
// `worker-tests/files.test.ts`.

import { dsPost } from "./ds.ts";
import { type Env } from "./env.ts";
import { testFile, testSigninOn } from "./testsignin.ts";

export const CHUNK = 4 * 1024 * 1024;
const SALT = new TextEncoder().encode("pollis-shared-file-v2");
/** The largest file the relay brings over; bigger ones are named in the message instead. */
export const MAX_FILE_BYTES = 25 * 1024 * 1024;

function hex(bytes: Uint8Array): string {
  return [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function hkdf(ikm: Uint8Array, info: string, bytes: number): Promise<Uint8Array> {
  const k = await crypto.subtle.importKey("raw", ikm, "HKDF", false, ["deriveBits"]);
  return new Uint8Array(
    await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt: SALT, info: new TextEncoder().encode(info) }, k, bytes * 8),
  );
}

export interface SealedFile {
  id: string;
  sha256: string;
  ciphertext: Uint8Array;
}

/** Seal `plain` as a shared object. */
export async function sealFile(plain: Uint8Array): Promise<SealedFile> {
  const h = new Uint8Array(await crypto.subtle.digest("SHA-256", plain));
  const keyBytes = await hkdf(h, "pollis-file-key-v2", 32);
  const base = await hkdf(h, "pollis-file-nonce-v2", 12);
  const key = await crypto.subtle.importKey("raw", keyBytes, { name: "AES-GCM" }, false, ["encrypt"]);
  const chunks = Math.ceil(plain.length / CHUNK);
  const out = new Uint8Array(plain.length + chunks * 16);
  for (let i = 0; i < chunks; i++) {
    const nonce = base.slice();
    nonce[0] ^= i & 0xff;
    nonce[1] ^= (i >>> 8) & 0xff;
    nonce[2] ^= (i >>> 16) & 0xff;
    nonce[3] ^= (i >>> 24) & 0xff;
    const part = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv: nonce }, key, plain.subarray(i * CHUNK, (i + 1) * CHUNK)));
    out.set(part, i * (CHUNK + 16));
  }
  const id = "v2-" + hex(new Uint8Array(await crypto.subtle.digest("SHA-256", out)));
  return { id, sha256: hex(h), ciphertext: out };
}

/** The file reference an imported message carries for a stored file. */
export interface FileRef {
  id: string;
  sha256: string;
  name: string;
  size: number;
  content_type: string | null;
  width?: number;
  height?: number;
}

export type StoreOutcome = { kind: "stored"; uploaded: boolean } | { kind: "failed" } | { kind: "stale" };

/**
 * Store a sealed file through the DS: claim it (which holds it until the record referencing it
 * lands); PUT and register the bytes only when the DS has none.
 */
export async function storeFile(env: Env, groupId: string, writer: string, f: SealedFile): Promise<StoreOutcome> {
  for (let attempt = 0; attempt < 4; attempt++) {
    const claim = await dsPost(env, "/v1/relay/attachments/claim", { group_id: groupId, content_hash: f.id, size: f.ciphertext.length }, writer);
    if (claim.status === 401 || claim.status === 409) {
      return { kind: "stale" };
    }
    if (claim.status !== 200) {
      return { kind: "failed" };
    }
    const status = claim.body.status;
    if (status === "stored") {
      return { kind: "stored", uploaded: false };
    }
    if (status === "removed") {
      return { kind: "failed" };
    }
    if (status === "upload" && typeof claim.body.put_url === "string") {
      const headers = new Headers({ "content-type": "application/octet-stream" });
      for (const pair of (claim.body.put_headers as [string, string][] | undefined) ?? []) {
        headers.set(pair[0], pair[1]);
      }
      const put = env.FILE_FETCH ?? ((r: Request) => fetch(r));
      try {
        const res = await put(new Request(claim.body.put_url, { method: "PUT", headers, body: f.ciphertext }));
        // 412: a racing uploader stored the same bytes first.
        if (!res.ok && res.status !== 412) {
          return { kind: "failed" };
        }
      } catch {
        return { kind: "failed" };
      }
      const reg = await dsPost(env, "/v1/relay/attachments/register", { group_id: groupId, content_hash: f.id }, writer);
      if (reg.status === 200) {
        return { kind: "stored", uploaded: true };
      }
    }
    // Busy (being deleted), or registration raced a delete: ask again.
  }
  return { kind: "failed" };
}

/**
 * Download one attachment from Discord's CDN, bounded.
 *
 * `redirect: "manual"`, never `"error"`: Cloudflare's runtime refuses `"error"` when the
 * Request is built. It threw before any download, so every real file was named missing
 * (#2545); Node accepts it, which is why the Node tests never saw it. A redirect is not
 * followed and counts as a failed download, like any non-2xx answer: the link is Discord's
 * own signed CDN URL, which answers directly.
 */
export async function download(env: Env, url: string, size: number): Promise<Downloaded> {
  if (size > MAX_FILE_BYTES) {
    return { kind: "too_large" };
  }
  const test = testSigninOn(env) ? testFile(url) : null;
  if (test) {
    return { kind: "ok", bytes: test };
  }
  const get = env.FILE_FETCH ?? ((r: Request) => fetch(r));
  let res: Response;
  try {
    res = await get(new Request(url, { method: "GET", redirect: "manual" }));
  } catch {
    return { kind: "download_network" };
  }
  if (res.status < 200 || res.status >= 300) {
    await res.body?.cancel();
    return { kind: statusOutcome(res.status) };
  }
  // Refused before reading when the length says it is too large, and read no further than
  // the cap when it does not say.
  const declared = Number(res.headers.get("content-length") ?? "NaN");
  if (Number.isFinite(declared) && declared > MAX_FILE_BYTES) {
    await res.body?.cancel();
    return { kind: "too_large" };
  }
  try {
    const reader = res.body?.getReader();
    if (!reader) {
      return { kind: "ok", bytes: new Uint8Array(0) };
    }
    const parts: Uint8Array[] = [];
    let total = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) {
        break;
      }
      total += value.length;
      if (total > MAX_FILE_BYTES) {
        await reader.cancel();
        return { kind: "too_large" };
      }
      parts.push(value);
    }
    const bytes = new Uint8Array(total);
    let at = 0;
    for (const p of parts) {
      bytes.set(p, at);
      at += p.length;
    }
    return { kind: "ok", bytes };
  } catch {
    return { kind: "download_network" };
  }
}

/**
 * What became of one attachment (#2545): counted per move and over all moves, never with a
 * name, an id or a link.
 */
export const FILE_OUTCOME_KINDS = [
  "brought",
  "too_large",
  "no_link",
  "download_3xx",
  "download_4xx",
  "download_5xx",
  "download_network",
  "upload_failed",
] as const;
export type FileOutcome = (typeof FILE_OUTCOME_KINDS)[number];
export type FileOutcomes = Partial<Record<FileOutcome, number>>;

export type Downloaded =
  | { kind: "ok"; bytes: Uint8Array }
  | { kind: "too_large" | "download_3xx" | "download_4xx" | "download_5xx" | "download_network" };

/** The outcome a non-2xx answer's status names. */
export function statusOutcome(status: number): "download_3xx" | "download_4xx" | "download_5xx" {
  if (status >= 300 && status < 400) {
    return "download_3xx";
  }
  return status >= 500 ? "download_5xx" : "download_4xx";
}
