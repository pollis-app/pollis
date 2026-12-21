// Claiming forwarded Discord messages (#2465). A Pollis member proves which Discord account is
// theirs by signing in with Discord (`identify` only); the relay answers with an attestation
// `{kid, discord_user_id, n, iat}` signed with its claim key (Ed25519).
//
// - `n` is a blinded nonce the app computed from the group, the member and a secret it keeps
//   (`pollis-core/src/commands/discord_claim.rs`), so the relay never learns the Pollis account
//   or group. It carries `n` through Discord's `state`, signed by the relay with an expiry
//   (`claim.<n>.<ret>.<g|->.<exp>.<mac>`, #2545), so a callback the relay did not start is
//   refused. The user token is used once to read `/users/@me` and dropped. For `ret=page-…` the
//   signed attestation (which names the Discord id) is held for the device that started the
//   claim, at most 15 minutes, then forgotten; for the older returns nothing is stored.
// - The holder of a copied start link can race the person it was meant for: whoever finishes
//   Discord's sign-in first decides what the link's device collects (the first result stands,
//   claim-pickup.ts). The pickup still goes only to the device that started the claim, and the
//   claim it posts names the Discord account that actually signed in.
// - Where the attestation goes (`ret`):
//   - `page-<h>` (#2545, both apps): the relay's own result page, in any browser, the Discord
//     app, or another device; the attestation waits in a `ClaimPickup` object for the device
//     holding the pickup secret whose SHA-256 is `h` (claim-pickup.ts), at most 15 minutes.
//   - `app`, or a port (builds before #2545): the browser is redirected to
//     `pollis://discord-claim`, or the desktop's one-shot listener on 127.0.0.1.
//   Nothing else is accepted as a return target, so an attestation never goes to a third-party
//   site.
// - Rate limit: one global counter a minute in the `DiscordApi` object (no per-client anything,
//   so no client address or header is read).
//
// Claims reuse the application's one redirect URL (`/oauth/callback`); a `state` starting with
// `claim.` is a claim, `move.` a server being added.
//
// A claim started for a Discord server that is moving into Pollis (`g`, #1180) also says
// whether the person is a member of that server, and whether they own it or hold Administrator
// or Manage Server there (`guild: {id, manage}`): the proof that admits them to the moved group,
// as an admin when they manage the server. Read with the bot, which is in the server. The same
// read gives their name and picture there (`guild.profile`), which their device makes their
// group alias; the picture is stored through the move as an imported author's is.

import { base64url } from "./crypto.ts";
import { discord } from "./discord-api.ts";
import { canManageGuild, canViewChannel, isSnowflake, serverProfile, taggableRoles } from "./discord.ts";
import { avatarPath, serverName } from "./authors.ts";
import { type Env, now, readSecret, SINGLETON } from "./env.ts";
import { checkState, signState } from "./ticket.ts";
import { callDoJson } from "./http.ts";
import { redirectUri } from "./urls.ts";
import { page, resultPage } from "./page.ts";
import { PICKUP_HASH_RE } from "./claim-pickup.ts";
import { claimPage, isTestId, TEST_USERS, testSigninOn } from "./testsignin.ts";

export const CLAIM_STATE_PREFIX = "claim.";
/** What the claim key signs: this tag, then the payload's bytes. Pinned in pollis-core. */
export const ATTESTATION_DOMAIN = "pollis-discord-claim-attestation-v1\0";
export const RETURN_PATH = "/discord-claim";

const N_RE = /^[A-Za-z0-9_-]{43}$/;
const RET_RE = /^(app|[0-9]{4,5}|page-[A-Za-z0-9_-]{43})$/;
const PAGE_PREFIX = "page-";
const G_RE = /^[0-9]{17,20}$/;

/** Where the browser goes back to: the app's link, or the desktop's loopback listener. */
export function returnTarget(ret: string): string | null {
  if (ret.startsWith(PAGE_PREFIX)) {
    return PICKUP_HASH_RE.test(ret.slice(PAGE_PREFIX.length)) ? "page" : null;
  }
  if (ret === "app") {
    return `pollis:/${RETURN_PATH}`;
  }
  if (!/^[0-9]{4,5}$/.test(ret)) {
    return null;
  }
  const port = Number(ret);
  if (port < 1024 || port > 65535) {
    return null;
  }
  return `http://127.0.0.1:${port}${RETURN_PATH}`;
}

