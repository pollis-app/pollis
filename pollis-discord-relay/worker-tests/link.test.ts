/*
 * Installations, links, the OAuth callback, preview and channel configuration, against a mocked
 * Discord.
 *
 *   node --test worker-tests/*.test.ts   (or `pnpm test` in pollis-discord-relay/)
 */

import test from "node:test";
import assert from "node:assert/strict";

import {
  CH,
  CLIENT_ID,
  G1,
  G2,
  ORIGIN,
  U_ADMIN_EVERYONE,
  U_MOD,
  U_OWNER,
  U_OWNER2,
  U_PLAIN,
  callback,
  configure,
  createInstallation,
  linkGuild,
  makeRelay,
  newVerifier,
  startLink,
} from "./harness.ts";
import { snowflakeAt } from "../worker/discord.ts";

test("POST /v1/installations returns an id and a prs_ secret; only its SHA-256 is stored", async () => {
  const relay = makeRelay();
  const r = await relay.call("POST", "/v1/installations", { body: {} });
  assert.equal(r.status, 201);
  assert.match(r.json.installation_id, /^[a-z2-7]{26}$/);
  assert.match(r.json.secret, /^prs_[A-Za-z0-9_-]{43}$/);
  assert.deepEqual(Object.keys(r.json).sort(), ["installation_id", "secret"]);
  const stored = JSON.stringify([...relay.installations.storage(r.json.installation_id).data.values()]);
  assert.ok(!stored.includes(r.json.secret), "the secret itself is never stored");
  assert.ok(!stored.includes(r.json.secret.slice(4)), "nor its random part");
});

test("POST /v1/installations has a global rate limit (60 a minute), no per-client state", async () => {
  const relay = makeRelay();
  for (let i = 0; i < 60; i++) {
    assert.equal((await relay.call("POST", "/v1/installations", { body: {} })).status, 201);
  }
  const r = await relay.call("POST", "/v1/installations", { body: {} });
  assert.equal(r.status, 429);
  assert.equal(r.json.error, "rate_limited");
  assert.ok(r.json.retry_after_ms > 0 && r.json.retry_after_ms <= 60_000);
  relay.clock.t += 60_000;
  assert.equal((await relay.call("POST", "/v1/installations", { body: {} })).status, 201);
});

test("app endpoints need the installation secret: missing, malformed or wrong is 401", async () => {
  const relay = makeRelay();
  await createInstallation(relay);
  const challenge = "a".repeat(43);
  for (const secret of [undefined, "nope", "prs_" + "A".repeat(43)]) {
    for (const path of ["/v1/links", "/v1/pull", "/v1/unlink"]) {
      const r = await relay.call("POST", path, { secret, body: { challenge } });
      assert.equal(r.status, 401, `${path} with ${secret}`);
      assert.equal(r.json.error, "unauthorized");
      assert.equal(typeof r.json.message, "string");
    }
  }
});

test("POST /v1/links: exact authorize_url shape, state = installation.link, 15 minutes", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await startLink(relay, inst.secret);
  assert.match(link.link_id, /^[a-z2-7]{26}$/);
  assert.equal(
    link.authorize_url,
    `https://discord.com/oauth2/authorize?client_id=${CLIENT_ID}&scope=bot%20identify&permissions=66560` +
      `&response_type=code&redirect_uri=${encodeURIComponent(ORIGIN + "/oauth/callback")}` +
      `&state=${inst.installation_id}.${link.link_id}`,
  );
  assert.equal(link.expires_at, relay.clock.t + 15 * 60_000);
  const bad = await relay.call("POST", "/v1/links", { secret: inst.secret, body: { challenge: "short" } });
  assert.equal(bad.status, 400);
});

test("POST /v1/links keeps at most 5 pending links (oldest dropped)", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const links = [];
  for (let i = 0; i < 6; i++) {
    links.push(await startLink(relay, inst.secret));
    relay.clock.t += 1;
  }
  const keys = [...relay.installations.storage(inst.installation_id).data.keys()].filter((k) => k.startsWith("link:"));
  assert.equal(keys.length, 5);
  assert.ok(!keys.includes(`link:${links[0].link_id}`));
  const r = await callback(relay, `${inst.installation_id}.${links[0].link_id}`, { code: relay.mock.authorize(U_OWNER, G1) });
  assert.equal(r.status, 400);
  assert.match(r.text, /expired/);
});

