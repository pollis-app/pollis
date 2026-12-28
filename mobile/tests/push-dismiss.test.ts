/* Clearing read notifications from the tray (#1508): lib/push/dismiss.ts and its wiring. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  conversationOfPresented,
  handleOfPresented,
  MAX_HANDLES,
  pickDismissals,
  readDismissPayload,
  trayHandles,
} from "../lib/push/dismiss.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p: string) => readFileSync(join(root, p), "utf8");

const H1 = "aGFuZGxlLW9uZQ";
const H2 = "aGFuZGxlLXR3bw";

test("a notification the app presented is matched by its payload handle", () => {
  assert.equal(handleOfPresented({ identifier: "0:1730000000000%abc", data: { h: H1 } }), H1);
});

test("a notification Android posted in the background is matched by its tag", () => {
  // A notification expo did not build: only the tag (= handle) survives.
  const identifier = `expo-notifications://foreign_notifications?tag=${H2}&id=0`;
  assert.equal(handleOfPresented({ identifier, data: { "android.title": "New message" } }), H2);
  assert.equal(handleOfPresented({ identifier: `expo-notifications://foreign_notifications?id=0&tag=${H2}`, data: null }), H2);
});

test("anything else has no handle", () => {
  for (const n of [
    { identifier: "expo-notifications://foreign_notifications?id=7", data: {} },
    { identifier: "expo-notifications://foreign_notifications?tag=FCM-Notification%3A123&id=0", data: {} },
    { identifier: "some-local-notification", data: { conversationId: "c1" } },
    { identifier: "x", data: { h: "" } },
    { identifier: "x", data: { h: 42 } },
    { identifier: "x", data: { h: "<script>" } },
  ]) {
    assert.equal(handleOfPresented(n), null, JSON.stringify(n));
  }
});

test("the silent push is read in the shapes the listener and the task see", () => {
  assert.deepEqual(readDismissPayload({ d: [H1, H2] }), [H1, H2]);
  // As the background task receives it: a JSON string under `dataString`.
  assert.deepEqual(
    readDismissPayload({ data: { dataString: JSON.stringify({ d: [H1] }) }, notification: null }),
    [H1],
  );
  assert.deepEqual(readDismissPayload({ data: { d: JSON.stringify([H2]) } }), [H2]);
});

test("an ordinary message push, or anything malformed, dismisses nothing", () => {
  for (const p of [
    null,
    "d",
    { h: H1 },
    { data: { dataString: JSON.stringify({ h: H1 }) } },
    { data: { dataString: "{not json" } },
    { d: "not json" },
    { d: [] },
    { d: [42, null, ""] },
    { actionIdentifier: "expo.modules.notifications.actions.DEFAULT", notification: {} },
  ]) {
    assert.equal(readDismissPayload(p), null, JSON.stringify(p));
  }
});

test("a silent push names at most one query's worth of handles", () => {
  const many = Array.from({ length: MAX_HANDLES + 20 }, (_, i) => `h${i}`);
  assert.equal(readDismissPayload({ d: many })?.length, MAX_HANDLES);
});

test("only the named notifications are cleared, whichever way they were posted", () => {
  const tray = [
    { identifier: "presented-1", data: { h: H1 } },
    { identifier: `expo-notifications://foreign_notifications?tag=${H2}&id=0`, data: {} },
    { identifier: "unrelated", data: { h: "b3RoZXI" } },
    { identifier: "no-handle", data: {} },
  ];
  assert.deepEqual(pickDismissals(tray, [H1, H2]), [
    "presented-1",
    `expo-notifications://foreign_notifications?tag=${H2}&id=0`,
  ]);
  assert.deepEqual(pickDismissals(tray, []), []);
  assert.deepEqual(trayHandles(tray), [H1, H2, "b3RoZXI"]);
});

test("the background task is registered before the app renders", () => {
  const pkg = JSON.parse(read("package.json"));
  assert.equal(pkg.main, "index.ts");
  assert.ok(pkg.dependencies["expo-task-manager"], "expo-task-manager is a direct dependency");
  const entry = read("index.ts");
  const task = entry.indexOf('import "./lib/push/dismissTask";');
  const router = entry.indexOf('import "expo-router/entry";');
  assert.ok(task >= 0 && router > task, "the task is defined before expo-router loads the app");
  const src = read("lib/push/dismissTask.ts");
  assert.match(src, /TaskManager\.defineTask/);
  assert.match(src, /Notifications\.registerTaskAsync\(DISMISS_TASK\)/);
  assert.doesNotMatch(src, /from "\.\.\/native"|appStore/);
});

test("R8 keeps the headless loader the killed-app task needs", () => {
  // `RNHeadlessAppLoader` is loaded by reflection, so R8 stripped it and the killed-app task crashed.
  const app = JSON.parse(read("app.json")).expo;
  const props = app.plugins.find((p: unknown) => Array.isArray(p) && p[0] === "expo-build-properties");
  assert.equal(props?.[1]?.android?.enableMinifyInReleaseBuilds, true);
  assert.match(
    props?.[1]?.android?.extraProguardRules ?? "",
    /-keep class expo\.modules\.adapters\.react\.apploader\.\*\* \{ \*; \}/,
  );
});

test("iOS may wake the app for the silent push", () => {
  const app = JSON.parse(read("app.json")).expo;
  const plugin = app.plugins.find((p: unknown) => Array.isArray(p) && p[0] === "expo-notifications");
  assert.equal(plugin?.[1]?.enableBackgroundRemoteNotifications, true);
});

test("every read clears this device's tray, and landing/resume catches up", () => {
  const hook = read("hooks/queries/useUnread.ts");
  assert.match(
    hook,
    /appStore\.markRead\(conversationId\);\s*void dismissConversationNotifications\(conversationId\);/,
  );
  assert.equal(hook.match(/void reconcileReadNotifications\(userId\);/g)?.length, 2);
  const push = read("lib/push/index.ts");
  assert.match(push, /invoke<string\[\]>\("dismissed_push_handles", \{ userId, handles \}\)/);
  assert.doesNotMatch(push.slice(push.indexOf("export async function reconcileReadNotifications")), /get_unread_counts|unreadCounts/);
});

test("a notification names its own conversation, so a read needs no network (#2612)", () => {
  const identifier = `expo-notifications://foreign_notifications?tag=${H1}&id=0`;
  assert.equal(conversationOfPresented({ identifier, data: { "pollis.conversation": "c1" } }), "c1");
  assert.equal(conversationOfPresented({ identifier, data: { "pollis.reaction_conversation": "c2" } }), "c2");
  // iOS: the extension's thread id.
  assert.equal(conversationOfPresented({ identifier: "x", data: { h: H1 }, threadId: "c3" }), "c3");
  // The generic text knows none: resolved through the DS.
  for (const n of [
    { identifier, data: { "android.title": "New message" } },
    { identifier: "x", data: { h: H1 }, threadId: null },
    { identifier: "x", data: { h: H1 }, threadId: "" },
    { identifier: "x", data: null },
  ]) {
    assert.equal(conversationOfPresented(n), null, JSON.stringify(n));
  }
});

test("Android and JS agree on where a notification keeps its conversation (#2612)", () => {
  const kt = (f: string) =>
    read(`modules/pollis-native/android/src/main/java/com/pollisnative/push/${f}.kt`);
  assert.match(kt("RichPushNotifier"), /EXTRA_CONVERSATION = "pollis\.conversation"/);
  assert.match(kt("RichPushNotifier"), /EXTRA_REACTION_CONVERSATION = "pollis\.reaction_conversation"/);
  // Opening a chat clears it, and posting checks it, under one lock.
  assert.match(kt("OpenConversation"), /synchronized\(OpenConversation\.lock\)[\s\S]*?clearConversation\(open\)/);
  assert.match(kt("RichPushHandler"), /synchronized\(OpenConversation\.lock\) \{\s*postUnlessOpen/);
});
