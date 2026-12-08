// Imported Matrix messages (#2417), desktop, both skins: a message an admin imported from an
// Element room export is drawn as its Matrix author with the Matrix tag, the hover text says who
// imported it and when, and its reactions at the source show as read-only counts above the
// group's own reactions. Then the shared import page (#1179) with Matrix picked: the dry run of
// pollis-import's `matrix` fixture (real planner output in fixtures/matrix-import-preview.json, from
// fixtures/gen_matrix_import_preview.mjs), the structure, then the history step.

import { readFileSync } from "node:fs";
import path from "node:path";
import { test, expect, type Page } from "./lib/zero-loss";

const PREVIEW = JSON.parse(readFileSync(path.join(__dirname, "fixtures", "matrix-import-preview.json"), "utf8"));
const TAVERN = "!tavern:example.org";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const WORK = "g_work";
const GENERAL = "c_general";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

const SHOTS = "artifacts/matrix-imported";

const POSTED = Date.parse("2026-12-01T08:00:00Z");
const SENT = Date.parse("2025-11-24T16:08:00Z");

function preloadFor(skin: Skin) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" }],
    channels: { [WORK]: [{ id: GENERAL, group_id: WORK, name: "general" }] },
    groupMembers: {
      [WORK]: [{ user_id: ME.id, username: "mia", display_name: "Mia", role: "admin", joined_at: "2026-01-01T00:00:00Z" }],
    },
    messages: {
      [GENERAL]: [
        {
          id: "m_ash",
          conversation_id: GENERAL,
          sender_id: ME.id,
          sender_username: "mia",
          sender_display_name: "Mia",
          content: "Welcome to the **tavern**",
          sent_at: new Date(POSTED).toISOString(),
          origin: {
            source: "matrix",
            author_id: "@ash:example.org",
            author_name: "Ash",
            author_is_bot: false,
            message_id: "$tavern008",
            sent_at: SENT,
            reactions: [
              { name: "👍", count: 2 },
              { name: "🎉", count: 1 },
            ],
          },
        },
        {
          id: "m_bo",
          conversation_id: GENERAL,
          sender_id: ME.id,
          sender_username: "mia",
          sender_display_name: "Mia",
          content: "Thanks @Ash!",
          sent_at: new Date(POSTED + 1000).toISOString(),
          reply_to_id: "m_ash",
          origin: {
            source: "matrix",
            author_id: "@bo:matrix.org",
            author_name: "Bo",
            author_is_bot: false,
            message_id: "$tavern009",
            sent_at: SENT + 60_000,
            reply_to: "$tavern008",
          },
        },
      ],
    },
    preferences: { skin },
  };
}

async function boot(page: Page, skin: Skin) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await expect(page.getByTestId("message-list")).toBeVisible();
}

for (const skin of SKINS) {
  test.describe(`imported Matrix messages — ${skin} skin`, () => {
    test("each is drawn as its Matrix author with the Matrix tag and its source reactions", async ({ page }) => {
      await boot(page, skin);
      const row = (id: string) => page.getByTestId(`message-${id}`);

      const ash = row("m_ash");
      await expect(ash.getByTestId("message-author")).toHaveText("Ash");
      await expect(ash.getByTestId("message-source-badge")).toHaveText(skin === "terminal" ? "[matrix]" : "Matrix");
      const title = await ash.getByTestId("message-timestamp").getAttribute("title");
      expect(title).toContain("Imported from Matrix by Mia");

      // Read-only counts: drawn, labelled, and not buttons.
      const counts = ash.getByTestId("message-origin-reactions");
      await expect(counts).toBeVisible();
      await expect(counts.getByTestId("message-origin-reaction")).toHaveCount(2);
      await expect(counts.getByTestId("message-origin-reaction").first()).toHaveText("👍2");
      await expect(counts.getByRole("button")).toHaveCount(0);

      // A reply without source reactions draws none, and its quote names the Matrix author.
      const bo = row("m_bo");
      await expect(bo.getByTestId("message-author")).toHaveText("Bo");
      await expect(bo.getByTestId("message-origin-reactions")).toHaveCount(0);
      await expect(bo.getByTestId("reply-preview-m_ash")).toContainText("Ash:");

      await page.screenshot({ path: `${SHOTS}/${skin}-channel.png` });
    });
  });
}

function pagePreload(skin: Skin) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [],
    channels: {},
    dmChannels: [],
    openPaths: [PREVIEW.path],
    matrixImport: {
      preview: PREVIEW,
      messages: {
        [TAVERN]: [
          {
            content: "Welcome to the **tavern**, friends",
            origin: {
              source: "matrix",
              author_id: "@ash:example.org",
              author_name: "Ash",
              author_is_bot: false,
              message_id: "$tavern008",
              sent_at: SENT,
              reactions: [{ name: "👍", count: 2 }],
            },
          },
        ],
      },
    },
    preferences: { skin },
  };
}

for (const skin of SKINS) {
  test.describe(`Matrix import page — ${skin} skin`, () => {
    test("pick Matrix, read the dry run, import the rooms, then their history", async ({ page }) => {
      await page.addInitScript((data) => {
        (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
      }, pagePreload(skin));
      await page.goto("/");
      await expect(page.getByTestId("app-ready")).toBeAttached();
      await page.getByTestId("sidebar").getByTestId("sidebar-row-groups").click();
      await page.getByTestId("menu-item-import").click();
      await page.getByTestId("import-source").getByText("Matrix", { exact: true }).click();
      await expect(page.getByTestId("matrix-import-page")).toBeVisible();

      await page.getByTestId("import-choose-file").click();
      await expect(page.getByTestId("import-plan")).toBeVisible();
      await expect(page.getByTestId(`import-channel-${TAVERN}`)).toContainText("Tavern");
      // The room's own messages and its thread's, together.
      await expect(page.getByTestId(`import-channel-history-${TAVERN}`)).toContainText("9 messages");
      await expect(page.getByTestId("import-plan")).toContainText("couldn't be decrypted by the device that made the export");
      await expect(page.getByTestId("import-plan")).toContainText("1 file isn't in the export");

      await page.getByTestId("import-apply").click();
      await expect(page.getByTestId("import-result")).toBeVisible();
      await expect(page.getByTestId("import-history")).toBeVisible();
      await page.getByTestId("import-history-start").click();
      await expect(page.getByTestId("import-history-done")).toHaveText("Done: 1 message imported.");
    });
  });
}