for (const [who, user] of [
  ["the owner", U_OWNER],
  ["Manage Server through a role", U_MOD],
] as const) {
  test(`callback links the server for ${who}; HTML escapes the name; user token never stored`, async () => {
    const relay = makeRelay();
    const inst = await createInstallation(relay);
    const link = await linkGuild(relay, inst, user, G1);
    assert.equal(link.page.status, 200);
    assert.match(link.page.headers.get("content-type") ?? "", /text\/html/);
    assert.match(link.page.text, /Linked Dragon&#39;s Den &lt;&amp;&gt; to Pollis\. You can close this tab and go back to Pollis\./);
    assert.ok(!link.page.text.includes("<script"));
    assert.ok(!/src=|href=/.test(link.page.text), "no external assets");
    const binding = relay.guilds.storage(G1).data.get("binding") as { installation_id: string; link_id: string };
    assert.equal(binding.installation_id, inst.installation_id);
    assert.equal(binding.link_id, link.link_id);
    const stored = JSON.stringify([...relay.installations.storage(inst.installation_id).data.values()]);
    assert.ok(!stored.includes("user-token"), "the user's access token is discarded");
    assert.ok(relay.mock.botGuilds.has(G1));
    const pull = await relay.call("POST", "/v1/pull", { secret: inst.secret, body: {} });
    assert.deepEqual(pull.json.links, [{ link_id: link.link_id, guild_id: G1, guild_name: "Dragon's Den <&>", status: "linked" }]);
  });
}

test("callback: Administrator through @everyone is enough", async () => {
  const relay = makeRelay();
  const g = relay.mock.guilds.get(G1)!;
  // @everyone = View Channels + Administrator.
  g.roles[0].permissions = String(1024 + 8);
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_ADMIN_EVERYONE, G1);
  assert.equal(link.page.status, 200);
});

test("callback refuses a user without Manage Server, and the bot leaves", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_PLAIN, G1);
  assert.equal(link.page.status, 403);
  assert.match(link.page.text, /Administrator or Manage Server/);
  assert.deepEqual(relay.mock.left, [G1]);
  assert.ok(!relay.mock.botGuilds.has(G1));
  assert.equal(relay.guilds.storage(G1).data.get("binding"), undefined);
});

test("callback refuses a server already linked to another installation; the bot stays", async () => {
  const relay = makeRelay();
  const a = await createInstallation(relay);
  const b = await createInstallation(relay);
  assert.equal((await linkGuild(relay, a, U_OWNER, G1)).page.status, 200);
  const second = await linkGuild(relay, b, U_OWNER, G1);
  assert.equal(second.page.status, 409);
  assert.match(second.page.text, /already linked to another Pollis group\. Unlink it there first/);
  assert.deepEqual(relay.mock.left, []);
  assert.ok(relay.mock.botGuilds.has(G1));
  const binding = relay.guilds.storage(G1).data.get("binding") as { installation_id: string };
  assert.equal(binding.installation_id, a.installation_id);
  // The refused link stays pending, never bound.
  const pull = await relay.call("POST", "/v1/pull", { secret: b.secret, body: {} });
  assert.deepEqual(pull.json.links, []);
});

test("the same installation re-linking a server replaces its old link", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const first = await linkGuild(relay, inst, U_OWNER, G1);
  const second = await linkGuild(relay, inst, U_OWNER, G1);
  assert.equal(second.page.status, 200);
  const pull = await relay.call("POST", "/v1/pull", { secret: inst.secret, body: {} });
  assert.deepEqual(pull.json.links.map((l: { link_id: string }) => l.link_id), [second.link_id]);
  assert.notEqual(first.link_id, second.link_id);
});

test("callback: unknown, malformed or expired state, and access_denied, link nothing", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await startLink(relay, inst.secret);
  const state = `${inst.installation_id}.${link.link_id}`;

  for (const s of ["", "garbage", `${inst.installation_id}.${"a".repeat(26)}`, `${"b".repeat(26)}.${link.link_id}`, `${state}.x`]) {
    const r = await callback(relay, s, { code: relay.mock.authorize(U_OWNER, G1) });
    assert.equal(r.status, 400, s);
    assert.match(r.text, /expired/);
  }
  const denied = await callback(relay, state, { error: "access_denied", error_description: "The resource owner denied" });
  assert.equal(denied.status, 400);
  assert.match(denied.text, /Linking cancelled/);

  relay.clock.t += 15 * 60_000 + 1;
  const late = await callback(relay, state, { code: relay.mock.authorize(U_OWNER, G1), guild_id: G1 });
  assert.equal(late.status, 400);
  assert.match(late.text, /expired/);
  // No code was ever exchanged, so the bot never joined.
  assert.ok(!relay.mock.log.some((l) => l.path === "/oauth2/token"));
  assert.equal(relay.mock.botGuilds.size, 0);
});

