// A file over the attachment limit is refused by its size alone. Reading one into the webview
// (a 5 GB video, for its poster frame) froze the window.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_limit";
const CHANNEL_ID = "c_general";
const HUGE = "/home/mia/Videos/holiday.mp4";
const SMALL = "/home/mia/Videos/clip.mp4";
const NOTES = "/home/mia/notes.pdf";

/** Paste files of these sizes, named by key, in one go. */
const paste = (page: Page, files: Record<string, number>) =>
  page.evaluate((sizes) => {
    const data = new DataTransfer();
    for (const [name, size] of Object.entries(sizes)) {
      data.items.add(new File([new ArrayBuffer(size)], name));
    }
    document
      .querySelector('[data-testid="message-input"]')!
      .dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  }, files);
const OVER = 100 * 1024 * 1024 + 1;
// `maxAttachments` in ChatInput.
const MAX_FILES = 10;

async function boot(page: Page, openPaths: string[]) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [
      { id: GROUP_ID, name: "limit", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" },
    ],
    channels: { [GROUP_ID]: [{ id: CHANNEL_ID, group_id: GROUP_ID, name: "general" }] },
    groupMembers: {
      [GROUP_ID]: [{ user_id: ME.id, username: "mia", role: "admin", joined_at: "2026-01-01T00:00:00Z" }],
    },
    messages: { [CHANNEL_ID]: [] },
    dmChannels: [],
    openPaths,
    fileSizes: { [HUGE]: 5 * 1024 ** 3, [SMALL]: 2_000_000, [NOTES]: 40_000 },
  });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${GROUP_ID}`).click();
  await page.getByTestId(`channel-option-${CHANNEL_ID}`).click();
  await expect(page.getByTestId("message-input")).toBeVisible();
  await page.evaluate(() => (window as any).__resetTauriInvokeCounts());
}

const pick = (page: Page) => page.getByRole("button", { name: "Add attachment" }).click();
const cards = (page: Page) => page.getByTestId("composer-attachment");
const notice = (page: Page) => page.getByTestId("attachment-notice");
const invokes = (page: Page, cmd: string) =>
  page.evaluate((c) => (window as any).__tauriInvokeCounts[c] ?? 0, cmd);

test("a picked file over the limit is named, logged and never read", async ({ page }) => {
  await boot(page, [HUGE]);
  await pick(page);
  await expect(notice(page)).toHaveText("holiday.mp4 is larger than 100 MB, so it can't be sent.");
  await expect(cards(page)).toHaveCount(0);
  expect(await invokes(page, "plugin:fs|read_file")).toBe(0);
  expect(await invokes(page, "open_file_preview")).toBe(0);
  expect(await invokes(page, "note_attachment_refused")).toBe(1);

  await page.getByTestId("message-input").click();
  await page.keyboard.type("ok");
  await expect(notice(page)).toHaveCount(0);
});

test("dropped with others, only the oversized file is left out", async ({ page }) => {
  await boot(page, []);
  await page.evaluate((paths) => {
    window.dispatchEvent(new CustomEvent("pollis:pathdrop", { detail: { paths } }));
  }, [NOTES, HUGE]);
  await expect(cards(page)).toHaveCount(1);
  await expect(cards(page)).toContainText("notes.pdf");
  await expect(notice(page)).toContainText("holiday.mp4");
});

test("a video within the limit is streamed for its poster, never read whole", async ({ page }) => {
  await boot(page, [SMALL]);
  await pick(page);
  await expect(cards(page)).toHaveCount(1);
  await expect(notice(page)).toHaveCount(0);
  await expect.poll(() => invokes(page, "close_file_preview")).toBe(1);
  expect(await invokes(page, "open_file_preview")).toBe(1);
  expect(await invokes(page, "plugin:fs|read_file")).toBe(0);
  await page.getByTestId("message-send-button").click();
  await expect(cards(page)).toHaveCount(0);
});

test("a pasted file over the limit is refused before its bytes are staged", async ({ page }) => {
  await boot(page, []);
  await page.getByTestId("message-input").click();
  await paste(page, { "big.bin": OVER });
  await expect(notice(page)).toContainText("big.bin");
  await expect(cards(page)).toHaveCount(0);
  expect(await invokes(page, "stage_attachment")).toBe(0);
});

test("pasted with others, the oversized file is still named", async ({ page }) => {
  await boot(page, []);
  await page.getByTestId("message-input").click();
  await paste(page, { "big.bin": OVER, "small.txt": 10 });
  await expect(cards(page)).toHaveCount(1);
  await expect(cards(page)).toContainText("small.txt");
  await expect(notice(page)).toContainText("big.bin");
});

test("one paste never goes over the number of attachments allowed", async ({ page }) => {
  await boot(page, []);
  await page.getByTestId("message-input").click();
  await paste(page, Object.fromEntries(Array.from({ length: MAX_FILES + 3 }, (_, i) => [`f${i}.txt`, i + 1])));
  await expect(cards(page)).toHaveCount(MAX_FILES);
});
