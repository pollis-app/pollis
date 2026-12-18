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

import { announceChannel, channelSlug, escapeMarkdown, everyonePermissions } from "../worker/guild-channels.ts";
import { inviteText, rateLimitWait, RUNNING_TTL_MS } from "../worker/move.ts";
import { download, MAX_FILE_BYTES } from "../worker/files.ts";
import { checkState, signState, STATE_DOMAIN } from "../worker/ticket.ts";
import { readSecret } from "../worker/env.ts";
import { messageId } from "../worker/ids.ts";
import { pickupHash, PICKUP_TTL_MS } from "../worker/claim-pickup.ts";
import { base64url } from "../worker/crypto.ts";
import type { Env } from "../worker/env.ts";
import {
  CH,
  callback,
  claimState,
  configureMove,
  deviceKey,
  drain,
  G1,
  GROUP,
  linkMove,
  makeRelay,
  openRecord,
  type Relay,
  TEST_PUBLIC_KEY,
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

test("the post channel: #general if @everyone sees it; else the first such text channel; else none", () => {
  const g = "900";
  const VIEW = 1n << 10n;
  const deny = [{ id: g, type: 0, allow: "0", deny: String(VIEW) }];
  const allow = [{ id: g, type: 0, allow: String(VIEW), deny: "0" }];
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
  assert.equal(announceChannel(g, [cat("1", 0), text("11", "chat", 0, "1"), text("12", "💬general", 5, "1")], VIEW), "12");
  assert.equal(channelSlug("💬General"), "general");
  // A #general @everyone may not view does not.
  assert.equal(announceChannel(g, [text("21", "general", 0, null, deny), text("12", "a", 1, null)], VIEW), "12");
  // Only the channel's own overwrites count (a category's apply through the synced copy).
  assert.equal(announceChannel(g, [cat("2", 0, deny), text("21", "general", 0, "2")], VIEW), "21");
  // No category comes first, then categories by position, then the channel's own position.
  assert.equal(announceChannel(g, [cat("1", 0), text("11", "x", 0, "1"), text("31", "y", 9, null)], VIEW), "31");
  assert.equal(announceChannel(g, [cat("1", 1), cat("2", 0), text("11", "x", 0, "1"), text("21", "y", 3, "2")], VIEW), "21");
  // @everyone without View Channel: only a channel that allows it to @everyone is public.
  assert.equal(announceChannel(g, [text("11", "general", 0, null), text("12", "open", 1, null, allow)], 0n), "12");
  // Administrator sees everything.
  assert.equal(announceChannel(g, [text("11", "general", 0, null, deny)], 1n << 3n), "11");
  // Nothing verifiably public, or the role unknown: post nothing (never a copied private channel).
  assert.equal(announceChannel(g, [{ id: "5", type: 5, name: "general", position: 0 }, text("6", "p", 0, null, deny)], VIEW), null);
  assert.equal(announceChannel(g, [text("11", "general", 0, null)], null), null);
  assert.equal(everyonePermissions({ roles: [{ id: g, permissions: "1024" }] }, g), VIEW);
  assert.equal(everyonePermissions({ roles: [] }, g), null);
});

test("no public channel: the invite is neither posted nor pinned, reminders post nothing", async () => {
  const relay = makeRelay();
  // @everyone may view nothing on this server.
  const guild = relay.mock.guilds.get(G1) as { roles: { id: string; permissions: string }[] };
  guild.roles[0].permissions = "0";
  await linkMove(relay, U_OWNER, G1);
  // Every channel is private here, so each goes to a secret channel with its own key (#2555).
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1", key: { key_id: 1, public_key: TEST_PUBLIC_KEY } }]);
  assert.equal(relay.mock.posts.length, 0);
  assert.equal(relay.mock.pins.length, 0);
  await drain(relay);
  const r = await relay.call("POST", "/v1/moves/remind", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.json.posted, 0);
  assert.equal(relay.mock.posts.length, 0);
});

test("a move callback with a state the relay did not sign records nothing", async () => {
  const relay = makeRelay();
  const state = await begin(relay, { return: "page" });
  const unsigned = state.slice(0, state.lastIndexOf("."));
  const r = await callback(relay, unsigned, { error: "access_denied" });
  assert.equal(r.status, 400);
  assert.equal(relay.ds.linkErrors.has(GROUP), false);
  // The signed one still works.
  const code = relay.mock.authorize(U_OWNER, G1);
  assert.equal((await callback(relay, state, { code, guild_id: G1, permissions: "0" })).status, 200);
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

test("files: what became of each is counted; only a miss worth retrying is noted, by Discord ids", async () => {
  const relay = makeRelay();
  // The file every "…0" message in #general carries is gone at the CDN.
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 404);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const storage = relay.moves.storage(GROUP);
  const meta = storage.data.get("meta") as Record<string, unknown>;
  assert.deepEqual(meta.file_outcomes, { download_4xx: 25 });
  const noted = [...storage.data.keys()].filter((k) => k.startsWith("missed:"));
  assert.equal(noted.length, 25);
  assert.match(noted[0], new RegExp(`^missed:${CH.GENERAL}:[0-9]+$`));
  assert.deepEqual(storage.data.get(noted[0]), { a: ["1"], r: 0 });
  const totals = await (await relay.api.get(relay.api.idFromName("singleton")).fetch(
    new Request("https://do/file_outcomes", { method: "POST", body: "{}" }),
  )).json();
  assert.equal(totals.download_4xx, 25);
  assert.equal(totals.brought, 0);
  const first = await openRecord(GROUP, relay.ds.records.find((r) => r.conversation_id === "01JPOLLISGENERAL") as never);
  assert.deepEqual(first.missing, [{ name: "a.png", size: 1234 }]);
});

test("files: too large or without a link is not noted, so a re-fetch has nothing to do", async () => {
  const relay = makeRelay();
  for (const list of relay.mock.messages.values()) {
    for (const m of list as { attachments: { size: number }[] }[]) {
      for (const a of m.attachments) {
        a.size = 30 * 1024 * 1024;
      }
    }
  }
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const storage = relay.moves.storage(GROUP);
  assert.deepEqual((storage.data.get("meta") as Record<string, unknown>).file_outcomes, { too_large: 25 });
  assert.equal([...storage.data.keys()].filter((k) => k.startsWith("missed:")).length, 0);
  const r = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.json.started, false, "nothing worth retrying");
});

test("refetch: retries only the noted files, posts edits that add them, at most once a day", async () => {
  const relay = makeRelay();
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 302);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  assert.equal(relay.ds.states.get(GROUP), "live");
  const messages = relay.ds.records.length;
  relay.mock.cdnStatus.clear();
  const cdnCalls: string[] = [];
  const files = relay.env.FILE_FETCH as (r: Request) => Promise<Response>;
  relay.env.FILE_FETCH = async (r: Request) => {
    if (new URL(r.url).hostname === "cdn.discordapp.com") {
      cdnCalls.push(r.url);
    }
    return files(r);
  };
  const r = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.status, 200, r.text);
  assert.equal(r.json.started, true);
  assert.deepEqual(r.json.file_outcomes, { download_3xx: 25 });
  await drain(relay);
  assert.equal(cdnCalls.length, 25, "only the noted files, each once");
  const edits = relay.ds.records.slice(messages);
  assert.equal(edits.length, 25);
  assert.ok(edits.every((e) => e.kind === "edit" && e.quiet && e.attachments.length === 1));
  const edit = await openRecord(GROUP, edits[0] as never);
  assert.equal(edit.files.length, 1);
  assert.deepEqual(edit.keep, [{ name: "a.png", size: 1234 }]);
  assert.equal(edit.edited_at, null, "the message's own edit time stays");
  const storage = relay.moves.storage(GROUP);
  assert.equal([...storage.data.keys()].filter((k) => k.startsWith("missed:")).length, 0, "nothing noted now");
  const meta = storage.data.get("meta") as Record<string, unknown>;
  assert.equal(meta.files_done, 25, "each file counted once");
  // Nothing noted: asking again does nothing. And within a day, nothing even if there were.
  const again = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(again.json.started, false);
  storage.data.set(`missed:${CH.GENERAL}:1`, ["1"]);
  assert.equal((await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } })).json.started, false);
  relay.clock.t += 24 * 60 * 60 * 1000;
  assert.equal((await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } })).json.started, true);
});

