/*
 * POST /v1/pull: the cursor walk, request budget, rate limits, isolation between installations,
 * the edit/delete buffer, and unlink.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import {
  CH,
  G1,
  G2,
  U_OWNER,
  U_OWNER2,
  configure,
  createInstallation,
  linkGuild,
  makeRelay,
  type Relay,
} from "./harness.ts";
import { normalizeMessage } from "../worker/discord.ts";

test("only an https link on Discord's attachment host passes (#2462)", () => {
  const urls = [
    "https://cdn.discordapp.com/attachments/1/2/a.png?ex=1",
    "https://media.discordapp.net/attachments/1/2/a.png",
    "http://cdn.discordapp.com/a.png",
    "https://cdn.discordapp.com:8443/a.png",
    "https://user:pw@cdn.discordapp.com/a.png",
    "https://evil.example/a.png",
    "not a url",
    42,
  ];
  const m = normalizeMessage(
    { id: "1", attachments: urls.map((url) => ({ filename: "a.png", size: 1, url })) },
    "2",
  );
  assert.deepEqual(
    m.attachments.map((a) => a.url),
    ["https://cdn.discordapp.com/attachments/1/2/a.png?ex=1", null, null, null, null, null, null, null],
  );
});

async function setup(channels = [CH.GENERAL, CH.NEWS], backfill: unknown = { mode: "all" }) {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_OWNER, G1);
  const r = await configure(
    relay,
    inst,
    link,
    channels.map((c, i) => ({ discord_channel_id: c, pollis_channel_id: `p${i}` })),
    backfill,
  );
  assert.equal(r.status, 200, r.text);
  relay.mock.log = [];
  return { relay, inst, link };
}

async function pull(relay: Relay, secret: string, body: Record<string, unknown> = {}) {
  const r = await relay.call("POST", "/v1/pull", { secret, body });
  assert.equal(r.status, 200, r.text);
  return r.json;
}

/** Advances a cursor map past every returned message, as the App does. */
function advance(cursors: Record<string, string>, messages: { channel_id: string; id: string }[]) {
  for (const m of messages) {
    cursors[m.channel_id] = m.id;
  }
}

test("an installation with no configured link answers empty without calling Discord", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  await linkGuild(relay, inst, U_OWNER, G1);
  relay.mock.log = [];
  const r = await pull(relay, inst.secret);
  assert.deepEqual(r.channels, []);
  assert.deepEqual(r.messages, []);
  assert.deepEqual(r.events, []);
  assert.equal(r.more, false);
  assert.equal(r.retry_after_ms, null);
  assert.equal(r.links[0].status, "linked");
  assert.deepEqual(relay.mock.log, []);
  const meta = relay.installations.storage(inst.installation_id).data.get("meta") as { last_pull_at: number };
  assert.equal(meta.last_pull_at, relay.clock.t);
});

test("pull walks each channel oldest first, honours max, sets more, and ends caught up", async () => {
  const { relay, inst, link } = await setup();
  const cursors: Record<string, string> = {};
  const seen: string[] = [];
  let first = true;
  for (let round = 0; round < 20; round++) {
    const r = await pull(relay, inst.secret, { cursors, max: 50 });
    if (first) {
      assert.deepEqual(r.links, [{ link_id: link.link_id, guild_id: G1, guild_name: "Dragon's Den <&>", status: "configured" }]);
      assert.deepEqual(r.channels.map((c: { discord_channel_id: string }) => c.discord_channel_id), [CH.GENERAL, CH.NEWS]);
      assert.equal(r.messages.length, 50);
      assert.equal(r.more, true);
      first = false;
    }
    assert.ok(r.messages.length <= 50);
    // Oldest first within each channel.
    const byChannel = new Map<string, bigint[]>();
    for (const m of r.messages) {
      byChannel.set(m.channel_id, [...(byChannel.get(m.channel_id) ?? []), BigInt(m.id)]);
    }
    for (const ids of byChannel.values()) {
      assert.deepEqual(ids, [...ids].sort((a, b) => (a < b ? -1 : 1)));
    }
    seen.push(...r.messages.map((m: { id: string }) => m.id));
    advance(cursors, r.messages);
    if (!r.more) {
      break;
    }
  }
  assert.equal(seen.length, 253);
  assert.equal(new Set(seen).size, 253);

  // Caught up: one channel-list read, no message reads.
  relay.mock.log = [];
  const idle = await pull(relay, inst.secret, { cursors });
  assert.deepEqual(idle.messages, []);
  assert.equal(idle.more, false);
  assert.deepEqual(relay.mock.log.map((l) => l.path), [`/guilds/${G1}/channels`]);
});

