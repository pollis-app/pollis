/* Pinned messages on mobile (#1315): the snapshot parse, the bounded jump, a one-shot jump store. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { pinAuthorAndTime, pinFromWire, pinLinkPreview, pinPreview, pinnedIds, togglePinLocally } from "../lib/pins.ts";
import { parseContent } from "../lib/messageContent.ts";
import { JUMP_MAX_PAGES, nextJumpStep } from "../lib/messageJump.ts";
import { messageJumpStore } from "../stores/messageJumpStore.ts";

const src = (p: string) => readFileSync(new URL(`../${p}`, import.meta.url), "utf8");

test("a plain-text pin previews as its text", () => {
  assert.deepEqual(pinPreview("pin me"), { text: "pin me", filenames: [] });
});

test("an attachment pin previews its caption and file names, never the envelope", () => {
  const content = JSON.stringify({
    _att: [
      { key: "media/a", hash: "h1", name: "a.png", ct: "image/png", size: 1 },
      { key: "media/b", hash: "h2", name: "b.pdf", ct: "application/pdf", size: 2 },
    ],
    _txt: "two files",
  });
  assert.deepEqual(pinPreview(content), { text: "two files", filenames: ["a.png", "b.pdf"] });
  const bare = JSON.stringify({
    _att: [{ key: "media/a", hash: "h", name: "a.png", ct: "image/png", size: 1 }],
  });
  assert.deepEqual(pinPreview(bare), { text: "", filenames: ["a.png"] });
});

test("a pin and a timeline row parse content identically", () => {
  for (const raw of ["hi", '{"_txt":"legacy"}', "{not json", '{"x":1}']) {
    assert.equal(pinPreview(raw).text, parseContent(raw, null).text, raw);
  }
});

test("pinned ids are keyed on the message, not the pin row", () => {
  const ids = pinnedIds([{ message_id: "m1" }, { message_id: "m2" }]);
  assert.ok(ids.has("m1") && ids.has("m2"));
  assert.equal(ids.size, 2);
});

const base = {
  index: -1,
  loaded: false,
  isLoading: false,
  isFetchingNextPage: false,
  hasNextPage: true,
  pageCount: 1,
};

test("a rendered row is scrolled to", () => {
  assert.deepEqual(nextJumpStep({ ...base, index: 7, loaded: true }), { kind: "scroll", index: 7 });
});

test("an unloaded row pages back, one page at a time", () => {
  assert.deepEqual(nextJumpStep(base), { kind: "loadOlder" });
  assert.deepEqual(nextJumpStep({ ...base, isFetchingNextPage: true }), { kind: "wait" });
  assert.deepEqual(nextJumpStep({ ...base, isLoading: true, pageCount: 0 }), { kind: "wait" });
});

test("the walk ends: no older history, or the page cap", () => {
  assert.deepEqual(nextJumpStep({ ...base, hasNextPage: false }), { kind: "giveUp" });
  assert.deepEqual(nextJumpStep({ ...base, pageCount: JUMP_MAX_PAGES }), { kind: "giveUp" });
});

test("a loaded message that is not a timeline row (a thread reply) is not chased", () => {
  assert.deepEqual(nextJumpStep({ ...base, loaded: true }), { kind: "giveUp" });
});

test("a jump fires once, and only for the message it was queued for", () => {
  messageJumpStore.request("c1", "m1");
  assert.equal(messageJumpStore.claim("m2"), false);
  assert.equal(messageJumpStore.claim("m1"), true);
  assert.equal(messageJumpStore.claim("m1"), false);
  assert.equal(messageJumpStore.conversationId, null);
});

test("sign-out drops a pending jump", () => {
  assert.match(src("stores/appStore.ts"), /logout\(\) \{[\s\S]*messageJumpStore\.reset\(\);/);
});

test("the message sheet pins, the header opens the list, and every jump door queues", () => {
  const chat = src("app/chat/[id].tsx");
  assert.match(chat, /testID="btn-pins"/);
  assert.match(chat, /pathname: "\/conversation\/pins"/);
  assert.match(chat, /onTogglePin=\{/);
  assert.match(src("components/chat/MessageActionsSheet.tsx"), /testID="btn-pin"/);
  for (const door of ["app/conversation/pins.tsx", "app/self/saved.tsx", "app/m/[...permalink].tsx"]) {
    assert.match(src(door), /messageJumpStore\.request\(/, door);
  }
  // Pins have no realtime event: the list reads fresh.
  assert.match(src("app/conversation/pins.tsx"), /usePinnedMessages\(conversationId, \{\s*fresh: true,/);
  assert.match(src("hooks/queries/usePins.ts"), /refetchOnMount: fresh \? "always" : true/);
  assert.match(src("components/pane/paneContext.ts"), /"\/conversation\/pins"/);
  assert.match(src("components/MasterDetail.tsx"), /"\/conversation\/pins": PinnedMessages/);
});

// #2127: a pin's links and preview draw exactly as in the timeline, through the same components.
test("a pin carries its link preview, its thumbnail scoped to the pin's conversation", () => {
  const preview = pinLinkPreview({
    conversation_id: "c1",
    link_preview: {
      url: "https://example.com/page",
      title: "Example page",
      image: { key: "media/t", url: "", hash: "h", kv: 0, sha: "s", ct: "image/jpeg", size: 1, w: 1, h: 1 },
    },
  });
  assert.equal(preview?.title, "Example page");
  assert.equal(preview?.image?.object_key, "media/t");
  assert.deepEqual(preview?.image?.key_scope, parseContent(
    JSON.stringify({ _att: [{ key: "media/t", hash: "h", name: "", ct: "image/jpeg", size: 1, kv: 0 }] }),
    { conversationId: "c1" },
  ).attachments[0].key_scope);
  assert.equal(pinLinkPreview({ conversation_id: "c1", link_preview: null }), null);
  assert.equal(pinLinkPreview({ conversation_id: "c1" }), null);
});

test("the pinned list reuses the timeline's body and preview components", () => {
  const screen = src("app/conversation/pins.tsx");
  // The timeline row and the pin draw a body with the same component, code blocks included (#2142).
  assert.match(screen, /<MessageBodyText\b/);
  assert.match(src("components/chat/MessageRow.tsx"), /<MessageBodyText\b/);
  assert.match(screen, /<MessageLinkPreview\b/);
  assert.match(screen, /useMessageBodyContext\(/);
  assert.doesNotMatch(screen, /<EmojiText\b/);
  assert.match(src("app/chat/[id].tsx"), /useMessageBodyContext\(/);
});

// #2141: a pin or unpin shows on the tap, drawn from the local row.
test("pinning draws the pin at the top of the list from the local row", () => {
  const before = [
    {
      id: "p1",
      conversation_id: "c",
      message_id: "m1",
      pinned_by: "u",
      pinned_at: "2026-11-01T00:00:00Z",
      content: "older",
      sender_id: "u",
      sent_at: "2026-11-01T00:00:00Z",
    },
  ];
  const after = togglePinLocally(before, {
    conversationId: "c",
    messageId: "m2",
    isPinned: false,
    pinnedBy: "me",
    source: { content: "pin me", sender_id: "bob", sent_at: "2026-11-02T00:00:00Z" },
    now: "2026-11-03T00:00:00Z",
  });
  assert.equal(after.length, 2);
  assert.equal(after[0].message_id, "m2");
  assert.equal(after[0].content, "pin me");
  assert.deepEqual(pinnedIds(after), new Set(["m1", "m2"]));
  // Already pinned: nothing doubles.
  const again = togglePinLocally(after, {
    conversationId: "c",
    messageId: "m2",
    isPinned: false,
    pinnedBy: "me",
    source: { content: "pin me", sender_id: "bob", sent_at: "x" },
  });
  assert.equal(again.length, 2);
});

test("unpinning drops the pin at once", () => {
  const pins = togglePinLocally([], {
    conversationId: "c",
    messageId: "m",
    isPinned: false,
    pinnedBy: "me",
    source: { content: "x", sender_id: "u", sent_at: "t" },
  });
  assert.deepEqual(
    togglePinLocally(pins, { conversationId: "c", messageId: "m", isPinned: true, pinnedBy: "me" }),
    [],
  );
});

test("a pin of a message from another platform names its original author and time (#2430)", () => {
  const posted = "2026-12-01T08:00:00.000Z";
  const raw = {
    id: "p1",
    conversation_id: "c1",
    message_id: "m1",
    pinned_by: "u_admin",
    pinned_at: posted,
    content: "hello",
    sender_id: "u_admin",
    sent_at: posted,
    origin: { source: "discord", author_id: "1", author_name: "Ash", message_id: "9", sent_at: 1_764_000_000_000 },
  } as never;
  const pin = pinFromWire(raw);
  assert.equal(pin.origin?.author_name, "Ash");
  assert.deepEqual(pinAuthorAndTime(pin), { origin: "Ash", at: 1_764_000_000_000 });
  // A malformed origin is no origin: the pin shows its Pollis sender and posting time.
  const plain = pinFromWire({ ...(raw as object), origin: { source: "irc" } } as never);
  assert.equal(plain.origin, null);
  assert.deepEqual(pinAuthorAndTime(plain), { origin: null, at: Date.parse(posted) });
  // The optimistic pin carries the row's origin, so it names the same author the real one will.
  const [optimistic] = togglePinLocally([], {
    conversationId: "c1",
    messageId: "m1",
    isPinned: false,
    pinnedBy: "u_me",
    source: { content: "hello", sender_id: "u_admin", sent_at: posted, origin: pin.origin },
  });
  assert.equal(optimistic.origin?.author_name, "Ash");
});