test("refetch: a move from before #2545 re-reads its older messages whole, once; a member may not ask", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const storage = relay.moves.storage(GROUP);
  // As a move copied before #2545 would look: no tracking, no misses noted.
  const meta = storage.data.get("meta") as Record<string, unknown>;
  delete meta.files_tracked_since;
  storage.data.set("meta", meta);
  const messages = relay.ds.records.length;
  const bad = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: "nope" } });
  assert.equal(bad.status, 401);
  relay.clock.t += 1000;
  const r = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.json.started, true);
  await drain(relay);
  assert.equal(relay.ds.records.length - messages, 25, "an edit for each older message with a file");
  const after = storage.data.get("meta") as Record<string, unknown>;
  assert.equal(after.legacy_refetched, true);
  relay.clock.t += 24 * 60 * 60 * 1000;
  assert.equal((await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } })).json.started, false, "once");
});

test("refetch: when Discord answers for no noted message, each is tried once, its note kept; nothing stays stuck", async () => {
  const relay = makeRelay();
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 404);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  relay.mock.cdnStatus.clear();
  const r = await relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.json.started, true);
  // Discord throws on every call now.
  let calls = 0;
  relay.env.DISCORD_FETCH = async () => {
    calls += 1;
    throw new Error("down");
  };
  for (let i = 0; i < 10; i++) {
    await relay.advance(60 * 60 * 1000);
  }
  const storage = relay.moves.storage(GROUP);
  const meta = storage.data.get("meta") as Record<string, unknown>;
  assert.equal(meta.refetch_missed, false, "the pass ended");
  assert.equal([...storage.data.keys()].filter((k) => k.startsWith("missed:")).length, 25, "every note kept for tomorrow");
  assert.ok(calls <= 25 * 3, `each message tried once (the API's own retries aside): ${calls}`);
  assert.ok((storage.alarm as number) > relay.clock.t + 24 * 60 * 60 * 1000, "back to the move's own alarm");
});

