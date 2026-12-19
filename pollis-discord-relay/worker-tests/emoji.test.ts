/*
 * A moving server's custom emoji in the moved text (#1180, docs/discord-move.md → "Custom
 * emoji"): the admin's configure gives the map, and every `<:name:id>` / `<a:name:id>` is sealed
 * as the group's `<:shortcode:hash>` token, or plain `:name:` when it is not in the map, in
 * backfilled messages, live ones and edits alike.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { EMOJI_KEY, parseEmojiMap, rewriteEmoji, serverEmojiIds, withEmoji } from "../worker/emoji.ts";
import { CH, configureMove, drain, G1, GROUP, linkMove, makeRelay, openRecord, U_OWNER, U_PLAIN } from "./harness.ts";

const HASH_A = "a".repeat(64);
const HASH_B = "b".repeat(64);

test("Discord's emoji become the group's tokens, the rest plain shortcodes", () => {
  const map = { "5": ["dragon", HASH_A] as [string, string], "6": ["party_2", HASH_B] as [string, string] };
  assert.equal(rewriteEmoji("hi <:Dragon:5> and <a:Party:6>!", map), `hi <:dragon:${HASH_A}> and <:party_2:${HASH_B}>!`);
  assert.equal(rewriteEmoji("from elsewhere <:nitro:999>", map), "from elsewhere :nitro:");
  // Not emoji: a mention, a channel, a role, a timestamp, broken runs.
  for (const s of ["<@123>", "<#123>", "<@&123>", "<t:1700000000:R>", "<:a b:5>", "<:dragon:>", "<dragon:5>", "plain"]) {
    assert.equal(rewriteEmoji(s, map), s);
  }
  assert.equal(rewriteEmoji("<:dragon:5><:dragon:5>", map), `<:dragon:${HASH_A}><:dragon:${HASH_A}>`);
});

test("the map is kept to the server's own emoji, and a malformed one is refused", () => {
  const ids = serverEmojiIds({ emojis: [{ id: "5", name: "dragon" }, { id: "x" }, null] });
  assert.deepEqual([...ids], ["5"]);
  assert.deepEqual(parseEmojiMap(undefined, ids), {}, "an older app sends none");
  assert.deepEqual(parseEmojiMap([{ id: "5", shortcode: "dragon", hash: HASH_A }, { id: "77", shortcode: "other", hash: HASH_B }], ids), {
    "5": ["dragon", HASH_A],
  });
  for (const bad of [
    "x",
    [{ id: "5", shortcode: "Dragon", hash: HASH_A }],
    [{ id: "5", shortcode: "dragon", hash: "A".repeat(64) }],
    [{ id: "5", shortcode: "<b>", hash: HASH_A }],
    [{ id: "five", shortcode: "dragon", hash: HASH_A }],
    Array.from({ length: 601 }, () => ({ id: "5", shortcode: "dragon", hash: HASH_A })),
  ]) {
    assert.equal(parseEmojiMap(bad, ids), null, JSON.stringify(bad).slice(0, 80));
  }
});

test("only a body's content is rewritten", () => {
  const map = { "5": ["dragon", HASH_A] as [string, string] };
  const body = { v: 1, content: "<:dragon:5>", author: { name: "<:dragon:5>" } };
  assert.deepEqual(withEmoji(body, map), { v: 1, content: `<:dragon:${HASH_A}>`, author: { name: "<:dragon:5>" } });
  const del = { v: 1, discord_message_id: "1" };
  assert.equal(withEmoji(del, map), del);
});

test("backfill, live messages and edits carry the group's emoji", async () => {
  const relay = makeRelay();
  const guild = relay.mock.guilds.get(G1)!;
  guild.emojis = [
    { id: "5", name: "Dragon", animated: false },
    { id: "6", name: "party", animated: true },
  ];
  relay.mock.addMessage(CH.QUIET, relay.clock.t - 1000, "old <:Dragon:5> and <a:party:6> and <:gone:7>", U_PLAIN);
  await linkMove(relay, U_OWNER, G1);
  const r = await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }], GROUP, {
    emoji: [
      { id: "5", shortcode: "dragon", hash: HASH_A },
      { id: "6", shortcode: "party", hash: HASH_B },
    ],
  });
  assert.equal(r.status, 200, r.text);
  await drain(relay);
  const opened = await Promise.all(relay.ds.records.map((x) => openRecord(GROUP, x)));
  const old = opened.find((b) => String(b.content).startsWith("old"));
  assert.equal(old.content, `old <:dragon:${HASH_A}> and <:party:${HASH_B}> and :gone:`);

  // Live: a new message and an edit.
  const live = relay.mock.addMessage(CH.QUIET, relay.clock.t, "live <:Dragon:5>", U_PLAIN);
  const ev = (body: Record<string, unknown>) =>
    relay.guilds.get(G1).fetch(new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ guild_id: G1, channel_id: CH.QUIET, ...body }) }));
  await ev({ kind: "create", id: live.id, message: live });
  await ev({ kind: "edit", id: live.id, content: "edited <a:party:6>", edited_timestamp: relay.clock.t + 5, attachments: [] });
  const after = await Promise.all(relay.ds.records.map((x) => openRecord(GROUP, x)));
  assert.ok(after.some((b) => b.content === `live <:dragon:${HASH_A}>`));
  assert.ok(after.some((b) => b.content === `edited <:party:${HASH_B}>`));

  // The map is kept for the move.
  assert.deepEqual(relay.moves.storage(GROUP).data.get(EMOJI_KEY), { "5": ["dragon", HASH_A], "6": ["party", HASH_B] });
});

test("a move configured without a map writes every custom emoji as its plain shortcode", async () => {
  const relay = makeRelay();
  relay.mock.addMessage(CH.QUIET, relay.clock.t - 1000, "hello <:dragon:5>", U_PLAIN);
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }]);
  await drain(relay);
  const opened = await Promise.all(relay.ds.records.map((x) => openRecord(GROUP, x)));
  assert.ok(opened.some((b) => b.content === "hello :dragon:"));
});

test("a malformed map is refused at configure", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const r = await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "01JPOLLISQUIET" }], GROUP, {
    emoji: [{ id: "5", shortcode: "<script>", hash: HASH_A }],
  });
  assert.equal(r.status, 400, r.text);
});
