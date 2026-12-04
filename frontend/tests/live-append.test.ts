/* Live arrivals in the log (#2125): slide in only at the bottom, count when scrolled up, and never
   for the initial load, an older page or a stub's swap for its confirmed row. The browser half is
   `e2e/message-motion.spec.ts`. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import {
  appendedKeys,
  classifyAppend,
  distanceFromEnd,
  followingAfterScroll,
  shouldPinToEnd,
} from "../src/components/Message/liveAppend.ts";
import { FOLLOW_THRESHOLD_REM, followThresholdPxAt } from "../src/components/Message/messageWindow.ts";

const nobody = () => false;
const ctx = (over: Partial<Parameters<typeof classifyAppend>[2]> = {}) => ({
  following: true,
  liveTail: true,
  isOwn: nobody,
  ...over,
});
const snap = (keys: string[], logKey = "c1") => ({ logKey, keys });

test("a message appended at the bottom slides in", () => {
  const r = classifyAppend(snap(["a", "b"]), snap(["a", "b", "c"]), ctx());
  assert.deepEqual(r, { animate: ["c"], unseen: 0, jumpToEnd: false });
});

test("scrolled up: nothing moves, the arrival is counted", () => {
  const r = classifyAppend(snap(["a", "b"]), snap(["a", "b", "c", "d"]), ctx({ following: false }));
  assert.deepEqual(r, { animate: [], unseen: 2, jumpToEnd: false });
});

test("scrolled up and the reader sends: they are taken to it, nothing counted", () => {
  const r = classifyAppend(
    snap(["a"]),
    snap(["a", "pending-1"]),
    ctx({ following: false, isOwn: (k) => k === "pending-1" }),
  );
  assert.deepEqual(r, { animate: [], unseen: 0, jumpToEnd: true });
});

test("the initial load is not an arrival", () => {
  assert.deepEqual(classifyAppend(null, snap(["a", "b"]), ctx()).animate, []);
  assert.deepEqual(classifyAppend(snap([]), snap(["a", "b"]), ctx()).animate, []);
});

test("switching conversations is not an arrival", () => {
  const r = classifyAppend(snap(["a"], "c1"), snap(["a", "x"], "c2"), ctx());
  assert.deepEqual(r.animate, []);
  assert.equal(r.unseen, 0);
});

test("an older page prepended is not an arrival", () => {
  const r = classifyAppend(snap(["c", "d"]), snap(["a", "b", "c", "d"]), ctx({ following: false }));
  assert.deepEqual(r, { animate: [], unseen: 0, jumpToEnd: false });
});

test("a stub swapped for its confirmed row does not arrive twice", () => {
  assert.deepEqual(appendedKeys(["a", "pending-1"], ["a", "m9"]), []);
  // A real arrival in the same update still counts.
  assert.deepEqual(appendedKeys(["a", "pending-1"], ["a", "m9", "m10"]), ["m10"]);
});

test("an anchored window on older history never animates or counts (#1039)", () => {
  const r = classifyAppend(snap(["a"]), snap(["a", "b"]), ctx({ liveTail: false, following: false }));
  assert.deepEqual(r, { animate: [], unseen: 0, jumpToEnd: false });
});

test("a replaced log with nothing in common is not an append", () => {
  assert.deepEqual(appendedKeys(["a", "b"], ["x", "y"]), []);
});

// Following (#2263): a state moved only by scrolls, with a threshold generous enough that a late
// reaction row, a link preview or a tall message never knocks the reader out of it.
test("following an incoming message: classified by the follow state, not by geometry", () => {
  const following = classifyAppend(snap(["a"]), snap(["a", "b"]), ctx({ following: true }));
  assert.deepEqual(following, { animate: ["b"], unseen: 0, jumpToEnd: false });
  const away = classifyAppend(snap(["a"]), snap(["a", "b"]), ctx({ following: false }));
  assert.deepEqual(away, { animate: [], unseen: 1, jumpToEnd: false });
});

test("the follow threshold is ten rem, far more than one row", () => {
  assert.equal(FOLLOW_THRESHOLD_REM, 10);
  assert.equal(followThresholdPxAt(16), 160);
  assert.equal(followThresholdPxAt(20), 200);
  // A Modern row estimate is 3.25rem: a reader a row and a bit above the end still follows.
  assert.ok(followThresholdPxAt(16) > 3.25 * 16 * 2);
});

test("distance from the end never goes negative (overscroll)", () => {
  assert.equal(distanceFromEnd({ scrollHeight: 1000, scrollTop: 620, clientHeight: 380 }), 0);
  assert.equal(distanceFromEnd({ scrollHeight: 1000, scrollTop: 640, clientHeight: 380 }), 0);
  assert.equal(distanceFromEnd({ scrollHeight: 1000, scrollTop: 500, clientHeight: 380 }), 120);
});

test("a scroll within the threshold follows; one past it releases", () => {
  const base = { thresholdPx: 160, liveTail: true, seekingEnd: false, held: false };
  assert.equal(followingAfterScroll({ ...base, distancePx: 0 }), true);
  // Just past one row estimate: the case a late reaction row or preview used to cause.
  assert.equal(followingAfterScroll({ ...base, distancePx: 70 }), true);
  assert.equal(followingAfterScroll({ ...base, distancePx: 160 }), true);
  assert.equal(followingAfterScroll({ ...base, distancePx: 161 }), false);
});

test("an anchored window never follows, even at its end (#1039)", () => {
  assert.equal(
    followingAfterScroll({ distancePx: 0, thresholdPx: 160, liveTail: false, seekingEnd: false, held: false }),
    false,
  );
  assert.equal(shouldPinToEnd({ following: true, liveTail: false, distancePx: 400 }), false);
});

test("the frames of a seek to the end do not release following", () => {
  assert.equal(
    followingAfterScroll({ distancePx: 4000, thresholdPx: 160, liveTail: true, seekingEnd: true, held: false }),
    true,
  );
});

test("walking the log by keyboard or a jump on its way holds following off, even at the end", () => {
  assert.equal(
    followingAfterScroll({ distancePx: 0, thresholdPx: 160, liveTail: true, seekingEnd: false, held: true }),
    false,
  );
});

test("pin to the end only while following and not already there", () => {
  assert.equal(shouldPinToEnd({ following: true, liveTail: true, distancePx: 231 }), true);
  assert.equal(shouldPinToEnd({ following: true, liveTail: true, distancePx: 56 }), true);
  assert.equal(shouldPinToEnd({ following: true, liveTail: true, distancePx: 0.5 }), false);
  assert.equal(shouldPinToEnd({ following: false, liveTail: true, distancePx: 400 }), false);
});

test("MessageList owns following: no virtualizer follow, an instant pin, classified by the state", () => {
  const src = readFileSync(
    fileURLToPath(new URL("../src/components/Message/MessageList.tsx", import.meta.url)),
    "utf8",
  );
  assert.match(src, /classifyAppend\(/);
  assert.match(src, /followOnAppend: false/);
  assert.match(src, /following: container \? followingRef\.current : true/);
  assert.match(src, /shouldPinToEnd\(/);
  assert.match(src, /behavior: seekingEndRef\.current \? scrollBehavior\(\) : "auto"/);
  assert.match(src, /<NewMessagesButton/);
});
