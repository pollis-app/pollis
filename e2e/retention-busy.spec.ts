// A retention change shows its busy state until the space is back (#2176): the core deletes and
// hands the freed pages to the disk before `set_message_retention` returns.

import { test, expect, type Page } from "./lib/zero-loss";

const ALICE = { id: "u-alice", email: "alice@example.com", username: "alice" };

async function boot(page: Page) {
  await page.addInitScript((preload) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = preload;
  }, {
    session: ALICE,
    profile: { id: ALICE.id, username: ALICE.username },
    groups: [],
    channels: {},
    groupMembers: {},
    dmChannels: [],
    messages: {},
    retentionSaveDelayMs: 1500,
  });
  await page.goto("/");
  await expect(page.getByTestId("sidebar")).toBeVisible();
  await page.getByTestId("sidebar-row-preferences").click();
  await expect(page.getByTestId("preferences-page")).toBeVisible();
}

test("a retention change is busy until it returns, and nothing else can be picked meanwhile", async ({ page }) => {
  await boot(page);
  const thirty = page.getByTestId("pref-retention-30");
  const year = page.getByTestId("pref-retention-365");
  const forever = page.getByTestId("pref-retention-0");

  await thirty.click();
  await expect(thirty).toBeDisabled();
  await expect(thirty).toHaveText(/Loading/);
  await expect(year).toBeDisabled();
  await expect(forever).toBeDisabled();

  await expect(thirty).toHaveText("30 days", { timeout: 5000 });
  await expect(thirty).toBeEnabled();
  await expect(year).toBeEnabled();
});