test("messages are normalised: listed fields only, CDN attachment links only, ms timestamps, replies, stickers", async () => {
  const { relay, inst } = await setup([CH.GENERAL]);
  const r = await pull(relay, inst.secret, { max: 10 });
  const m0 = r.messages[0];
  assert.deepEqual(Object.keys(m0).sort(), [
    "attachments", "author", "channel_id", "content", "edited_timestamp", "id", "reply_to", "sticker_names", "timestamp", "type",
  ]);
  assert.deepEqual(Object.keys(m0.author).sort(), ["bot", "global_name", "id", "username"]);
  assert.equal(typeof m0.timestamp, "number");
  assert.equal(m0.edited_timestamp, null);
  // #2462: the signed CDN link passes, for the App to download the file now; the media proxy's does not.
  assert.deepEqual(m0.attachments, [
    { filename: "a.png", size: 1234, content_type: "image/png", url: "https://cdn.discordapp.com/signed?ex=1" },
  ]);
  assert.ok(!JSON.stringify(r).includes("proxy_url"));
  assert.ok(!JSON.stringify(r).includes("https://media/"));
  const reply = r.messages.find((m: { type: number }) => m.type === 19);
  assert.equal(reply.reply_to, r.messages[r.messages.indexOf(reply) - 1].id);
  assert.deepEqual(r.messages[5].sticker_names, ["wave"]);
  assert.deepEqual(r.messages[4].sticker_names, []);
  assert.equal(r.messages[0].author.bot, false);
});

test("system message types are still returned (with their type) so the App's cursor moves past them", async () => {
  const { relay, inst } = await setup([CH.QUIET]);
  relay.mock.addMessage(CH.QUIET, relay.clock.t, "", U_OWNER, 7);
  const r = await pull(relay, inst.secret);
  assert.deepEqual(r.messages.map((m: { type: number }) => m.type), [0, 7]);
});

test("unchanged channels are skipped by last_message_id; the request cursor wins over start_after", async () => {
  const { relay, inst } = await setup([CH.GENERAL, CH.NEWS, CH.EMPTY]);
  const general = relay.mock.messages.get(CH.GENERAL)!;
  const news = relay.mock.messages.get(CH.NEWS)!;
  const cursors = { [CH.GENERAL]: general[general.length - 1].id as string, [CH.NEWS]: news[0].id as string };
  const r = await pull(relay, inst.secret, { cursors });
  assert.deepEqual(r.messages.map((m: { content: string }) => m.content), ["news 1", "news 2"]);
  assert.deepEqual(relay.mock.log.map((l) => l.path), [`/guilds/${G1}/channels`, `/channels/${CH.NEWS}/messages`]);
  assert.match(relay.mock.log[1].query, new RegExp(`after=${news[0].id}`));
  assert.equal(r.more, false);
});

test("backfill none starts at the present; new messages then flow", async () => {
  const { relay, inst } = await setup([CH.GENERAL], { mode: "none" });
  const r1 = await pull(relay, inst.secret);
  assert.deepEqual(r1.messages, []);
  relay.mock.addMessage(CH.GENERAL, relay.clock.t, "fresh", U_OWNER);
  const r2 = await pull(relay, inst.secret);
  assert.deepEqual(r2.messages.map((m: { content: string }) => m.content), ["fresh"]);
});

test("at most 6 Discord requests per pull", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_OWNER, G1);
  // Seven moved channels.
  const ids: string[] = [];
  const g = relay.mock.guilds.get(G1)!;
  for (let i = 0; i < 7; i++) {
    const id = String(410000000000000000n + BigInt(i));
    g.channels.push({ id, type: 0, name: `c${i}`, position: 10 + i, parent_id: null, last_message_id: null, guild_id: G1 });
    relay.mock.addMessage(id, relay.clock.t - 1000, `in c${i}`, U_OWNER);
    ids.push(id);
  }
  await configure(relay, inst, link, ids.map((id, i) => ({ discord_channel_id: id, pollis_channel_id: `p${i}` })));
  relay.mock.log = [];
  const r = await pull(relay, inst.secret, { max: 50 });
  assert.equal(relay.mock.log.length, 6);
  assert.equal(r.messages.length, 5);
  assert.equal(r.more, true);
});

test("a 429 mid-pull returns the partial result with retry_after_ms", async () => {
  const { relay, inst } = await setup([CH.NEWS, CH.GENERAL]);
  relay.mock.forced429.push({ re: new RegExp(`^/channels/${CH.GENERAL}/messages$`), retry_after: 5.5, global: false });
  const r = await pull(relay, inst.secret);
  assert.deepEqual(r.messages.map((m: { content: string }) => m.content), ["news 0", "news 1", "news 2"]);
  assert.equal(r.retry_after_ms, 5500);
  assert.equal(r.more, true);
  // A short wait is slept out instead (under ~1 s).
  relay.clock.t += 6000;
  relay.mock.forced429.push({ re: new RegExp(`^/channels/${CH.GENERAL}/messages$`), retry_after: 0.25, global: false });
  const r2 = await pull(relay, inst.secret, { cursors: { [CH.NEWS]: r.messages[2].id } });
  assert.equal(r2.retry_after_ms, null);
  assert.equal(r2.messages.length, 30);
});

