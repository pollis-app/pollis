// Offline reading (#2469): with the Delivery Service unreachable, the conversation list and the
// stored history still show, the status bar says the app is offline, and the app catches up on the
// next event that can bring the DS back (Retry, the network returning, focus), never on a timer.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u-alice", email: "alice@example.com", username: "alice" };
const BOB = { id: "u-bob", username: "bob" };

const GROUP_ID = "01HQ7Z3K9M2P5R8T1V4W6Y0GRP";
const CHANNEL_ID = "01HQ7Z3K9M2P5R8T1V4W6Y0XCB";
const DM_ID = "01HQ7Z3K9M2P5R8T1V4W6Y0DMB";
const MSG_CHANNEL = "01HQ7Z3K9M2P5R8T1V4W6Y0MCH";
const MSG_DM = "01HQ7Z3K9M2P5R8T1V4W6Y0MDM";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

function member(user_id: string, username: string) {
  return { user_id, username, added_by: ME.id, added_at: "2026-11-01T00:00:00Z" };
}

function preloadState(skin: Skin, dsDown: boolean) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    preferences: JSON.stringify({ skin }),
    dsDown,
    groups: [{ id: GROUP_ID, name: "Acme", owner_id: ME.id, created_at: "2026-11-01T00:00:00Z" }],
    channels: {
      [GROUP_ID]: [{ id: CHANNEL_ID, group_id: GROUP_ID, name: "general" }],
    },
    dmChannels: [
      {
        id: DM_ID,
        created_by: ME.id,
        created_at: "2026-11-01T00:00:00Z",
        members: [member(ME.id, ME.username), member(BOB.id, BOB.username)],
      },
    ],
    messages: {
      [CHANNEL_ID]: [
        {
          id: MSG_CHANNEL,
          conversation_id: CHANNEL_ID,
          sender_id: BOB.id,
          sender_username: BOB.username,
          content: "kept on this device",
          sent_at: "2026-11-02T09:00:00Z",
        },
      ],
      [DM_ID]: [
        {
          id: MSG_DM,
          conversation_id: DM_ID,
          sender_id: BOB.id,
          sender_username: BOB.username,
          content: "a direct message, stored",
          sent_at: "2026-11-02T10:00:00Z",
        },
      ],
    },
  };
}

async function boot(page: Page, skin: Skin, dsDown: boolean) {
  await page.addInitScript((state) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = state;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { windowLabel: "main", label: "main" },
      },
      plugins: {},
      transformCallback: () => 0,
      convertFileSrc: (path: string) => path,
      registerListener: () => {},
      unregisterListener: () => {},
      runCallback: () => {},
      invoke: () => Promise.resolve(null),
    };
  }, preloadState(skin, dsDown));
  await page.goto("/");
  await expect(page.getByTestId("sidebar")).toBeVisible();
}

const setDsDown = (page: Page, down: boolean) =>
  page.evaluate((d) => (window as any).__tauriSetDsDown(d), down);

const ingests = (page: Page) =>
  page.evaluate(() => {
    const c = (window as any).__tauriInvokeCounts as Record<string, number>;
    return (c.ingest_channel_envelopes ?? 0) + (c.ingest_dm_envelopes ?? 0);
  });

for (const skin of SKINS) {
  test.describe(`offline reading — ${skin} skin`, () => {
    test("with the DS down the lists and stored history show, marked offline; Retry catches up", async ({ page }) => {
      await boot(page, skin, true);

      // The conversation list, from the saved copy.
      await expect(page.getByTestId(`sidebar-row-channel-${CHANNEL_ID}`)).toBeVisible();
      await expect(page.getByTestId(`sidebar-row-dm-${DM_ID}`)).toBeVisible();

      // The stored history of both kinds, never an error.
      await page.getByTestId(`sidebar-row-channel-${CHANNEL_ID}`).click();
      await expect(page.getByText("kept on this device")).toBeVisible();
      await expect(page.getByTestId("status-bar-offline")).toBeVisible();
      await page.getByTestId(`sidebar-row-dm-${DM_ID}`).click();
      await expect(page.getByText("a direct message, stored")).toBeVisible();
      await expect(page.getByTestId("status-bar-offline")).toBeVisible();

      // No timer: the DS coming back changes nothing on screen by itself.
      await setDsDown(page, false);
      await page.waitForTimeout(1500);
      await expect(page.getByTestId("status-bar-offline")).toBeVisible();

      // Retry reaches it: the lists re-read, the open conversation ingests, the notice goes.
      const before = await ingests(page);
      await page.getByTestId("status-bar-offline-retry").click();
      await expect(page.getByTestId("status-bar-offline")).toHaveCount(0);
      await expect.poll(() => ingests(page)).toBeGreaterThan(before);
      await expect(page.getByText("a direct message, stored")).toBeVisible();
    });

    test("losing the DS mid-session marks it offline; the network returning catches up", async ({ page }) => {
      await boot(page, skin, false);
      await page.getByTestId(`sidebar-row-channel-${CHANNEL_ID}`).click();
      await expect(page.getByText("kept on this device")).toBeVisible();
      await expect(page.getByTestId("status-bar-offline")).toHaveCount(0);

      // The next read that needs the DS fails to reach it: the history stays, the bar says so.
      await setDsDown(page, true);
      await page.getByTestId(`sidebar-row-dm-${DM_ID}`).click();
      await expect(page.getByText("a direct message, stored")).toBeVisible();
      await expect(page.getByTestId("status-bar-offline")).toBeVisible();

      // An event, not a poll: the browser's `online` brings the catch-up.
      await setDsDown(page, false);
      await page.evaluate(() => window.dispatchEvent(new Event("online")));
      await expect(page.getByTestId("status-bar-offline")).toHaveCount(0);
      await expect(page.getByText("a direct message, stored")).toBeVisible();
    });
  });
}
