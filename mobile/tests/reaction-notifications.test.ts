// #2531: "Reactions to my messages", the synced setting, and the reaction push on the phone.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  REACTION_NOTIFICATIONS_KEY,
  REACTION_NOTIFICATIONS_OPTIONS,
  DEFAULT_REACTION_NOTIFICATIONS,
  coerceReactionNotifications,
} from "../lib/reactionNotifications.ts";
import { pushCapsFor, REACTION_PUSH_CAP, RICH_PUSH_CAP, DM_REQUEST_PUSH_CAP } from "../lib/push/caps.ts";
import {
  REACTION_KIND,
  conversationKindOf,
  ingestsOnArrival,
  tapNavigation,
  tapTarget,
} from "../lib/push/tapNavigation.ts";
import { readRouting } from "../lib/push/routing.ts";
import { dismissesOnRead, postedBy } from "../lib/push/dismiss.ts";
import { readsNow } from "../lib/unread.ts";

const read = (p: string) => readFileSync(new URL(p, import.meta.url), "utf8");

test("three choices in order, Direct messages only by default", () => {
  assert.deepEqual([...REACTION_NOTIFICATIONS_OPTIONS], ["off", "dms", "all"]);
  assert.equal(DEFAULT_REACTION_NOTIFICATIONS, "dms");
  assert.equal(REACTION_NOTIFICATIONS_KEY, "reaction_notifications");
});

test("absent or unknown reads as dms, as the server reads it", () => {
  assert.equal(coerceReactionNotifications(undefined), "dms");
  assert.equal(coerceReactionNotifications(null), "dms");
  assert.equal(coerceReactionNotifications("everything"), "dms");
  assert.equal(coerceReactionNotifications(1), "dms");
  assert.equal(coerceReactionNotifications("off"), "off");
  assert.equal(coerceReactionNotifications("dms"), "dms");
  assert.equal(coerceReactionNotifications("all"), "all");
});