test("a global 429 on the channel list answers at once with nothing and retry_after_ms", async () => {
  const { relay, inst } = await setup([CH.NEWS]);
  relay.mock.forced429.push({ re: /\/channels$/, retry_after: 3, global: true });
  const r = await pull(relay, inst.secret);
  assert.deepEqual(r.messages, []);
  assert.equal(r.retry_after_ms, 3000);
  // The global block holds for every route until it passes.
  const r2 = await pull(relay, inst.secret);
  assert.ok(r2.retry_after_ms > 1000);
  assert.equal(relay.mock.log.filter((l) => l.path.endsWith("/channels")).length, 1);
});

test("a server's messages are only ever served to the installation it is bound to", async () => {
  const relay = makeRelay();
  const a = await createInstallation(relay);
  const b = await createInstallation(relay);
  const la = await linkGuild(relay, a, U_OWNER, G1);
  const lb = await linkGuild(relay, b, U_OWNER2, G2);
  await configure(relay, a, la, [{ discord_channel_id: CH.NEWS, pollis_channel_id: "a" }]);
  await configure(relay, b, lb, [{ discord_channel_id: CH.OTHER_GENERAL, pollis_channel_id: "b" }]);

  // B cannot configure A's channels onto its own link.
  const steal = await configure(relay, b, lb, [{ discord_channel_id: CH.GENERAL, pollis_channel_id: "b" }]);
  assert.equal(steal.status, 400);
  // B cannot use A's link with its own verifier or installation id.
  const viaB = await relay.call("POST", `/v1/links/${la.link_id}/preview`, { body: { installation_id: b.installation_id, verifier: lb.verifier } });
  assert.equal(viaB.status, 404);
  // Cursors for the other server's channels are ignored.
  relay.mock.log = [];
  const ra = await pull(relay, a.secret, { cursors: { [CH.OTHER_GENERAL]: "0" } });
  assert.ok(ra.messages.every((m: { channel_id: string }) => m.channel_id === CH.NEWS));
  assert.ok(!JSON.stringify(ra).includes("other place"));
  assert.ok(relay.mock.log.every((l) => !l.path.includes(G2) && !l.path.includes(CH.OTHER_GENERAL)));
  const rb = await pull(relay, b.secret, { cursors: { [CH.NEWS]: "0", [CH.GENERAL]: "0" } });
  assert.ok(rb.messages.length === 5 && rb.messages.every((m: { channel_id: string }) => m.channel_id === CH.OTHER_GENERAL));
  assert.deepEqual(rb.links.map((l: { guild_id: string }) => l.guild_id), [G2]);

  // B unlinking A's link id does nothing to A.
  const u = await relay.call("POST", "/v1/unlink", { secret: b.secret, body: { link_id: la.link_id } });
  assert.equal(u.status, 404);
  assert.equal((await pull(relay, a.secret)).links.length, 1);
});

async function gatewayEvent(relay: Relay, guild: string, body: Record<string, unknown>) {
  const res = await relay.guilds.get(guild).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ guild_id: guild, ...body }) }),
  );
  return res.json();
}

test("edits and deletes are buffered per installation, served in seq order, and dropped on ack", async () => {
  const { relay, inst } = await setup([CH.GENERAL]);
  const id = relay.mock.messages.get(CH.GENERAL)![0].id as string;
  assert.deepEqual(
    await gatewayEvent(relay, G1, {
      kind: "edit",
      channel_id: CH.GENERAL,
      id,
      content: "edited",
      edited_timestamp: 5,
      attachments: [{ filename: "b.txt", size: 9, content_type: null }],
    }),
    { forwarded: true },
  );
  await gatewayEvent(relay, G1, { kind: "delete", channel_id: CH.GENERAL, id });
  // Not a selected channel: dropped at the Guild object.
  assert.deepEqual(await gatewayEvent(relay, G1, { kind: "delete", channel_id: CH.NEWS, id }), { forwarded: false });
  // A server nobody linked.
  assert.deepEqual(await gatewayEvent(relay, G2, { kind: "delete", channel_id: CH.OTHER_GENERAL, id }), { forwarded: false });

  const r1 = await pull(relay, inst.secret, { max: 1 });
  assert.deepEqual(r1.events, [
    { seq: 1, kind: "edit", channel_id: CH.GENERAL, id, content: "edited", edited_timestamp: 5, attachments: [{ filename: "b.txt", size: 9, content_type: null }] },
    { seq: 2, kind: "delete", channel_id: CH.GENERAL, id },
  ]);
  const r2 = await pull(relay, inst.secret, { max: 1, ack_events: 1 });
  assert.deepEqual(r2.events.map((e: { seq: number }) => e.seq), [2]);
  const r3 = await pull(relay, inst.secret, { max: 1, ack_events: 2 });
  assert.deepEqual(r3.events, []);
  await gatewayEvent(relay, G1, { kind: "delete", channel_id: CH.GENERAL, id });
  assert.deepEqual((await pull(relay, inst.secret, { max: 1 })).events.map((e: { seq: number }) => e.seq), [3]);
});

