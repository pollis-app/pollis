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

import { BOT_PERMISSIONS, RUNNING_TTL_MS } from "../worker/move.ts";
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
  CLAIM_KEY_PAIR,
  deviceKey,
  ENTRY_SIGNERS,
  rotation,
  keyTicket,
  TEST_PUBLIC_KEY,
  CLIENT_ID,
} from "./harness.ts";
import { base64 } from "../worker/seal.ts";
import { recordSigMessage } from "../worker/claim.ts";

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
  const r = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
  assert.equal(r.status, 200, r.text);
  const url = new URL(r.json.authorize_url);
  assert.equal(url.searchParams.get("scope"), "bot identify");
  assert.equal(url.searchParams.get("permissions"), BOT_PERMISSIONS);
  assert.match(url.searchParams.get("state") as string, new RegExp(`^move\\.${GROUP}\\.[a-z2-7]{26}\\.[A-Za-z0-9_-]{43}$`));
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
  const begin = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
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
  // Every "…0" message carries the same file: stored once. So is each author's picture.
  assert.equal(relay.ds.uploads, 2, "the file, and the authors' picture (the same bytes for both)");
  assert.equal(relay.ds.objects.size, 2);
  const withFile = general.filter((x) => x.attachments.length > 1);
  assert.equal(withFile.length, 25, "the file and the author's picture");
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

test("a rotated ingest key: a member's signed report moves the relay to it; the DS's word does not", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  // The DS says the key rotated: the relay holds back rather than take a key from it.
  relay.ds.keyId = 2;
  await drain(relay, 5);
  assert.equal(relay.ds.records.length, 0);
  // Not signed by the previous entry, or without a member ticket: refused.
  const forged = await rotation(relay, 2, { signer: ENTRY_SIGNERS[3].privateKey });
  assert.equal(forged.status, 403, forged.text);
  const relay2 = makeRelay();
  await linkMove(relay2, U_OWNER, G1);
  const noTicket = await rotation(relay2, 2, { ticket: await ticket(relay2) });
  assert.equal(noTicket.status, 401, "an admin ticket is not a key ticket");
  // A skip to the newest is taken, but only signed by an entry the relay pinned.
  const unpinned = await rotation(relay2, 3, { signedBy: 2 });
  assert.equal(unpinned.status, 403, unpinned.text);
  assert.equal(unpinned.json.key_id, 1, "the relay says which id it holds");
  const jump = await rotation(relay2, 3, { signedBy: 1 });
  assert.equal(jump.status, 200, jump.text);
  assert.equal(jump.json.key_id, 3);
});

test("a key nobody can use is replaced: the relay jumps to the newest registered key", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  // A member registers entry 2 with halves of its own (not the ring's) and gets the relay to
  // pin them, signing with entry 1.
  const theirs = base64(new Uint8Array(32 + 1184).fill(9));
  const planted = await rotation(relay, 2, { publicKey: theirs, signerIndex: 3 });
  assert.equal(planted.status, 200, planted.text);
  // An honest device rotates to 3 and signs with entry 1, which the relay pinned before; it
  // cannot sign with entry 2's seed, which only the member holds.
  const notNewest = await rotation(relay, 3, { signedBy: 1, register: false });
  assert.equal(notNewest.json.error, "key_unregistered", "only the DS's newest registered key");
  const honest = await rotation(relay, 3, { signedBy: 1 });
  assert.equal(honest.status, 200, honest.text);
  assert.equal(honest.json.key_id, 3);
  await drain(relay);
  assert.ok(relay.ds.records.length === 3 && relay.ds.records.every((x) => x.key_id === 3));
});

test("key answers list the pinned entries; a taken key and its signer are one write", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  const refused = await rotation(relay, 3, { signedBy: 2 });
  assert.equal(refused.status, 403);
  assert.deepEqual(refused.json.pinned, [1], "the device learns which entries to sign with");
  const storage = relay.moves.storage(GROUP);
  storage.puts = [];
  const taken = await rotation(relay, 3, { signedBy: 1 });
  assert.equal(taken.status, 200, taken.text);
  assert.deepEqual(taken.json.pinned, [3, 1]);
  const writes = storage.puts.filter((keys) => keys.includes("key") || keys.includes("signers"));
  assert.deepEqual(writes, [["key", "signers"]], "never one without the other");
});

