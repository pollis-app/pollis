/*
 * Imported authors' server profiles (#1180, docs/discord-move.md → "Imported authors"): each
 * record names its author as Discord shows them in the server (nickname, else global name,
 * else username) and carries their picture (server picture, else their own), fetched from the
 * CDN once and stored as a shared object, never a link. The backfill reads each author once;
 * a live message's member refreshes them.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { avatarPath, avatarUrl, serverName } from "../worker/authors.ts";
import { normalizeMessage } from "../worker/discord.ts";
import { AVATAR_PNG, CH, configureMove, drain, G1, GROUP, linkMove, makeRelay, openRecord, ticket, U_MOD, U_OWNER, U_PLAIN } from "./harness.ts";

test("the name and picture Discord shows in a server", () => {
  assert.equal(serverName("Nick", "Global", "user"), "Nick");
  assert.equal(serverName(null, "Global", "user"), "Global");
  assert.equal(serverName(null, null, "user"), "user");
  assert.equal(serverName(null, null, ""), "Unknown");
  assert.equal(avatarPath(G1, U_PLAIN, { nick: null, avatar: "srv" }, "own"), `guilds/${G1}/users/${U_PLAIN}/avatars/srv`);
  assert.equal(avatarPath(G1, U_PLAIN, { nick: "x", avatar: null }, "own"), `avatars/${U_PLAIN}/own`);
  assert.equal(avatarPath(G1, U_PLAIN, null, null), null, "Discord's default picture is not brought");
  assert.equal(avatarPath(G1, U_PLAIN, { nick: null, avatar: "../x" }, null), null, "a hash is never a path");
  assert.equal(avatarPath("../1", U_PLAIN, null, "own"), null);
  assert.equal(avatarUrl(`avatars/${U_PLAIN}/own`), `https://cdn.discordapp.com/avatars/${U_PLAIN}/own.png?size=128`);
  // The Gateway's member rides with the message; the REST list has none.
  const m = normalizeMessage({ id: "1", author: { id: U_PLAIN, username: "p", avatar: "own" }, member: { nick: "Nick", avatar: null } }, CH.QUIET);
  assert.deepEqual(m.member, { nick: "Nick", avatar: null });
  assert.equal(m.author.avatar, "own");
  assert.equal(normalizeMessage({ id: "1", author: { id: U_PLAIN } }, CH.QUIET).member, null);
});

test("backfill: every author's server name and picture, read once and stored once", async () => {
  const relay = makeRelay();
  const guild = relay.mock.guilds.get(G1)!;
  guild.profiles = new Map([[U_PLAIN, { nick: "Plain in the Den", avatar: "srvpic" }]]);
  // A member with no nickname but a global name; one who has left the server.
  relay.mock.addMessage(CH.QUIET, relay.clock.t - 3000, "from the mod", U_MOD);
  relay.mock.addMessage(CH.QUIET, relay.clock.t - 2000, "from someone gone", "200000000000000009");
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [
    { discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" },
    { discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" },
  ]);
  await drain(relay);
  const opened = await Promise.all(relay.ds.records.map(async (r) => ({ r, b: await openRecord(GROUP, r) })));
  const plain = opened.filter((x) => x.b.author.id === U_PLAIN);
  assert.equal(plain.length, 250);
  for (const { r, b } of plain) {
    assert.equal(b.author.name, "Plain in the Den");
    assert.equal(typeof b.author.profile_at, "number");
    assert.match(b.author.avatar.id, /^v2-[0-9a-f]{64}$/);
    assert.equal(b.author.avatar.content_type, "image/png");
    assert.ok(r.attachments.includes(b.author.avatar.id), "the record holds a reference to the picture");
  }
  // The server picture, from the CDN once, never its link.
  assert.ok(!JSON.stringify(plain[0].b).includes("cdn.discordapp.com"));
  assert.ok(relay.ds.objects.has(plain[0].b.author.avatar.id), "stored as a shared object");
  assert.equal(plain[0].b.author.avatar.size, AVATAR_PNG.length);
  // Three pages of #general: the member is read once, and kept.
  const reads = relay.mock.log.filter((l) => l.path.endsWith(`/members/${U_PLAIN}`));
  assert.equal(reads.length, 1);
  const mod = opened.find((x) => x.b.author.id === U_MOD)!.b;
  assert.equal(mod.author.name, "user2", "no nickname, no global name: the username");
  assert.equal(mod.author.avatar.id, plain[0].b.author.avatar.id, "the same picture is one object");
  const gone = opened.find((x) => x.b.author.id === "200000000000000009")!.b;
  assert.equal(gone.author.name, "user9", "not in the server any more: their own name");
  assert.equal(typeof gone.author.profile_at, "number");

  // Live: the Gateway's member is the newest profile, and is kept for the copy.
  relay.clock.t += 60_000;
  const live = relay.mock.addMessage(CH.QUIET, relay.clock.t, "renamed", U_PLAIN);
  live.member = { nick: "Plain, renamed", avatar: null };
  await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "create", guild_id: G1, channel_id: CH.QUIET, id: live.id, message: live }) }),
  );
  const rec = relay.ds.records.find((x) => !x.quiet)!;
  const body = await openRecord(GROUP, rec);
  assert.equal(body.author.name, "Plain, renamed");
  assert.ok(body.author.profile_at > plain[0].b.author.profile_at, "newer than the backfill's");
  assert.ok(body.author.avatar, "no server picture: their own");
  assert.notEqual(body.author.avatar.id, undefined);
  assert.equal((relay.moves.storage(GROUP).data.get(`author:${U_PLAIN}`) as { name: string }).name, "Plain, renamed");

  // Finish forgets every author and picture with the rest.
  await relay.call("POST", "/v1/moves/finish", { body: { group_id: GROUP, ticket: await ticket(relay), lock_channels: false } });
  const left = [...relay.moves.storage(GROUP).data.keys()].filter((k) => k.startsWith("author:") || k.startsWith("avatar:"));
  assert.deepEqual(left, []);
});

test("a picture Discord will not serve, or no room for it: the record keeps the name but no profile", async () => {
  const relay = makeRelay();
  relay.mock.guilds.get(G1)!.profiles = new Map([[U_PLAIN, { nick: "Nick", avatar: "broken" }]]);
  relay.mock.cdnStatus.set(`https://cdn.discordapp.com/guilds/${G1}/users/${U_PLAIN}/avatars/broken.png`, 404);
  relay.mock.addMessage(CH.QUIET, relay.clock.t - 1000, "hello", U_PLAIN);
  const full = relay.mock.addMessage(CH.QUIET, relay.clock.t - 500, "ten files", U_OWNER);
  full.attachments = Array.from({ length: 10 }, (_, i) => ({ id: String(i + 1), filename: `f${i}.txt`, size: 4, url: `https://cdn.discordapp.com/attachments/f${i}.txt`, content_type: "text/plain" }));
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }]);
  await drain(relay);
  const opened = await Promise.all(relay.ds.records.map(async (r) => ({ r, b: await openRecord(GROUP, r) })));
  const hello = opened.find((x) => x.b.content === "hello")!;
  assert.equal(hello.b.author.name, "Nick");
  assert.equal(hello.b.author.profile_at, undefined, "an app keeps the picture it holds");
  assert.equal(hello.r.attachments.length, 0);
  const ten = opened.find((x) => x.b.content === "ten files")!;
  assert.equal(ten.r.attachments.length, 10, "the DS's cap: the picture is left out");
  assert.equal(ten.b.author.name, "Owner");
  assert.equal(ten.b.author.profile_at, undefined);
});
