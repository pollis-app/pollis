// Safety-number verification across one user's devices (#2482), desktop: a contact verified or
// un-verified on another of the account's devices shows here when the DS nudge (or a window
// focus, or a realtime reconnect) brings the account's decisions in. The merge rules themselves
// live in pollis-core (`verification_sync`) and the flows suite; this pins the wiring and the UI.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u-alice", email: "alice@example.com", username: "alice" };
const DM_ID = "01HQ7Z3K9M2P5R8T1V4W6Y0DMX";
const DM_MSG = "01HQ7Z3K9M2P5R8T1V4W6Y0DM1";

function member(userId: string, username: string) {
  return { user_id: userId, username, added_by: ME.id, added_at: "" };
}

async function boot(page: Page, verifiedPeers: string[] = []) {
  await page.addInitScript((preload) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = preload;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    preferences: JSON.stringify({ skin: "modern", right_panel_open_by_default: true }),
    groups: [],
    channels: {},
    dmChannels: [
      {
        id: DM_ID,
        created_by: ME.id,
        created_at: new Date().toISOString(),
        members: [member(ME.id, "alice"), member("u-bob", "bob")],
      },
    ],
    verifiedPeers,
    messages: {
      [DM_ID]: [
        {
          id: DM_MSG,
          conversation_id: DM_ID,
          sender_id: "u-bob",
          content: "hi",
          sent_at: "2026-08-01T10:00:00.000Z",
        },
      ],
    },
  });
  await page.goto("/");
  await expect(page.getByTestId("sidebar")).toBeVisible();
  await page.evaluate(() => {
    (window as unknown as { __resetTauriInvokeCounts: () => void }).__resetTauriInvokeCounts();
  });
}

async function openDm(page: Page) {
  await page.keyboard.press(process.platform === "darwin" ? "Meta+KeyK" : "Control+KeyK");
  await expect(page.getByTestId("search-panel")).toBeVisible();
  await page.getByTestId("search-panel-input").fill(`pollis://m/${DM_ID}/${DM_MSG}`);
  await expect(page.getByTestId(`message-${DM_MSG}`)).toBeVisible();
}

function count(page: Page, command: string): Promise<number> {
  return page.evaluate(
    (cmd) => (window as unknown as { __tauriInvokeCounts: Record<string, number> }).__tauriInvokeCounts[cmd] ?? 0,
    command,
  );
}

async function emit(page: Page, event: Record<string, unknown>) {
  await page.evaluate((e) => {
    (window as unknown as { __emitRealtimeEvent: (event: unknown) => number }).__emitRealtimeEvent(e);
  }, event);
}

/** What another of the account's devices does: decide, push, and the DS nudges this inbox. */
async function decideElsewhere(page: Page, verified: boolean) {
  await page.evaluate((v) => {
    (window as unknown as { __tauriMock: { verifiedElsewhere: Record<string, boolean> } }).__tauriMock.verifiedElsewhere = {
      "u-bob": v,
    };
  }, verified);
  await emit(page, { type: "verifications_changed" });
}

test("a contact verified on another device is verified here on the nudge", async ({ page }) => {
  await boot(page);
  await openDm(page);
  await expect(page.getByTestId("dm-header-unverified")).toBeVisible();

  await decideElsewhere(page, true);
  await expect(page.getByTestId("dm-header-verified")).toBeVisible();

  await page.getByTestId("right-panel-verify-safety-u-bob").click();
  await expect(page.getByTestId("safety-status")).toHaveText("Verified");
});

test("an un-verify on another device clears the shield here, and the open safety number", async ({ page }) => {
  await boot(page, ["u-bob"]);
  await openDm(page);
  await expect(page.getByTestId("dm-header-verified")).toBeVisible();
  await page.getByTestId("right-panel-verify-safety-u-bob").click();
  await expect(page.getByTestId("safety-status")).toHaveText("Verified");

  await decideElsewhere(page, false);
  await expect(page.getByTestId("safety-status")).toHaveText("Not verified");
  await expect(page.getByTestId("dm-header-unverified")).toBeVisible();
});

test("decisions made elsewhere are also learned on window focus and on a realtime reconnect", async ({ page }) => {
  await boot(page);
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect.poll(() => count(page, "refresh_verifications")).toBe(1);
  await emit(page, { type: "realtime_reconnected", room_id: `inbox-${ME.id}` });
  await expect.poll(() => count(page, "refresh_verifications")).toBe(2);
});