test("only the most recently pinned entries sign a rotation", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  for (let id = 2; id <= 6; id++) {
    const r = await rotation(relay, id);
    assert.equal(r.status, 200, `${id}: ${r.text}`);
  }
  // Entry 1's seed, which every member (current or former) holds, no longer counts.
  const old = await rotation(relay, 7, { signedBy: 1 });
  assert.equal(old.status, 403, old.text);
  assert.deepEqual(old.json.pinned, [6, 5, 4, 3]);
  const recent = await rotation(relay, 7, { signedBy: 4 });
  assert.equal(recent.status, 200, recent.text);
});

test("the Undo counter never goes back: a lower one at begin is refused", async () => {
  const relay = makeRelay();
  relay.ds.reset = 2;
  const first = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
  assert.equal(first.status, 200, first.text);
  relay.ds.reset = 1;
  const again = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
  assert.equal(again.status, 502);
  assert.equal(again.json.error, "reset_rollback");
});

test("an update without Discord's edit time is not forwarded as an edit", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }]);
  await drain(relay);
  const raw = relay.mock.addMessage(CH.QUIET, relay.clock.t, "hello", U_PLAIN);
  const ev = (extra: Record<string, unknown>) =>
    relay.guilds.get(G1).fetch(
      new Request("https://do/gateway_event", {
        method: "POST",
        body: JSON.stringify({ kind: "edit", guild_id: G1, channel_id: CH.QUIET, id: raw.id, content: "hello", attachments: [], ...extra }),
      }),
    );
  const pin = await ev({ edited_timestamp: null });
  assert.equal((await pin.json()).forwarded, false);
  assert.ok(!relay.ds.records.some((x) => x.kind === "edit"));
  const real = await ev({ edited_timestamp: relay.clock.t + 5 });
  assert.equal((await real.json()).forwarded, true);
  const edit = relay.ds.records.find((x) => x.kind === "edit");
  assert.equal(edit?.sent_at_ms, relay.clock.t + 5, "ordered by Discord's time, never the relay's");
});