/** A claim's outcome, as its result page words it (#2545). */
const CLAIM_PAGES: Record<string, { status: number; title: string; text: string }> = {
  ok: { status: 200, title: "Signed in with Discord", text: "Go back to Pollis to finish. You can close this page." },
  access_denied: { status: 200, title: "Cancelled", text: "Nothing was shared with Pollis. Go back to Pollis to try again." },
  rate_limited: { status: 503, title: "Discord is busy", text: "Discord asked Pollis to slow down. Go back to Pollis and try again in a minute." },
  failed: { status: 502, title: "Something went wrong", text: "Go back to Pollis and try again." },
};

async function back(env: Env, n: string, ret: string, params: Record<string, string>): Promise<Response> {
  const target = returnTarget(ret);
  if (!target) {
    return page(400, "This link is not valid", "Start again from Pollis.");
  }
  if (target === "page") {
    // Held for the device with the pickup secret; the page only says how it went.
    const put = await callDoJson<{ ok: boolean }>(env.CLAIM_PICKUP, n, "put", { h: ret.slice(PAGE_PREFIX.length), ...params });
    if (!put.body.ok) {
      // This link already has a result (the first sign-in through it stands).
      return page(409, "This sign-in could not be saved", "This link was already used. Start again from Pollis.");
    }
    const code = params.attestation ? "ok" : params.error ?? "failed";
    const p = CLAIM_PAGES[code] ?? CLAIM_PAGES.failed;
    return resultPage(p.status, p.title, p.text, `pollis://discord-claim?${new URLSearchParams({ n })}`);
  }
  return new Response(null, {
    status: 302,
    headers: {
      location: `${target}?${new URLSearchParams(params)}`,
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
    },
  });
}

/** How long a started claim's signed state is good for: Discord's step must end by then. */
export const CLAIM_STATE_TTL_MS = 15 * 60 * 1000;

/** A claim's state as `/claim/start` signed it: its parts, or null (not ours, or expired). */
export async function parseClaimState(env: Env, signed: string): Promise<{ n: string; ret: string; g: string | null } | null> {
  if (!signed.startsWith(CLAIM_STATE_PREFIX)) {
    return null;
  }
  const state = await checkState(env, signed);
  if (!state) {
    return null;
  }
  const [n, ret, gRaw, expRaw, extra] = state.slice(CLAIM_STATE_PREFIX.length).split(".");
  const g = gRaw === "-" ? null : gRaw;
  const exp = Number(expRaw);
  if (
    extra !== undefined ||
    !N_RE.test(n ?? "") ||
    !RET_RE.test(ret ?? "") ||
    !returnTarget(ret) ||
    (g !== null && !G_RE.test(g ?? "")) ||
    !/^[0-9]+$/.test(expRaw ?? "") ||
    exp < now(env)
  ) {
    return null;
  }
  return { n, ret, g };
}

/** `GET /claim/start?n=<nonce>&ret=<page-h|app|port>`: on to Discord's sign-in, `identify` only. */
export async function claimStart(url: URL, env: Env): Promise<Response> {
  const n = url.searchParams.get("n") ?? "";
  const ret = url.searchParams.get("ret") ?? "";
  const g = url.searchParams.get("g");
  if (!N_RE.test(n) || !RET_RE.test(ret) || !returnTarget(ret) || (g !== null && !G_RE.test(g))) {
    return page(400, "This link is not valid", "Start claiming your messages again from Pollis.");
  }
  if (!/^\d{17,20}$/.test(env.DISCORD_CLIENT_ID ?? "")) {
    return page(503, "Not available yet", "Claiming Discord messages is not available yet.");
  }
  const state = await signState(env, `${CLAIM_STATE_PREFIX}${n}.${ret}.${g ?? "-"}.${now(env) + CLAIM_STATE_TTL_MS}`);
  if (!state) {
    return page(503, "Not available yet", "Claiming Discord messages is not available yet.");
  }
  // The dev relay's test servers: sign in as one of their members instead of with Discord.
  if (g && isTestId(g) && testSigninOn(env)) {
    return claimPage(env, state);
  }
  const location =
    "https://discord.com/oauth2/authorize" +
    `?client_id=${encodeURIComponent(env.DISCORD_CLIENT_ID)}` +
    "&scope=identify" +
    "&response_type=code" +
    `&redirect_uri=${encodeURIComponent(redirectUri(env))}` +
    `&state=${encodeURIComponent(state)}`;
  return new Response(null, {
    status: 302,
    headers: { location, "cache-control": "no-store", "referrer-policy": "no-referrer" },
  });
}