/** A live move whose #general files all failed once (404), with `extra` more such messages. */
async function failedMove(extra = 0) {
  const relay = makeRelay();
  for (let i = 0; i < extra; i++) {
    relay.mock.addMessage(CH.GENERAL, Date.parse("2026-11-02T00:00:00Z") + i * 1000, `extra ${i}0`, U_PLAIN);
  }
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 404);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  assert.equal(relay.ds.states.get(GROUP), "live");
  return relay;
}

function counting(relay: Relay) {
  const calls = { cdn: 0, message: 0 };
  const files = relay.env.FILE_FETCH as (r: Request) => Promise<Response>;
  relay.env.FILE_FETCH = async (r: Request) => {
    if (new URL(r.url).hostname === "cdn.discordapp.com") {
      calls.cdn += 1;
    }
    return files(r);
  };
  const api = relay.env.DISCORD_FETCH as (r: Request) => Promise<Response>;
  relay.env.DISCORD_FETCH = async (r: Request) => {
    if (/\/channels\/[0-9]+\/messages\/[0-9]+$/.test(new URL(r.url).pathname)) {
      calls.message += 1;
    }
    return api(r);
  };
  return calls;
}

const noted = (relay: Relay) => [...relay.moves.storage(GROUP).data.keys()].filter((k) => k.startsWith("missed:"));
const refetchNow = async (relay: Relay) => relay.call("POST", "/v1/moves/refetch", { body: { group_id: GROUP, ticket: await ticket(relay) } });