test("pins: a message pinned on Discord is copied with a pin record; live pins and unpins follow, once each", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const pinnedRaw = relay.mock.addMessage(CH.QUIET, relay.clock.t - 1000, "pinned before the move", U_PLAIN);
  pinnedRaw.pinned = true;
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }]);
  await drain(relay);
  // The bot's own invite is pinned too, but it is not copied, nor is its pin.
  assert.equal(relay.mock.pins.length, 1);
  const target = await messageId(GROUP, CH.QUIET, pinnedRaw.id as string);
  const pins = () => relay.ds.records.filter((x) => x.kind === "pin");
  assert.equal(pins().length, 1, JSON.stringify(pins()));
  const first = pins()[0];
  assert.equal(first.target_id, target);
  assert.equal(first.conversation_id, "01JPOLLISQUIET");
  assert.ok(first.quiet && first.attachments.length === 0);
  // Sealed and signed like any record: the DS reads only that it is a pin of that message.
  const opened = await openRecord(GROUP, first);
  assert.deepEqual(opened, { v: 1, discord_message_id: pinnedRaw.id, pinned: true });
  assert.ok(first.sig && first.sig_kid, "signed by the relay");
  // A pin is not a message: the count is of messages only.
  const progress = relay.ds.progress.get(GROUP) as Record<string, number>;
  assert.equal(progress.messages_done, relay.ds.records.filter((x) => x.kind === "message").length);

  const ev = (raw: Record<string, unknown>, extra: Record<string, unknown>) =>
    relay.guilds.get(G1).fetch(
      new Request("https://do/gateway_event", {
        method: "POST",
        body: JSON.stringify({ kind: "edit", guild_id: G1, channel_id: CH.QUIET, id: raw.id, content: raw.content, edited_timestamp: null, attachments: [], type: 0, author_id: U_PLAIN, ...extra }),
      }),
    );
  // An update that says what the move already saw (an embed unfurling) posts nothing.
  assert.equal((await (await ev(pinnedRaw, { pinned: true })).json()).forwarded, false);
  assert.equal(pins().length, 1);
  // Unpinned on Discord: an unpin record, newer than the pin.
  relay.clock.t += 1000;
  assert.equal((await (await ev(pinnedRaw, { pinned: false })).json()).forwarded, true);
  assert.equal(pins().length, 2);
  const unpin = pins()[1];
  assert.equal(unpin.target_id, target);
  assert.ok(unpin.sent_at_ms > first.sent_at_ms);
  assert.equal((await openRecord(GROUP, unpin)).pinned, false);
  assert.equal((await (await ev(pinnedRaw, { pinned: false })).json()).forwarded, false, "no second unpin");
  // A live message pinned later; an edit of a pinned message posts the edit only.
  const live = relay.mock.addMessage(CH.QUIET, relay.clock.t, "live", U_PLAIN);
  await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "create", guild_id: G1, channel_id: CH.QUIET, id: live.id, message: live }) }),
  );
  relay.clock.t += 1000;
  await ev(live, { pinned: true });
  assert.equal(pins().length, 3);
  await ev(live, { pinned: true, content: "live, edited", edited_timestamp: relay.clock.t + 5 });
  assert.equal(pins().length, 3);
  assert.ok(relay.ds.records.some((x) => x.kind === "edit" && x.target_id === (pins()[2].target_id as string)));
  // Not a copied message (the bot's own, or a system message): its pin is not copied.
  await ev({ id: "400000000000000099", content: "" }, { pinned: true, author_id: CLIENT_ID });
  await ev({ id: "400000000000000098", content: "" }, { pinned: true, type: 6 });
  assert.equal(pins().length, 3);
  // Finish forgets what was pinned, with the rest.
  const r = await relay.call("POST", "/v1/moves/finish", { body: { group_id: GROUP, ticket: await ticket(relay), lock_channels: false } });
  assert.equal(r.status, 200, r.text);
  const keys = [...relay.moves.storage(GROUP).data.keys()];
  assert.ok(!keys.some((k) => k.startsWith("pin:")), keys.join(","));
});

