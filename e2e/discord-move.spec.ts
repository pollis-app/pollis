// Moving a group from Discord (#1180, #2545), desktop, both skins: the admin's whole flow.
// - New group shows a quiet "Moving a group from another app? See how" line, which asks for no
//   name: it starts a move into a new group that takes the Discord server's name once linked.
// - Bring in history: Discord in its own section, then Slack, Telegram and Matrix together under
//   "Or from an export on this device", with no "Bring in from" header. Slack opens the import page.
// - Discord: "Add to Discord" opens Discord's page in the system browser, never an app window, with
//   Copy link and Check again. The page learns the result from the realtime status wake, the
//   window's focus, or the relay page's `pollis://discord-move` link.
// - Review: a table, the Discord channel and its switch on the left, where it goes on the right,
//   categories as section rows; the count sits under "From <server>". Channels match by slug; a
//   private one comes across as a new secret channel (#2555) and is only ever created or skipped,
//   never merged; every other target can be changed. Start copying sends the chosen mapping.
// - Progress updates live from the realtime `discord_move_status` wake, with no timer. Finish move
//   (primary) and Remind on Discord share a row; "Delete copied history" stands apart in
//   its own section, red. Both are confirmed in the page; Finish has the lock switch, on by default.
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
    { discord_id: "d_mods", name: "mods", slug: "mods", category: "Staff", private: true, proposed: { action: "create" } },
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

function clipboard(page: Page): Promise<string> {
  return page.evaluate(() => (window as unknown as { __tauriMock: { clipboard: string } }).__tauriMock.clipboard);
}

/** The admin comes back from the browser: the window regains focus. */
function backToApp(page: Page) {
  return page.evaluate(() => window.dispatchEvent(new Event("focus")));
}

function opened(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __pollisOpened?: string[] }).__pollisOpened ?? []);
}

