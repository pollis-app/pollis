/* Bots (#1182): the pure rules behind the Bots pages and the Bot badge, and what the screens must keep. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  botAddHostCommand,
  botCapReached,
  botErrorKey,
  botHandles,
  botIds,
  isBotUser,
  isLastHost,
  pairingAsAppView,
  type BotHost,
  type PairingAppView,
} from "../lib/bots.ts";
import { EMPTY_DRAFT, buildGrants, grantOptions } from "../lib/botApps.ts";
import { decodeRealtimeEvent, isTrustedOrigin } from "../lib/realtime/events.ts";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel: string) => readFileSync(join(ROOT, rel), "utf8");

test("a refused pairing maps to its own copy; anything else keeps the core's message", () => {
  assert.equal(botErrorKey("pairing_code_mismatch: the code does not match"), "mobile:bots.errors.codeMismatch");
  assert.equal(botErrorKey("bot_cap_reached"), "mobile:bots.errors.capReached");
  assert.equal(botErrorKey("pairing_request_expired: gone"), "mobile:bots.errors.expired");
  // #2383: a host too old to name its App, a bot added whose approval did not land, an App that changed.
  assert.equal(botErrorKey("pairing_needs_app: update it"), "mobile:bots.errors.needsApp");
  assert.equal(botErrorKey("bot_app_not_approved: the bot was added"), "mobile:bots.errors.notApproved");
  assert.equal(botErrorKey("app_approval_changed: look again"), "mobile:bots.app.errors.changed");
  // A uniffi prefix the bridge did not strip still matches.
  assert.equal(botErrorKey("BridgeError.Bridge: pairing_code_mismatch"), "mobile:bots.errors.codeMismatch");
  // Only the start counts: a message that merely mentions a code is not that refusal.
  assert.equal(botErrorKey("network error near pairing_code_mismatch"), null);
  assert.equal(botErrorKey(""), null);
  assert.equal(botErrorKey(undefined), null);
});

test("is_bot drives the badge; an old core that sends no flag means human", () => {
  assert.equal(isBotUser({ is_bot: true }), true);
  assert.equal(isBotUser({ isBot: true }), true);
  assert.equal(isBotUser({}), false);
  assert.equal(isBotUser({ is_bot: false }), false);
  assert.equal(isBotUser(null), false);
  const roster = [
    { user_id: "u1", username: "Alice" },
    { user_id: "b1", username: "AlertBot", is_bot: true },
    { user_id: "b2", is_bot: true },
  ];
  assert.deepEqual([...botIds(roster)], ["b1", "b2"]);
  // Mentions are matched lowercased; a bot with no handle has none to mention.
  assert.deepEqual([...botHandles(roster)], ["alertbot"]);
});

test("the cap blocks only once it is known and reached", () => {
  assert.equal(botCapReached(25, 25), true);
  assert.equal(botCapReached(24, 25), false);
  assert.equal(botCapReached(30, undefined), false);
  assert.equal(botCapReached(3, 0), false);
});

test("revoking the only host is called out before it happens", () => {
  const one: BotHost[] = [{ deviceId: "d1", name: "nas", lastSeenAt: null, createdAt: "" }];
  const two: BotHost[] = [...one, { deviceId: "d2", name: "pi", lastSeenAt: null, createdAt: "" }];
  assert.equal(isLastHost(one, "d1"), true);
  assert.equal(isLastHost(two, "d1"), false);
  assert.equal(isLastHost(one, "d2"), false);
  const page = read("app/group/bot.tsx");
  assert.match(page, /isLastHost\(hosts, h\.deviceId\)/);
  assert.match(page, /t\("channels:bots\.detail\.recoveryNote"\)/);
});

test("the pairing code is TYPED (#1096): one field, never pre-filled", () => {
  const add = read("app/group/add-bot.tsx");
  assert.match(add, /<SasCodeField\b/);
  assert.match(add, /useState\(""\);\s*const \[error/, "the code starts empty");
  assert.doesNotMatch(add, /setCode\((?!""|next)/, "the code is only ever cleared or typed");
  // The same field the device approval uses: one input rule for every typed code.
  for (const f of ["app/approve-device.tsx", "app/self/security.tsx"]) {
    assert.match(read(f), /<SasCodeField\b/, f);
  }
  assert.match(read("components/SasCodeField.tsx"), /onChange\(normalizeSasInput\(next\)\)/);
  // #2383: no `pollis-bot pair` any more; a bot is an App its admin runs, and a host is added with it.
  assert.doesNotMatch(add, /pollis-bot pair/);
  assert.equal(botAddHostCommand("01B", "neat"), "./neat add-host --bot 01B");
  assert.equal(botAddHostCommand("01B"), "<app> add-host --bot 01B");
});

/** #2383: the App a pairing filed, as the add page shows it before the bot exists. */
const FILED: PairingAppView = {
  deviceName: "nas",
  app: {
    appHash: "ab".repeat(32),
    manifestHash: "cd".repeat(32),
    manifest: {
      name: "neat",
      version: "0.1.0",
      description: "Says it is neat",
      triggers: ["messages"],
      read: { channels: ["*"], history: 0, events: ["created"] },
      actions: ["post"],
      state: { quota: 0 },
      egress: ["api.example.com"],
      commands: [],
      schedules: [],
    } as PairingAppView["app"]["manifest"],
    source: "embedded:app.wasm",
    developerKey: null,
    changes: [],
    widens: false,
    suggestedGrants: {
      channels: [{ id: "c1", name: "general" }, { id: "c2", name: "random" }],
      history: 0,
      events: ["created"],
      actions: ["post"],
      egress: ["api.example.com"],
    },
  },
  channels: [{ id: "c1", name: "general" }, { id: "c2", name: "random" }],
};