test("reactions: a copied message brings its counts; live changes read it again, once per burst", async () => {
  const relay = makeRelay();
  const hash = "a".repeat(64);
  const guild = relay.mock.guilds.get(G1) as { emojis?: unknown };
  guild.emojis = [{ id: "5", name: "Dragon", animated: false }];
  const raw = relay.mock.addMessage(CH.QUIET, relay.clock.t - 1000, "react to me", U_PLAIN);
  raw.reactions = [
    { count: 3, count_details: { burst: 1, normal: 2 }, me: false, emoji: { id: null, name: "👍" } },
    { count: 2, me: false, emoji: { id: "5", name: "Dragon" } },
    { count: 1, me: false, emoji: { id: "7", name: "elsewhere", animated: true } },
  ];
  const plain = relay.mock.addMessage(CH.QUIET, relay.clock.t - 900, "no reactions", U_PLAIN);
  await linkMove(relay, U_OWNER, G1);
  const r = await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }], GROUP, {
    emoji: [{ id: "5", shortcode: "dragon", hash }],
  });
  assert.equal(r.status, 200, r.text);
  await drain(relay);
  const target = await messageId(GROUP, CH.QUIET, raw.id as string);
  const snaps = () => relay.ds.records.filter((x) => x.kind === "reactions");
  // Only a message with reactions has a snapshot, right after it, sealed and signed.
  assert.equal(snaps().length, 1, JSON.stringify(snaps()));
  const first = snaps()[0];
  assert.equal(first.target_id, target);
  assert.ok(first.quiet && first.attachments.length === 0 && first.sig && first.sig_kid);
  assert.deepEqual(await openRecord(GROUP, first), {
    v: 1,
    discord_message_id: raw.id,
    reactions: [
      { emoji: "👍", count: 3 },
      { emoji: `<:dragon:${hash}>`, count: 2 },
      { emoji: ":elsewhere:", count: 1 },
    ],
  });
  // A snapshot is not a message: the count is of messages only.
  const progress = relay.ds.progress.get(GROUP) as Record<string, number>;
  assert.equal(progress.messages_done, relay.ds.records.filter((x) => x.kind === "message").length);

  const ev = (id: unknown) =>
    relay.guilds.get(G1).fetch(
      new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ kind: "reaction", guild_id: G1, channel_id: CH.QUIET, id }) }),
    );
  // Three changes in a burst, then Discord's counts: one read, one snapshot, newer than the first.
  raw.reactions = [{ count: 4, me: false, emoji: { id: null, name: "👍" } }];
  for (let i = 0; i < 3; i++) {
    assert.equal((await (await ev(raw.id)).json()).forwarded, true);
  }
  const reads = () => relay.mock.log.filter((c) => c.method === "GET" && c.path === `/channels/${CH.QUIET}/messages/${raw.id}`).length;
  const before = reads();
  assert.equal(snaps().length, 1, "not before the burst settles");
  relay.clock.t += 2_000;
  await drain(relay);
  assert.equal(reads() - before, 1);
  assert.equal(snaps().length, 2);
  const second = snaps()[1];
  assert.ok(second.sent_at_ms > first.sent_at_ms);
  assert.deepEqual((await openRecord(GROUP, second)).reactions, [{ emoji: "👍", count: 4 }]);
  // Every reaction taken away (Remove All): an empty snapshot.
  delete raw.reactions;
  await ev(raw.id);
  relay.clock.t += 2_000;
  await drain(relay);
  assert.deepEqual((await openRecord(GROUP, snaps()[2])).reactions, []);
  // The bot's own message (the invite) is not copied, nor are its reactions; a message gone
  // from Discord is given up.
  const invite = (relay.mock.messages.get(CH.QUIET) ?? []).find((m) => (m.author as { id: string }).id === CLIENT_ID);
  if (invite) {
    await ev(invite.id);
  }
  await ev("400000000000000099");
  relay.clock.t += 2_000;
  await drain(relay);
  assert.equal(snaps().length, 3);
  // Nothing is kept of who reacted or with what: only the ids still to read, and none now.
  const keys = [...relay.moves.storage(GROUP).data.keys()];
  assert.ok(!keys.some((k) => k.startsWith("react:")), keys.join(","));
  // A change still waiting when the move finishes is forgotten with the rest.
  await ev(plain.id);
  assert.ok([...relay.moves.storage(GROUP).data.keys()].some((k) => k.startsWith("react:")));
  const fin = await relay.call("POST", "/v1/moves/finish", { body: { group_id: GROUP, ticket: await ticket(relay), lock_channels: false } });
  assert.equal(fin.status, 200, fin.text);
  assert.ok(![...relay.moves.storage(GROUP).data.keys()].some((k) => k.startsWith("react:")));
});

