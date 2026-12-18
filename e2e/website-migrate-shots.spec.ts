// Screenshots for the website's /migrate help page (website/migrate.html), from the desktop app
// in the Refined look, on mocked data. Runs only when asked:
//
//   MIGRATE_SHOTS=/tmp/migrate pnpm --filter @pollis/e2e e2e:ui website-migrate-shots --project chromium
//
// then `scripts/website-migrate-shots.sh /tmp/migrate` turns the PNGs into website/media/migrate/*.webp.
// Each screen is taken on a dark and a light ground, for the site's two themes.

import { test, expect, type Page } from "./lib/zero-loss";

const DIR = process.env.MIGRATE_SHOTS;
const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const CARA = "u_cara";
const WORK = "g_work";
const GENERAL = "c_general";
const SENT = Date.parse("2026-03-02T09:00:00Z");

/** The site's two themes: the app on its default dark ground, and on a light one. */
const THEMES = {
  dark: {},
  light: { background_color: "#f7f6f3", accent_color: "#9a5a12" },
} as const;
type Theme = keyof typeof THEMES;

const PREVIEW = {
  server: { id: "gld_1", name: "Rust club" },
  retention_warning: null,
  channels: [
    { discord_id: "d_general", name: "general", slug: "general", category: null, private: false, proposed: { action: "merge", pollis_channel_id: GENERAL } },
    { discord_id: "d_help", name: "help", slug: "help", category: "Support", private: false, proposed: { action: "create" } },
    { discord_id: "d_showcase", name: "showcase", slug: "showcase", category: "Community", private: false, proposed: { action: "create" } },
    { discord_id: "d_mods", name: "mods", slug: "mods", category: "Staff", private: true, proposed: { action: "create" } },
  ],
};

function origin(authorId: string, name: string, i: number, extra: Record<string, unknown> = {}) {
  return {
    source: "discord",
    author_id: authorId,
    author_name: name,
    author_username: null,
    author_is_bot: false,
    message_id: `dm_${authorId}_${i}`,
    sent_at: SENT + i * 60_000,
    edited_at: null,
    reply_to: null,
    claimed_user_id: null,
    on_pollis: false,
    ...extra,
  };
}

function imported(id: string, i: number, content: string, o: ReturnType<typeof origin>) {
  return {
    id,
    conversation_id: GENERAL,
    sender_id: "discord-import",
    content,
    // Imported messages sort and show by their original Discord time.
    sent_at: new Date(SENT + i * 60_000).toISOString(),
    origin: o,
  };
}

function finished() {
  return {
    status: {
      state: "finished",
      server_name: "Rust club",
      server_id: "gld_1",
      channels: { done: 3, total: 3 },
      messages: { done: 4800, total: 4800 },
      files: { done: 120, total: 120 },
      eta_seconds: null,
      people: { moved: 31, total: 48 },
      invite_pinned: true,
      lock_channels: true,
    },
    preview: null,
    begins: 0,
    completes: [],
    mapping: null,
    reminds: 0,
    undos: 0,
    finishes: [true],
  };
}

function preload(theme: Theme, opts: { role?: "admin" | "member"; moved?: boolean } = {}) {
  const role = opts.role ?? "admin";
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Rustaceans", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: role }],
    channels: { [WORK]: [{ id: GENERAL, group_id: WORK, name: "general" }] },
    groupMembers: {
      [WORK]: [
        { user_id: ME.id, username: "mia", display_name: "Mia", role, joined_at: "2026-01-01T00:00:00Z" },
        { user_id: CARA, username: "cara", display_name: "Cara", role: "member", joined_at: "2026-12-11T00:00:00Z" },
      ],
    },
    messages: {
      [GENERAL]: opts.moved
        ? [
            imported("m_ann", 0, "Welcome to the new home of Rust club!", origin("2001", "Ann", 0)),
            imported("m_bo", 1, "The meetup notes are pinned in #showcase.", origin("2002", "Bo", 1, { claimed_user_id: CARA, on_pollis: true })),
            imported("m_rowan", 2, "Thanks, see everyone on Thursday.", origin("2003", "rowan", 2)),
          ]
        : [],
    },
    discordMoves: opts.moved ? { [WORK]: finished() } : {},
    preferences: { skin: "modern", ...THEMES[theme] },
  };
}