test("the event buffer is capped at 1000 (oldest dropped) and serves 100 per pull", async () => {
  const { relay, inst } = await setup([CH.GENERAL]);
  for (let i = 0; i < 1005; i++) {
    await gatewayEvent(relay, G1, { kind: "delete", channel_id: CH.GENERAL, id: String(500000000000000000n + BigInt(i)) });
  }
  const keys = [...relay.installations.storage(inst.installation_id).data.keys()].filter((k) => k.startsWith("ev:"));
  assert.equal(keys.length, 1000);
  const r = await pull(relay, inst.secret, { max: 1 });
  assert.equal(r.events.length, 100);
  assert.equal(r.events[0].seq, 6);
  assert.equal(r.events[99].seq, 105);
});

test("unlink (App or admin device): the bot leaves, the binding and buffer go, nothing more is served", async () => {
  for (const via of ["app", "client"] as const) {
    const { relay, inst, link } = await setup([CH.GENERAL]);
    await gatewayEvent(relay, G1, { kind: "delete", channel_id: CH.GENERAL, id: "1" });
    if (via === "app") {
      const r = await relay.call("POST", "/v1/unlink", { secret: inst.secret, body: { link_id: link.link_id } });
      assert.equal(r.status, 200);
      assert.deepEqual(r.json, {});
    } else {
      const wrong = await relay.call("POST", `/v1/links/${link.link_id}/unlink`, { body: { installation_id: inst.installation_id, verifier: "x".repeat(43) } });
      assert.equal(wrong.status, 403);
      const r = await relay.call("POST", `/v1/links/${link.link_id}/unlink`, { body: { installation_id: inst.installation_id, verifier: link.verifier } });
      assert.equal(r.status, 200);
      assert.deepEqual(r.json, {});
    }
    assert.deepEqual(relay.mock.left, [G1]);
    assert.equal(relay.guilds.storage(G1).data.get("binding"), undefined);
    relay.mock.log = [];
    const after = await pull(relay, inst.secret, { cursors: { [CH.GENERAL]: "0" } });
    assert.deepEqual(after, { links: [], channels: [], messages: [], events: [], more: false, retry_after_ms: null });
    assert.deepEqual(relay.mock.log, []);
    assert.deepEqual(await gatewayEvent(relay, G1, { kind: "delete", channel_id: CH.GENERAL, id: "1" }), { forwarded: false });
    // The server can now be linked by another installation.
    const other = await createInstallation(relay);
    assert.equal((await linkGuild(relay, other, U_OWNER, G1)).page.status, 200);
  }
});

test("a rate-limited leave is retried by the Guild object's alarm", async () => {
  const { relay, inst, link } = await setup([CH.GENERAL]);
  relay.mock.forced429.push({ re: /^\/users\/@me\/guilds\//, retry_after: 10, global: false });
  await relay.call("POST", "/v1/unlink", { secret: inst.secret, body: { link_id: link.link_id } });
  assert.deepEqual(relay.mock.left, []);
  assert.ok(relay.guilds.storage(G1).data.get("leave"));
  await relay.advance(11_000);
  assert.deepEqual(relay.mock.left, [G1]);
  assert.equal(relay.guilds.storage(G1).data.get("leave"), undefined);
});

test("GUILD_DELETE (bot removed) unlinks that server's link without a leave call", async () => {
  const { relay, inst } = await setup([CH.GENERAL]);
  await relay.guilds.get(G1).fetch(new Request("https://do/guild_removed", { method: "POST", body: JSON.stringify({ guild_id: G1 }) }));
  const r = await pull(relay, inst.secret);
  assert.deepEqual(r.links, []);
  assert.ok(!relay.mock.log.some((l) => l.method === "DELETE"));
});

test("pull validates its body", async () => {
  const { relay, inst } = await setup([CH.GENERAL]);
  for (const body of [{ max: 0 }, { max: 51 }, { max: 1.5 }, { cursors: { x: "1" } }, { cursors: { [CH.GENERAL]: "abc" } }, { cursors: [] }, { ack_events: -1 }, { ack_events: "1" }]) {
    const r = await relay.call("POST", "/v1/pull", { secret: inst.secret, body });
    assert.equal(r.status, 400, JSON.stringify(body));
    assert.equal(r.json.error, "bad_request");
  }
});
