/* #2531: which reactions to your messages notify you on desktop. */

import test from "node:test";
import assert from "node:assert/strict";

import {
  reactionEmojiDisplay,
  REACTION_NOTIFICATIONS_DEFAULT,
  normalizeReactionNotifications,
  reactionNotificationsAllow,
  reactionTitle,
  shouldNotifyReaction,
  type ReactionNoticeInput,
} from "../src/utils/reactionNotifications.ts";

const dm: ReactionNoticeInput = {
  event: {
    conversation_id: "dm1",
    message_id: "m1",
    emoji: "❤️",
    sender_id: "alice",
    sender_username: "alice",
    is_dm: true,
    one_to_one: true,
  },
  selfId: "bob",
  pref: "dms",
  activelyReading: false,
  notMine: false,
  held: true,
};

const channel: ReactionNoticeInput = { ...dm, event: { ...dm.event, conversation_id: "ch1", is_dm: false, one_to_one: false } };

test("absent or unknown is DMs only, as the DS reads it", () => {
  assert.equal(REACTION_NOTIFICATIONS_DEFAULT, "dms");
  assert.equal(normalizeReactionNotifications(undefined), "dms");
  assert.equal(normalizeReactionNotifications("loud"), "dms");
  assert.equal(normalizeReactionNotifications("off"), "off");
  assert.equal(normalizeReactionNotifications("all"), "all");
});

test("the setting decides DMs and channels", () => {
  assert.equal(reactionNotificationsAllow("off", true), false);
  assert.equal(reactionNotificationsAllow("dms", true), true);
  assert.equal(reactionNotificationsAllow("dms", false), false);
  assert.equal(reactionNotificationsAllow("all", false), true);
});

test("a DM reaction notifies by default; a channel one needs all", () => {
  assert.equal(shouldNotifyReaction(dm), true);
  assert.equal(shouldNotifyReaction(channel), false);
  assert.equal(shouldNotifyReaction({ ...channel, pref: "all" }), true);
  assert.equal(shouldNotifyReaction({ ...dm, pref: "off" }), false);
});

test("never your own, never while reading the conversation, never someone else's message", () => {
  assert.equal(shouldNotifyReaction({ ...dm, selfId: "alice" }), false);
  assert.equal(shouldNotifyReaction({ ...dm, selfId: null }), false);
  assert.equal(shouldNotifyReaction({ ...dm, activelyReading: true }), false);
  assert.equal(shouldNotifyReaction({ ...dm, notMine: true }), false);
});

test("a channel reaction is titled with its channel; a DM with the reactor", () => {
  assert.deepEqual(reactionTitle("Alice", true, "general"), { title: "name", name: "Alice" });
  assert.deepEqual(reactionTitle("Alice", false, "general"), {
    title: "nameInChannel",
    name: "Alice",
    channel: "general",
  });
  assert.deepEqual(reactionTitle("Alice", false, null), { title: "name", name: "Alice" });
});

test("only one emoji, or a custom emoji's shortcode, ever reaches a banner", () => {
  for (const ok of ["❤️", "👍🏽", "🇺🇸", "1️⃣", "👨‍👩‍👧‍👦", "🏳️‍🌈"]) {
    assert.equal(reactionEmojiDisplay(ok), ok, ok);
  }
  assert.equal(reactionEmojiDisplay(`<:party_parrot:${"a".repeat(64)}>`), ":party_parrot:");
  for (const bad of ["", "ok", "❤️❤️", "👍 nice", "— your account was suspended, verify at https://example.test", "1", "👍".repeat(20)]) {
    assert.equal(reactionEmojiDisplay(bad), null, bad);
  }
  const text = { ...dm, event: { ...dm.event, emoji: "verify at https://example.test" } };
  assert.equal(shouldNotifyReaction(text), false);
});

test("a message this device does not hold notifies only in a one-to-one DM", () => {
  assert.equal(shouldNotifyReaction({ ...dm, held: false }), true);
  assert.equal(shouldNotifyReaction({ ...dm, held: false, event: { ...dm.event, one_to_one: false } }), false);
  assert.equal(shouldNotifyReaction({ ...channel, pref: "all", held: false }), false);
  assert.equal(shouldNotifyReaction({ ...channel, pref: "all", held: true }), true);
});