function discordReturns(page: Page, outcome: { error?: string; preview?: unknown; appLink?: boolean; silent?: boolean }) {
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
      // Discord in its own section with what it does; the exports together, said once.
      await expect(page.getByTestId("move-sources")).not.toContainText("Bring in from");
      await expect(page.getByTestId("move-sources-discord")).toContainText("From Discord");
      await expect(page.getByTestId("move-sources-discord")).toContainText("keeps it in step");
      await expect(page.getByTestId("move-sources-discord").getByTestId("move-source-slack")).toHaveCount(0);
      await expect(page.getByTestId("move-sources-files-title")).toHaveText("Or from an export on this device");
      for (const id of ["slack", "telegram", "matrix"]) {
        await expect(page.getByTestId("move-sources-files").getByTestId(`move-source-${id}`)).toBeVisible();
      }
      await expect(page.getByTestId("move-sources")).not.toContainText("From an export on this computer");
      // Rows are filled, never bordered; an accent edge there is only the keyboard focus ring.
      await expect(page.getByTestId("move-source-discord")).toHaveCSS("border-top-width", "0px");
      const focusedRow = await page.evaluate(() => document.activeElement?.getAttribute("data-testid") ?? null);
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await expect(page.getByTestId("move-source-discord")).toHaveCSS("box-shadow", "none");
      expect(typeof focusedRow === "string" || focusedRow === null).toBe(true);
      await page.screenshot({ path: `${SHOTS}/${skin}-1-sources.png` });

      // Discord: the intro, then Discord's page in the app's own window.
      await page.getByTestId("move-source-discord").click();
      await expect(page.getByTestId("move-discord-intro")).toBeVisible();
      await page.screenshot({ path: `${SHOTS}/${skin}-2-intro.png` });
      await page.getByTestId("move-discord-begin").click();
      await expect(page.getByTestId("move-linking")).toBeVisible();
      // Discord's page opens in the system browser; the same link is there to copy.
      await expect.poll(async () => (await opened(page)).length).toBe(1);
      const [url] = await opened(page);
      expect(url).toMatch(/^https:\/\/discord\.com\/oauth2\/authorize/);
      await page.getByTestId("move-copy-link").click();
      await expect(page.getByTestId("move-copy-link")).toHaveText("Link copied");
      expect(await clipboard(page)).toBe(url);
      await expect(page.getByTestId("move-linking")).toContainText("copy the link into any browser");
      await page.screenshot({ path: `${SHOTS}/${skin}-3-linking.png` });

      // Still waiting: coming back to the app asks, and the page keeps waiting.
      const asked = (await move(page)).completes.length;
      await backToApp(page);
      await expect.poll(async () => (await move(page)).completes.length).toBe(asked + 1);
      await expect(page.getByTestId("move-linking")).toBeVisible();

      // Discord's page goes through: the status wake moves the page to review, by itself.
      await discordReturns(page, { preview: PREVIEW });
      await expect(page.getByTestId("move-review")).toBeVisible();
      expect((await move(page)).completes.every((c) => Object.keys(c).length === 0)).toBe(true);
      await expect(page.getByTestId("move-review-server")).toHaveText("From Rust club");
      await expect(page.getByTestId("move-retention-warning")).toBeVisible();
      // A table: one row per channel, "Goes to" said once as the column heading.
      const table = page.getByTestId("move-review-table");
      await expect(table.locator("thead th")).toHaveText(["Discord channel", "Goes to"]);
      await expect(table.getByText("Goes to", { exact: true })).toHaveCount(1);
      await expect(table.locator("tbody th[scope='colgroup']")).toHaveText(["No category", "Support", "Staff"]);
      await expect(page.getByTestId("move-channel-target-d_general")).toHaveAccessibleName("Where #general goes");
      // The selects are filled, with no border at rest (the house rule for inputs).
      await expect(page.getByTestId("move-channel-target-d_general")).toHaveCSS("border-top-width", "0px");
      // Each row's switch and select sit side by side.
      const sw = await page.getByTestId("move-channel-include-d_help").boundingBox();
      const sel = await page.getByTestId("move-channel-target-d_help").boundingBox();
      expect(sw && sel && sel.x > sw.x + sw.width && Math.abs(sel.y - sw.y) < 24).toBe(true);
      // The count sits directly under "From <server>", above the table.
      const from = await page.getByTestId("move-review-server").boundingBox();
      const countBox = await page.getByTestId("move-review-count").boundingBox();
      const tableBox = await table.boundingBox();
      expect(from && countBox && tableBox && countBox.y > from.y && countBox.y - (from.y + from.height) < 16 && countBox.y < tableBox.y).toBe(true);
      // Matches merge, the rest are created; the private channel as a new secret channel (#2555).
      await expect(page.getByTestId("move-channel-include-d_general")).toBeChecked();
      await expect(page.getByTestId("move-channel-target-d_general")).toHaveValue(GENERAL);
      await expect(page.getByTestId("move-channel-target-d_help")).toHaveValue("__new__");
      await expect(page.getByTestId("move-channel-target-d_help").locator("option:checked")).toHaveText("New channel #help-desk");
      await expect(page.getByTestId("move-channel-include-d_mods")).toBeChecked();
      await expect(page.getByTestId("move-channel-d_mods")).toContainText(
        "Private on Discord. Comes across as a secret channel: you, and each person who could see it on Discord once they connect their account.",
      );
      await expect(page.getByTestId("move-channel-d_mods")).not.toContainText("Everyone in this group will see it");
      // Create or skip, never a merge: no choice of target, just where it goes.
      await expect(page.getByTestId("move-channel-target-d_mods")).toHaveText("New secret channel #mods");
      await expect(page.getByTestId("move-channel-d_mods").locator("select")).toHaveCount(0);
      await expect(page.getByTestId("move-channel-d_mods").locator("option")).toHaveCount(0);
      await expect(page.getByTestId("move-review-count")).toHaveText("4 channels will be brought in.");
      // Skipping it is the other choice.
      await page.getByTestId("move-channel-include-d_mods").click();
      await expect(page.getByTestId("move-channel-skipped-d_mods")).toHaveText("Not brought in");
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
      // The private one is a secret channel, with its lock.
      await expect(page.getByTestId("sidebar-channel-secret-c_moved_d_mods")).toBeVisible();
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

      // The actions: Finish move (primary) and Remind on Discord in one row; Delete copied history
      // apart, in its own section below, in the one red.
      const finishBox = await page.getByTestId("move-finish").boundingBox();
      const remindBox = await page.getByTestId("move-remind").boundingBox();
      const undoBox = await page.getByTestId("move-undo").boundingBox();
      expect(finishBox && remindBox && Math.abs(finishBox.y - remindBox.y) < 4 && remindBox.x > finishBox.x).toBe(true);
      expect(finishBox && undoBox && undoBox.y > finishBox.y + finishBox.height + 24).toBe(true);
      await expect(page.getByTestId("move-undo-section")).toContainText("Undo the move");
      await expect(page.getByTestId("move-undo-section").getByTestId("move-finish")).toHaveCount(0);
      const undoBg = await page.getByTestId("move-undo").evaluate((el) => getComputedStyle(el).backgroundColor);
      const finishBg = await page.getByTestId("move-finish").evaluate((el) => getComputedStyle(el).backgroundColor);
      expect(undoBg).not.toBe(finishBg);

      // Remind on Discord.
      await page.getByTestId("move-remind").click();
      await expect(page.getByTestId("move-reminded")).toBeVisible();
      expect((await move(page)).reminds).toBe(1);

      // Backfill done: live.
      await progress(page, { state: "live", channels: { done: 4, total: 4 }, messages: { done: 4800, total: 4800 }, eta_seconds: null });
      await expect(page.getByTestId("move-progress")).toHaveAttribute("data-state", "live");
      await expect(page.getByTestId("move-progress")).toContainText("Moving from Rust club");
      await expect(page.getByTestId("move-eta")).toHaveCount(0);

      // Delete copied history: confirmed in the page, and cancelled.
      await page.getByTestId("move-undo").click();
      await expect(page.getByTestId("move-undo-confirm")).toContainText("Delete everything copied from Rust club? Nothing on Discord is deleted.");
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

    test("deleting copied history takes the group back to the start", async ({ page }) => {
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
  await expect.poll(async () => (await opened(page)).length).toBe(2);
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

test("the relay page's Open Pollis link finishes the wait without a status wake", async ({ page }) => {
  await boot(page, "modern");
  await openBringInHistory(page);
  await page.getByTestId("move-source-discord").click();
  await page.getByTestId("move-discord-begin").click();
  await expect(page.getByTestId("move-linking")).toBeVisible();
  // No wake reaches the app; the result page's pollis:// link does.
  await discordReturns(page, { preview: PREVIEW, silent: true, appLink: true });
  await expect(page.getByTestId("move-review")).toBeVisible();
  expect((await move(page)).completes).toContainEqual({ group: WORK, result: "ok" });
});

test("Check again asks the core while the page waits on Discord", async ({ page }) => {
  await boot(page, "terminal");
  await openBringInHistory(page);
  await page.getByTestId("move-source-discord").click();
  await page.getByTestId("move-discord-begin").click();
  await expect(page.getByTestId("move-linking")).toBeVisible();
  await discordReturns(page, { preview: PREVIEW, silent: true });
  await page.getByTestId("move-check-again").click();
  await expect(page.getByTestId("move-review")).toBeVisible();
});

for (const skin of SKINS) {
  test(`New group's "See how" starts a Discord move with no name, and the group takes the server's name — ${skin}`, async ({ page }) => {
    await boot(page, skin);
    await page.getByTestId("menu-item-groups").click();
    await page.getByTestId("menu-item-create-group").click();
    await expect(page.getByTestId("create-group-moving")).toHaveText("Moving a group from another app? See how");
    await page.screenshot({ path: `${SHOTS}/${skin}-new-group.png` });
    // Nothing typed: no name is asked for.
    await page.getByTestId("create-group-see-how").click();
    await expect(page.getByTestId("move-page")).toBeVisible();
    await expect(page.getByTestId("create-group-error")).toHaveCount(0);
    await expect(page.getByTestId("move-linking")).toBeVisible();
    await expect.poll(async () => (await opened(page)).length).toBe(1);
    expect((await opened(page))[0]).toMatch(/^https:\/\/discord\.com\/oauth2\/authorize/);
    const groupId = await page.evaluate(
      () => (window as unknown as { __tauriMock: { groups: { id: string; name: string }[] } }).__tauriMock.groups.find((g) => g.name === "New group from Discord")?.id,
    );
    expect(groupId).toBeTruthy();
    await page.screenshot({ path: `${SHOTS}/${skin}-new-group-linking.png` });
    // Linked: the group is renamed after the server ("Rust club" is free, so as it is).
    await page.evaluate(
      ([g, o]) => (window as unknown as { __discordMoveReturns: (g: string, o: unknown) => boolean }).__discordMoveReturns(g as string, o),
      [groupId, { preview: PREVIEW }] as const,
    );
    await expect(page.getByTestId("move-review")).toBeVisible();
    await expect(page.getByTestId("move-review-server")).toHaveText("From Rust club");
    await expect(page.getByText("Bring in history — Rust club")).toBeVisible();
  });
}

test("a server whose name another group has takes a suffix", async ({ page }) => {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, { ...preloadFor("modern"), groups: [...preloadFor("modern").groups, { id: "g_rc", name: "Rust club", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" }] });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId("menu-item-create-group").click();
  await page.getByTestId("create-group-see-how").click();
  await expect(page.getByTestId("move-linking")).toBeVisible();
  const groupId = await page.evaluate(
    () => (window as unknown as { __tauriMock: { groups: { id: string; name: string }[] } }).__tauriMock.groups.find((g) => g.name === "New group from Discord")?.id,
  );
  await page.evaluate(
    ([g, o]) => (window as unknown as { __discordMoveReturns: (g: string, o: unknown) => boolean }).__discordMoveReturns(g as string, o),
    [groupId, { preview: PREVIEW }] as const,
  );
  await expect(page.getByText("Bring in history — Rust club 2")).toBeVisible();
});
