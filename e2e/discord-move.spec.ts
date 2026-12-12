// Moving a group from Discord (#1180), desktop, both skins: the admin's whole flow.
// - New group shows a quiet "Moving a group from another app? See how" line, which creates the
//   group and opens its Bring in history page.
// - Bring in history lists the sources. Slack opens the import page, aimed at this group.
// - Discord: "Add to Discord" opens Discord's page in the app's own window, never the browser. The
//   window's return (`pollis://discord-move?…`) moves the page to review by itself.
// - Review: channels match by slug, private ones start off, every target can be changed, and the
//   retention warning shows. Start copying sends exactly the chosen mapping.
// - Progress updates live from the realtime `discord_move_status` wake, with no timer. Remind posts on Discord.
//   "Remove everything from Discord" and Finish move are confirmed in the page; Finish has the
//   lock-channels switch, on by default.
// - A cancelled Discord step is reported in the page, and the move can start again.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const WORK = "g_work";
const GENERAL = "c_general";
const SHOTS = "artifacts/discord-move";

const SKINS = ["modern", "terminal"] as const;
type Skin = (typeof SKINS)[number];

/** What the relay sees on "Rust club": #general matches, #help is new, #mods is private. */
const PREVIEW = {
  server: { id: "gld_1", name: "Rust club" },
  retention_warning: "This group's retention removes some imported history.",
  channels: [
    { discord_id: "d_general", name: "general", slug: "general", category: null, private: false, proposed: { action: "merge", pollis_channel_id: GENERAL } },
    { discord_id: "d_help", name: "Help Desk", slug: "help-desk", category: "Support", private: false, proposed: { action: "create" } },
    { discord_id: "d_mods", name: "mods", slug: "mods", category: "Staff", private: true, proposed: { action: "skip" } },
    { discord_id: "d_memes", name: "memes", slug: "memes", category: "Staff", private: false, proposed: { action: "create" } },
  ],
};

function preloadFor(skin: Skin, role: "admin" | "member" = "admin") {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: role }],
    channels: { [WORK]: [{ id: GENERAL, group_id: WORK, name: "general" }] },
    groupMembers: {
      [WORK]: [{ user_id: ME.id, username: "mia", role, joined_at: "2026-01-01T00:00:00Z" }],
    },
    messages: { [GENERAL]: [] },
    preferences: { skin },
  };
}

async function boot(page: Page, skin: Skin, role: "admin" | "member" = "admin") {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin, role));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function openBringInHistory(page: Page) {
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId("menu-item-bring-in-history").click();
  await expect(page.getByTestId("move-page")).toBeVisible();
}

type MockMove = {
  begins: number;
  completes: Record<string, string>[];
  mapping: unknown;
  reminds: number;
  undos: number;
  finishes: boolean[];
  status: { state: string };
};

function move(page: Page): Promise<MockMove> {
  return page.evaluate(
    (g) => (window as unknown as { __tauriMock: { discordMoves: Record<string, MockMove> } }).__tauriMock.discordMoves[g],
    WORK,
  );
}

function authWindows(page: Page): Promise<{ url: string; title: string }[]> {
  return page.evaluate(() => (window as unknown as { __tauriMock: { authWindows: { url: string; title: string }[] } }).__tauriMock.authWindows);
}

function opened(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __pollisOpened?: string[] }).__pollisOpened ?? []);
}

function discordReturns(page: Page, outcome: { error?: string; preview?: unknown }) {
  return page.evaluate(
    ([g, o]) => (window as unknown as { __discordMoveReturns: (g: string, o: unknown) => boolean }).__discordMoveReturns(g as string, o),
    [WORK, outcome] as const,
  );
}

function progress(page: Page, frame: Record<string, unknown>) {
  return page.evaluate(
    ([g, f]) => (window as unknown as { __discordMoveProgress: (g: string, f: unknown) => boolean }).__discordMoveProgress(g as string, f),
    [WORK, frame] as const,
  );
}

function invokeCount(page: Page, command: string): Promise<number> {
  return page.evaluate(
    (c) => ((window as unknown as { __tauriInvokeCounts: Record<string, number> }).__tauriInvokeCounts[c] ?? 0),
    command,
  );
}

