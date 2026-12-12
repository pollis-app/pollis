/*
 * Moving a group (#1180): an admin's ticket starts a move, Discord's Add to server binds the
 * server (one per group, both ways), the review reads its structure, configure pins the invite
 * and starts the backfill, which seals every message to the group's ingest key and posts it
 * through the DS, files included and deduplicated; then live forwarding, remind, finish, undo.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { BOT_PERMISSIONS } from "../worker/move.ts";
import { ticketMac } from "../worker/ticket.ts";
import { messageId } from "../worker/ids.ts";
import {
  CH,
  configureMove,
  drain,
  G1,
  GROUP,
  linkMove,
  makeRelay,
  openRecord,
  ticket,
  U_OWNER,
  U_PLAIN,
} from "./harness.ts";

test("the ticket vector matches the DS's", async () => {
  // pollis-delivery/src/ingest.rs: the_ticket_vector_is_pinned (key 32 × 0x01).
  const key = btoa(String.fromCharCode(...new Uint8Array(32).fill(1)));
  assert.equal(await ticketMac(key, "01JGROUP", "01JALICE", 1_800_000_000_000), "6vLjQVLlC8sUbM3fzKMWR7976ZzfZKJwwBeYKrUXvLc");
});

test("begin: needs an admin's ticket; answers Discord's Add to server with the bot's permissions", async () => {
  const relay = makeRelay();
  const bad = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: "x.y.1.z" } });
  assert.equal(bad.status, 401);
  const other = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay, "01JOTHERGROUP") } });
  assert.equal(other.status, 401, "a ticket for another group");
  const r = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.status, 200, r.text);
  const url = new URL(r.json.authorize_url);
  assert.equal(url.searchParams.get("scope"), "bot identify");
  assert.equal(url.searchParams.get("permissions"), BOT_PERMISSIONS);
  assert.match(url.searchParams.get("state") as string, new RegExp(`^move\\.${GROUP}\\.[a-z2-7]{26}$`));
  assert.equal(relay.ds.states.get(GROUP), "linking");
});

test("Add to server binds the server, then goes back to the app", async () => {
  const relay = makeRelay();
  const { location } = await linkMove(relay, U_OWNER, G1);
  assert.equal(location, `pollis://discord-move?group=${GROUP}&result=ok`);
  assert.equal(relay.ds.guilds.get(G1), GROUP);
  assert.equal(relay.ds.states.get(GROUP), "review");
});

test("only the owner or a manager may move a server; a refusal sends the bot away", async () => {
  const relay = makeRelay();
  const { location } = await linkMove(relay, U_PLAIN, G1);
  assert.equal(location, `pollis://discord-move?group=${GROUP}&error=not_allowed`);
  assert.ok(relay.mock.left.includes(G1));
});

test("a server moving into one group cannot be moved into another", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const second = await linkMove(relay, U_OWNER, G1, "01JSECONDGROUPAAAAAAAAAAAA");
  assert.equal(second.location, "pollis://discord-move?group=01JSECONDGROUPAAAAAAAAAAAA&error=server_taken");
  assert.equal(relay.ds.guilds.get(G1), GROUP);
});

test("a cancelled Add to server goes back as cancelled", async () => {
  const relay = makeRelay();
  const begin = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  const state = new URL(begin.json.authorize_url).searchParams.get("state") as string;
  const r = await relay.call("GET", `/oauth/callback?${new URLSearchParams({ state, error: "access_denied" })}`);
  assert.equal(r.headers.get("location"), `pollis://discord-move?group=${GROUP}&error=access_denied`);
});

test("preview reads the server's structure with the bot", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const r = await relay.call("POST", "/v1/moves/preview", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.status, 200, r.text);
  assert.equal(r.json.guild.id, G1);
  assert.ok(r.json.channels.some((c: { id: string }) => c.id === CH.GENERAL));
});

test("backfill: every message sealed to the ingest key, oldest first, quiet, files deduplicated, then live", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const r = await configureMove(relay, [
    { discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" },
    { discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" },
  ]);
  assert.equal(r.status, 200, r.text);
  // The invite is pinned in the first channel.
  assert.equal(relay.mock.pins.length, 1);
  assert.ok(relay.mock.posts[0].content.includes("https://pollis.com/invite/sel.secret"));
  await drain(relay);
  assert.equal(relay.ds.states.get(GROUP), "live");
  // 250 in #general + 3 in #announcements; the bot's own invite post is not copied.
  assert.equal(relay.ds.records.length, 253);
  assert.ok(relay.ds.records.every((x) => x.quiet && x.kind === "message" && x.key_id === 1));
  const general = relay.ds.records.filter((x) => x.conversation_id === "01JPOLLISGENERAL");
  assert.deepEqual(general.map((x) => x.sent_at_ms), [...general.map((x) => x.sent_at_ms)].sort((a, b) => a - b));
  // The relay cannot read what it wrote; a member's key can.
  const first = await openRecord(GROUP, general[0]);
  assert.equal(first.content, "general 0");
  assert.equal(first.author.id, U_PLAIN);
  assert.equal(first.attachments.length, 1);
  assert.match(first.attachments[0].id, /^v2-[0-9a-f]{64}$/);
  // Every "…0" message carries the same file: stored once.
  assert.equal(relay.ds.uploads, 1);
  assert.equal(relay.ds.objects.size, 1);
  const withFile = general.filter((x) => x.attachments.length > 0);
  assert.equal(withFile.length, 25);
  // A reply names the Pollis id of the message it answers.
  const reply = await openRecord(GROUP, general[7]);
  assert.equal(reply.reply_to_id, await messageId(GROUP, CH.GENERAL, reply.reply_to));
  const progress = relay.ds.progress.get(GROUP) as Record<string, number>;
  assert.equal(progress.channels_done, 2);
  assert.equal(progress.messages_done, 253);
  assert.equal(progress.files_done, 26, "25 in #general, 1 in #announcements");
  // Nothing of the content is kept by the relay.
  const kept = JSON.stringify([...relay.moves.storage(GROUP).data.values()]);
  assert.ok(!kept.includes("general 0"), kept.slice(0, 200));
});

test("a rotated ingest key: the relay seals the next records to the new one", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  relay.ds.keyId = 2;
  await drain(relay);
  assert.ok(relay.ds.records.length === 3 && relay.ds.records.every((x) => x.key_id === 2));
});

test("live: new messages, edits and deletes are forwarded through the Gateway path", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }]);
  await drain(relay);
  const raw = relay.mock.addMessage(CH.QUIET, relay.clock.t, "hello live", U_PLAIN);
  const fwd = await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "create", guild_id: G1, channel_id: CH.QUIET, id: raw.id, message: raw }) }),
  );
  assert.equal((await fwd.json()).forwarded, true);
  const live = relay.ds.records.find((x) => !x.quiet);
  assert.ok(live, "a live message counts as new");
  const target = await messageId(GROUP, CH.QUIET, raw.id as string);
  assert.equal(live.id, target);
  await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "edit", guild_id: G1, channel_id: CH.QUIET, id: raw.id, content: "hello, edited", edited_timestamp: relay.clock.t + 1, attachments: [] }) }),
  );
  await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "delete", guild_id: G1, channel_id: CH.QUIET, id: raw.id }) }),
  );
  const edit = relay.ds.records.find((x) => x.kind === "edit");
  const del = relay.ds.records.find((x) => x.kind === "delete");
  assert.equal(edit?.target_id, target);
  assert.equal(del?.target_id, target);
  assert.equal((await openRecord(GROUP, edit as never)).content, "hello, edited");
  // A channel that is not mapped forwards nothing.
  const other = await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "create", guild_id: G1, channel_id: CH.GENERAL, id: "1", message: {} }) }),
  );
  assert.equal((await other.json()).forwarded, false);
});

test("remind: at most once an hour, in every mapped channel", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1" }, { discord_id: CH.EMPTY, pollis_channel_id: "p2" }]);
  await drain(relay);
  const before = relay.mock.posts.length;
  const r = await relay.call("POST", "/v1/moves/remind", { body: { group_id: GROUP, ticket: await ticket(relay), moved: 3, total: 9 } });
  assert.equal(r.status, 200, r.text);
  assert.equal(relay.mock.posts.length, before + 2);
  assert.ok(relay.mock.posts[before].content.startsWith("3 of 9 have moved"));
  const again = await relay.call("POST", "/v1/moves/remind", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(again.status, 429);
  assert.equal(again.json.error, "remind_too_soon");
});

test("finish: locks the channels, records it on the DS, the bot leaves, the relay forgets later", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1" }]);
  await drain(relay);
  const r = await relay.call("POST", "/v1/moves/finish", { body: { group_id: GROUP, ticket: await ticket(relay), lock_channels: true } });
  assert.equal(r.status, 200, r.text);
  assert.deepEqual(relay.mock.locks.map((l) => [l.channel, l.target]), [[CH.QUIET, G1]]);
  assert.equal(BigInt(relay.mock.locks[0].deny) & (1n << 11n), 1n << 11n);
  assert.equal(relay.ds.finished.get(GROUP), true);
  assert.ok(relay.mock.left.includes(G1));
  const meta = relay.moves.storage(GROUP).data.get("meta") as Record<string, unknown>;
  assert.equal(meta.writer, null);
  await relay.advance(8 * 86_400_000);
  assert.equal(relay.moves.storage(GROUP).data.size, 0, "deleted a week after Finish");
});

test("undo: the bot leaves and the relay keeps nothing", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1" }]);
  const r = await relay.call("POST", "/v1/moves/undo", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.status, 200, r.text);
  assert.equal(relay.moves.storage(GROUP).data.size, 0);
  assert.ok(relay.mock.left.includes(G1));
  assert.equal(relay.guilds.storage(G1).data.has("binding"), false);
});

test("a move nobody finished linking is forgotten", async () => {
  const relay = makeRelay();
  await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  await relay.advance(16 * 60_000);
  assert.equal(relay.moves.storage(GROUP).data.size, 0);
});