test("refetch: 30 notes that keep failing are each tried once, then the pass ends until the next day", async () => {
  const relay = await failedMove(5);
  assert.equal(noted(relay).length, 30);
  const calls = counting(relay);
  assert.equal((await refetchNow(relay)).json.started, true);
  for (let i = 0; i < 50; i++) {
    await relay.advance(1000);
  }
  assert.equal(calls.message, 30, "each noted message read once");
  assert.equal(calls.cdn, 30, "each noted file downloaded once");
  const meta = relay.moves.storage(GROUP).data.get("meta") as Record<string, unknown>;
  assert.equal(meta.refetch_missed, false, "the pass ended");
  assert.equal(noted(relay).length, 30, "still noted, for the next day");
  assert.equal((meta.file_outcomes as Record<string, number>).download_4xx, 60, "the copy's 30, then this pass's 30");
  assert.equal((await refetchNow(relay)).json.started, false, "not again today");
  relay.clock.t += 24 * 60 * 60 * 1000;
  relay.mock.cdnStatus.clear();
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.equal(noted(relay).length, 0, "the next day's pass brought them");
});

test("refetch: Discord's rate limit is waited out, and the pass goes on from where it stopped", async () => {
  const relay = await failedMove();
  relay.mock.cdnStatus.clear();
  assert.equal((await refetchNow(relay)).json.started, true);
  relay.mock.forced429.push({ re: /\/messages\/[0-9]+$/, retry_after: 30, global: false });
  const t0 = relay.clock.t;
  await relay.moves.runDueAlarms(relay.clock.t);
  const storage = relay.moves.storage(GROUP);
  assert.ok((storage.alarm as number) >= t0 + 30_000, "rescheduled after Discord's wait");
  assert.equal((storage.data.get("meta") as Record<string, unknown>).refetch_missed, true, "not given up");
  assert.equal(noted(relay).length, 25);
  await relay.advance(31_000);
  await drain(relay);
  assert.equal(noted(relay).length, 0);
});

test("refetch: a batch the DS refuses is passed over, its notes kept for tomorrow; the later notes are still reached", async () => {
  const relay = await failedMove(5);
  relay.mock.cdnStatus.clear();
  const before = relay.ds.records.length;
  assert.equal(noted(relay).length, 30);
  assert.equal((await refetchNow(relay)).json.started, true);
  relay.ds.refuseRecords = 1;
  for (let i = 0; i < 20; i++) {
    await relay.advance(60_000);
  }
  assert.equal(relay.ds.records.length - before, 5, "the second batch is brought");
  assert.equal(noted(relay).length, 25, "the refused batch's notes stay");
  const meta = relay.moves.storage(GROUP).data.get("meta") as Record<string, unknown>;
  assert.equal(meta.refetch_missed, false, "the pass ended");
  assert.equal((meta.file_outcomes as Record<string, number>).brought, 5, "only what was stored is counted");
  relay.clock.t += 24 * 60 * 60 * 1000;
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.equal(noted(relay).length, 0);
  const after = relay.moves.storage(GROUP).data.get("meta") as Record<string, unknown>;
  assert.equal((after.file_outcomes as Record<string, number>).brought, 30, "each brought file counted once");
  assert.equal(after.files_done, 30);
});

test("refetch: one message Discord will not serve does not hold up the others", async () => {
  const relay = await failedMove();
  relay.mock.cdnStatus.clear();
  const bad = noted(relay).sort()[0];
  const badId = bad.split(":")[2];
  const api = relay.env.DISCORD_FETCH as (r: Request) => Promise<Response>;
  relay.env.DISCORD_FETCH = async (r: Request) =>
    new URL(r.url).pathname.endsWith(`/messages/${badId}`) ? new Response("{}", { status: 500 }) : api(r);
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.deepEqual(noted(relay), [bad], "every other note brought; the bad one waits");
});

