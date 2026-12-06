/* Discord forwarding setup (#1180): the page's steps, when it opens Discord by itself, which
   invalidations wake it, the channel grouping and selection, the history choice, the refusals it
   acts on, and its breadcrumb. */

import test from "node:test";
import assert from "node:assert/strict";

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
} from "../src/utils/discordBridge.ts";
import { breadcrumbTrail } from "../src/utils/breadcrumbTrail.ts";
import type { DiscordBridgeStatus, DiscordLinkSession, DiscordPreviewChannel } from "../src/types/discordBridge.ts";

const BOT = { userId: "u_bridge", username: "discord_bridge", channels: [{ id: "c1", name: "general" }] };

function session(state: DiscordLinkSession["state"], extra: Partial<DiscordLinkSession> = {}): DiscordLinkSession {
  return {
    state,
    channelId: "c1",
    commandMessageId: "m1",
    linkId: null,
    authorizeUrl: null,
    guildName: null,
    startedAt: "2026-12-01T00:00:00Z",
    ...extra,
  };
}

function status(s: DiscordLinkSession | null, bot = BOT): DiscordBridgeStatus {
  return { bot, session: s };
}

test("the page's step follows the status, and the admin's own review", () => {
  assert.equal(discordSetupStep(undefined, false), "loading");
  assert.equal(discordSetupStep({ bot: null, session: null }, false), "noBot");
  // No bridge bot wins over a leftover link: there is nothing to forward with.
  assert.equal(discordSetupStep({ bot: null, session: session("configured") }, true), "noBot");
  assert.equal(discordSetupStep(status(null), false), "start");
  assert.equal(discordSetupStep(status(session("waiting_for_bot")), false), "waiting");
  // "I've added it" is the page's step, never a waiting link's.
  assert.equal(discordSetupStep(status(session("waiting_for_bot")), true), "waiting");
  assert.equal(discordSetupStep(status(session("ready_to_authorize")), false), "authorize");
  assert.equal(discordSetupStep(status(session("ready_to_authorize")), true), "preview");
  assert.equal(discordSetupStep(status(session("configured")), false), "configured");
  assert.equal(discordSetupStep(status(session("configured")), true), "preview");
});

test("Discord's page opens by itself once per link, and only with a URL", () => {
  const ready = session("ready_to_authorize", { linkId: "lnk1", authorizeUrl: "https://discord.com/oauth2/authorize?state=lnk1" });
  const opened = new Set<string>();
  assert.equal(shouldAutoOpen(ready, opened), true);
  opened.add(autoOpenKey(ready));
  assert.equal(shouldAutoOpen(ready, opened), false);
  // A new link (after Start over) opens again.
  assert.equal(shouldAutoOpen({ ...ready, linkId: "lnk2" }, opened), true);
  assert.equal(shouldAutoOpen(session("ready_to_authorize"), new Set()), false);
  assert.equal(shouldAutoOpen(session("waiting_for_bot", { authorizeUrl: "https://x" }), new Set()), false);
  assert.equal(shouldAutoOpen(null, new Set()), false);
});

test("a message wake for the command's channel, or any ingest's counts, re-reads the status", () => {
  assert.equal(isMessageWake(["messages", "channel", "c1"], "c1"), true);
  // A thread summary of that channel counts too: its messages changed.
  assert.equal(isMessageWake(["messages", "thread-summaries", "c1"], "c1"), true);
  assert.equal(isMessageWake(["messages", "channel", "c2"], "c1"), false);
  assert.equal(isMessageWake(["unread"], "c1"), true);
  assert.equal(isMessageWake(["last-message", "batch", "c9"], "c1"), true);
  // The status's own key never wakes it, so a refetch cannot loop.
  assert.equal(isMessageWake(["bots", "discord", "status", "g1"], "c1"), false);
});

