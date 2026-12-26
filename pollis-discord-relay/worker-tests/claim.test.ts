/*
 * Claiming forwarded Discord messages (#2465): `/claim/start` sends the browser to Discord with
 * `identify` only; the shared `/oauth/callback` signs `{kid, discord_user_id, n, iat}` and sends
 * the browser back to the app. Nothing is stored.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { ATTESTATION_DOMAIN, ATTESTATION_MAX_LEN, attest, recordSigMessage, returnTarget } from "../worker/claim.ts";
import { base64url } from "../worker/crypto.ts";
import { CLAIMS_PER_MINUTE } from "../worker/discord-api.ts";
import type { Env } from "../worker/env.ts";
import { canViewChannel } from "../worker/discord.ts";
import { CH, CLAIM_KEY_PAIR, CLAIM_KID, CLIENT_ID, claimState, configureMove, drain, G1, G2, linkMove, makeRelay, ORIGIN, R_MEMBER, R_MOD, TEST_PUBLIC_KEY, U_ADMIN_EVERYONE, U_MOD, U_OWNER, U_OWNER2, U_PLAIN } from "./harness.ts";

const N = "A".repeat(43);
/** A guild proof without its `profile`, which the claimer's alias test checks on its own. */
function bare(guild: unknown): unknown {
  if (!guild || typeof guild !== "object") {
    return guild;
  }
  const { profile: _, ...rest } = guild as Record<string, unknown>;
  return rest;
}
const VECTOR =
  "eyJ2IjoxLCJraWQiOiJ0ZXN0LTEiLCJkaXNjb3JkX3VzZXJfaWQiOiIxMDAxIiwibiI6IkFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUEiLCJpYXQiOjE4MDAwMDAwMDAwMDB9.M5NCHRCIH8Hkmg5hWfcICmDQLPHbggAgF-LtmybIQ8WXCuD5eB8B0ObqnEbYw2bRhx4G1ef5UB-cHKkeM5sMDg";

function b64urlDecode(s: string): Uint8Array {
  const b64 = s.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - (s.length % 4)) % 4);
  return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
}

async function verify(token: string, key: CryptoKey): Promise<Record<string, unknown> | null> {
  const [p, s] = token.split(".");
  const payload = b64urlDecode(p);
  const domain = new TextEncoder().encode(ATTESTATION_DOMAIN);
  const msg = new Uint8Array(domain.length + payload.length);
  msg.set(domain);
  msg.set(payload, domain.length);
  const ok = await crypto.subtle.verify({ name: "Ed25519" }, key, b64urlDecode(s), msg);
  return ok ? JSON.parse(new TextDecoder().decode(payload)) : null;
}

test("start: sends the browser to Discord with identify only and the nonce in state", async () => {
  const relay = makeRelay();
  const r = await relay.call("GET", `/claim/start?n=${N}&ret=app`);
  assert.equal(r.status, 302);
  const loc = new URL(r.headers.get("location") as string);
  assert.equal(loc.origin + loc.pathname, "https://discord.com/oauth2/authorize");
  assert.equal(loc.searchParams.get("scope"), "identify");
  assert.equal(loc.searchParams.get("client_id"), CLIENT_ID);
  assert.equal(loc.searchParams.get("redirect_uri"), `${ORIGIN}/oauth/callback`);
  // Signed, with an expiry (#2545): `claim.<n>.<ret>.<g|->.<exp>.<mac>`.
  assert.match(loc.searchParams.get("state") as string, new RegExp(`^claim\\.${N}\\.app\\.-\\.[0-9]+\\.[A-Za-z0-9_-]{43}$`));
  assert.equal(loc.searchParams.get("permissions"), null);
});

test("start: refuses a bad nonce or return target", async () => {
  const relay = makeRelay();
  for (const q of [`n=short&ret=app`, `n=${N}&ret=https://evil.test`, `n=${N}&ret=80`, `n=${N}&ret=99999`, `n=${N}`]) {
    const r = await relay.call("GET", `/claim/start?${q}`);
    assert.equal(r.status, 400, q);
  }
});

test("only the result page, the app link and a loopback port are return targets", () => {
  assert.equal(returnTarget(`page-${"h".repeat(43)}`), "page");
  assert.equal(returnTarget("page-short"), null);
  assert.equal(returnTarget("app"), "pollis://discord-claim");
  assert.equal(returnTarget("51234"), "http://127.0.0.1:51234/discord-claim");
  assert.equal(returnTarget("80"), null);
  assert.equal(returnTarget("70000"), null);
  assert.equal(returnTarget("evil.test"), null);
});

