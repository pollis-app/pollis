/* #2531: which reactions to your messages notify you on desktop. */

import test from "node:test";
import assert from "node:assert/strict";

import {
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
  },
  selfId: "bob",
  pref: "dms",
  activelyReading: false,
  notMine: false,
};

const channel: ReactionNoticeInput = { ...dm, event: { ...dm.event, conversation_id: "ch1", is_dm: false } };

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
