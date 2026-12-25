/* Launch ordering (#2185): the session reads start alongside the update check, and an available
   update still wins before anything the session reads would show. */

import test from "node:test";
import assert from "node:assert/strict";

import { updateWinsOverSession } from "../src/utils/launchChecks.ts";

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("the session reads start before the update check answers", async () => {
  const update = deferred<boolean>();
  let sessionStarted = false;
  const outcome = updateWinsOverSession(
    () => update.promise,
    async () => {
      sessionStarted = true;
      return "pin-entry";
    },
  );
  await Promise.resolve();
  assert.equal(sessionStarted, true);
  update.resolve(false);
  assert.deepEqual(await outcome, { kind: "session", value: "pin-entry" });
});

test("an available update wins even when the session answered first", async () => {
  const update = deferred<boolean>();
  const outcome = updateWinsOverSession(() => update.promise, async () => "pin-entry");
  await new Promise((r) => setTimeout(r, 5));
  update.resolve(true);
  assert.deepEqual(await outcome, { kind: "update" });
});

test("an available update wins over session reads that never finish or fail", async () => {
  assert.deepEqual(
    await updateWinsOverSession(async () => true, () => new Promise<string>(() => {})),
    { kind: "update" },
  );
  assert.deepEqual(
    await updateWinsOverSession(async () => true, async () => {
      throw new Error("offline");
    }),
    { kind: "update" },
  );
});

test("with no update, a session read failure surfaces", async () => {
  await assert.rejects(
    updateWinsOverSession(async () => false, async () => {
      throw new Error("offline");
    }),
    /offline/,
  );
});

test("an update check that failed or timed out does not cost the user the PIN screen", async () => {
  assert.deepEqual(
    await updateWinsOverSession(async () => {
      throw new Error("manifest");
    }, async () => "pin-entry"),
    { kind: "session", value: "pin-entry" },
  );
});