let keyCache: { raw: string; key: CryptoKey } | null = null;

async function claimKey(env: Env): Promise<CryptoKey | null> {
  const raw = await readSecret(env.DISCORD_CLAIM_KEY);
  if (!raw) {
    return null;
  }
  if (keyCache?.raw === raw) {
    return keyCache.key;
  }
  try {
    const der = Uint8Array.from(atob(raw.trim()), (c) => c.charCodeAt(0));
    const key = await crypto.subtle.importKey("pkcs8", der, { name: "Ed25519" }, false, ["sign"]);
    keyCache = { raw, key };
    return key;
  } catch {
    return null;
  }
}

/**
 * The claimer as the moving server shows them: the name (server nickname, else global name,
 * else username) and the picture (server picture, else their own), stored in Pollis as an
 * imported author's is. Their device sets their group alias from it, once per claim.
 */
export type ClaimProfile = { name: string; avatar?: { id: string; sha256: string } };

/** What a claim proves about the moving server. `channels`, `roles`, `profile`: see [`guildProof`]. */
export type GuildProof = { id: string; manage: boolean; channels?: string[]; roles?: string[]; profile?: ClaimProfile };

/**
 * The longest attestation an app accepts (`verify_attestation` in `pollis-api`, in every app in
 * the stores). The profile is a convenience: it is left out when it would not fit.
 */
export const ATTESTATION_MAX_LEN = 1024;

/** The signed-in user as `/users/@me` read them: the fallbacks for the server's member object. */
export type ClaimUser = { username?: unknown; global_name?: unknown; avatar?: unknown };

/** The attestation: `<payload b64url>.<signature b64url>`. */

export async function attest(
  env: Env,
  discordUserId: string,
  n: string,
  guild: GuildProof | null = null,
): Promise<string | null> {
  const key = await claimKey(env);
  const kid = env.DISCORD_CLAIM_KID ?? "";
  if (!key || !kid) {
    return null;
  }
  const iat = now(env);
  // With the profile, then without it (whole or not at all, see `claimProfile`): the first
  // that fits an app's limit.
  const tries = guild?.profile ? [guild.profile, undefined] : [undefined];
  let token: string | null = null;
  for (const p of tries) {
    const body: Record<string, unknown> = { v: 1, kid, discord_user_id: discordUserId, n, iat };
    if (guild) {
      const { profile: _, ...rest } = guild;
      body.guild = p ? { ...rest, profile: p } : rest;
    }
    token = await sign(key, body);
    if (token.length <= ATTESTATION_MAX_LEN) {
      break;
    }
  }
  return token;
}

async function sign(key: CryptoKey, body: Record<string, unknown>): Promise<string> {
  const payload = new TextEncoder().encode(JSON.stringify(body));
  const domain = new TextEncoder().encode(ATTESTATION_DOMAIN);
  const msg = new Uint8Array(domain.length + payload.length);
  msg.set(domain);
  msg.set(payload, domain.length);
  const sig = new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, key, msg));
  return `${base64url(payload)}.${base64url(sig)}`;
}

/** Discord's redirect for a claim (`state` as `/claim/start` signed it). */
export async function claimCallback(url: URL, env: Env, state: string): Promise<Response> {
  const parsed = await parseClaimState(env, state);
  if (!parsed) {
    return page(400, "This link is not valid", "Start claiming your messages again from Pollis.");
  }
  const { n, ret } = parsed;
  const g = parsed.g ?? undefined;
  const err = url.searchParams.get("error");
  if (err) {
    return await back(env, n, ret, { error: err === "access_denied" ? "access_denied" : "failed" });
  }
  const code = url.searchParams.get("code");
  if (!code) {
    return await back(env, n, ret, { error: "failed" });
  }
  const quota = await callDoJson<{ ok: boolean }>(env.DISCORD_API_DO, SINGLETON, "claim_quota", {});
  if (!quota.body.ok) {
    return await back(env, n, ret, { error: "rate_limited" });
  }
  const token = await discord(env, {
    method: "POST",
    path: "/oauth2/token",
    auth: "client",
    form: { grant_type: "authorization_code", code, redirect_uri: redirectUri(env) },
  });
  if (token.kind === "rate_limited") {
    return await back(env, n, ret, { error: "rate_limited" });
  }
  const accessToken = token.kind === "ok" ? (token.body as { access_token?: unknown }).access_token : undefined;
  if (typeof accessToken !== "string") {
    return await back(env, n, ret, { error: "failed" });
  }
  // The signed-in Discord user, read with their token, which is then dropped.
  const me = await discord(env, { method: "GET", path: "/users/@me", auth: "bearer", bearer: accessToken });
  if (me.kind === "rate_limited") {
    return await back(env, n, ret, { error: "rate_limited" });
  }
  const user = me.kind === "ok" ? (me.body as { id?: unknown; bot?: unknown }) : null;
  if (!user || !isSnowflake(user.id) || user.bot === true) {
    return await back(env, n, ret, { error: "failed" });
  }
  const guild = g ? await guildProof(env, g, user.id, user as ClaimUser) : null;
  if (guild === "busy") {
    return await back(env, n, ret, { error: "rate_limited" });
  }
  const attestation = await attest(env, user.id, n, guild);
  if (!attestation) {
    return await back(env, n, ret, { error: "failed" });
  }
  return await back(env, n, ret, { attestation });
}

