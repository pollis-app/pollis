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

test("its copy is in the mobile catalogue", () => {
  const en = JSON.parse(read("../../frontend/src/i18n/locales/en/mobile.json"));
  const copy = en.self.preferences.reactionNotifications;
  assert.equal(copy.heading, "Reactions to my messages");
  assert.equal(copy.off, "Off");
  assert.equal(copy.dms, "Direct messages only");
  assert.equal(copy.all, "Direct messages and channels");
  assert.equal(typeof copy.description, "string");
});