test("a member cannot plant a key: the next entry must be the one registered on the DS", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  const theirs = base64(new Uint8Array(32 + 1184).fill(9));
  // A member (soon removed) reports a key of its own as entry 2, signed with entry 1's seed,
  // without the ring holding it: the DS registered none, so the relay refuses it.
  const planted = await rotation(relay, 2, { publicKey: theirs, register: false });
  assert.equal(planted.status, 409, planted.text);
  assert.equal(planted.json.error, "key_unregistered");
  // A key registered for another entry does not count either.
  relay.ds.registry.set(2, { public_key: TEST_PUBLIC_KEY, signing_public: (await deviceKey(2)).signing_public });
  const other = await rotation(relay, 2, { publicKey: theirs, register: false });
  assert.equal(other.json.error, "key_unregistered");
  // The honest rotation, registered by the rotating device, is taken.
  const honest = await rotation(relay, 2);
  assert.equal(honest.status, 200, honest.text);
  assert.equal(honest.json.key_id, 2);
  // Once taken, the same id with another key is refused, the same key is answered again,
  // and an older id is refused: nothing moves the relay back.
  const swap = await rotation(relay, 2, { publicKey: theirs, register: false });
  assert.equal(swap.json.error, "key_mismatch");
  const again = await rotation(relay, 2, { register: false });
  assert.equal(again.status, 200);
  const behind = await relay.call("POST", "/v1/moves/key", { body: { group_id: GROUP, ticket: await keyTicket(relay), ...(await deviceKey(1)), sigs: [] } });
  assert.equal(behind.json.error, "key_behind");
  assert.equal(behind.json.key_id, 2);
  await drain(relay);
  assert.ok(relay.ds.records.length === 3 && relay.ds.records.every((x) => x.key_id === 2));
});

test("the key comes from the admin's device at begin; the DS's own key is never taken", async () => {
  const relay = makeRelay();
  const bad = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(bad.status, 400, "begin without the device's key");
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  // The DS claims another key: it refuses what the relay seals, and the relay does not switch.
  const real = relay.ds.publicKey;
  relay.ds.publicKey = base64(new Uint8Array(32 + 1184).fill(9));
  await drain(relay, 5);
  assert.equal(relay.ds.records.length, 0);
  relay.ds.publicKey = real;
  await relay.advance(10_000);
  await drain(relay);
  assert.equal(relay.ds.records.length, 3);
  for (const rec of relay.ds.records) {
    assert.ok((await openRecord(GROUP, rec)).content !== undefined, "sealed to the device's key");
  }
});

test("a rotation during a copy step is not undone by the step's write-back", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  const realFetch = relay.ds.fetch;
  let rotated = false;
  relay.ds.fetch = async (req: Request) => {
    const res = await realFetch(req.clone());
    if (!rotated && new URL(req.url).pathname === "/v1/relay/records") {
      rotated = true;
      const r = await rotation(relay, 2);
      assert.equal(r.status, 200, r.text);
    }
    return res;
  };
  (relay.env as unknown as { DS_FETCH: unknown }).DS_FETCH = relay.ds.fetch;
  await drain(relay);
  await relay.advance(10_000);
  await drain(relay);
  assert.ok(rotated);
  const pinned = relay.moves.storage(GROUP).data.get("key") as { key_id: number };
  assert.equal(pinned.key_id, 2, "the step that began before the rotation wrote no key back");
  assert.ok(relay.ds.records.some((x) => x.key_id === 2), "later pages are sealed to the new key");
});

test("an old run's 401 does not stop the run begun after it", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  // While the old run's page is posted: Undo, a new begin, and the DS answers the old writer 401.
  const realFetch = relay.ds.fetch;
  let swapped = false;
  relay.ds.fetch = async (req: Request) => {
    if (!swapped && new URL(req.url).pathname === "/v1/relay/records") {
      swapped = true;
      const u = await relay.call("POST", "/v1/moves/undo", { body: { group_id: GROUP, ticket: await ticket(relay) } });
      assert.equal(u.status, 200, u.text);
      relay.ds.states.delete(GROUP);
      relay.ds.guilds.clear();
      const b = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
      assert.equal(b.status, 200, b.text);
      return new Response(JSON.stringify({ error: "unauthorized", code: "unauthorized" }), { status: 401 });
    }
    return realFetch(req);
  };
  (relay.env as unknown as { DS_FETCH: unknown }).DS_FETCH = relay.ds.fetch;
  await drain(relay);
  assert.ok(swapped);
  const meta = relay.moves.storage(GROUP).data.get("meta") as { state: string } | undefined;
  assert.equal(meta?.state, "linking", "the new run is still there");
  assert.ok(relay.moves.storage(GROUP).data.get("key"), "with its key");
});