test("adding a bot offers everything the filed App asks for, and the admin can only narrow it", () => {
  const view = pairingAsAppView("g1", FILED);
  assert.equal(view.approved, null);
  assert.equal(view.pending, FILED.app);
  const options = grantOptions(view, "pending", new Set());
  assert.ok(options);
  assert.deepEqual(buildGrants(options, EMPTY_DRAFT), FILED.app.suggestedGrants);
  const narrowed = buildGrants(options, { channels: { c2: false }, egress: { "api.example.com": false }, history: null });
  assert.deepEqual(narrowed.channels.map((c) => c.id), ["c1"]);
  assert.deepEqual(narrowed.egress, []);
});

test("the add page asks for the code, previews the App, then adds the bot with the grants left on", () => {
  const add = read("app/group/add-bot.tsx");
  assert.match(add, /usePreviewBotPairing/);
  assert.match(add, /testID="view-bot-app-preview"/);
  assert.match(add, /"btn-continue-bot-code"/);
  assert.match(add, /appHash: filed\.app\.appHash/);
  assert.match(add, /manifestHash: filed\.app\.manifestHash/);
  assert.match(add, /grants: buildGrants\(options, draft\)/);
  const hooks = read("hooks/queries/useBots.ts");
  assert.match(hooks, /invoke<PairingAppView>\("preview_bot_pairing", \{ groupId, code \}\)/);
  assert.match(hooks, /invoke<BotSummary>\("create_bot", \{ input: \{ \.\.\.input, groupId \} \}\)/);
});

test("the Bot badge sits on member rows, message rows and mentions, driven by the roster", () => {
  // The row may add the App's "Development build" mark beside the badge (#2005).
  assert.match(read("app/group/members.tsx"), /isBot \?[\s(<>]*<BotBadge/);
  assert.match(read("components/chat/MessageRow.tsx"), /isBot \? <BotBadge/);
  assert.match(read("components/chat/MentionToken.tsx"), /<BotBadge inline/);
  assert.match(read("components/chat/Composer.tsx"), /candidate\.isBot \? \(\s*<BotBadge/);
  assert.match(read("hooks/useMentionCandidates.ts"), /isBot: isBotUser\(m\)/);
  // The conversation's rows are drawn by the memoised MessageRowItem (#2141).
  assert.match(read("components/chat/MessageRowItem.tsx"), /isBot=\{ctx\.botSenders\.has\(/);
  assert.match(read("app/chat/thread.tsx"), /isBot=\{botSenders\.has\(/);
  // A bot is managed on its own page: no role, alias or remove chips on its member row.
  assert.match(read("app/group/members.tsx"), /iAmAdmin && !isMe && !isOwner && !isBot/);
});

test("every Bots page is a registered route and opens in the iPad pane", () => {
  const layout = read("app/_layout.tsx");
  const pane = read("components/pane/paneContext.ts");
  const md = read("components/MasterDetail.tsx");
  for (const route of ["group/bots", "group/bot", "group/add-bot"]) {
    assert.match(layout, new RegExp(`name="${route}"`), route);
    assert.match(pane, new RegExp(`"/${route}"`), route);
    assert.match(md, new RegExp(`"/${route}": `), route);
  }
});

test("the DS's bots nudge decodes, only from the DS, and an open Bots page re-reads", () => {
  const event = decodeRealtimeEvent(JSON.stringify({ type: "bots_changed", group_id: "g1" }));
  assert.ok(event, "bots_changed must decode");
  assert.equal(event.type, "bots_changed");
  assert.ok(isTrustedOrigin(event, false));
  assert.ok(!isTrustedOrigin(event, true), "a participant cannot fake the DS nudge");
  assert.match(read("hooks/useInboxRealtime.ts"), /case "bots_changed":[\s\S]*?botQueryKeys\.all/);
});