test("callback: signs the Discord user id with the nonce and sends it back; stores nothing", async () => {
  const relay = makeRelay();
  const code = relay.mock.identify(U_PLAIN);
  const r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state: await claimState(relay, N, "51234") })}`);
  assert.equal(r.status, 302);
  const loc = new URL(r.headers.get("location") as string);
  assert.equal(loc.origin + loc.pathname, "http://127.0.0.1:51234/discord-claim");
  const token = loc.searchParams.get("attestation") as string;
  const payload = await verify(token, CLAIM_KEY_PAIR.publicKey);
  assert.deepEqual(payload, { v: 1, kid: CLAIM_KID, discord_user_id: U_PLAIN, n: N, iat: relay.clock.t });
  // No Move or Guild object was touched, and the DiscordApi object keeps only its
  // per-minute counter.
  assert.equal(relay.moves.instances.size, 0);
  assert.equal(relay.guilds.instances.size, 0);
  const kept = [...relay.api.storage("singleton").data.keys()];
  assert.deepEqual(kept, ["claims"]);
  assert.deepEqual(Object.keys(relay.api.storage("singleton").data.get("claims") as object).sort(), ["count", "window"]);
});

test("callback: a cancelled or failed sign-in goes back as an error", async () => {
  const relay = makeRelay();
  let r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: await claimState(relay, N, "app") })}`);
  assert.equal(r.headers.get("location"), "pollis://discord-claim?error=access_denied");
  r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code: "bogus", state: await claimState(relay, N, "app") })}`);
  assert.equal(r.headers.get("location"), "pollis://discord-claim?error=failed");
  r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code: "x", state: `claim.${N}.https:` })}`);
  assert.equal(r.status, 400);
});

test("callback: one global limit a minute, no per-client anything", async () => {
  const relay = makeRelay();
  await relay.api.storage("singleton").put("claims", { window: Math.floor(relay.clock.t / 60000), count: CLAIMS_PER_MINUTE });
  const code = relay.mock.identify(U_PLAIN);
  const r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state: await claimState(relay, N, "app") })}`);
  assert.equal(r.headers.get("location"), "pollis://discord-claim?error=rate_limited");
  await relay.advance(60_000);
  const again = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state: await claimState(relay, N, "app") })}`);
  assert.match(again.headers.get("location") as string, /^pollis:\/\/discord-claim\?attestation=/);
});

test("without a claim key nothing is signed", async () => {
  const env = { CLOCK: () => 1 } as unknown as Env;
  assert.equal(await attest(env, U_PLAIN, N), null);
});

// The vector pinned in pollis-core (`discord_claim::tests::the_relays_attestation_verifies`): the
// relay's signing, with the core's test key (seed [7; 32]) and a fixed clock, verifies there.
test("cross-check vector for pollis-core", async () => {
  const seed = new Uint8Array(32).fill(7);
  const prefix = Uint8Array.from([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20]);
  const der = new Uint8Array(prefix.length + 32);
  der.set(prefix);
  der.set(seed, prefix.length);
  const env = {
    DISCORD_CLAIM_KEY: btoa(String.fromCharCode(...der)),
    DISCORD_CLAIM_KID: "test-1",
    CLOCK: () => 1_800_000_000_000,
  } as unknown as Env;
  assert.equal(await attest(env, "1001", N), VECTOR);
});

test("a claim for a moving server proves membership, and says who manages it (#1180)", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const start = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=${G1}`);
  const state = new URL(start.headers.get("location") as string).searchParams.get("state") as string;
  assert.ok(state.startsWith(`claim.${N}.app.${G1}.`), state);
  const claimAs = async (user: string, st = state) => {
    const code = relay.mock.identify(user);
    const r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state: st })}`);
    const token = new URL(r.headers.get("location") as string).searchParams.get("attestation") as string;
    return verify(token, CLAIM_KEY_PAIR.publicKey);
  };
  assert.deepEqual(bare((await claimAs(U_PLAIN))?.guild), { id: G1, manage: false, roles: [R_MEMBER] });
  assert.deepEqual(bare((await claimAs(U_MOD))?.guild), { id: G1, manage: true, roles: [R_MOD] });
  assert.equal((await claimAs(U_OWNER2))?.guild, undefined, "not a member: no proof");
  // A server that is not moving proves nothing.
  assert.equal((await claimAs(U_PLAIN, await claimState(relay, N, "app", G2)))?.guild, undefined);
});