test("every record is signed with the claim key under its own domain", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  await drain(relay);
  const rec = relay.ds.records[0];
  assert.equal(rec.sig_kid, "test-1");
  const msg = await recordSigMessage(
    { group_id: GROUP, record_id: rec.id, conversation_id: rec.conversation_id, kind: rec.kind, target_id: rec.target_id, quiet: rec.quiet, sent_at_ms: rec.sent_at_ms },
    rec.key_id,
    0,
    Uint8Array.from(atob(rec.ciphertext), (c) => c.charCodeAt(0)),
  );
  const sig = Uint8Array.from(atob(rec.sig.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
  assert.ok(await crypto.subtle.verify({ name: "Ed25519" }, CLAIM_KEY_PAIR.publicKey, sig, msg));
  const other = new Uint8Array(msg);
  other[other.length - 1] ^= 1;
  assert.ok(!(await crypto.subtle.verify({ name: "Ed25519" }, CLAIM_KEY_PAIR.publicKey, sig, other)));
});

test("the DS forgets the writer (Undo there): the relay stops, the bot leaves", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  relay.ds.writers.delete(GROUP);
  await drain(relay);
  assert.equal(relay.moves.storage(GROUP).data.size, 0, "the relay keeps nothing");
  assert.equal(relay.moves.storage(GROUP).alarm, null, "no alarm left");
  assert.ok(relay.mock.left.includes(G1), "the bot left");
});

test("a move never finished stops by itself after the running TTL", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.NEWS, pollis_channel_id: "01JPOLLISNEWS" }]);
  await drain(relay);
  assert.equal(relay.ds.states.get(GROUP), "live");
  assert.notEqual(relay.moves.storage(GROUP).alarm, null, "a live move keeps a backstop alarm");
  await relay.advance(RUNNING_TTL_MS + 1000);
  assert.equal(relay.moves.storage(GROUP).data.size, 0);
  assert.ok(relay.mock.left.includes(G1), "the bot left");
});

test("undo during a copy step: nothing is written back after it", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.GENERAL, pollis_channel_id: "01JPOLLISGENERAL" }]);
  // Undo lands while the first page is being posted to the DS.
  const realFetch = relay.ds.fetch;
  let undone = false;
  relay.ds.fetch = async (req: Request) => {
    const res = await realFetch(req.clone());
    if (!undone && new URL(req.url).pathname === "/v1/relay/records") {
      undone = true;
      const u = await relay.call("POST", "/v1/moves/undo", { body: { group_id: GROUP, ticket: await ticket(relay) } });
      assert.equal(u.status, 200, u.text);
    }
    return res;
  };
  (relay.env as unknown as { DS_FETCH: unknown }).DS_FETCH = relay.ds.fetch;
  await drain(relay);
  assert.ok(undone);
  assert.equal(relay.moves.storage(GROUP).data.size, 0, "the pump wrote nothing back after Undo");
  assert.equal(relay.moves.storage(GROUP).alarm, null);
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

test("remind: at most once an hour, once, in #general (#2545), never in every channel", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p1" }, { discord_id: CH.EMPTY, pollis_channel_id: "p2" }]);
  await drain(relay);
  const before = relay.mock.posts.length;
  const r = await relay.call("POST", "/v1/moves/remind", { body: { group_id: GROUP, ticket: await ticket(relay), moved: 3, total: 9 } });
  assert.equal(r.status, 200, r.text);
  assert.equal(r.json.posted, 1);
  assert.equal(relay.mock.posts.length, before + 1);
  assert.equal(relay.mock.posts[before].channel, CH.GENERAL, "the public #general, though it is not copied");
  assert.equal(
    relay.mock.posts[before].content,
    "3 of 9 have moved so far.\n\nThis community is moving to **Dragons** on Pollis, with its history.\n\n" +
      "Join here: https://pollis.com/invite/sel.secret\n\n1. Sign in\n2. Choose **Connect Discord** to bring your messages with you.",
  );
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
  await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
  await relay.advance(16 * 60_000);
  assert.equal(relay.moves.storage(GROUP).data.size, 0);
});
