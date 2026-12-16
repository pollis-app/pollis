/* Inbox ping guards: mentions for unknown channels, and the device-revoked re-check debounce. */

import test from "node:test";
import assert from "node:assert/strict";

import { REVOKE_RECHECK_MS, isKnownChannel, shouldRecheckRevocation } from "../src/utils/realtimeGuards.ts";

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
