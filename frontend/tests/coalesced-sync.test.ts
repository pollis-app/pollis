// The one coalesced cross-device sync behind read cursors (#1628) and verifications (#2482).
import { test } from "node:test";
import assert from "node:assert/strict";
import { createCoalescedSync } from "../src/utils/coalescedSync.ts";

test("concurrent callers share one run plus one trailing run", async () => {
  let calls = 0;
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => {
    release = r;
  });
  const sync = createCoalescedSync<string>({
    refresh: async () => {
      calls++;
      await gate;
      return [];
    },
    onChanged: () => {},
    warn: () => {},
  });
  const runs = [sync("u"), sync("u"), sync("u")];
  release();
  await Promise.all(runs);
  assert.equal(calls, 2);
});

test("only a change is shown, and a failure is warned about, not thrown", async () => {
  const shown: string[][] = [];
  const warned: unknown[] = [];
  let answer: () => Promise<string[]> = async () => ["bob"];
  const sync = createCoalescedSync<string>({
    refresh: () => answer(),
    onChanged: (changed) => {
      shown.push(changed);
    },
    warn: (e) => {
      warned.push(e);
    },
  });
  assert.deepEqual(await sync("u"), ["bob"]);
  answer = async () => [];
  assert.deepEqual(await sync("u"), []);
  answer = async () => {
    throw new Error("offline");
  };
  assert.deepEqual(await sync("u"), []);
  assert.deepEqual(shown, [["bob"]]);
  assert.equal(warned.length, 1);
});
