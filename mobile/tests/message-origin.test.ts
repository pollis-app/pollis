/* Forwarded messages (#1180): desktop's messageOrigin.ts copied verbatim, and the chat list's
 * grouping by the author a row shows. */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { buildChatItems } from "../lib/chatItems.ts";
import {
  forwardedAuthorName,
  displayAuthorKey,
  displayTime,
  originFromWire,
  originLabels,
  originViaKey,
  type MessageOrigin,
} from "../lib/messageOrigin.ts";
import { transformMessage } from "../hooks/queries/messageRows.ts";
import type { RawChannelMessage } from "../hooks/queries/useMessages";

const here = dirname(fileURLToPath(import.meta.url));
const read = (p: string) => readFileSync(join(here, p), "utf8");

test("mobile/lib/messageOrigin.ts is desktop's messageOrigin.ts, byte for byte", () => {
  assert.equal(
    read("../lib/messageOrigin.ts"),
    read("../../frontend/src/utils/messageOrigin.ts"),
    "edit frontend/src/utils/messageOrigin.ts and copy it to mobile/lib/messageOrigin.ts",
  );
});

const T0 = Date.UTC(2026, 11, 5, 12, 0, 0);
const labels = { dayKey: () => "d", dayLabel: () => "Today" };

function origin(authorId: string, name: string, sentAt: number): MessageOrigin {
  return {
    source: "discord",
    author_id: authorId,
    author_name: name,
    author_username: null,
    author_is_bot: false,
    message_id: `d-${sentAt}`,
    sent_at: sentAt,
  };
}

function raw(i: number, extra: Partial<RawChannelMessage> = {}): RawChannelMessage {
  return {
    id: `01J${String(i).padStart(10, "0")}`,
    conversation_id: "conv-1",
    sender_id: "bot",
    sender_username: "bridge",
    content: `body ${i}`,
    sent_at: new Date(T0 + i * 1000).toISOString(),
    ...extra,
  };
}

/** `continued` per message, oldest first. */
function runs(rows: RawChannelMessage[]): boolean[] {
  const newestFirst = rows.map(transformMessage).reverse();
  return buildChatItems(newestFirst, [], false, labels)
    .filter((i) => i.type === "msg")
    .reverse()
    .map((i) => (i.type === "msg" ? i.continued : false));
}

test("a forwarded row decodes its origin; an ordinary row has none", () => {
  const fwd = transformMessage(raw(1, { origin: origin("1", "Alice", T0 - 5000) }));
  assert.equal(forwardedAuthorName(fwd), "Alice");
  assert.equal(displayTime(fwd), T0 - 5000);
  const plain = transformMessage(raw(2));
  assert.equal(plain.origin, null);
  assert.equal(forwardedAuthorName(plain), null);
  assert.equal(displayTime(plain), T0 + 2000);
  // A malformed or unknown origin is ignored: the row stays the bot's own post.
  assert.equal(transformMessage(raw(3, { origin: { source: "irc", author_id: "x" } })).origin, null);
});

test("the list groups by the author a row shows, not by the bot that posted it", () => {
  assert.deepEqual(
    runs([
      raw(1, { origin: origin("1", "Alice", T0 + 1000) }),
      raw(2, { origin: origin("1", "Alice", T0 + 2000) }),
      raw(3, { origin: origin("2", "Bob", T0 + 3000) }),
      raw(4, { origin: origin("1", "Alice", T0 + 4000) }),
      // The bot's own message after a forwarded one starts its own run.
      raw(5),
      raw(6),
    ]),
    [false, true, false, false, false, true],
  );
});

test("a forwarded run breaks when the source times are far apart", () => {
  assert.deepEqual(
    runs([
      raw(1, { origin: origin("1", "Alice", T0 - 2 * 3600_000) }),
      raw(2, { origin: origin("1", "Alice", T0 - 3600_000) }),
    ]),
    [false, false],
  );
});

test("rows group by the author they show: the Discord author, else the sender", () => {
  const origin = { source: "discord", author_id: "7", author_name: "A", author_is_bot: false, message_id: "1", sent_at: 0 } as MessageOrigin;
  assert.equal(displayAuthorKey({ sender_id: "bot", origin } as never), "discord:7");
  assert.equal(displayAuthorKey({ sender_id: "alice", origin: null } as never), "alice");
});

test("a Telegram import's origin is shown under Telegram's name (#2416)", () => {
  const wire = { source: "telegram", author_id: "1002", author_name: "Ben", author_is_bot: false, message_id: "5", sent_at: 1 };
  const o = originFromWire(wire);
  assert.equal(o?.source, "telegram");
  assert.deepEqual(originLabels(o!), { source: "Telegram", tag: "telegram" });
  assert.equal(originViaKey(o!), "forwarded.importedVia");
  assert.deepEqual(originLabels({ source: "discord" }), { source: "Discord", tag: "discord" });
  assert.equal(originViaKey({ source: "discord" }), "forwarded.via");
  assert.equal(displayAuthorKey({ sender_id: "admin", origin: o } as never), "telegram:1002");
  // A source this build does not know is no origin: the row shows its Pollis sender.
  assert.equal(originFromWire({ ...wire, source: "irc" }), null);
});

test("a Matrix import's origin keeps its source reactions and shows under Matrix's name (#2417)", () => {
  const wire = {
    source: "matrix",
    author_id: "@ash:example.org",
    author_name: "Ash",
    author_is_bot: false,
    message_id: "$tavern008",
    sent_at: 1,
    reactions: [{ name: "\u{1f44d}", count: 2 }, { name: "", count: 1 }],
  };
  const o = originFromWire(wire);
  assert.deepEqual(originLabels(o!), { source: "Matrix", tag: "matrix" });
  assert.equal(originViaKey(o!), "forwarded.importedVia");
  assert.deepEqual(o?.reactions, [{ name: "\u{1f44d}", count: 2 }], "a malformed count is dropped");
});
