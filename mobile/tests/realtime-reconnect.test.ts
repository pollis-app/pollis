/* Reopening rooms LiveKit gave up on (#2604), driven without LiveKit or real timers. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createReconnector } from "../lib/realtime/reconnect.ts";

function harness() {
  const h = {
    online: false,
    foreground: true,
    refused: new Set<string>(),
    closed: new Set<string>(),
    tried: [] as string[],
    timers: [] as { run: () => void; ms: number }[],
  };
  const reconnector = createReconnector({
    reopen: async (room) => {
      h.tried.push(room);
      const ok = h.online && !h.refused.has(room);
      if (ok) {
        h.closed.delete(room);
      }
      return ok;
    },
    isWanted: (room) => h.closed.has(room),
    isForeground: () => h.foreground,
    schedule: (run, ms) => void h.timers.push({ run, ms }),
  });
  const lose = (room: string, aliveMs = 60_000) => {
    h.closed.add(room);
    reconnector.lost(room, aliveMs);
  };
  /** Fire the newest timer; returns the delay it was armed with. */
  const tick = async () => {
    const timer = h.timers.pop();
    assert.ok(timer, "a retry is armed");
    h.timers.length = 0;
    timer.run();
    await new Promise((r) => setImmediate(r));
    return timer.ms;
  };
  return { h, reconnector, lose, tick };
}

test("an outage costs one attempt a step, and every room comes back with the first that connects", async () => {
  const { h, lose, tick } = harness();
  ["a", "b", "c"].forEach((r) => lose(r));
  assert.equal(h.timers.length, 1);
  assert.deepEqual([await tick(), await tick(), await tick()], [5_000, 10_000, 20_000]);
  assert.equal(h.tried.length, 3);
  h.online = true;
  await tick();
  assert.equal(h.closed.size, 0);
  assert.equal(h.timers.length, 0, "nothing left to retry");
});

test("the backoff is capped, and starts over after a success", async () => {
  const { h, lose, tick } = harness();
  lose("a");
  for (let i = 0; i < 8; i++) {
    await tick();
  }
  assert.equal(h.timers[0].ms, 300_000);
  h.online = true;
  await tick();
  lose("a");
  assert.equal(h.timers[0].ms, 5_000);
});

test("a room refused for good does not hold the others back", async () => {
  const { h, lose, tick } = harness();
  h.online = true;
  h.refused.add("gone");
  ["gone", "b"].forEach((r) => lose(r));
  await tick();
  await tick();
  assert.deepEqual([...h.closed], ["gone"]);
});

test("a room closed by its holder is forgotten", async () => {
  const { h, lose, tick } = harness();
  lose("a");
  h.closed.delete("a");
  await tick();
  assert.deepEqual(h.tried, []);
  assert.equal(h.timers.length, 0);
});

test("nothing is retried in the background; coming back tries at once", async () => {
  const { h, reconnector, lose, tick } = harness();
  lose("a");
  h.foreground = false;
  h.online = true;
  await tick();
  assert.deepEqual(h.tried, []);
  h.foreground = true;
  reconnector.resume();
  await new Promise((r) => setImmediate(r));
  assert.deepEqual(h.tried, ["a"]);
  assert.equal(h.closed.size, 0);
});

test("a room accepted and dropped at once is retried slowly", () => {
  const { h, lose } = harness();
  lose("a", 500);
  assert.equal(h.timers[0].ms, 30_000);
});

test("the client hands a final disconnect to the reconnector and announces the way back", () => {
  const src = readFileSync(new URL("../lib/realtime/client.ts", import.meta.url), "utf8");
  assert.match(src, /RoomEvent\.Disconnected, \(\) => \{[\s\S]{0,300}entry\.room = null;\s*entry\.lost = true;\s*reconnector\.lost\(/);
  // A closed and re-opened room is on its first connect: a second join would evict it.
  assert.match(src, /return !!entry && entry\.lost && entry\.listeners\.size > 0;/);
  assert.match(src, /if \(inUse\) \{\s*reconnector\.resume\(\);/);
  assert.match(src, /reopen: async[\s\S]{0,250}announceReconnected\(roomName, entry\);/);
});