test("callback refuses when Discord's guild does not match the guild_id parameter", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await startLink(relay, inst.secret);
  const code = relay.mock.authorize(U_OWNER2, G2);
  const r = await callback(relay, `${inst.installation_id}.${link.link_id}`, { code, guild_id: G1 });
  assert.equal(r.status, 400);
  assert.match(r.text, /does not match/);
  assert.equal(relay.guilds.storage(G2).data.get("binding"), undefined);
  assert.deepEqual(relay.mock.left, [G2]);
});

test("callback: a code Discord rejects links nothing", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await startLink(relay, inst.secret);
  const r = await callback(relay, `${inst.installation_id}.${link.link_id}`, { code: "forged" });
  assert.equal(r.status, 400);
  assert.match(r.text, /did not accept/);
});

test("preview needs the right verifier; pending shows nulls; linked shows the filtered snapshot", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await startLink(relay, inst.secret);
  const path = `/v1/links/${link.link_id}/preview`;

  const wrong = await relay.call("POST", path, { body: { installation_id: inst.installation_id, verifier: newVerifier() } });
  assert.equal(wrong.status, 403);
  assert.equal(wrong.json.error, "forbidden");
  const short = await relay.call("POST", path, { body: { installation_id: inst.installation_id, verifier: "x" } });
  assert.equal(short.status, 400);
  const otherInst = await createInstallation(relay);
  const elsewhere = await relay.call("POST", path, { body: { installation_id: otherInst.installation_id, verifier: link.verifier } });
  assert.equal(elsewhere.status, 404);

  const pending = await relay.call("POST", path, { body: { installation_id: inst.installation_id, verifier: link.verifier } });
  assert.equal(pending.status, 200);
  assert.deepEqual(pending.json, { status: "pending", guild: null, channels: null, config: null });

  const code = relay.mock.authorize(U_OWNER, G1);
  assert.equal((await callback(relay, `${inst.installation_id}.${link.link_id}`, { code, guild_id: G1 })).status, 200);
  const linked = await relay.call("POST", path, { body: { installation_id: inst.installation_id, verifier: link.verifier } });
  assert.equal(linked.status, 200);
  assert.equal(linked.json.status, "linked");
  assert.deepEqual(Object.keys(linked.json.guild).sort(), ["emojis", "icon", "id", "name", "owner_id", "roles"]);
  assert.equal(linked.json.guild.name, "Dragon's Den <&>");
  assert.equal(linked.json.channels.length, 7);
  for (const c of linked.json.channels) {
    for (const k of Object.keys(c)) {
      assert.ok(["id", "type", "name", "position", "parent_id", "topic", "permission_overwrites", "last_message_id"].includes(k), k);
    }
  }
  assert.equal(linked.json.config, null);
});

test("config: validation", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_OWNER, G1);
  const ok = { discord_channel_id: CH.GENERAL, pollis_channel_id: "chan_1" };
  const cases: [unknown, unknown, number][] = [
    [[{ discord_channel_id: CH.OTHER_GENERAL, pollis_channel_id: "x" }], { mode: "all" }, 400],
    [[{ discord_channel_id: CH.CATEGORY, pollis_channel_id: "x" }], { mode: "all" }, 400],
    [[{ discord_channel_id: CH.FORUM, pollis_channel_id: "x" }], { mode: "all" }, 400],
    [[{ discord_channel_id: CH.GENERAL, pollis_channel_id: "has space" }], { mode: "all" }, 400],
    [[{ discord_channel_id: CH.GENERAL, pollis_channel_id: "x".repeat(65) }], { mode: "all" }, 400],
    [[{ discord_channel_id: CH.GENERAL, pollis_channel_id: "" }], { mode: "all" }, 400],
    [[ok, ok], { mode: "all" }, 400],
    [Array.from({ length: 501 }, (_, i) => ({ discord_channel_id: String(500000000000000000n + BigInt(i)), pollis_channel_id: "x" })), { mode: "all" }, 400],
    [[ok], { mode: "sometimes" }, 400],
    [[ok], { mode: "since" }, 400],
    [[ok], { mode: "all" }, 200],
  ];
  for (const [channels, backfill, status] of cases) {
    const r = await configure(relay, inst, link, channels as never, backfill);
    assert.equal(r.status, status, JSON.stringify(channels).slice(0, 80) + JSON.stringify(backfill));
    if (status === 400) {
      assert.equal(r.json.error, "bad_request");
    }
  }
  const wrong = await configure(relay, inst, { ...link, verifier: newVerifier() }, [ok]);
  assert.equal(wrong.status, 403);
});

