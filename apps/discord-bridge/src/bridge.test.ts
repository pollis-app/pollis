import { test } from "node:test";
import assert from "node:assert/strict";

import {
  copiable,
  fitText,
  forwardText,
  humanSize,
  isChallenge,
  MAX_ACTIONS,
  MAX_FILE_BYTES,
  MAX_FILE_BYTES_PER_RUN,
  MAX_FILES_PER_RUN,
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
    out.steps.map((s) => (s.kind === "forward" ? [s.channel, forwardText(s.body, [], s.stickers), s.origin.messageId] : s.kind)),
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

const CDN = "https://cdn.discordapp.com/attachments/11/";

function file(name: string, size: number, url: string | null = `${CDN}${name}?ex=1`) {
  return { filename: name, size, content_type: null, url };
}

test("a file is copied only from Discord's CDN and within a member's upload limit (#2462)", () => {
  assert.ok(copiable(file("a.png", 4)));
  assert.ok(copiable(file("max.bin", MAX_FILE_BYTES)));
  assert.ok(!copiable(file("big.bin", MAX_FILE_BYTES + 1)));
  assert.ok(!copiable(file("none.png", 4, null)));
  assert.ok(!copiable(file("proxy.png", 4, "https://media.discordapp.net/x.png")));
  assert.ok(!copiable(file("plain.png", 4, "http://cdn.discordapp.com/x.png")));
  assert.ok(!copiable(file("empty.txt", 0)));
});

test("a forward copies its files and keeps a line for the rest (#2462)", () => {
  const big = file("film.mkv", MAX_FILE_BYTES + 1);
  const out = planPull(pull({ messages: [msg({ id: "1001", content: "", attachments: [file("map.png", 1024), big], sticker_names: ["Wave"] })] }), {}, null);
  const step = out.steps[0];
  assert.ok(step.kind === "forward");
  assert.deepEqual(step.copy.map((a) => a.filename), ["map.png"]);
  // The text names what is not attached: here the file over the limit, and the sticker.
  assert.equal(forwardText(step.body, step.attachments.filter((a) => !step.copy.includes(a)), step.stickers), "Attachment: film.mkv (104.0 MB)\nSticker: Wave");
});

test("a run's file budget holds later messages for the next run, never drops their files (#2462)", () => {
  // Four largest files fill a run.
  const per = MAX_FILE_BYTES_PER_RUN / 4;
  const messages = [1, 2, 3, 4, 5].map((n) => msg({ id: `100${n}`, attachments: [file(`part${n}.bin`, per)] }));
  const out = planPull(pull({ messages }), {}, null);
  assert.deepEqual(out.steps.map((s) => (s.kind === "forward" ? s.origin.messageId : "")), ["1001", "1002", "1003", "1004"]);
  // The fifth waits: the cursor stays before it, so the next pull returns it.
  assert.equal(out.cursors["11"], "1004");
  // By count too.
  const many = Array.from({ length: MAX_FILES_PER_RUN + 1 }, (_, i) => file(`f${i}.png`, 10));
  const counted = planPull(pull({ messages: [msg({ id: "2001", attachments: many.slice(0, 20) }), msg({ id: "2002", attachments: many.slice(20) })] }), {}, null);
  assert.deepEqual(counted.steps.map((s) => (s.kind === "forward" ? s.origin.messageId : "")), ["2001"]);
  // One message alone over the budget still goes; its extra files are lines.
  const alone = planPull(pull({ messages: [msg({ id: "3001", attachments: many })] }), {}, null);
  const only = alone.steps[0];
  assert.ok(only.kind === "forward");
  assert.equal(only.copy.length, MAX_FILES_PER_RUN);
  assert.equal(alone.cursors["11"], "3001");
});

test("an edit keeps the files the Discord message still has (#2462)", () => {
  const events = [
    { seq: 1, kind: "edit" as const, channel_id: "11", id: "901", content: "fixed", edited_timestamp: 1, attachments: [file("a.png", 4, null)] },
    { seq: 2, kind: "edit" as const, channel_id: "11", id: "902", content: "no files left", edited_timestamp: 1, attachments: [] },
    { seq: 3, kind: "edit" as const, channel_id: "11", id: "903", content: "", edited_timestamp: 1, attachments: [file("big.bin", MAX_FILE_BYTES + 1, null)] },
    { seq: 4, kind: "edit" as const, channel_id: "11", id: "904", content: "older relay", edited_timestamp: 1 },
  ];
  const out = planPull(pull({ events }), {}, null);
  assert.deepEqual(
    out.steps.map((s) => (s.kind === "edit" ? [s.sourceMessageId, s.text, s.keep] : [])),
    [
      ["901", "fixed", [{ name: "a.png", size: 4 }]],
      ["902", "no files left", []],
      // Kept by name: the runtime writes the line of a file that was never attached.
      ["903", "", [{ name: "big.bin", size: MAX_FILE_BYTES + 1 }]],
      ["904", "older relay", null],
    ],
  );
});

test("an edit names a file whose download failed at forward time, so its line survives (#2462)", () => {
  // Forwarded earlier with map.png attached and notes.txt as a line (its download failed).
  const event = {
    seq: 1,
    kind: "edit" as const,
    channel_id: "11",
    id: "905",
    content: "typo fixed",
    edited_timestamp: 1,
    attachments: [file("map.png", 4, null), file("notes.txt", 12, null)],
  };
  const out = planPull(pull({ events: [event] }), {}, null);
  const step = out.steps[0];
  assert.ok(step.kind === "edit");
  // Both are kept by name: the runtime keeps map.png attached and writes notes.txt's line
  // again, as it never carried that file. The App never needs to remember which failed.
  assert.deepEqual(step.keep, [
    { name: "map.png", size: 4 },
    { name: "notes.txt", size: 12 },
  ]);
  assert.equal(step.text, "typo fixed");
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
