/* The reaction map a tap produces before the write answers (#1028); it must agree with what the refetch reports. */

import test from "node:test";
import assert from "node:assert/strict";

import { applyReactionToggle } from "../hooks/queries/reactionOptimistic.ts";
import type { Reaction } from "../hooks/queries/useReactions.ts";

const ME = "u-me";
const THEM = "u-them";
const MSG = "m1";

const map = (entries: Array<[string, Reaction[]]> = []) =>
  new Map<string, Reaction[]>(entries);

const pill = (emoji: string, ...users: string[]): Reaction => ({
  emoji,
  user_ids: users,
  count: users.length,
});

test("reacting to a message with no reactions creates the pill", () => {
  const next = applyReactionToggle(map(), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "add",
  });
  assert.deepEqual(next.get(MSG), [pill("👍", ME)]);
});

test("joining an existing pill appends rather than replacing", () => {
  const next = applyReactionToggle(map([[MSG, [pill("👍", THEM)]]]), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "add",
  });
  assert.deepEqual(next.get(MSG), [pill("👍", THEM, ME)]);
});

// An appended insert would reorder on the refetch.
test("a new pill lands in the sorted position the refetch will put it in", () => {
  const next = applyReactionToggle(map([[MSG, [pill("🅰", THEM), pill("🅾", THEM)]]]), {
    messageId: MSG,
    emoji: "🅱",
    userId: ME,
    mode: "add",
  });
  assert.deepEqual(
    next.get(MSG)?.map((r) => r.emoji),
    ["🅰", "🅱", "🅾"],
  );
});

test("leaving a pill others are still in keeps it, minus you", () => {
  const next = applyReactionToggle(map([[MSG, [pill("👍", THEM, ME)]]]), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "remove",
  });
  assert.deepEqual(next.get(MSG), [pill("👍", THEM)]);
});

test("leaving the last pill drops it", () => {
  const next = applyReactionToggle(map([[MSG, [pill("👍", ME), pill("🎉", THEM)]]]), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "remove",
  });
  assert.deepEqual(next.get(MSG), [pill("🎉", THEM)]);
});

// Kept as "loaded, no pills" (#2115): an absent entry would be read again; an empty list draws no row.
test("removing the only reaction leaves an empty, still-loaded entry", () => {
  const next = applyReactionToggle(map([[MSG, [pill("👍", ME)]]]), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "remove",
  });
  assert.deepEqual(next.get(MSG), []);
});

test("count is derived from user_ids and cannot drift from it", () => {
  const next = applyReactionToggle(map([[MSG, [pill("👍", THEM)]]]), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "add",
  });
  const got = next.get(MSG)![0];
  assert.equal(got.count, got.user_ids.length);
  assert.equal(got.count, 2);
});

test("a double tap cannot double-count", () => {
  const once = applyReactionToggle(map(), {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "add",
  });
  const twice = applyReactionToggle(once, {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "add",
  });
  assert.deepEqual(twice.get(MSG), [pill("👍", ME)]);
  assert.equal(twice, once);
});

test("removing a reaction you never left is a no-op", () => {
  const before = map([[MSG, [pill("👍", THEM)]]]);
  const after = applyReactionToggle(before, {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "remove",
  });
  assert.equal(after, before);
});

test("other messages are untouched", () => {
  const before = map([
    [MSG, [pill("👍", ME)]],
    ["m2", [pill("🎉", THEM)]],
  ]);
  const after = applyReactionToggle(before, {
    messageId: MSG,
    emoji: "👍",
    userId: ME,
    mode: "remove",
  });
  assert.deepEqual(after.get("m2"), [pill("🎉", THEM)]);
  assert.notEqual(after, before);
});

test("a Discord count (#1180) stays in its pill: a tap adds to it, an undo leaves it", () => {
  const imported: Reaction = { emoji: "👍", user_ids: [], count: 3, imported: 3 };
  const added = applyReactionToggle(map([[MSG, [imported]]]), { messageId: MSG, emoji: "👍", userId: ME, mode: "add" });
  assert.deepEqual(added.get(MSG), [{ emoji: "👍", user_ids: [ME], count: 4, imported: 3 }]);
  const undone = applyReactionToggle(added, { messageId: MSG, emoji: "👍", userId: ME, mode: "remove" });
  assert.deepEqual(undone.get(MSG), [imported]);
});
