// #1180: a forwarded message is drawn as its source author; runs group by that author.
import test from "node:test";
import assert from "node:assert/strict";

import {
  continuesRun,
  displayAuthorKey,
  displayTime,
  forwardedAuthorName,
  notOnPollis,
  isMovedIn,
  originBadgeKeys,
  originLabels,
  originViaKey,
  originFromWire,
  shownOnOtherDay,
  type MessageOrigin,
} from "../src/utils/messageOrigin.ts";
import { transformChannelMessage } from "../src/utils/messageTransform.ts";

const WINDOW = 5 * 60 * 1000;
const T0 = Date.UTC(2026, 11, 5, 12, 0, 0);

function origin(authorId: string, name: string, sentAt: number, extra: Partial<MessageOrigin> = {}): MessageOrigin {
  return {
    source: "discord",
    author_id: authorId,
    author_name: name,
    author_username: null,
    author_is_bot: false,
    message_id: `d-${authorId}-${sentAt}`,
    sent_at: sentAt,
    edited_at: null,
    reply_to: null,
    ...extra,
  };
}

test("a wire origin is read only when it is whole and from a known source", () => {
  const ok = originFromWire({
    source: "discord",
    author_id: "111",
    author_name: " Alice ",
    author_username: "alice",
    author_is_bot: false,
    message_id: "999",
    sent_at: T0,
  });
  assert.deepEqual(ok, {
    source: "discord",
    author_id: "111",
    author_name: "Alice",
    author_username: "alice",
    author_is_bot: false,
    message_id: "999",
    sent_at: T0,
    edited_at: null,
    reply_to: null,
    thread_parent: null,
    reactions: [],
    author_avatar: null,
    claimed_user_id: null,
    on_pollis: null,
  });
  assert.equal(originFromWire(null), null);
  assert.equal(originFromWire(undefined), null);
  assert.equal(originFromWire("discord"), null);
  assert.equal(originFromWire({ ...ok, source: "irc" }), null, "an unknown source stays an ordinary bot post");
  assert.equal(originFromWire({ ...ok, author_name: "  " }), null);
  assert.equal(originFromWire({ ...ok, author_id: "" }), null);
  assert.equal(originFromWire({ ...ok, sent_at: "yesterday" }), null);
  assert.equal(originFromWire({ ...ok, author_is_bot: "yes" })?.author_is_bot, false);
});

test("a Slack origin (#1179) keeps its thread parent and bounded, well-formed reaction counts", () => {
  const raw = {
    source: "slack",
    author_id: "U01ANA",
    author_name: "Ana",
    author_is_bot: false,
    message_id: "1704711600.000400",
    sent_at: T0,
    thread_parent: "1704708000.000300",
    reactions: [
      { name: "\u{1f389}", count: 3 },
      { name: "party_parrot", count: 1 },
      { name: "", count: 2 },
      { name: "x", count: 0 },
      { name: "y", count: 1.5 },
      "nope",
    ],
  };
  const o = originFromWire(raw);
  assert.equal(o?.source, "slack");
  assert.equal(o?.thread_parent, "1704708000.000300");
  assert.deepEqual(o?.reactions, [
    { name: "\u{1f389}", count: 3 },
    { name: "party_parrot", count: 1 },
  ]);
  const many = originFromWire({ ...raw, reactions: Array.from({ length: 20 }, (_, i) => ({ name: `r${i}`, count: 1 })) });
  assert.equal(many?.reactions?.length, 12);
  // One set of strings for every source: the name and tag fill it in.
  assert.deepEqual(originLabels({ source: "slack" }), { source: "Slack", tag: "slack" });
  assert.deepEqual(originLabels({ source: "discord" }), { source: "Discord", tag: "discord" });
  assert.equal(originViaKey({ source: "slack" }), "forwarded.importedVia");
  assert.equal(originViaKey({ source: "discord" }), "forwarded.via");
});

test("a channel row carries its origin through the transform", () => {
  const m = transformChannelMessage({
    id: "m1",
    conversation_id: "c1",
    sender_id: "bot",
    sender_username: "bridge",
    ciphertext: "",
    content: "hi",
    sent_at: new Date(T0).toISOString(),
    origin: { source: "discord", author_id: "1", author_name: "Alice", author_is_bot: false, message_id: "9", sent_at: T0 - 1000 },
  });
  assert.equal(m.origin?.author_name, "Alice");
  const plain = transformChannelMessage({
    id: "m2",
    conversation_id: "c1",
    sender_id: "u",
    ciphertext: "",
    content: "hi",
    sent_at: new Date(T0).toISOString(),
  });
  assert.equal(plain.origin, null);
});

test("the displayed author and time are the source's for a forwarded message", () => {
  const fwd = { sender_id: "bot", created_at: T0, origin: origin("1", "Alice", T0 - 60_000) };
  const own = { sender_id: "bot", created_at: T0 };
  assert.equal(forwardedAuthorName(fwd), "Alice");
  assert.equal(forwardedAuthorName(own), null);
  assert.equal(displayAuthorKey(fwd), "discord:1");
  assert.equal(displayAuthorKey(own), "bot");
  assert.equal(displayTime(fwd), T0 - 60_000);
  assert.equal(displayTime(own), T0);
});

