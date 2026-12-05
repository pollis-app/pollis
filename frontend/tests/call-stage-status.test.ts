/* The DM call stage shows one status line at a time, and none once the call is being left. */

import test from "node:test";
import assert from "node:assert/strict";

import { callStageStatus } from "../src/voice/callStatus.ts";

const base = { callMode: true, voiceKind: "joined", spotlight: false, hasRemoteParticipant: false };

test("connecting while joining, ringing once joined alone", () => {
  assert.equal(callStageStatus({ ...base, voiceKind: "joining" }), "connecting");
  assert.equal(callStageStatus(base), "ringing");
});

test("nothing once the call is being left or is over", () => {
  assert.equal(callStageStatus({ ...base, voiceKind: "leaving" }), null);
  assert.equal(callStageStatus({ ...base, voiceKind: "idle" }), null);
});

test("nothing once the other side joins, while spotlighting, or outside a call", () => {
  assert.equal(callStageStatus({ ...base, hasRemoteParticipant: true }), null);
  assert.equal(callStageStatus({ ...base, spotlight: true }), null);
  assert.equal(callStageStatus({ ...base, callMode: false }), null);
});