test("a claim lists the private channels its holder could view, by the Pollis channel each went to (#2555)", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  // #quiet is for Mods only: @everyone is denied View Channel, the Mods role allowed it.
  const g1 = relay.mock.guilds.get(G1)!;
  const quiet = g1.channels.find((c) => c.id === CH.QUIET)!;
  quiet.permission_overwrites = [
    { id: G1, type: 0, allow: "0", deny: "1024" },
    { id: R_MOD, type: 0, allow: "1024", deny: "0" },
  ];
  // Private on Discord without a key of its own: refused, it would be sealed to the group's.
  const refused = await configureMove(relay, [
    { discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" },
    { discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" },
  ]);
  assert.equal(refused.status, 400, refused.text);
  const r = await configureMove(relay, [
    { discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" },
    { discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET", key: { key_id: 3, public_key: TEST_PUBLIC_KEY } },
  ]);
  assert.equal(r.status, 200, r.text);
  // Its records are sealed to its own key, and say so; the others to the group's.
  await drain(relay);
  const quietRecords = relay.ds.records.filter((x: any) => x.conversation_id === "01JPOLLISQUIET");
  assert.ok(quietRecords.length > 0);
  assert.ok(quietRecords.every((x: any) => x.key_id === 3 && typeof x.key_sha256 === "string"), JSON.stringify(quietRecords[0]));
  const generalRecords = relay.ds.records.filter((x: any) => x.conversation_id === "01JPOLLISGENERAL");
  assert.ok(generalRecords.length > 0 && generalRecords.every((x: any) => x.key_sha256 === undefined));
  const start = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=${G1}`);
  const state = new URL(start.headers.get("location") as string).searchParams.get("state") as string;
  const claimAs = async (user: string) => {
    const code = relay.mock.identify(user);
    const back = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state })}`);
    const token = new URL(back.headers.get("location") as string).searchParams.get("attestation") as string;
    return bare((await verify(token, CLAIM_KEY_PAIR.publicKey))?.guild);
  };
  // A public channel is never listed: everyone in the group reads it anyway.
  assert.deepEqual(await claimAs(U_PLAIN), { id: G1, manage: false, roles: [R_MEMBER] }, "a member who could not view it");
  assert.deepEqual(await claimAs(U_MOD), { id: G1, manage: true, channels: ["01JPOLLISQUIET"], roles: [R_MOD] });
  assert.deepEqual(await claimAs(U_OWNER), { id: G1, manage: true, channels: ["01JPOLLISQUIET"] }, "the owner sees every channel");
});

test("a channel the app made secret is a secret channel, though Discord now shows it to everyone (#2555)", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  // The app read #general as private and gave it a key; by configure it is open to everyone.
  const r = await configureMove(relay, [
    { discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL", key: { key_id: 3, public_key: TEST_PUBLIC_KEY } },
  ]);
  assert.equal(r.status, 200, r.text);
  const start = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=${G1}`);
  const state = new URL(start.headers.get("location") as string).searchParams.get("state") as string;
  const code = relay.mock.identify(U_PLAIN);
  const back = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state })}`);
  const token = new URL(back.headers.get("location") as string).searchParams.get("attestation") as string;
  // Everyone who can view it is admitted by their claim, not left out of a channel nobody joins.
  assert.deepEqual(bare((await verify(token, CLAIM_KEY_PAIR.publicKey))?.guild), { id: G1, manage: false, channels: ["01JPOLLISGENERAL"], roles: [R_MEMBER] });
});

test("a claim's proof carries the claimer's server name and picture, the picture stored in Pollis, never its link", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const g1 = relay.mock.guilds.get(G1)!;
  g1.profiles = new Map([[U_MOD, { nick: "Mod of the Den", avatar: "modpic" }]]);
  const start = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=${G1}`);
  const state = new URL(start.headers.get("location") as string).searchParams.get("state") as string;
  const claimAs = async (user: string) => {
    const code = relay.mock.identify(user);
    const back = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state })}`);
    const token = new URL(back.headers.get("location") as string).searchParams.get("attestation") as string;
    assert.ok(token.length <= ATTESTATION_MAX_LEN, `${token.length}`);
    return { token, guild: (await verify(token, CLAIM_KEY_PAIR.publicKey))?.guild as Record<string, any> };
  };
  const { token, guild } = await claimAs(U_MOD);
  assert.equal(guild.profile.name, "Mod of the Den");
  assert.match(guild.profile.avatar.id, /^v2-[0-9a-f]{64}$/);
  assert.match(guild.profile.avatar.sha256, /^[0-9a-f]{64}$/);
  assert.ok(relay.ds.objects.has(guild.profile.avatar.id), "stored as a shared object, as an author's picture is");
  assert.ok(!atob(token.split(".")[0].replace(/-/g, "+").replace(/_/g, "/")).includes("cdn.discordapp.com"));
  // Claimed again: the same object, kept, so nothing is uploaded again.
  const uploads = relay.ds.uploads;
  const again = await claimAs(U_MOD);
  assert.equal(again.guild.profile.avatar.id, guild.profile.avatar.id);
  assert.equal(relay.ds.uploads, uploads);

  // Roles enough to crowd an app's limit: the profile is left out, whole, and the token fits,
  // so every app in the stores still takes the claim (and keeps the profile it holds).
  const many = Array.from({ length: 40 }, (_, i) => (300000000000000100n + BigInt(i)).toString());
  g1.roles.push(...many.map((id, i) => ({ id, name: `Role ${i}`, permissions: "0", position: 10 + i })));
  g1.members.set(U_MOD, [R_MOD, ...many.slice(0, 20)]);
  const crowded = await claimAs(U_MOD);
  assert.equal(crowded.guild.profile, undefined);
  assert.equal(crowded.guild.roles.length, 21, "the roles stay");

  // A picture that cannot be brought: no profile either, never one without its picture.
  g1.members.set(U_MOD, [R_MOD]);
  g1.profiles = new Map([[U_MOD, { nick: "Mod of the Den", avatar: "otherpic" }]]);
  relay.mock.cdnStatus.set(`https://cdn.discordapp.com/guilds/${G1}/users/${U_MOD}/avatars/otherpic.png`, 404);
  assert.equal((await claimAs(U_MOD)).guild.profile, undefined);
});

