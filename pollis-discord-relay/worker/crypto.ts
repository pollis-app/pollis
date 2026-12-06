// Small crypto and encoding helpers (Web Crypto only, so the same code runs in workerd and Node).

const B32 = "abcdefghijklmnopqrstuvwxyz234567";

export function base64url(bytes: Uint8Array): string {
  let bin = "";
  for (const b of bytes) {
    bin += String.fromCharCode(b);
  }
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function base32(bytes: Uint8Array): string {
  let out = "";
  let bits = 0;
  let value = 0;
  for (const b of bytes) {
    value = (value << 8) | b;
    bits += 8;
    while (bits >= 5) {
      out += B32[(value >>> (bits - 5)) & 31];
      bits -= 5;
    }
  }
  if (bits > 0) {
    out += B32[(value << (5 - bits)) & 31];
  }
  return out;
}

export function randomBytes(n: number): Uint8Array {
  const out = new Uint8Array(n);
  crypto.getRandomValues(out);
  return out;
}

/** 26 characters of lowercase base32 (130 bits; 17 random bytes, truncated). */
export function randomId(): string {
  return base32(randomBytes(17)).slice(0, 26);
}

export async function sha256(text: string): Promise<Uint8Array> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return new Uint8Array(digest);
}

export async function sha256b64url(text: string): Promise<string> {
  return base64url(await sha256(text));
}

/** Constant-time string comparison (the length is not secret: both sides are fixed-size hashes). */
export function timingSafeEqual(a: string, b: string): boolean {
  const x = new TextEncoder().encode(a);
  const y = new TextEncoder().encode(b);
  let diff = x.length ^ y.length;
  const n = Math.max(x.length, y.length);
  for (let i = 0; i < n; i++) {
    diff |= (x[i] ?? 0) ^ (y[i] ?? 0);
  }
  return diff === 0;
}

/** An installation secret: `prs_` + 43 chars of base64url (32 random bytes). */
export function newInstallationSecret(): string {
  return "prs_" + base64url(randomBytes(32));
}

export const SECRET_RE = /^prs_[A-Za-z0-9_-]{43}$/;

/**
 * The installation id is derived from the secret, so a request carrying only
 * `Authorization: Bearer <secret>` can be routed to its Installation object. A domain-separated
 * hash, so the id (which travels in the OAuth `state`) reveals nothing about the stored
 * SHA-256(secret). 26 chars of base32.
 */
export async function installationIdFor(secret: string): Promise<string> {
  return base32(await sha256("pollis-discord-relay/installation-id\0" + secret)).slice(0, 26);
}

export const ID_RE = /^[a-z2-7]{26}$/;
export const CHALLENGE_RE = /^[A-Za-z0-9_-]{43}$/;
