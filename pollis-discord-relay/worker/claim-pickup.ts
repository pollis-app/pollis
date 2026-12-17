// `ClaimPickup` (#2545): one per claim nonce `n`, for a claim started with `ret=page-<h>`. Once
// Discord's step ends, the relay keeps the signed attestation (or the error) here for at most
// 15 minutes, and hands it over once, to whoever presents the pickup secret `p` with
// `SHA-256(p) = h`.
//
// `p` is derived on the device from the claim's secret `r` (`pollis-core`'s
// `discord_claim::pickup_secret`), so only the device that started the claim can collect,
// even when the sign-in itself ran in another browser, the Discord app, or on another device
// from a copied link (which carries `h`, never `p`). The relay never sees `r`, so the nonce
// stays blinded: what is kept is `n`, the attestation and `h`, no Pollis account or group,
// and it goes at pickup or after 15 minutes, whichever is first.

import { base64url } from "./crypto.ts";
import { type DoState, type Env, now } from "./env.ts";
import { json, opOf } from "./http.ts";

export const PICKUP_TTL_MS = 15 * 60 * 1000;
export const PICKUP_HASH_RE = /^[A-Za-z0-9_-]{43}$/;

interface Held {
  h: string;
  attestation: string | null;
  error: string | null;
  expires_at: number;
}

function fromBase64url(s: string): Uint8Array | null {
  if (!PICKUP_HASH_RE.test(s)) {
    return null;
  }
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/") + "=";
  try {
    return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}

/** `SHA-256(p)`, base64url: what the start link carries. */
export async function pickupHash(p: Uint8Array): Promise<string> {
  return base64url(new Uint8Array(await crypto.subtle.digest("SHA-256", p as Uint8Array<ArrayBuffer>)));
}

function sameString(a: string, b: string): boolean {
  if (a.length !== b.length) {
    return false;
  }
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

export class ClaimPickup {
  state: DoState;
  env: Env;

  constructor(state: DoState, env: Env) {
    this.state = state;
    this.env = env;
  }

  async fetch(request: Request): Promise<Response> {
    const { op, body } = await opOf(request);
    const held = await this.state.storage.get<Held>("held");
    const t = now(this.env);
    const live = held && held.expires_at > t ? held : undefined;
    switch (op) {
      case "put": {
        const h = String(body.h ?? "");
        if (!PICKUP_HASH_RE.test(h)) {
          return json({ ok: false });
        }
        const attestation = typeof body.attestation === "string" ? body.attestation : null;
        // The first result for a nonce stands, whatever its `h`: neither a second sign-in
        // through a copied link nor a crafted one replaces it. Only a sign-in that worked may
        // replace a held error of the same link (the person tried again after cancelling).
        if (live && !(live.attestation === null && attestation !== null && sameString(live.h, h))) {
          return json({ ok: false });
        }
        const next: Held = {
          h,
          attestation,
          error: attestation ? null : typeof body.error === "string" ? body.error : "failed",
          expires_at: live ? live.expires_at : t + PICKUP_TTL_MS,
        };
        await this.state.storage.put("held", next);
        await this.state.storage.setAlarm(next.expires_at);
        return json({ ok: true });
      }
      case "take": {
        const p = fromBase64url(String(body.p ?? ""));
        // Nothing yet, or not this device's secret: the same answer, so a guess learns nothing.
        if (!live || !p || p.length !== 32 || !sameString(await pickupHash(p), live.h)) {
          return json({ state: "waiting" });
        }
        await this.state.storage.deleteAll();
        await this.state.storage.deleteAlarm();
        return json(live.attestation ? { attestation: live.attestation } : { error: live.error ?? "failed" });
      }
      default:
        return json({ error: "not_found", message: "Unknown operation." }, 404);
    }
  }

  async alarm(): Promise<void> {
    await this.state.storage.deleteAll();
  }
}