/**
 * Whether `userId` is in server `guildId`, which must be moving into Pollis (bound here), whether
 * they manage it, and (#2555) which of the move's channels that are private on Discord they could
 * view there: the Pollis channel each went to, so the DS adds them to its secret channel. And
 * their name and picture there (`profile`), for their alias; `me` fills in what the member
 * object leaves out. `null`: not a member, or not a moving server.
 */
export async function guildProof(env: Env, guildId: string, userId: string, me: ClaimUser = {}): Promise<GuildProof | null | "busy"> {
  if (isTestId(guildId)) {
    // A test server is never a real one: only the dev relay vouches for its members.
    const u = testSigninOn(env) ? TEST_USERS.find((x) => x.id === userId) : undefined;
    if (!u) {
      return null;
    }
  }
  const bound = await callDoJson<{ binding: { group_id?: unknown } | null }>(env.GUILD, guildId, "get", { guild_id: guildId });
  if (!bound.body.binding) {
    // A test server answers for its users before any move binds it, as it always did.
    return isTestId(guildId) ? { id: guildId, manage: TEST_USERS.find((x) => x.id === userId)?.manage ?? false } : null;
  }
  const guild = await discord(env, { method: "GET", path: `/guilds/${guildId}`, auth: "bot" });
  const member = await discord(env, { method: "GET", path: `/guilds/${guildId}/members/${userId}`, auth: "bot" });
  if (guild.kind === "rate_limited" || member.kind === "rate_limited") {
    return "busy";
  }
  if (guild.kind !== "ok" || member.kind !== "ok") {
    return null;
  }
  const g = guild.body as { id: string; owner_id?: string; roles?: { id: string; permissions?: string; managed?: boolean; tags?: unknown }[] };
  const m = member.body as { roles?: string[] };
  const proof: GuildProof = { id: guildId, manage: canManageGuild(g, m, userId) };
  // #294: the roles they hold there, which put them in the group's tags made from those roles.
  const roles = taggableRoles(g, m);
  if (roles.length > 0) {
    proof.roles = roles;
  }
  const groupId = bound.body.binding.group_id;
  const channels = typeof groupId === "string" ? await viewableSecretChannels(env, guildId, groupId, g, m, userId) : [];
  if (channels === "busy") {
    return "busy";
  }
  if (channels.length > 0) {
    proof.channels = channels;
  }
  const profile = typeof groupId === "string" ? await claimProfile(env, guildId, groupId, userId, member.body, me) : null;
  if (profile) {
    proof.profile = profile;
  }
  return proof;
}

/**
 * `userId`'s name and picture in the server, the picture stored through the move. Null when
 * the picture could not be stored: as with a record whose picture could not be brought, a
 * profile is sent whole or not at all, so a device never trades the picture it holds for none.
 */
async function claimProfile(env: Env, guildId: string, groupId: string, userId: string, raw: unknown, me: ClaimUser): Promise<ClaimProfile | null> {
  const str = (v: unknown) => (typeof v === "string" && v !== "" ? v : null);
  const user = ((raw as { user?: unknown } | null)?.user ?? {}) as ClaimUser;
  const member = serverProfile(raw);
  const username = str(user.username) ?? str(me.username);
  if (!username) {
    return null;
  }
  const name = serverName(member?.nick ?? null, str(user.global_name) ?? str(me.global_name), username);
  const path = avatarPath(guildId, userId, member, str(user.avatar) ?? str(me.avatar));
  if (!path) {
    return { name };
  }
  const stored = await callDoJson<{ ref?: { id: string; sha256: string } | null }>(env.MOVE, groupId, "claim_avatar", { path });
  return stored.body.ref ? { name, avatar: stored.body.ref } : null;
}