async function boot(page: Page, data: Record<string, unknown>) {
  await page.setViewportSize({ width: 1200, height: 760 });
  await page.addInitScript((d) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = d;
  }, data);
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function shot(page: Page, name: string, theme: Theme) {
  // Let transitions settle, so a shot never catches a fade.
  await page.waitForTimeout(300);
  await page.screenshot({ path: `${DIR}/${name}-${theme}.png` });
}

function progress(page: Page, frame: Record<string, unknown>) {
  return page.evaluate(
    ([g, f]) => (window as unknown as { __discordMoveProgress: (g: string, f: unknown) => boolean }).__discordMoveProgress(g as string, f),
    [WORK, frame] as const,
  );
}

function discordReturns(page: Page, outcome: { preview?: unknown }) {
  return page.evaluate(
    ([g, o]) => (window as unknown as { __discordMoveReturns: (g: string, o: unknown) => boolean }).__discordMoveReturns(g as string, o),
    [WORK, outcome] as const,
  );
}

test.describe("website /migrate screenshots", () => {
  test.skip(!DIR, "set MIGRATE_SHOTS to a directory to write the website's screenshots");

  for (const theme of Object.keys(THEMES) as Theme[]) {
    test(`the admin's move, ${theme}`, async ({ page }) => {
      await boot(page, preload(theme));

      // New group: the quiet "Moving a group from another app?" line, which needs no name (#2545).
      await page.getByTestId("menu-item-groups").click();
      await page.getByTestId("menu-item-create-group").click();
      await expect(page.getByTestId("create-group-moving")).toBeVisible();
      // See how: no name asked for; Discord's page opens in the browser, with Copy link here.
      await page.getByTestId("create-group-see-how").click();
      await expect(page.getByTestId("move-linking")).toBeVisible();
      await shot(page, "new-group", theme);

      // Bring in history, from the group.
      await page.goto("/");
      await expect(page.getByTestId("app-ready")).toBeAttached();
      await page.getByTestId("menu-item-groups").click();
      await page.getByTestId(`group-option-${WORK}`).click();
      await page.getByTestId("menu-item-bring-in-history").click();
      await expect(page.getByTestId("move-sources")).toBeVisible();
      await shot(page, "bring-in-history", theme);

      // Discord, then the review once Discord's page comes back.
      await page.getByTestId("move-source-discord").click();
      await page.getByTestId("move-discord-begin").click();
      await expect(page.getByTestId("move-linking")).toBeVisible();
      await discordReturns(page, { preview: PREVIEW });
      await expect(page.getByTestId("move-review")).toBeVisible();
      // Tall enough to show the private channel, a new secret channel, at the end of the list.
      await page.setViewportSize({ width: 1200, height: 1180 });
      await shot(page, "review", theme);
      await page.setViewportSize({ width: 1200, height: 760 });

      // Copying, with Finish move and Delete copied history.
      await page.getByTestId("move-review-submit").click();
      await expect(page.getByTestId("move-progress")).toBeVisible();
      await progress(page, {
        channels: { done: 2, total: 3 },
        messages: { done: 3100, total: 4800 },
        files: { done: 64, total: null },
        people: { moved: 12, total: 48 },
        eta_seconds: 420,
        invite_pinned: true,
      });
      await expect(page.getByTestId("move-count-messages")).toHaveText("3,100 of 4,800");
      await expect(page.getByTestId("move-finish")).toBeVisible();
      await expect(page.getByTestId("move-undo")).toBeVisible();
      await shot(page, "progress", theme);
    });

    test(`a moved group's messages and the connect prompt, ${theme}`, async ({ page }) => {
      await boot(page, preload(theme, { role: "member", moved: true }));
      await page.getByTestId("menu-item-groups").click();
      await page.getByTestId(`group-option-${WORK}`).click();
      await page.getByTestId(`channel-option-${GENERAL}`).click();
      await expect(page.getByTestId("move-prompt")).toBeVisible();
      await expect(page.getByTestId("message-m_ann")).toContainText("from Discord");
      await expect(page.getByTestId("message-m_rowan")).toContainText("not on Pollis");
      await shot(page, "messages", theme);
    });
  }
});