for (const skin of SKINS) {
  test.describe(`Discord move — ${skin} skin`, () => {
    test("the admin brings a Discord server in: review, live progress, finish", async ({ page }) => {
      await boot(page, skin);
      await openBringInHistory(page);
      await expect(page.getByTestId("move-sources")).toBeVisible();
      for (const id of ["discord", "slack", "telegram", "matrix"]) {
        await expect(page.getByTestId(`move-source-${id}`)).toBeVisible();
      }
      await page.screenshot({ path: `${SHOTS}/${skin}-1-sources.png` });

      // Discord: the intro, then Discord's page in the app's own window.
      await page.getByTestId("move-source-discord").click();
      await expect(page.getByTestId("move-discord-intro")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/${skin}-2-intro.png` });
      await page.getByTestId("move-discord-begin").click();
      await expect(page.getByTestId("move-linking")).toBeVisible();
      await expect.poll(async () => (await authWindows(page)).length).toBe(1);
      const [win] = await authWindows(page);
      expect(win.url).toMatch(/^https:\/\/discord\.com\/oauth2\/authorize/);
      expect(win.title).toBe("Discord");
      expect(await opened(page)).toEqual([]);
      await page.screenshot({ path: `${SHOTS}/${skin}-3-linking.png` });

      // Discord's page comes back: review, by itself.
      await discordReturns(page, { preview: PREVIEW });
      await expect(page.getByTestId("move-review")).toBeVisible();
      expect((await move(page)).completes).toEqual([{ group: WORK, result: "ok" }]);
      await expect(page.getByTestId("move-review-server")).toHaveText("From Rust club");
      await expect(page.getByTestId("move-retention-warning")).toBeVisible();
      // Matches merge, the rest are created, the private channel starts off.
      await expect(page.getByTestId("move-channel-include-d_general")).toBeChecked();
      await expect(page.getByTestId("move-channel-target-d_general")).toHaveValue(GENERAL);
      await expect(page.getByTestId("move-channel-target-d_help")).toHaveValue("__new__");
      await expect(page.getByTestId("move-channel-target-d_help").locator("option:checked")).toHaveText("New channel #help-desk");
      await expect(page.getByTestId("move-channel-include-d_mods")).not.toBeChecked();
      await expect(page.getByTestId("move-channel-d_mods")).toContainText("Private on Discord");
      await expect(page.getByTestId("move-channel-target-d_mods")).toHaveCount(0);
      await expect(page.getByTestId("move-review-count")).toHaveText("3 channels will be brought in.");
      await page.screenshot({ path: `${SHOTS}/${skin}-4-review.png`, fullPage: true });

      // The admin changes their mind: #memes merges into #general, #mods comes too.
      await page.getByTestId("move-channel-target-d_memes").selectOption(GENERAL);
      await page.getByTestId("move-channel-include-d_mods").click();
      await expect(page.getByTestId("move-channel-target-d_mods")).toBeVisible();
      await expect(page.getByTestId("move-review-count")).toHaveText("4 channels will be brought in.");
      await page.getByTestId("move-review-submit").click();

      // Copying: exactly the chosen mapping, and the new channels exist.
      await expect(page.getByTestId("move-progress")).toHaveAttribute("data-state", "copying");
      expect((await move(page)).mapping).toEqual([
        { discord_id: "d_general", action: "merge", pollis_channel_id: GENERAL },
        { discord_id: "d_help", action: "create" },
        { discord_id: "d_mods", action: "create" },
        { discord_id: "d_memes", action: "merge", pollis_channel_id: GENERAL },
      ]);
      await expect(page.getByTestId("sidebar-row-channel-c_moved_d_help")).toBeVisible();
      await expect(page.getByTestId("move-count-channels")).toHaveText("0 of 4");

      // Progress arrives as a realtime wake: one re-read per wake, never a timer.
      const reads = await invokeCount(page, "discord_move_status");
      await progress(page, {
        channels: { done: 2, total: 4 },
        messages: { done: 1200, total: 4800 },
        files: { done: 30, total: null },
        people: { moved: 3, total: 48 },
        eta_seconds: 600,
        invite_pinned: true,
      });
      await expect(page.getByTestId("move-count-channels")).toHaveText("2 of 4");
      await expect(page.getByTestId("move-count-messages")).toHaveText("1,200 of 4,800");
      await expect(page.getByTestId("move-count-files")).toHaveText("30 so far");
      await expect(page.getByTestId("move-count-people")).toHaveText("3 of 48");
      await expect(page.getByTestId("move-eta")).toHaveText("About 10 minutes left");
      await expect(page.getByTestId("move-progress-bar")).toHaveAttribute("aria-valuenow", "25");
      await expect(page.getByTestId("move-invite")).toHaveText("The invite is pinned on Discord.");
      expect(await invokeCount(page, "discord_move_status")).toBe(reads + 1);
      await page.screenshot({ path: `${SHOTS}/${skin}-5-copying.png`, fullPage: true });

      // Remind on Discord.
      await page.getByTestId("move-remind").click();
      await expect(page.getByTestId("move-reminded")).toBeVisible();
      expect((await move(page)).reminds).toBe(1);

      // Backfill done: live.
      await progress(page, { state: "live", channels: { done: 4, total: 4 }, messages: { done: 4800, total: 4800 }, eta_seconds: null });
      await expect(page.getByTestId("move-progress")).toHaveAttribute("data-state", "live");
      await expect(page.getByTestId("move-progress")).toContainText("Moving from Rust club");
      await expect(page.getByTestId("move-eta")).toHaveCount(0);

      // Remove everything: confirmed in the page, and cancelled.
      await page.getByTestId("move-undo").click();
      await expect(page.getByTestId("move-undo-confirm")).toContainText("Remove everything brought in from Rust club?");
      await expect(page.locator("dialog, [role='dialog']")).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/${skin}-6-undo-confirm.png` });
      await page.getByTestId("move-undo-cancel").click();
      await expect(page.getByTestId("move-undo-confirm")).toHaveCount(0);
      expect((await move(page)).undos).toBe(0);

      // Finish: the lock switch is on by default; turned off, the choice is what is sent.
      await page.getByTestId("move-finish").click();
      await expect(page.getByTestId("move-finish-confirm")).toContainText("Finish the move from Rust club?");
      await expect(page.getByTestId("move-finish-lock")).toBeChecked();
      await page.screenshot({ path: `${SHOTS}/${skin}-7-finish-confirm.png` });
      await page.getByTestId("move-finish-cancel").click();
      await page.getByTestId("move-finish").click();
      await expect(page.getByTestId("move-finish-lock")).toBeChecked();
      await page.getByTestId("move-finish-submit").click();
      await expect(page.getByTestId("move-finished")).toContainText("Moved from Rust club");
      await expect(page.getByTestId("move-finished")).toContainText("The Discord channels are locked");
      expect((await move(page)).finishes).toEqual([true]);
      // A group moves from one server: Discord is no longer offered; the file sources still are.
      await expect(page.getByTestId("move-source-discord")).toHaveCount(0);
      await expect(page.getByTestId("move-source-slack")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/${skin}-8-finished.png` });
    });

    test("removing everything from Discord takes the group back to the start", async ({ page }) => {
      await boot(page, skin);
      await openBringInHistory(page);
      await page.getByTestId("move-source-discord").click();
      await page.getByTestId("move-discord-begin").click();
      await expect(page.getByTestId("move-linking")).toBeVisible();
      await discordReturns(page, { preview: PREVIEW });
      await page.getByTestId("move-review-submit").click();
      await expect(page.getByTestId("move-progress")).toBeVisible();
      await page.getByTestId("move-undo").click();
      await page.getByTestId("move-undo-submit").click();
      await expect(page.getByTestId("move-sources")).toBeVisible();
      expect((await move(page)).undos).toBe(1);
      await expect(page.getByTestId("move-source-discord")).toBeVisible();
    });
  });
}

test("a cancelled Discord step is reported in the page, and Discord opens again", async ({ page }) => {
  await boot(page, "modern");
  await openBringInHistory(page);
  await page.getByTestId("move-source-discord").click();
  await page.getByTestId("move-discord-begin").click();
  await expect(page.getByTestId("move-linking")).toBeVisible();
  await discordReturns(page, { error: "access_denied" });
  await expect(page.getByTestId("move-complete-error")).toHaveText("Adding Pollis to the server was cancelled on Discord.");
  await page.getByTestId("move-open-again").click();
  await expect.poll(async () => (await authWindows(page)).length).toBe(2);
  // The next return goes through.
  await discordReturns(page, { preview: PREVIEW });
  await expect(page.getByTestId("move-review")).toBeVisible();
  await expect(page.getByTestId("move-complete-error")).toHaveCount(0);
});

test("cancelling while Discord's page is open stops the move", async ({ page }) => {
  await boot(page, "terminal");
  await openBringInHistory(page);
  await page.getByTestId("move-source-discord").click();
  await page.getByTestId("move-discord-begin").click();
  await expect(page.getByTestId("move-linking")).toBeVisible();
  await page.getByTestId("move-linking-cancel").click();
  await expect(page.getByTestId("move-sources")).toBeVisible();
  expect((await move(page)).status.state).toBe("none");
});

test("Slack opens the import page aimed at this group", async ({ page }) => {
  await boot(page, "modern");
  await openBringInHistory(page);
  await page.getByTestId("move-source-slack").click();
  await expect(page.getByTestId("slack-import-page")).toBeVisible();
});

test("a member sees no Bring in history", async ({ page }) => {
  await boot(page, "modern", "member");
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
  await expect(page.getByTestId("menu-item-bring-in-history")).toHaveCount(0);
});

for (const skin of SKINS) {
  test(`New group's "See how" creates the group, then opens Bring in history — ${skin}`, async ({ page }) => {
    await boot(page, skin);
    await page.getByTestId("menu-item-groups").click();
    await page.getByTestId("menu-item-create-group").click();
    await expect(page.getByTestId("create-group-moving")).toHaveText("Moving a group from another app? See how");
    await page.screenshot({ path: `${SHOTS}/${skin}-new-group.png` });
    await page.locator("#create-group-name").fill("Rustaceans");
    await page.getByTestId("create-group-see-how").click();
    await expect(page.getByTestId("move-page")).toBeVisible();
    await expect(page.getByTestId("move-sources")).toBeVisible();
    await expect(page.getByTestId("move-source-discord")).toBeVisible();
  });
}