/** The Pollis channels of the move's private Discord channels that `userId` could view. */
async function viewableSecretChannels(
  env: Env,
  guildId: string,
  groupId: string,
  guild: { id: string; owner_id?: string; roles?: { id: string; permissions?: string }[] },
  member: { roles?: string[] },
  userId: string,
): Promise<string[] | "busy"> {
  const mapped = await callDoJson<{ channels?: { discord_id: string; pollis_channel_id: string }[] }>(
    env.MOVE,
    groupId,
    "secret_channels",
    {},
  );
  const secret = Array.isArray(mapped.body.channels) ? mapped.body.channels : [];
  if (secret.length === 0) {
    return [];
  }
  const chans = await discord(env, { method: "GET", path: `/guilds/${guildId}/channels`, auth: "bot" });
  if (chans.kind === "rate_limited") {
    return "busy";
  }
  if (chans.kind !== "ok" || !Array.isArray(chans.body)) {
    return [];
  }
  const byId = new Map((chans.body as Record<string, unknown>[]).map((c) => [String(c.id), c]));
  const out: string[] = [];
  for (const c of secret) {
    const d = byId.get(c.discord_id);
    if (d && canViewChannel(guild, member, userId, d)) {
      out.push(c.pollis_channel_id);
    }
  }
  return out;
}

/** The dev relay's sign-in stand-in: `state` as `/claim/start` made it, `user` a test user. */
export async function testClaim(url: URL, env: Env): Promise<Response> {
  const user = TEST_USERS.find((u) => u.key === url.searchParams.get("user"));
  const parsed = testSigninOn(env) ? await parseClaimState(env, url.searchParams.get("state") ?? "") : null;
  if (!parsed || !user || !parsed.g || !isTestId(parsed.g)) {
    return page(404, "Not found", "No such page.");
  }
  const { n, ret, g } = parsed;
  // The same proof a real sign-in gets, over the fake Discord (#2555: its private channels).
  const proof = await guildProof(env, g, user.id);
  if (proof === "busy") {
    return await back(env, n, ret, { error: "rate_limited" });
  }
  const attestation = await attest(env, user.id, n, proof ?? { id: g, manage: user.manage });
  if (!attestation) {
    return await back(env, n, ret, { error: "failed" });
  }
  return await back(env, n, ret, { attestation });
}

/** What the relay's signature on an imported record covers first (pinned in `pollis-api`). */
export const RECORD_SIG_DOMAIN = "pollis-ingest-record-sig-v1";

type SigFields = { group_id: string; record_id: string; conversation_id: string; kind: string; target_id: string | null; quiet: boolean; sent_at_ms: number };

/**
 * Sign one imported record with the claim key, under its own domain (#1180): every field the
 * DS stores in clear, the group's Undo counter when the run began, and the ciphertext's SHA-256. Pinned by `pollis-api`'s `record_sig_message`.
 */
export async function signRecord(env: Env, f: SigFields, keyId: number, reset: number, ciphertext: Uint8Array): Promise<{ sig: string; kid: string } | null> {
  const key = await claimKey(env);
  const kid = env.DISCORD_CLAIM_KID ?? "";
  if (!key || !kid) {
    return null;
  }
  const sig = new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, key, await recordSigMessage(f, keyId, reset, ciphertext)));
  return { sig: base64url(sig), kid };
}

export async function recordSigMessage(f: SigFields, keyId: number, reset: number, ciphertext: Uint8Array): Promise<Uint8Array> {
  const digest = [...new Uint8Array(await crypto.subtle.digest("SHA-256", ciphertext))].map((b) => b.toString(16).padStart(2, "0")).join("");
  const parts = [RECORD_SIG_DOMAIN, f.group_id, f.record_id, f.conversation_id, f.kind, f.target_id ?? "", f.quiet ? "1" : "0", String(f.sent_at_ms), String(keyId), String(reset), digest];
  return new TextEncoder().encode(parts.join("\0"));
}