const CHANNELS: DiscordPreviewChannel[] = [
  { discordChannelId: "d1", name: "rules", category: null, privateOnDiscord: false, pollisChannelId: null, selected: false },
  { discordChannelId: "d2", name: "general", category: "Text", privateOnDiscord: false, pollisChannelId: "c1", selected: true },
  { discordChannelId: "d3", name: "mods", category: "Staff", privateOnDiscord: true, pollisChannelId: null, selected: false },
  { discordChannelId: "d4", name: "random", category: "Text", privateOnDiscord: false, pollisChannelId: null, selected: true },
];

test("channels group under their categories in Discord's order", () => {
  const groups = groupByCategory(CHANNELS);
  assert.deepEqual(
    groups.map((g) => [g.category, g.channels.map((c) => c.name)]),
    [
      [null, ["rules"]],
      ["Text", ["general", "random"]],
      ["Staff", ["mods"]],
    ],
  );
});

test("the selection starts at the suggestion and stays in Discord's order", () => {
  const initial = initialSelection(CHANNELS);
  assert.deepEqual(initial, ["d2", "d4"]);
  assert.deepEqual(toggleSelection(CHANNELS, initial, "d1", true), ["d1", "d2", "d4"]);
  assert.deepEqual(toggleSelection(CHANNELS, initial, "d2", false), ["d4"]);
  // Switching on twice keeps one.
  assert.deepEqual(toggleSelection(CHANNELS, ["d4"], "d4", true), ["d4"]);
});

test("the history choice round-trips, and a date is local midnight", () => {
  assert.deepEqual(backfillToForm(null), { choice: "all", date: "" });
  assert.deepEqual(backfillToForm({ mode: "none" }), { choice: "none", date: "" });
  const since = new Date(2025, 2, 9).getTime();
  assert.deepEqual(backfillToForm({ mode: "since", sinceMs: since }), { choice: "since", date: "2025-03-09" });
  assert.deepEqual(formToBackfill({ choice: "since", date: "2025-03-09" }), { mode: "since", sinceMs: since });
  assert.deepEqual(formToBackfill({ choice: "all", date: "2025-03-09" }), { mode: "all" });
  assert.equal(formToBackfill({ choice: "since", date: "" }), null);
  assert.equal(parseDateInput("2025-02-30"), null);
  assert.equal(parseDateInput("9 March"), null);
  assert.equal(dateInputValue(since), "2025-03-09");
});

test("Start forwarding needs a channel and a complete history choice", () => {
  assert.equal(canApply([], { choice: "all", date: "" }), false);
  assert.equal(canApply(["d2"], { choice: "all", date: "" }), true);
  assert.equal(canApply(["d2"], { choice: "since", date: "" }), false);
  assert.equal(canApply(["d2"], { choice: "since", date: "2025-03-09" }), true);
});

test("the coded refusals are known raw or after the bridge put them into words", () => {
  assert.equal(discordErrorKind(new Error("core_error:discord_link_expired: link expired")), "linkExpired");
  assert.equal(discordErrorKind("core_error:discord_relay_unreachable: down"), "relayUnreachable");
  assert.equal(discordErrorKind("core_error:group_admin_only: admins only"), "adminOnly");
  assert.equal(
    discordErrorKind(new Error("The Discord link expired. Start over to get a new one."), {
      linkExpired: "The Discord link expired. Start over to get a new one.",
    }),
    "linkExpired",
  );
  assert.equal(discordErrorKind(new Error("something else")), null);
  assert.equal(needsStartOver("linkExpired"), true);
  assert.equal(needsStartOver("linkNotFound"), true);
  assert.equal(needsStartOver("relayUnreachable"), false);
  assert.equal(needsStartOver(null), false);
});

test("the setup page's breadcrumb is Groups → group → Discord server", () => {
  const ctx = { groups: [{ id: "g1", name: "Acme", channels: [] }], channels: {}, dms: [] };
  const trail = breadcrumbTrail("/groups/g1/discord", ctx, (k) => k);
  assert.deepEqual(
    trail.map((s) => s.label),
    ["nav:breadcrumb.home", "nav:breadcrumb.groups", "Acme", "nav:breadcrumb.discord"],
  );
});
