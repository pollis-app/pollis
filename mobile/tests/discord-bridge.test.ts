// Discord forwarding setup (#1180): the page's state machine and helpers, that lib/discordBridge.ts
// stays a copy of desktop's, that the page is registered everywhere a group settings page is, and
// that the new coded core errors are worded.

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import {
  autoOpenKey,
  backfillToForm,
  canApply,
  dateInputValue,
  discordErrorKind,
  discordSetupStep,
  formToBackfill,
  groupByCategory,
  initialSelection,
  isMessageWake,
  needsStartOver,
  parseDateInput,
  shouldAutoOpen,
  toggleSelection,
  type DiscordLinkSession,
  type DiscordPreviewChannel,
} from "../lib/discordBridge.ts";

const here = import.meta.dirname;
const read = (path: string) => readFileSync(join(here, path), "utf8");

const BOT = { userId: "u_bridge", username: "discord_bridge", channels: [{ id: "c1", name: "general" }] };

function session(state: DiscordLinkSession["state"], extra: Partial<DiscordLinkSession> = {}): DiscordLinkSession {
  return { state, channelId: "c1", commandMessageId: "m1", linkId: null, authorizeUrl: null, guildName: null, startedAt: "", ...extra };
}

test("the steps: no bot, start, waiting, authorize, preview, configured", () => {
  assert.equal(discordSetupStep(null, false), "loading");
  assert.equal(discordSetupStep({ bot: null, session: null }, false), "noBot");
  assert.equal(discordSetupStep({ bot: BOT, session: null }, false), "start");
  assert.equal(discordSetupStep({ bot: BOT, session: session("waiting_for_bot") }, true), "waiting");
  assert.equal(discordSetupStep({ bot: BOT, session: session("ready_to_authorize") }, false), "authorize");
  assert.equal(discordSetupStep({ bot: BOT, session: session("ready_to_authorize") }, true), "preview");
  assert.equal(discordSetupStep({ bot: BOT, session: session("configured") }, false), "configured");
  assert.equal(discordSetupStep({ bot: BOT, session: session("configured") }, true), "preview");
});

test("Discord's page opens once per link", () => {
  const ready = session("ready_to_authorize", { linkId: "l1", authorizeUrl: "https://discord.com/oauth2/authorize" });
  const opened = new Set<string>();
  assert.equal(shouldAutoOpen(ready, opened), true);
  opened.add(autoOpenKey(ready));
  assert.equal(shouldAutoOpen(ready, opened), false);
});

test("mobile's message keys wake the status for the command's channel only", () => {
  // Mobile keys a conversation's messages as ["messages", kind, id].
  assert.equal(isMessageWake(["messages", "channel", "c1"], "c1"), true);
  assert.equal(isMessageWake(["messages", "channel", "c2"], "c1"), false);
  assert.equal(isMessageWake(["last-message", "batch", "c2,c3"], "c1"), true);
  assert.equal(isMessageWake(["unread", "counts", "u1"], "c1"), true);
  assert.equal(isMessageWake(["groups", "bots", "discord", "status", "g1"], "c1"), false);
});

test("channels, selection and the history choice", () => {
  const channels: DiscordPreviewChannel[] = [
    { discordChannelId: "d1", name: "a", category: "X", privateOnDiscord: false, pollisChannelId: null, selected: true },
    { discordChannelId: "d2", name: "b", category: null, privateOnDiscord: true, pollisChannelId: null, selected: false },
    { discordChannelId: "d3", name: "c", category: "X", privateOnDiscord: false, pollisChannelId: "p", selected: false },
  ];
  assert.deepEqual(groupByCategory(channels).map((g) => g.category), ["X", null]);
  assert.deepEqual(initialSelection(channels), ["d1"]);
  assert.deepEqual(toggleSelection(channels, ["d1"], "d3", true), ["d1", "d3"]);
  assert.deepEqual(backfillToForm(null), { choice: "all", date: "" });
  assert.equal(formToBackfill({ choice: "since", date: "nope" }), null);
  assert.equal(canApply(["d1"], { choice: "none", date: "" }), true);
  assert.equal(canApply([], { choice: "none", date: "" }), false);
  assert.equal(discordErrorKind("core_error:discord_link_not_found: gone"), "linkNotFound");
  assert.equal(needsStartOver("linkNotFound"), true);
});

test("lib/discordBridge.ts is desktop's types and helpers, unchanged", () => {
  const mobile = read("../lib/discordBridge.ts");
  const types = read("../../frontend/src/types/discordBridge.ts");
  const helpers = read("../../frontend/src/utils/discordBridge.ts");
  // Every declaration after each desktop file's header comment and imports.
  const body = (src: string) => src.slice(src.search(/^(export|\/\*\*)/m));
  for (const part of [body(types), body(helpers)]) {
    assert.ok(mobile.includes(part.trim()), "lib/discordBridge.ts drifted from desktop's copy");
  }
});

test("the page is registered in the stack, the iPad pane and group settings", () => {
  assert.match(read("../app/_layout.tsx"), /<Stack\.Screen name="group\/discord" \/>/);
  assert.match(read("../components/pane/paneContext.ts"), /"\/group\/discord",/);
  assert.match(read("../components/MasterDetail.tsx"), /"\/group\/discord": DiscordBridge,/);
  assert.match(read("../app/group/settings.tsx"), /testID="row-group-discord"/);
});

test("the Discord core errors are worded in every catalogue", () => {
  const coreErrors = read("../i18n/coreErrors.ts");
  for (const code of ["discord_bridge_no_bot", "discord_relay_unreachable", "discord_link_expired", "discord_link_not_found"]) {
    assert.ok(coreErrors.includes(`case "${code}":`), code);
  }
});

test("a history date reads and writes as YYYY-MM-DD in local time", () => {
  const ms = parseDateInput("2024-02-29");
  assert.ok(ms !== null);
  assert.equal(dateInputValue(ms), "2024-02-29");
  assert.equal(parseDateInput("2023-02-29"), null);
  assert.equal(parseDateInput("29/02/2024"), null);
});