test("refetch: a note whose message has no file left is dropped, not read every day", async () => {
  const relay = await failedMove();
  relay.mock.cdnStatus.clear();
  const key = noted(relay).sort()[0];
  const id = key.split(":")[2];
  for (const list of relay.mock.messages.values()) {
    for (const m of list as { id: string; attachments: unknown[] }[]) {
      if (m.id === id) {
        m.attachments = [];
      }
    }
  }
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.ok(!noted(relay).includes(key));
});

test("refetch: Discord's wait is bounded, and never pushes past the move's own end", async () => {
  for (const wait of [1e306, Infinity]) {
    const relay = await failedMove();
    relay.mock.cdnStatus.clear();
    assert.equal((await refetchNow(relay)).json.started, true);
    relay.mock.forced429.push({ re: /\/messages\/[0-9]+$/, retry_after: wait, global: false });
    await relay.moves.runDueAlarms(relay.clock.t);
    const storage = relay.moves.storage(GROUP);
    const alarm = storage.alarm as number;
    assert.ok(Number.isFinite(alarm) && alarm <= relay.clock.t + 60 * 60 * 1000, `${wait}: ${alarm - relay.clock.t}`);
    // A move about to reach its end: its own alarm comes first.
    const meta = storage.data.get("meta") as Record<string, unknown>;
    meta.copy_started_at = relay.clock.t - RUNNING_TTL_MS + 60_000;
    storage.data.set("meta", meta);
    relay.mock.forced429.push({ re: /\/messages\/[0-9]+$/, retry_after: 600, global: false });
    await relay.moves.runDueAlarms(alarm);
    assert.ok((storage.alarm as number) <= (meta.copy_started_at as number) + RUNNING_TTL_MS, "not past the move's end");
  }
  assert.equal(rateLimitWait(-5), rateLimitWait(Number.NaN));
});

test("refetch: one pass handles a message once: the legacy walk's new notes wait for the next day", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const storage = relay.moves.storage(GROUP);
  const meta = storage.data.get("meta") as Record<string, unknown>;
  delete meta.files_tracked_since;
  storage.data.set("meta", meta);
  relay.clock.t += 1000;
  // The legacy walk's downloads fail: it notes all 25 in this round.
  relay.mock.cdnStatus.set("https://cdn.discordapp.com/attachments/a.png", 404);
  const calls = counting(relay);
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.equal(noted(relay).length, 25);
  assert.equal(calls.message, 0, "the noted walk of the same pass passes over them");
  assert.equal(calls.cdn, 25, "each file tried once in the pass");
  relay.clock.t += 24 * 60 * 60 * 1000;
  relay.mock.cdnStatus.clear();
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.equal(noted(relay).length, 0, "the next day's pass brings them");
  assert.equal(calls.message, 25);
});

test("refetch: a long legacy walk with Discord errors along the way finishes over days, never reading a page twice", async () => {
  const relay = makeRelay();
  // 1,000 more messages in #general: 13 pages, all older than when notes began.
  for (let i = 0; i < 1000; i++) {
    relay.mock.addMessage(CH.GENERAL, Date.parse("2026-11-02T00:00:00Z") + i * 1000, `bulk ${i}`, U_PLAIN);
  }
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  await drain(relay);
  const storage = relay.moves.storage(GROUP);
  const meta = storage.data.get("meta") as Record<string, unknown>;
  delete meta.files_tracked_since;
  storage.data.set("meta", meta);
  relay.clock.t += 1000;
  // Page reads answer 500 now and then, and at one point six times running (a give-up).
  const served = new Map<string, number>();
  let n = 0;
  const api = relay.env.DISCORD_FETCH as (r: Request) => Promise<Response>;
  relay.env.DISCORD_FETCH = async (r: Request) => {
    const url = new URL(r.url);
    if (/\/channels\/[0-9]+\/messages$/.test(url.pathname) && r.method === "GET") {
      n += 1;
      if (n % 3 === 0 || (n >= 8 && n < 14)) {
        return new Response("{}", { status: 500 });
      }
      const after = url.searchParams.get("after") ?? "";
      served.set(after, (served.get(after) ?? 0) + 1);
    }
    return api(r);
  };
  for (let day = 0; day < 4 && (storage.data.get("meta") as Record<string, unknown>).legacy_refetched !== true; day++) {
    await refetchNow(relay);
    for (let i = 0; i < 60; i++) {
      await relay.advance(20 * 60 * 1000);
    }
    relay.clock.t += 24 * 60 * 60 * 1000;
  }
  const done = storage.data.get("meta") as Record<string, unknown>;
  assert.equal(done.legacy_refetched, true, "finished");
  assert.ok([...served.values()].every((c) => c === 1), `a page read twice: ${JSON.stringify([...served])}`);
  assert.equal(served.size, Math.ceil(1250 / 100), "every page read");
});