test("two Discord authors forwarded by one bot never share a run", () => {
  const a1 = { sender_id: "bot", created_at: T0, origin: origin("1", "Alice", T0) };
  const b = { sender_id: "bot", created_at: T0 + 1000, origin: origin("2", "Bob", T0 + 1000) };
  const a2 = { sender_id: "bot", created_at: T0 + 2000, origin: origin("1", "Alice", T0 + 2000) };
  const a3 = { sender_id: "bot", created_at: T0 + 3000, origin: origin("1", "Alice", T0 + 3000) };
  assert.equal(continuesRun(a1, b, WINDOW), false);
  assert.equal(continuesRun(b, a2, WINDOW), false);
  assert.equal(continuesRun(a2, a3, WINDOW), true, "the same Discord author groups");
});

test("a forwarded message and the bot's own message never share a run", () => {
  const botOwn = { sender_id: "bot", created_at: T0 };
  const fwd = { sender_id: "bot", created_at: T0 + 1000, origin: origin("1", "Alice", T0 + 1000) };
  assert.equal(continuesRun(botOwn, fwd, WINDOW), false);
  assert.equal(continuesRun(fwd, botOwn, WINDOW), false);
});

test("the grouping window is measured on the source times", () => {
  // A backfill posts minutes apart in Pollis what was hours apart on Discord.
  const a1 = { sender_id: "bot", created_at: T0, origin: origin("1", "Alice", T0 - 3 * 3600_000) };
  const a2 = { sender_id: "bot", created_at: T0 + 1000, origin: origin("1", "Alice", T0 - 3600_000) };
  assert.equal(continuesRun(a1, a2, WINDOW), false);
  const a3 = { sender_id: "bot", created_at: T0 + 2000, origin: origin("1", "Alice", T0 - 3600_000 + 60_000) };
  assert.equal(continuesRun(a2, a3, WINDOW), true);
});

test("ordinary messages keep their rule: same sender within the window", () => {
  assert.equal(continuesRun({ sender_id: "u", created_at: T0 }, { sender_id: "u", created_at: T0 + 1000 }, WINDOW), true);
  assert.equal(continuesRun({ sender_id: "u", created_at: T0 }, { sender_id: "v", created_at: T0 + 1000 }, WINDOW), false);
  assert.equal(continuesRun({ sender_id: "u", created_at: T0 }, { sender_id: "u", created_at: T0 + WINDOW + 1 }, WINDOW), false);
});

test("a backfilled message sent on another day is flagged for a dated time", () => {
  assert.equal(shownOnOtherDay({ sender_id: "bot", created_at: T0, origin: origin("1", "A", T0 - 60_000) }), false);
  assert.equal(shownOnOtherDay({ sender_id: "bot", created_at: T0, origin: origin("1", "A", T0 - 3 * 86_400_000) }), true);
  assert.equal(shownOnOtherDay({ sender_id: "u", created_at: T0 }), false);
});

test("a moved group's origin carries its claimant and whether the author is on Pollis (#1180)", () => {
  const base = { source: "discord", author_id: "1", author_name: "Ann", message_id: "9", sent_at: 1 };
  const plain = originFromWire(base);
  assert.equal(plain?.claimed_user_id, null);
  assert.equal(plain?.on_pollis, null);
  const away = originFromWire({ ...base, on_pollis: false, claimed_user_id: "" });
  assert.equal(away?.on_pollis, false);
  assert.equal(away?.claimed_user_id, null);
  assert.equal(notOnPollis(away, null), true);
  assert.equal(notOnPollis(away, "u_ann"), false);
  assert.equal(notOnPollis(plain, null), false);
  assert.equal(notOnPollis(originFromWire({ ...base, on_pollis: true }), null), false);
  assert.equal(originFromWire({ ...base, claimed_user_id: "u_ann", on_pollis: true })?.claimed_user_id, "u_ann");
  assert.equal(notOnPollis(null, null), false);
  assert.equal(isMovedIn({ sender_id: "discord-import", origin: plain }), true);
  assert.equal(isMovedIn({ sender_id: "u_bot", origin: plain }), false);
  assert.equal(isMovedIn({ sender_id: "discord-import", origin: null }), false);
  assert.equal(originBadgeKeys({ source: "discord" }).label, "import:move.label.from");
  assert.equal(originBadgeKeys({ source: "slack" }).terminal, "chat:forwarded.badgeTerminal");
});

test("a moved group's author picture is read only when it is a whole shared-object reference (#1180)", () => {
  const base = { source: "discord", author_id: "1", author_name: "Ann", message_id: "9", sent_at: 1 };
  const avatar = { object_key: "media/v2-" + "a".repeat(64) + ".enc", content_hash: "v2-" + "a".repeat(64), sha256: "b".repeat(64), content_type: "image/png" };
  assert.deepEqual(originFromWire({ ...base, author_avatar: avatar })?.author_avatar, avatar);
  assert.equal(originFromWire(base)?.author_avatar, null);
  for (const bad of [
    { ...avatar, content_hash: "f".repeat(64) },
    { ...avatar, sha256: "short" },
    { ...avatar, content_type: "text/html" },
    { ...avatar, object_key: "" },
    "v2-x",
  ]) {
    assert.equal(originFromWire({ ...base, author_avatar: bad })?.author_avatar, null, JSON.stringify(bad));
  }
});