test("the write goes through the merging preferences save, and never before the blob loaded", () => {
  const hook = read("../hooks/queries/useReactionNotifications.ts");
  assert.match(hook, /usePreferences\(\)/);
  assert.match(hook, /save\.mutate\(\{ \[REACTION_NOTIFICATIONS_KEY\]: next \}\)/);
  assert.match(hook, /if \(data === undefined\) \{\s*return;/);
  const prefs = read("../hooks/queries/usePreferences.ts");
  assert.match(prefs, /const merged: PreferencesBlob = \{ \.\.\.current, \.\.\.patch \}/);
  assert.match(prefs, /reaction_notifications\?: "off" \| "dms" \| "all"/);
});

test("the setting is a vertical radio list in Notifications, never chips", () => {
  const screen = read("../app/self/preferences.tsx");
  assert.match(screen, /function ReactionNotificationsSetting\(\)/);
  assert.match(screen, /testID="pref-reaction-notifications"[\s\S]*?accessibilityRole="radiogroup"/);
  assert.match(screen, /<RadioRow[\s\S]*?testID=\{`radio-reaction-notifications-\$\{opt\}`\}/);
  assert.match(screen, /disabled=\{!loaded \|\| saving\}/);
  assert.match(screen, /<NotificationsSetting \/>\s*<\/Group>\s*<ReactionNotificationsSetting \/>/);
});

test("its labels are desktop's shared keys; only the note is mobile's own", () => {
  const settings = JSON.parse(read("../../frontend/src/i18n/locales/en/settings.json")).notifications;
  assert.equal(settings.reactionsLabel, "Reactions to my messages");
  assert.equal(settings.reactionsOff, "Off");
  assert.equal(settings.reactionsDms, "Direct messages only");
  assert.equal(settings.reactionsAll, "Direct messages and channels");
  const screen = read("../app/self/preferences.tsx");
  for (const key of ["reactionsLabel", "reactionsOff", "reactionsDms", "reactionsAll"]) {
    assert.match(screen, new RegExp(`t\\("notifications\\.${key}"\\)`));
  }
  const mobile = JSON.parse(read("../../frontend/src/i18n/locales/en/mobile.json"));
  assert.deepEqual(Object.keys(mobile.self.preferences.reactionNotifications), ["description"]);
});

test("reaction is claimed only by a binary that renders it: rich on this platform and the embedded flag", () => {
  assert.deepEqual(pushCapsFor({ richPush: { ios: true }, reactionPush: true }, "ios"), [
    RICH_PUSH_CAP,
    REACTION_PUSH_CAP,
  ]);
  assert.deepEqual(
    pushCapsFor({ richPush: { android: true }, dmRequestPush: true, reactionPush: true }, "android"),
    [RICH_PUSH_CAP, DM_REQUEST_PUSH_CAP, REACTION_PUSH_CAP],
  );
  // No native rewrite (POLLIS_IOS_NSE=off, the other platform): a reaction would read "New message".
  assert.deepEqual(pushCapsFor({ richPush: { android: true }, reactionPush: true }, "ios"), []);
  assert.deepEqual(pushCapsFor({ reactionPush: true }, "android"), []);
  // An older binary embeds no flag.
  assert.deepEqual(pushCapsFor({ richPush: { ios: true } }, "ios"), [RICH_PUSH_CAP]);
  assert.deepEqual(pushCapsFor({ richPush: { ios: true }, reactionPush: "true" }, "ios"), [RICH_PUSH_CAP]);
  assert.equal(REACTION_PUSH_CAP, "reaction");
});

test("this build embeds the reaction flag", () => {
  const extra = JSON.parse(read("../app.json")).expo.extra;
  assert.equal(extra.reactionPush, true);
});

test("a reaction tap opens its conversation at the reacted message", () => {
  assert.deepEqual(tapTarget(REACTION_KIND, "c1", "m7"), {
    to: "conversation",
    conversationId: "c1",
    messageId: "m7",
  });
  // An older DS resolves no message: just the conversation.
  assert.deepEqual(tapTarget(REACTION_KIND, "c1", undefined), { to: "conversation", conversationId: "c1" });
  assert.deepEqual(tapTarget(REACTION_KIND, "c1", ""), { to: "conversation", conversationId: "c1" });
  // A message handle never jumps, whatever else it carries.
  assert.deepEqual(tapTarget("dm", "c1", "m7"), { to: "conversation", conversationId: "c1" });
  // The chat already on top is not stacked again; the jump still happens there.
  assert.equal(tapNavigation("/chat/c1", "c1"), "none");
});

test("a reaction's conversation kind comes from isDm, else from the loaded groups", () => {
  assert.equal(conversationKindOf("dm", undefined, false), "dm");
  assert.equal(conversationKindOf("channel", undefined, false), "channel");
  assert.equal(conversationKindOf(REACTION_KIND, true, true), "dm");
  assert.equal(conversationKindOf(REACTION_KIND, false, false), "channel");
  assert.equal(conversationKindOf(REACTION_KIND, undefined, true), "channel");
  assert.equal(conversationKindOf(REACTION_KIND, undefined, false), "dm");
  assert.equal(conversationKindOf("dm_request", undefined, false), null);
});

test("a reaction push in the foreground ingests nothing", () => {
  assert.equal(ingestsOnArrival(REACTION_KIND), false);
  assert.equal(ingestsOnArrival("dm_request"), false);
  assert.equal(ingestsOnArrival("dm"), true);
  assert.equal(ingestsOnArrival("channel"), true);
});

test("the resolved handle is read field by field", () => {
  assert.deepEqual(readRouting({ conversationId: "c1", kind: "reaction", messageId: "m7", isDm: false }), {
    conversationId: "c1",
    kind: "reaction",
    messageId: "m7",
    isDm: false,
  });
  assert.deepEqual(readRouting({ conversationId: "c1", kind: "dm" }), { conversationId: "c1", kind: "dm" });
  assert.deepEqual(readRouting({ conversationId: "c1", kind: "dm", messageId: 3, isDm: "yes" }), {
    conversationId: "c1",
    kind: "dm",
  });
  assert.equal(readRouting(null), null);
  assert.equal(readRouting({ kind: "dm" }), null);
});

test("a read learned from another device's cursor keeps reaction notifications; a read here clears them", () => {
  const reaction = { conversationId: "c1", kind: "reaction" };
  const message = { conversationId: "c1", kind: "dm" };
  // Opening the conversation on this device: everything for it goes.
  assert.equal(dismissesOnRead(reaction, "c1", false), true);
  assert.equal(dismissesOnRead(message, "c1", false), true);
  // A moved cursor carries no time: a reaction that came after that read must stay (the DS
  // never clears one either). Messages still go.
  assert.equal(dismissesOnRead(reaction, "c1", true), false);
  assert.equal(dismissesOnRead(message, "c1", true), true);
  // Another conversation, or a handle that did not resolve, is never touched.
  assert.equal(dismissesOnRead(reaction, "c2", false), false);
  assert.equal(dismissesOnRead(null, "c1", false), false);
  // The cursor-sync path passes the flag; this device's own read does not.
  const unread = read("../hooks/queries/useUnread.ts");
  assert.match(unread, /dismissConversationNotifications\(id, \{ fromCursorSync: true \}\)/);
  assert.match(unread, /markConversationRead[\s\S]*?void dismissConversationNotifications\(conversationId\);/);
  assert.match(read("../lib/push/index.ts"), /dismissesOnRead\(routing, conversationId, opts\.fromCursorSync === true\)/);
});

// Seen on Android: leaving the chat read it and started clearing its notifications, the app went
// to the background and Android froze the process mid-way; the next push (a reaction) thawed it,
// the tray was read only then, and the reaction posted 37 s after the read was cleared with it.
test("a read clears only what was already in the tray when it was read", () => {
  const readAt = 1_000_000;
  const at = (postedAt?: number) => ({ identifier: "x", data: { h: "AAAA" }, postedAt });
  assert.equal(postedBy(at(readAt - 5_000), readAt), true);
  assert.equal(postedBy(at(readAt), readAt), true);
  // Posted after the read: the user never saw it, so the read does not cover it.
  assert.equal(postedBy(at(readAt + 37_000), readAt), false);
  // No time known (an older SDK): as before, it may go.
  assert.equal(postedBy(at(undefined), readAt), true);
  assert.equal(postedBy(at(Number.NaN), readAt), true);
  const push = read("../lib/push/index.ts");
  // The read time is taken before the first await, and every candidate is filtered by it.
  assert.match(
    push,
    /dismissConversationNotifications\([\s\S]*?\): Promise<void> \{\s*\/\/[^\n]*\n\s*const readAt = Date\.now\(\);\s*try \{\s*const tray = await presentedTray\(\);/,
  );
  assert.match(push, /handleOfPresented\(n\) !== null && postedBy\(n, readAt\)/);
  assert.match(push, /postedAt: n\.date,/);
});

test("nothing reads a conversation while the app is in the background", () => {
  assert.equal(readsNow("active"), true);
  for (const state of ["background", "inactive", "unknown", "extension", null, undefined]) {
    assert.equal(readsNow(state), false, String(state));
  }
  // The guard comes first: no local mark, no tray dismissal, no cursor push (and so no receipt).
  const unread = read("../hooks/queries/useUnread.ts");
  assert.match(
    unread,
    /export function markConversationRead\(conversationId: string\): void \{\s*if \(!readsNow\(AppState\.currentState\)\) \{\s*return;\s*\}\s*appStore\.markRead\(conversationId\);/,
  );
  // Receipts were already held while not active.
  assert.match(read("../hooks/useReadReceipts.ts"), /if \(AppState\.currentState !== "active"\) \{/);
});

test("the push hook queues the jump before navigating, for warm and cold taps alike", () => {
  const hook = read("../hooks/usePushNotifications.ts");
  assert.match(hook, /tapTarget\(conv\.kind, conv\.conversationId, conv\.messageId\)/);
  assert.match(hook, /messageJumpStore\.request\(conv\.conversationId, target\.messageId\)[\s\S]*tapNavigation\(/);
  assert.match(hook, /conversationKindOf\(conv\.kind, conv\.isDm, isKnownChannel\)/);
  // A cold start goes through the same gate as a warm tap.
  assert.match(hook, /takeLaunchNotificationData\(\)[\s\S]*gate\.tap\(launched\)/);
});