test("a channel's visibility follows Discord's own order: everyone, roles, then the member", () => {
  const guild = {
    id: G1,
    owner_id: U_OWNER,
    roles: [
      { id: G1, permissions: "1024" },
      { id: R_MOD, permissions: "32" },
      { id: R_MEMBER, permissions: "0" },
      { id: "300000000000000009", permissions: "8" },
    ],
  };
  const hidden = { permission_overwrites: [{ id: G1, type: 0, allow: "0", deny: "1024" }] };
  assert.equal(canViewChannel(guild, { roles: [] }, U_PLAIN, { permission_overwrites: [] }), true, "a public channel");
  assert.equal(canViewChannel(guild, { roles: [R_MEMBER] }, U_PLAIN, hidden), false, "@everyone denied");
  assert.equal(canViewChannel(guild, { roles: [] }, U_OWNER, hidden), true, "the owner");
  assert.equal(canViewChannel(guild, { roles: ["300000000000000009"] }, U_ADMIN_EVERYONE, hidden), true, "Administrator");
  assert.equal(canViewChannel(guild, null, U_PLAIN, { permission_overwrites: [] }), false, "not a member");
  const roleAllowed = { permission_overwrites: [...hidden.permission_overwrites, { id: R_MOD, type: 0, allow: "1024", deny: "0" }] };
  assert.equal(canViewChannel(guild, { roles: [R_MOD] }, U_MOD, roleAllowed), true, "a role overwrite allows");
  // Role overwrites are combined (an allow on one role beats a deny on another), and the
  // member's own overwrite decides last.
  const mixed = {
    permission_overwrites: [...roleAllowed.permission_overwrites, { id: R_MEMBER, type: 0, allow: "0", deny: "1024" }],
  };
  assert.equal(canViewChannel(guild, { roles: [R_MOD, R_MEMBER] }, U_MOD, mixed), true);
  const memberDenied = { permission_overwrites: [...roleAllowed.permission_overwrites, { id: U_MOD, type: 1, allow: "0", deny: "1024" }] };
  assert.equal(canViewChannel(guild, { roles: [R_MOD] }, U_MOD, memberDenied), false, "a member overwrite denies");
  const memberAllowed = { permission_overwrites: [...hidden.permission_overwrites, { id: U_PLAIN, type: 1, allow: "1024", deny: "0" }] };
  assert.equal(canViewChannel(guild, { roles: [] }, U_PLAIN, memberAllowed), true, "a member overwrite allows");
});

/** Pinned in `pollis-api`'s `discord_claim::tests`: the apps verify exactly what the relay signs. */
export const RECORD_SIG_VECTOR = "bfPVmWHAi7_U7pksVy5vOJtqTBVTGYrN9j6iXQr23goVrKl6e7ZWtOy-SiB_XUMViJZCpNcwSG4uP0dSdfTFBg";

test("a record signature: the vector the apps verify", async () => {
  const pkcs8 = new Uint8Array([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20, ...new Uint8Array(32).fill(7)]);
  const key = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, false, ["sign"]);
  const f = { group_id: "g1", record_id: "r1", conversation_id: "c1", kind: "message", target_id: null, quiet: true, sent_at_ms: 1700000000000 };
  const msg = await recordSigMessage(f, 2, 3, new TextEncoder().encode("abc"));
  assert.equal(
    new TextDecoder().decode(msg),
    ["pollis-ingest-record-sig-v1", "g1", "r1", "c1", "message", "", "1", "1700000000000", "2", "3", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"].join(String.fromCharCode(0)),
  );
  const sig = base64url(new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, key, msg)));
  assert.equal(sig, RECORD_SIG_VECTOR);
});
