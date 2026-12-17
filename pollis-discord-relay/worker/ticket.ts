// Move tickets (#1180): the DS gives a group admin a short-lived ticket,
// `<group id>.<user id>.<expiry ms>.<HMAC-SHA256 base64url>`, over
// `"pollis-move-ticket-v1\0" ‖ group ‖ "\0" ‖ user ‖ "\0" ‖ expiry`, under a key the DS and the
// relay share. The relay acts for an admin only with one. Pinned by
// `pollis-delivery/src/ingest.rs` (`the_ticket_vector_is_pinned`) and `worker-tests/move.test.ts`.

import { base64url, timingSafeEqual } from "./crypto.ts";
import { type Env, now, readSecret } from "./env.ts";

export const TICKET_DOMAIN = "pollis-move-ticket-v1";
export const TICKET_TTL_MS = 10 * 60 * 1000;

async function key(raw: string): Promise<CryptoKey> {
  const bytes = Uint8Array.from(atob(raw.trim()), (c) => c.charCodeAt(0));
  return crypto.subtle.importKey("raw", bytes, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
}

export async function ticketMac(rawKey: string, group: string, user: string, exp: number): Promise<string> {
  const mac = await crypto.subtle.sign("HMAC", await key(rawKey), new TextEncoder().encode(`${TICKET_DOMAIN}\0${group}\0${user}\0${exp}`));
  return base64url(new Uint8Array(mac));
}

/** The admin a ticket names, when it is for `groupId`, unexpired and signed with the move key. */
export async function checkTicket(env: Env, ticket: unknown, groupId: string): Promise<string | null> {
  const raw = await readSecret(env.MOVE_TICKET_KEY);
  if (!raw || typeof ticket !== "string" || ticket.length > 512) {
    return null;
  }
  const parts = ticket.split(".");
  if (parts.length !== 4) {
    return null;
  }
  const [g, u, expRaw, mac] = parts;
  const exp = Number(expRaw);
  const t = now(env);
  if (g !== groupId || !u || !/^[0-9]+$/.test(expRaw) || exp < t || exp > t + TICKET_TTL_MS) {
    return null;
  }
  return timingSafeEqual(await ticketMac(raw, g, u, exp), mac) ? u : null;
}

/** A member's `key` ticket (`<group>.<user>.<exp>.key.<mac>`): it reports a key rotation only. */
export async function checkKeyTicket(env: Env, ticket: unknown, groupId: string): Promise<string | null> {
  const raw = await readSecret(env.MOVE_TICKET_KEY);
  if (!raw || typeof ticket !== "string" || ticket.length > 512) {
    return null;
  }
  const parts = ticket.split(".");
  if (parts.length !== 5 || parts[3] !== "key") {
    return null;
  }
  const [g, u, expRaw, , mac] = parts;
  const exp = Number(expRaw);
  const t = now(env);
  if (g !== groupId || !u || !/^[0-9]+$/.test(expRaw) || exp < t || exp > t + TICKET_TTL_MS) {
    return null;
  }
  const k = await crypto.subtle.importKey("raw", Uint8Array.from(atob(raw.trim()), (c) => c.charCodeAt(0)), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const want = base64url(new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(`${TICKET_DOMAIN}\0${g}\0${u}\0${exp}\0key`))));
  return timingSafeEqual(want, mac) ? u : null;
}

/**
 * The OAuth `state` the relay hands Discord is signed (#2545): `<state>.<mac>`, an HMAC under
 * the move key over `"pollis-relay-oauth-state-v1\0" ‖ state`. A callback whose state the
 * relay did not make (through `/claim/start` or a move's begin) is refused before anything is
 * kept. A holder of a real link can still run it; the signature only rules out invented ones.
 */
export const STATE_DOMAIN = "pollis-relay-oauth-state-v1";

export async function signState(env: Env, state: string): Promise<string | null> {
  const raw = await readSecret(env.MOVE_TICKET_KEY);
  if (!raw) {
    return null;
  }
  const mac = await crypto.subtle.sign("HMAC", await key(raw), new TextEncoder().encode(`${STATE_DOMAIN}\0${state}`));
  return `${state}.${base64url(new Uint8Array(mac))}`;
}

/** The state without its signature, when the relay signed it; else null. */
export async function checkState(env: Env, signed: string): Promise<string | null> {
  const dot = signed.lastIndexOf(".");
  if (dot <= 0 || signed.length > 512) {
    return null;
  }
  const state = signed.slice(0, dot);
  const want = await signState(env, state);
  return want !== null && timingSafeEqual(want, signed) ? state : null;
}