test("refetch: an edit the DS sets aside for a newer one leaves its note for the next day", async () => {
  const relay = await failedMove();
  relay.mock.cdnStatus.clear();
  const first = relay.ds.records.find((r) => r.kind === "message" && r.attachments.length === 0 && r.conversation_id === "01JPOLLISGENERAL") as never;
  // A Discord edit of the first noted message that the DS holds, newer than any re-fetch.
  const target = [...relay.moves.storage(GROUP).data.keys()].filter((k) => k.startsWith("missed:")).sort()[0];
  const discordId = target.split(":")[2];
  const pollisId = await messageId(GROUP, CH.GENERAL, discordId);
  relay.ds.records.push({ ...(first as object), id: "e-newer", kind: "edit", target_id: pollisId, sent_at_ms: 9e15, attachments: [] } as never);
  assert.equal((await refetchNow(relay)).json.started, true);
  await drain(relay);
  assert.deepEqual(noted(relay), [target], "only the set-aside one is still noted");
  const note = relay.moves.storage(GROUP).data.get(target) as { a: string[]; r: number };
  assert.deepEqual(note.a, ["1"]);
});

test("the OAuth state's key is derived from the move key, not the move key itself", async () => {
  const relay = makeRelay();
  const signed = (await signState(relay.env, "claim.x")) as string;
  const raw = await readSecret(relay.env.MOVE_TICKET_KEY);
  const plain = await crypto.subtle.importKey("raw", Uint8Array.from(atob(raw as string), (c) => c.charCodeAt(0)), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const underMoveKey = base64url(new Uint8Array(await crypto.subtle.sign("HMAC", plain, new TextEncoder().encode(`${STATE_DOMAIN}\0claim.x`))));
  assert.notEqual(signed.split(".").pop(), underMoveKey);
  assert.equal(await checkState(relay.env, `claim.x.${underMoveKey}`), null, "a state signed with the move key itself is refused");
  assert.equal(await checkState(relay.env, signed), "claim.x");
});

test("download: a declared length over the cap is refused unread; a longer stream stops at the cap", async () => {
  let pulled = 0;
  const big = (declare: boolean) =>
    new Response(
      new ReadableStream({
        pull(c) {
          pulled += 1024 * 1024;
          c.enqueue(new Uint8Array(1024 * 1024));
        },
      }),
      { headers: declare ? { "content-length": String(30 * 1024 * 1024) } : {} },
    );
  const env = (declare: boolean) => ({ FILE_FETCH: async () => big(declare) }) as unknown as Env;
  assert.deepEqual(await download(env(true), "https://cdn.discordapp.com/x", 1), { kind: "too_large" });
  assert.ok(pulled <= 2 * 1024 * 1024, `read before refusing: ${pulled}`);
  pulled = 0;
  assert.deepEqual(await download(env(false), "https://cdn.discordapp.com/x", 1), { kind: "too_large" });
  assert.ok(pulled <= MAX_FILE_BYTES + 3 * 1024 * 1024, `read no further than the cap: ${pulled}`);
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
  assert.ok(state.startsWith(`claim.${N}.page-${h}.-.`), state);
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

test("claim page: a forged callback (a state the relay did not sign) keeps nothing", async () => {
  const relay = makeRelay();
  const N = "C".repeat(43);
  const { p, h } = await pickupPair(5);
  // The review's case: `?error=` with a hand-made state, no Discord sign-in.
  const forged = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: `claim.${N}.page-${h}` })}`);
  assert.equal(forged.status, 400);
  assert.equal(relay.pickups.instances.size, 0, "nothing held");
  // A signed state whose signature was altered, or whose time ran out, is refused too.
  const state = await claimState(relay, N, `page-${h}`);
  const tampered = state.slice(0, -2) + (state.endsWith("AA") ? "BB" : "AA");
  assert.equal((await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: tampered })}`)).status, 400);
  relay.clock.t += 15 * 60_000 + 1;
  assert.equal((await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state })}`)).status, 400);
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: N, p } })).json, { state: "waiting" });
});

test("claim page: the first result stands; a later error or sign-in through the same link replaces nothing", async () => {
  const relay = makeRelay();
  const N = "E".repeat(43);
  const { p, h } = await pickupPair(7);
  const state = await claimState(relay, N, `page-${h}`);
  // The real sign-in lands first.
  const first = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code: relay.mock.identify(U_PLAIN), state })}`);
  assert.equal(first.status, 200);
  // Then a copied link's holder: an error callback, then their own sign-in. Neither replaces it.
  const poison = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state })}`);
  assert.equal(poison.status, 409);
  assert.ok(poison.text.includes("could not be saved"), poison.text);
  const replace = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code: relay.mock.identify(U_OWNER), state })}`);
  assert.equal(replace.status, 409);
  const got = await relay.call("POST", "/claim/pickup", { body: { n: N, p } });
  const b64 = got.json.attestation.split(".")[0].replace(/-/g, "+").replace(/_/g, "/");
  const payload = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4)), (c) => c.charCodeAt(0))));
  assert.equal(payload.discord_user_id, U_PLAIN, "the first sign-in's account");
});

