/* The unread indicator on the app icon, per platform (#2262): macOS badges the Dock, Windows swaps
   the taskbar icon, Linux does both (launcher-API docks read the count, panels draw the icon). */

import test from "node:test";
import assert from "node:assert/strict";

import {
  applyUnreadBadge,
  badgePlatform,
  badgeStrategy,
  TASKBAR_ICON_DEFAULT,
  TASKBAR_ICON_UNREAD,
  type BadgePlatform,
} from "../src/utils/unreadBadge.ts";

function fakeWindow(opts: { badgeFails?: boolean; iconFails?: boolean } = {}) {
  const calls: string[] = [];
  const win = {
    async setBadgeCount(n: number | undefined) {
      calls.push(`badge:${n}`);
      if (opts.badgeFails) {
        throw new Error("no launcher API");
      }
    },
    async setIcon(img: { bytes?: Uint8Array }) {
      calls.push(`icon:${(img as { url: string }).url}`);
      if (opts.iconFails) {
        throw new Error("no window icon");
      }
    },
  };
  const loadIcon = async (url: string) => ({ url }) as unknown as { bytes?: Uint8Array };
  return { win, loadIcon, calls };
}

async function run(platform: BadgePlatform, total: number, opts?: { badgeFails?: boolean; iconFails?: boolean }) {
  const { win, loadIcon, calls } = fakeWindow(opts);
  const warn = console.warn;
  console.warn = () => {};
  try {
    await applyUnreadBadge(total, { win, loadIcon, platform });
  } finally {
    console.warn = warn;
  }
  return calls.sort();
}

test("the strategy per platform", () => {
  assert.deepEqual(badgeStrategy("mac"), { badgeCount: true, swapIcon: false });
  assert.deepEqual(badgeStrategy("windows"), { badgeCount: false, swapIcon: true });
  assert.deepEqual(badgeStrategy("linux"), { badgeCount: true, swapIcon: true });
});

test("platform flags map to a badge platform; anything else is Linux-family", () => {
  assert.equal(badgePlatform({ isMac: true, isWindows: false }), "mac");
  assert.equal(badgePlatform({ isMac: false, isWindows: true }), "windows");
  assert.equal(badgePlatform({ isMac: false, isWindows: false }), "linux");
});

test("macOS: the Dock badge only, cleared at zero", async () => {
  assert.deepEqual(await run("mac", 3), ["badge:3"]);
  assert.deepEqual(await run("mac", 0), ["badge:undefined"]);
});

test("Windows: the red-dot icon only, back to the default at zero", async () => {
  assert.deepEqual(await run("windows", 3), [`icon:${TASKBAR_ICON_UNREAD}`]);
  assert.deepEqual(await run("windows", 0), [`icon:${TASKBAR_ICON_DEFAULT}`]);
});

test("Linux: the launcher count and the red-dot icon, both cleared at zero", async () => {
  assert.deepEqual(await run("linux", 3), ["badge:3", `icon:${TASKBAR_ICON_UNREAD}`]);
  assert.deepEqual(await run("linux", 0), ["badge:undefined", `icon:${TASKBAR_ICON_DEFAULT}`]);
});

test("Linux: a desktop without the launcher API still gets the icon, and the reverse", async () => {
  assert.deepEqual(await run("linux", 2, { badgeFails: true }), ["badge:2", `icon:${TASKBAR_ICON_UNREAD}`]);
  assert.deepEqual(await run("linux", 2, { iconFails: true }), ["badge:2", `icon:${TASKBAR_ICON_UNREAD}`]);
});

test("a failure on either half never rejects (the hook fires and forgets)", async () => {
  const { win, calls } = fakeWindow();
  const warn = console.warn;
  console.warn = () => {};
  try {
    await applyUnreadBadge(1, {
      win,
      loadIcon: () => Promise.reject(new Error("fetch failed")),
      platform: "linux",
    });
  } finally {
    console.warn = warn;
  }
  assert.deepEqual(calls, ["badge:1"]);
});
