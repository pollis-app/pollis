/* Inbox ping guards: mentions for unknown channels, and the device-revoked re-check debounce. */

import test from "node:test";
import assert from "node:assert/strict";

import {
  REVOKE_RECHECK_MS,
  channelIdsOf,
  isKnownChannel,
  mentionChannelKnown,
  shouldRecheckRevocation,
  withTimeout,
} from "../src/utils/realtimeGuards.ts";

test("a mention for a channel the account cannot see is dropped", () => {
  const known = new Set(["c1"]);
  assert.equal(isKnownChannel("c1", known), true);
  assert.equal(isKnownChannel("made-up", known), false);
  assert.equal(isKnownChannel(undefined, known), false);
});

test("a burst of device-revoked nudges re-checks once per window", () => {
  assert.equal(shouldRecheckRevocation(null, false, 1000), true);
  assert.equal(shouldRecheckRevocation(null, true, 1000), false);
  assert.equal(shouldRecheckRevocation(1000, false, 1000 + REVOKE_RECHECK_MS - 1), false);
  assert.equal(shouldRecheckRevocation(1000, false, 1000 + REVOKE_RECHECK_MS), true);
});

test("a mention for a channel the cache lacks is re-checked against a fresh list once", async () => {
  let reads = 0;
  const fresh = async () => {
    reads += 1;
    return channelIdsOf([{ channels: [{ id: "c1" }, { id: "c_new" }] }]);
  };
  assert.equal(await mentionChannelKnown("c1", new Set(["c1"]), fresh), true);
  assert.equal(reads, 0, "a cached channel needs no read");
  assert.equal(await mentionChannelKnown("c_new", new Set(), fresh), true, "not loaded yet, or just created");
  assert.equal(await mentionChannelKnown("made-up", new Set(), fresh), false);
  assert.equal(reads, 2);
  assert.equal(await mentionChannelKnown("c1", new Set(), async () => { throw new Error("offline"); }), false);
});

test("a hung call settles at the timeout", async () => {
  await assert.rejects(withTimeout(new Promise(() => {}), 20), /timed out/);
  assert.equal(await withTimeout(Promise.resolve(7), 20), 7);
});