test("claim page: a sign-in may replace a held error of the same link, never the reverse; 15 minutes at most", async () => {
  const relay = makeRelay();
  const N = "F".repeat(43);
  const { p, h } = await pickupPair(8);
  const state = await claimState(relay, N, `page-${h}`);
  await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state })}`);
  const retry = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code: relay.mock.identify(U_PLAIN), state })}`);
  assert.equal(retry.status, 200, "cancelled, then tried again");
  assert.equal(typeof (await relay.call("POST", "/claim/pickup", { body: { n: N, p } })).json.attestation, "string");
  // A held error is not replaced by a sign-in through a link with another hash.
  const M = "G".repeat(43);
  const other = await pickupPair(9);
  await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: await claimState(relay, M, `page-${h}`) })}`);
  const crafted = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ code: relay.mock.identify(U_OWNER), state: await claimState(relay, M, `page-${other.h}`) })}`);
  assert.equal(crafted.status, 409);
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: M, p: other.p } })).json, { state: "waiting" });
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: M, p } })).json, { error: "access_denied" });
  // Kept at most 15 minutes.
  const K = "H".repeat(43);
  await relay.call("GET", `/oauth/callback?${new URLSearchParams({ error: "access_denied", state: await claimState(relay, K, `page-${h}`) })}`);
  await relay.advance(PICKUP_TTL_MS + 1);
  assert.equal(relay.pickups.storage(K).data.size, 0);
  assert.deepEqual((await relay.call("POST", "/claim/pickup", { body: { n: K, p } })).json, { state: "waiting" });
});

test("claim pickup refuses a malformed request", async () => {
  const relay = makeRelay();
  assert.equal((await relay.call("POST", "/claim/pickup", { body: { n: "x", p: "y" } })).status, 400);
  assert.equal((await relay.call("GET", "/claim/pickup")).status, 405);
});