test("config refuses a link Discord has not authorized yet", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await startLink(relay, inst.secret);
  const r = await configure(relay, inst, link, []);
  assert.equal(r.status, 409);
  assert.equal(r.json.error, "not_linked");
});

test("config: start_after for all / since / none; voice text chat accepted; existing channels keep theirs", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_OWNER, G1);
  const general = relay.mock.messages.get(CH.GENERAL)!;
  const lastGeneral = general[general.length - 1].id as string;

  const all = await configure(relay, inst, link, [{ discord_channel_id: CH.GENERAL, pollis_channel_id: "p-general" }], { mode: "all" });
  assert.equal(all.status, 200);
  assert.deepEqual(all.json.channels, [{ discord_channel_id: CH.GENERAL, name: "general", pollis_channel_id: "p-general", start_after: "0" }]);

  const since = 1_780_000_000_000;
  const r2 = await configure(
    relay,
    inst,
    link,
    [
      { discord_channel_id: CH.GENERAL, pollis_channel_id: "p-general-2" },
      { discord_channel_id: CH.NEWS, pollis_channel_id: "p-news" },
      { discord_channel_id: CH.VOICE, pollis_channel_id: "p-voice" },
    ],
    { mode: "since", since_ms: since },
  );
  assert.equal(r2.status, 200);
  assert.deepEqual(r2.json.channels, [
    { discord_channel_id: CH.GENERAL, name: "general", pollis_channel_id: "p-general-2", start_after: "0" },
    { discord_channel_id: CH.NEWS, name: "announcements", pollis_channel_id: "p-news", start_after: ((BigInt(since) - 1420070400000n) << 22n).toString() },
    { discord_channel_id: CH.VOICE, name: "Lounge", pollis_channel_id: "p-voice", start_after: snowflakeAt(since) },
  ]);

  const r3 = await configure(
    relay,
    inst,
    link,
    [
      { discord_channel_id: CH.GENERAL, pollis_channel_id: "p-general" },
      { discord_channel_id: CH.EMPTY, pollis_channel_id: "p-empty" },
    ],
    { mode: "none" },
  );
  assert.equal(r3.status, 200);
  assert.equal(r3.json.channels[0].start_after, "0");
  assert.equal(r3.json.channels[1].start_after, "0");

  const r4 = await configure(relay, inst, link, [{ discord_channel_id: CH.NEWS, pollis_channel_id: "p-news" }], { mode: "none" });
  const news = relay.mock.messages.get(CH.NEWS)!;
  assert.equal(r4.json.channels[0].start_after, news[news.length - 1].id);
  assert.notEqual(lastGeneral, news[news.length - 1].id);

  const preview = await relay.call("POST", `/v1/links/${link.link_id}/preview`, {
    body: { installation_id: inst.installation_id, verifier: link.verifier },
  });
  assert.equal(preview.json.status, "configured");
  assert.deepEqual(preview.json.config, { channels: r4.json.channels, backfill: { mode: "none" } });
  const binding = relay.guilds.storage(G1).data.get("binding") as { channels: string[] };
  assert.deepEqual(binding.channels, [CH.NEWS]);
});

test("unknown routes and methods answer JSON errors", async () => {
  const relay = makeRelay();
  const a = await relay.call("GET", "/v1/pull");
  assert.equal(a.status, 405);
  const b = await relay.call("POST", "/v1/nothing");
  assert.equal(b.status, 404);
  assert.deepEqual(Object.keys(b.json).sort(), ["error", "message"]);
  const c = await relay.call("POST", "/v1/installations", { raw: "{nope" });
  assert.equal(c.status, 400);
});

test("GET /v1/health answers 200 only once the Discord application is configured", async () => {
  const relay = makeRelay();
  const ok = await relay.call("GET", "/v1/health");
  assert.equal(ok.status, 200);
  assert.deepEqual(ok.json, { ok: true });
  (relay.env as unknown as Record<string, unknown>).DISCORD_CLIENT_ID = "__DISCORD_CLIENT_ID__";
  const not = await relay.call("GET", "/v1/health");
  assert.equal(not.status, 503);
  assert.equal(not.json.error, "not_configured");
  assert.equal((await relay.call("POST", "/v1/health", { body: {} })).status, 405);
});
