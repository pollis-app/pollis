import { test } from "node:test";
import assert from "node:assert/strict";

import {
  fitText,
  humanSize,
  isChallenge,
  MAX_ACTIONS,
  MAX_TEXT,
  messageText,
  parseCommand,
  planPull,
  plainMarkup,
  statusText,
  type PullResponse,
  type RelayMessage,
} from "./bridge.ts";

const CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

function msg(over: Partial<RelayMessage> & { id: string }): RelayMessage {
  return {
    channel_id: "11",
    type: 0,
    author: { id: "501", username: "ash", global_name: "Ash Ketchum", bot: false },
    content: "hello",
    timestamp: 1_600_000_000_000,
    edited_timestamp: null,
    attachments: [],
    reply_to: null,
    sticker_names: [],
    ...over,
  };
}

function pull(over: Partial<PullResponse> = {}): PullResponse {
  return {
    links: [{ link_id: "L", guild_id: "100", guild_name: "Dragon's Den", status: "configured" }],
    channels: [
      { discord_channel_id: "11", name: "general", pollis_channel_id: "p-general", start_after: "0" },
      { discord_channel_id: "12", name: "lore", pollis_channel_id: "p-lore", start_after: "0" },
    ],
    messages: [],
    events: [],
    more: false,
    retry_after_ms: null,
    ...over,
  };
}

test("commands", () => {
  assert.ok(isChallenge(CHALLENGE));
  assert.ok(!isChallenge("short"));
  assert.ok(!isChallenge(CHALLENGE + "x"));
  assert.deepEqual(parseCommand(`link ${CHALLENGE}`), { kind: "link", challenge: CHALLENGE, relay: "prod" });
  assert.deepEqual(parseCommand(` LINK ${CHALLENGE} dev `), { kind: "link", challenge: CHALLENGE, relay: "dev" });
  assert.deepEqual(parseCommand("link not-a-challenge"), { kind: "help" });
  assert.deepEqual(parseCommand("status"), { kind: "status" });
  assert.deepEqual(parseCommand("unlink"), { kind: "unlink" });
  assert.deepEqual(parseCommand(""), { kind: "help" });
});

test("Discord markup reads as words", () => {
  const names = new Map([["12", "lore"]]);
  assert.equal(plainMarkup("hi <@501> and <@!502> in <#12> <#99> <@&7>", names), "hi @someone and @someone in #lore #channel @role");
  assert.equal(plainMarkup("rolled <:nat20:123> <a:dance:456>", names), "rolled :nat20: :dance:");
  assert.equal(plainMarkup("at <t:0:R>", names), "at 1970-01-01 00:00 UTC");
});

test("attachments and stickers become lines; sizes read as people say them", () => {
  const m = msg({
    id: "1",
    content: "",
    attachments: [{ filename: "map.png", size: 1_258_291, content_type: "image/png" }],
    sticker_names: ["Wave"],
  });
  assert.equal(messageText(m, new Map()), "Attachment: map.png (1.2 MB)\nSticker: Wave");
  assert.equal(humanSize(512), "512 B");
  assert.equal(humanSize(2048), "2.0 KB");
  assert.equal(Array.from(fitText("é".repeat(MAX_TEXT + 5))).length, MAX_TEXT);
});

test("a pull forwards oldest first, with the unclaimed author, and moves each cursor", () => {
  const out = planPull(
    pull({
      messages: [
        msg({ id: "1001", reply_to: null }),
        msg({ id: "1002", type: 7, content: "joined" }),
        msg({ id: "1003", channel_id: "12", content: "reply", type: 19, reply_to: "1001", edited_timestamp: 5 }),
      ],
    }),
    {},
    null,
  );
  assert.deepEqual(
    out.steps.map((s) => (s.kind === "forward" ? [s.channel, s.text, s.origin.messageId] : s.kind)),
    [
      ["p-general", "hello", "1001"],
      ["p-lore", "reply", "1003"],
    ],
  );
  const first = out.steps[0];
  assert.ok(first.kind === "forward");
  assert.deepEqual(first.origin, {
    source: "discord",
    authorId: "501",
    authorName: "Ash Ketchum",
    authorUsername: "ash",
    authorIsBot: false,
    messageId: "1001",
    sentAt: 1_600_000_000_000,
    editedAt: null,
    replyTo: null,
  });
  // The join notice is skipped but passed: the cursor moves over it.
  assert.deepEqual(out.cursors, { "11": "1002", "12": "1003" });
});

test("a message at or before the cursor is never forwarded again", () => {
  const out = planPull(pull({ messages: [msg({ id: "1001" }), msg({ id: "1004" })] }), { "11": "1002" }, null);
  assert.deepEqual(
    out.steps.map((s) => (s.kind === "forward" ? s.origin.messageId : "")),
    ["1004"],
  );
  assert.equal(out.cursors["11"], "1004");
});

test("cursors start after the channel's backfill point and drop with the channel", () => {
  const p = pull({
    channels: [{ discord_channel_id: "11", name: "general", pollis_channel_id: "p", start_after: "1005" }],
    messages: [msg({ id: "1004" }), msg({ id: "1006" })],
  });
  const out = planPull(p, { "99": "5" }, null);
  assert.equal(out.steps.length, 1);
  assert.deepEqual(out.cursors, { "11": "1006" });
});

test("edits and deletes follow messages, within the action budget, and the ack stops where they stop", () => {
  const events = Array.from({ length: 40 }, (_, i) =>
    i % 2 === 0
      ? { seq: i + 1, kind: "edit" as const, channel_id: "11", id: `9${i}`, content: `fixed ${i}`, edited_timestamp: 1 }
      : { seq: i + 1, kind: "delete" as const, channel_id: "11", id: `9${i}` },
  );
  const out = planPull(pull({ messages: [msg({ id: "1001" })], events }), {}, null);
  assert.equal(out.steps.length, MAX_ACTIONS);
  assert.equal(out.steps[1].kind, "edit");
  assert.equal(out.steps[2].kind, "delete");
  assert.equal(out.ack, MAX_ACTIONS - 1);
  // Already acknowledged events are not applied twice.
  const again = planPull(pull({ events }), {}, 38);
  assert.deepEqual(
    again.steps.map((s) => s.kind),
    ["edit", "delete"],
  );
  assert.equal(again.ack, 40);
});

test("status says what is forwarded", () => {
  assert.match(statusText(undefined, [], 0), /Not linked/);
  const inst = { id: "i", secret: "s", relay: "prod" as const };
  assert.match(statusText(inst, [], 0), /no Discord server/);
  assert.equal(
    statusText(inst, [{ link_id: "L", guild_id: "1", guild_name: "Dragon's Den", status: "configured" }], 2),
    "Forwarding 2 Discord channels from Dragon's Den.",
  );
});
