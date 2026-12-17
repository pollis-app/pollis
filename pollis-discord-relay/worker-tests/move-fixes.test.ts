/*
 * Discord move fixes from the first real run (#2545): Discord's step ends on the relay's own
 * page and the DS learns the outcome; a group made for the move takes the server's name; the
 * bot posts in one channel only, in the new format; every file is downloaded (and counted);
 * files a move missed can be brought in later; a claim is collected by the device that
 * started it.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { announceChannel, channelSlug, escapeMarkdown } from "../worker/guild-channels.ts";
import { inviteText } from "../worker/move.ts";
import { download } from "../worker/files.ts";
import { pickupHash, PICKUP_TTL_MS } from "../worker/claim-pickup.ts";
import { base64url } from "../worker/crypto.ts";
import type { Env } from "../worker/env.ts";
import {
  CH,
  callback,
  configureMove,
  deviceKey,
  drain,
  G1,
  GROUP,
  linkMove,
  makeRelay,
  openRecord,
  type Relay,
  ticket,
  U_OWNER,
  U_PLAIN,
} from "./harness.ts";

async function begin(relay: Relay, extra: Record<string, unknown> = {}) {
  const r = await relay.call("POST", "/v1/moves/begin", {
    body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1), ...extra },
  });
  assert.equal(r.status, 200, r.text);
  return new URL(r.json.authorize_url).searchParams.get("state") as string;
}

// ---- item 5: the result page, and the outcome on the DS ----

test("return page: Discord's step ends on the relay's page with an Open Pollis link", async () => {
  const relay = makeRelay();
  const state = await begin(relay, { return: "page" });
  const code = relay.mock.authorize(U_OWNER, G1);
  const back = await callback(relay, state, { code, guild_id: G1, permissions: "0" });
  assert.equal(back.status, 200);
  assert.equal(back.headers.get("location"), null, "no redirect into the app");
  assert.match(back.headers.get("content-type") ?? "", /^text\/html/);
  assert.ok(back.text.includes("Linked to Dragon&#39;s Den &lt;&amp;&gt;"), back.text);
  assert.ok(back.text.includes(`href="pollis://discord-move?group=${GROUP}&amp;result=ok"`), back.text);
  assert.equal(relay.ds.states.get(GROUP), "review");
});

test("return page: a failure is recorded on the DS for the app, and shown on the page", async () => {
  const relay = makeRelay();
  const state = await begin(relay, { return: "page" });
  // A plain member: neither owner nor Manage Server.
  const code = relay.mock.authorize(U_PLAIN, G1);
  const back = await callback(relay, state, { code, guild_id: G1, permissions: "0" });
  assert.equal(back.status, 403);
  assert.ok(back.text.includes("can&#39;t move this server"), back.text);
  assert.ok(back.text.includes("error=not_allowed"));
  assert.equal(relay.ds.linkErrors.get(GROUP), "not_allowed");
  // A new begin clears it on the DS.
  await begin(relay, { return: "page" });
  assert.equal(relay.ds.linkErrors.has(GROUP), false);
});

test("return page: a stale link reports nothing, so it cannot fail a newer attempt", async () => {
  const relay = makeRelay();
  const old = await begin(relay, { return: "page" });
  await begin(relay, { return: "page" });
  const back = await callback(relay, old, { error: "access_denied" });
  assert.ok(back.text.includes("expired"), back.text);
  assert.equal(relay.ds.linkErrors.has(GROUP), false);
});

test("an app from before #2545 still gets the redirect", async () => {
  const relay = makeRelay();
  const { back } = await linkMove(relay, U_OWNER, G1);
  assert.equal(back.status, 302);
  assert.equal(back.headers.get("location"), `pollis://discord-move?group=${GROUP}&result=ok`);
});

// ---- item 1: the group takes the server's name ----

test("name_from_server reaches the DS with the writer; a plain begin does not ask for it", async () => {
  const relay = makeRelay();
  await begin(relay);
  assert.equal(relay.ds.nameFromServer.has(GROUP), false);
  await begin(relay, { name_from_server: true });
  assert.equal(relay.ds.nameFromServer.has(GROUP), true);
});

// ---- items 8 and 10: one channel, the new format ----

test("the invite post has its line breaks and steps, the group name escaped", () => {
  assert.equal(
    inviteText("Dragons", "https://pollis.com/invite/x"),
    "This community is moving to **Dragons** on Pollis, with its history.\n\nJoin here: https://pollis.com/invite/x\n\n" +
      "1. Sign in\n2. Choose **Connect Discord** to bring your messages with you.",
  );
  assert.ok(inviteText("a*b_c", "u").includes("**a\\*b\\_c**"));
  assert.equal(escapeMarkdown("[x](y)"), "\\[x\\]\\(y\\)");
});

test("configure pins the invite once, in #general, whatever the app lists first", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const r = await configureMove(relay, [
    { discord_id: CH.QUIET, pollis_channel_id: "p1" },
    { discord_id: CH.GENERAL, pollis_channel_id: "p2" },
  ]);
  assert.equal(r.status, 200, r.text);
  assert.deepEqual(relay.mock.posts.map((p) => p.channel), [CH.GENERAL]);
  assert.deepEqual(relay.mock.pins.map((p) => p.channel), [CH.GENERAL]);
  assert.ok(relay.mock.posts[0].content.startsWith("This community is moving to **Dragons** on Pollis"));
});

test("finish with lock: one closing post in #general, every copied channel locked", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1" }, { discord_id: CH.EMPTY, pollis_channel_id: "p2" }]);
  await drain(relay);
  const before = relay.mock.posts.length;
  const r = await relay.call("POST", "/v1/moves/finish", { body: { group_id: GROUP, ticket: await ticket(relay), lock_channels: true } });
  assert.equal(r.status, 200, r.text);
  const after = relay.mock.posts.slice(before);
  assert.deepEqual(after.map((p) => p.channel), [CH.GENERAL]);
  assert.equal(after[0].content, "This community has moved to **Dragons** on Pollis: https://pollis.com/invite/sel.secret");
  assert.deepEqual(relay.mock.locks.map((l) => l.channel).sort(), [CH.EMPTY, CH.QUIET].sort());
});

test("the post channel: #general if public; else the first public text channel in Discord's order", () => {
  const g = "900";
  const hide = [{ id: g, type: 0, allow: "0", deny: String(1n << 10n) }];
  const cat = (id: string, position: number, overwrites: unknown[] = []) => ({ id, type: 4, name: `c${id}`, position, permission_overwrites: overwrites });
  const text = (id: string, name: string, position: number, parent: string | null, overwrites: unknown[] = []) => ({
    id,
    type: 0,
    name,
    position,
    parent_id: parent,
    permission_overwrites: overwrites,
  });
  // A public #general wins wherever it is; a channel slugged general counts ("💬general").
  assert.equal(announceChannel(g, [cat("1", 0), text("11", "chat", 0, "1"), text("12", "💬general", 5, "1")], []), "12");
  assert.equal(channelSlug("💬General"), "general");
  // A hidden #general does not; nor does a channel in a hidden category.
  assert.equal(
    announceChannel(g, [cat("1", 1), cat("2", 0, hide), text("21", "general", 0, "2"), text("11", "b", 1, "1"), text("12", "a", 0, "1")], []),
    "12",
  );
  // No category comes first, then categories by position, then the channel's own position.
  assert.equal(announceChannel(g, [cat("1", 0), text("11", "x", 0, "1"), text("31", "y", 9, null)], []), "31");
  assert.equal(announceChannel(g, [cat("1", 1), cat("2", 0), text("11", "x", 0, "1"), text("21", "y", 3, "2")], []), "21");
  // Announcement and voice channels are not text channels; nothing public: the first copied.
  assert.equal(announceChannel(g, [{ id: "5", type: 5, name: "general", position: 0 }, text("6", "p", 0, null, hide)], ["7", "8"]), "7");
});

// ---- item 13: files ----

test("download: built with a redirect mode workerd accepts; a redirect or error status fails", async () => {
  const seen: string[] = [];
  const env = {
    FILE_FETCH: async (req: Request) => {
      seen.push(req.redirect);
      const path = new URL(req.url).pathname;
      if (path === "/moved") {
        return new Response(null, { status: 302, headers: { location: "https://elsewhere.test/" } });
      }
      return path === "/gone" ? new Response(null, { status: 404 }) : new Response(new Uint8Array(44_100));
    },
  } as unknown as Env;
  const ok = await download(env, "https://cdn.discordapp.com/ok", 44_100);
  assert.equal(ok.kind, "ok");
  assert.equal(ok.kind === "ok" && ok.bytes.length, 44_100);
  assert.deepEqual(await download(env, "https://cdn.discordapp.com/moved", 1), { kind: "download_3xx" });
  assert.deepEqual(await download(env, "https://cdn.discordapp.com/gone", 1), { kind: "download_4xx" });
  assert.deepEqual(await download(env, "https://cdn.discordapp.com/big", 26 * 1024 * 1024), { kind: "too_large" });
  assert.deepEqual([...new Set(seen)], ["manual"]);
});

test("every relay Request uses only options workerd accepts", async () => {
  const { readdir, readFile } = await import("node:fs/promises");
  const dir = new URL("../worker/", import.meta.url);
  for (const f of await readdir(dir)) {
    const src = await readFile(new URL(f, dir), "utf8");
    // workerd: redirect is "follow" or "manual"; no `mode`, `credentials`, `cache: "no-store"`
    // (refused before compatibility date 2024-11-11), `integrity`, `keepalive` or `priority`.
    assert.doesNotMatch(src, /redirect:\s*"error"/, f);
    assert.doesNotMatch(src, /\b(mode|credentials|integrity|keepalive|priority|referrerPolicy):\s*"/, f);
  }
});

test("files: what became of each is counted, per move and over all moves; nothing else kept", async () => {
  const relay = makeRelay();
  // The file every "…0" message in #general carries is gone at the CDN.
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 404);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const meta = relay.moves.storage(GROUP).data.get("meta") as Record<string, unknown>;
  assert.deepEqual(meta.file_outcomes, { download_4xx: 25 });
  assert.equal(meta.files_missing, 25);
  const totals = await (await relay.api.get(relay.api.idFromName("singleton")).fetch(
    new Request("https://do/file_outcomes", { method: "POST", body: "{}" }),
  )).json();
  assert.equal(totals.download_4xx, 25);
  assert.equal(totals.brought, 0);
  const first = await openRecord(GROUP, relay.ds.records.find((r) => r.conversation_id === "01JPOLLISGENERAL") as never);
  assert.deepEqual(first.missing, [{ name: "a.png", size: 1234 }]);
});

test("refetch: a live move brings in the files it missed, as edits that add them; once", async () => {
  const relay = makeRelay();
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 302);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  assert.equal(relay.ds.states.get(GROUP), "live");
  const messages = relay.ds.records.length;
  // The CDN answers again (as it would have, but for the relay's own bug).
  relay.mock.cdnStatus.clear();
  const r = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.status, 200, r.text);
  assert.deepEqual(r.json, { started: true, running: true, file_outcomes: { download_3xx: 25 } });
  await drain(relay);
  const edits = relay.ds.records.slice(messages);
  assert.equal(edits.length, 25);
  assert.ok(edits.every((e) => e.kind === "edit" && e.quiet && e.attachments.length === 1));
  const edit = await openRecord(GROUP, edits[0] as never);
  assert.equal(edit.files.length, 1);
  assert.match(edit.files[0].id, /^v2-[0-9a-f]{64}$/);
  assert.deepEqual(edit.keep, [{ name: "a.png", size: 1234 }]);
  assert.equal(edit.edited_at, null, "the message's own edit time stays");
  assert.equal(edits[0].sent_at_ms, (relay.ds.records[0] as { sent_at_ms: number }).sent_at_ms + 1);
  // Nothing missing now: asking again does nothing; a run already going says so.
  const again = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(again.json.started, false);
  assert.equal(again.json.running, false);
  assert.equal(again.json.file_outcomes.brought, 25);
  const meta = relay.moves.storage(GROUP).data.get("meta") as Record<string, unknown>;
  assert.equal(meta.refetch, null);
  assert.equal(meta.files_missing, 0);
});

test("refetch: a move from before the counts (files_missing unknown) runs once; a member may not ask", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1" }]);
  await drain(relay);
  const storage = relay.moves.storage(GROUP);
  const meta = storage.data.get("meta") as Record<string, unknown>;
  delete meta.files_missing;
  storage.data.set("meta", meta);
  const r = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.json.started, true);
  const bad = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: "nope" } });
  assert.equal(bad.status, 401);
});

// ---- item 5, claims: collected by the device that started them ----

async function pickupPair(seed: number) {
  const p = new Uint8Array(32).fill(seed);
  return { p: base64url(p), h: await pickupHash(p) };
}

test("pickup hash: the same as the core's (SHA-256 of the secret, base64url)", async () => {
  // pollis-core discord_claim: the_pickup_secret_is_bound_to_r_and_never_is_r.
  assert.equal(await pickupHash(new Uint8Array(32)), "Zmh6rfhivXdsj8GLjp-OIAiXFIVu4jOzkCpZHQ1fKSU");
});

test("claim page: the attestation waits for the device with the pickup secret, once", async () => {
  const relay = makeRelay();
  const N = "B".repeat(43);
  const { p, h } = await pickupPair(3);
  const start = await relay.call("GET", `/claim/start?n=${N}&ret=page-${h}`);
  assert.equal(start.status, 302);
  const state = new URL(start.headers.get("location") as string).searchParams.get("state") as string;
  assert.equal(state, `claim.${N}.page-${h}`);
  const code = relay.mock.identify(U_PLAIN);
  const back = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code, state })}`);
  assert.equal(back.status, 200);
  assert.equal(back.headers.get("location"), null);
  assert.ok(back.text.includes("Signed in with Discord"));
  assert.ok(back.text.includes(`href="pollis://discord-claim?n=${N}"`), back.text);
  assert.ok(!back.text.includes("attestation"), "the page never carries the attestation");
  // Someone with the copied link (it has `h`, not `p`) gets nothing.
  const wrong = await pickupPair(4);
  const nope = await relay.call("POST", "/claim/pickup", { body: { n: N, p: wrong.p } });
  assert.deepEqual(nope.json, { state: "waiting" });
  const hp = await relay.call("POST", "/claim/pickup", { body: { n: N, p: h } });
  assert.deepEqual(hp.json, { state: "waiting" }, "the hash itself is not the secret");
  const got = await relay.call("POST", "/claim/pickup", { body: { n: N, p } });
  assert.equal(got.status, 200);
  assert.equal(typeof got.json.attestation, "string");
  const twice = await relay.call("POST", "/claim/pickup", { body: { n: N, p } });
  assert.deepEqual(twice.json, { state: "waiting" }, "handed over once, then gone");
  assert.equal(relay.pickups.storage(N).data.size, 0);
});

test("claim page: an error waits too; nothing is kept past 15 minutes; the first result stands", async () => {
  const relay = makeRelay();
  const N = "C".repeat(43);
  const { p, h } = await pickupPair(5);
  await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: `claim.${N}.page-${h}` })}`);
  // A crafted link with the same nonce and another hash does not replace it.
  const other = await pickupPair(6);
  await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: `claim.${N}.page-${other.h}` })}`);
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: N, p: other.p } })).json, { state: "waiting" });
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: N, p } })).json, { error: "access_denied" });

  const M = "D".repeat(43);
  await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: `claim.${M}.page-${h}` })}`);
  await relay.advance(PICKUP_TTL_MS + 1);
  assert.equal(relay.pickups.storage(M).data.size, 0);
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: M, p } })).json, { state: "waiting" });
});

test("claim pickup refuses a malformed request", async () => {
  const relay = makeRelay();
  assert.equal((await relay.call("POST", "/claim/pickup", { body: { n: "x", p: "y" } })).status, 400);
  assert.equal((await relay.call("GET", "/claim/pickup")).status, 405);
});
