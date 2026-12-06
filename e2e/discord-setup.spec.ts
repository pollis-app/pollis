// Discord forwarding setup (#1180), desktop, both skins: "Bring in a Discord server" from the
// group menu. With no bridge bot the page explains and links to Add a bot. With one: the setup
// command goes to the chosen channel, the page waits for the bot's answer (learned only through
// the realtime wake, no timer), opens Discord's page once by itself, then "I've added it" shows
// "Waiting for Discord…" until the relay sees the server, then the channel and history choices
// (new-channel marks, the private warning, the history radio list and the visibility notice);
// Start forwarding creates the missing channel and shows the summary; Change channels goes back;
// Stop forwarding confirms in place; Start over forgets the link.

import { test, expect, type Page } from "./lib/zero-loss";
import { skinAgnosticTest } from "./lib/skins";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const WORK = "g_work";
const GENERAL = "c_general";
const BRIDGE_ROOM = "c_bridge";
const BRIDGE_BOT = "u_bot_bridge";
const AUTHORIZE_URL = "https://discord.com/oauth2/authorize?client_id=mock&state=lnk_mock";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

const VISIBILITY =
  "Messages brought in from Discord are posted by the bridge bot. Like any Pollis message, people who join the group later won't see them unless someone copies history to them.";

/** The relay's view of "Rust club": one channel maps to #general, two are new, one is private. */
const relay = {
  status: "pending",
  guild: { id: "gld_1", name: "Rust club" },
  channels: [
    { discordChannelId: "d_rules", name: "rules", category: null, privateOnDiscord: false, pollisChannelId: null, selected: false },
    { discordChannelId: "d_general", name: "general", category: "Text", privateOnDiscord: false, pollisChannelId: GENERAL, selected: true },
    { discordChannelId: "d_help", name: "help", category: "Text", privateOnDiscord: false, pollisChannelId: null, selected: true },
    { discordChannelId: "d_mods", name: "mods", category: "Staff", privateOnDiscord: true, pollisChannelId: null, selected: false },
  ],
  backfill: null,
};

function preloadFor(skin: Skin, { role = "admin", withBot = true }: { role?: "admin" | "member"; withBot?: boolean } = {}) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: role }],
    channels: {
      [WORK]: [
        { id: GENERAL, group_id: WORK, name: "general" },
        { id: BRIDGE_ROOM, group_id: WORK, name: "bridge" },
      ],
    },
    groupMembers: {
      [WORK]: [
        { user_id: ME.id, username: "mia", role, joined_at: "2026-01-01T00:00:00Z" },
        ...(withBot
          ? [{ user_id: BRIDGE_BOT, username: "discord_bridge", role: "member", joined_at: "2026-11-01T00:00:00Z", is_bot: true }]
          : []),
      ],
    },
    messages: { [GENERAL]: [], [BRIDGE_ROOM]: [] },
    discordBridge: {
      [WORK]: {
        bot: withBot
          ? {
              userId: BRIDGE_BOT,
              username: "discord_bridge",
              channels: [
                { id: GENERAL, name: "general" },
                { id: BRIDGE_ROOM, name: "bridge" },
              ],
            }
          : null,
        session: null,
        relay,
        begins: [],
        applies: [],
        unlinks: 0,
        resets: 0,
      },
    },
    preferences: { skin },
  };
}

async function boot(page: Page, skin: Skin, opts?: Parameters<typeof preloadFor>[1]) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin, opts));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function openSetup(page: Page) {
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId("menu-item-discord").click();
  await expect(page.getByTestId("discord-page")).toBeVisible();
}

type MockBridge = { begins: string[]; applies: unknown[]; unlinks: number; resets: number; relay: { status: string } };

function bridgeMock(page: Page): Promise<MockBridge> {
  return page.evaluate(
    (g) => (window as unknown as { __tauriMock: { discordBridge: Record<string, MockBridge> } }).__tauriMock.discordBridge[g],
    WORK,
  );
}

function opened(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __pollisOpened?: string[] }).__pollisOpened ?? []);
}

/** The relay now sees the server the admin added the bot to. */
function guildLinked(page: Page) {
  return page.evaluate((g) => {
    (window as unknown as { __tauriMock: { discordBridge: Record<string, MockBridge> } }).__tauriMock.discordBridge[g].relay.status = "linked";
  }, WORK);
}

for (const skin of SKINS) {
  const agnosticTest = skinAgnosticTest(skin);

  test.describe(`Discord setup — ${skin} skin`, () => {
    test("an admin links a Discord server, chooses channels and history, and forwarding starts", async ({ page }) => {
      await boot(page, skin);
      await openSetup(page);

      // Bot, no link: the channel for the setup command is a radio list, the first chosen.
      const start = page.getByTestId("discord-start");
      await expect(start).toBeVisible();
      await expect(page.getByTestId(`discord-command-channel-${GENERAL}`)).toHaveAttribute("aria-checked", "true");
      await page.getByTestId(`discord-command-channel-${BRIDGE_ROOM}`).click();
      await expect(page.getByTestId(`discord-command-channel-${BRIDGE_ROOM}`)).toHaveAttribute("aria-checked", "true");
      await page.getByTestId("discord-begin").click();
      expect((await bridgeMock(page)).begins).toEqual([BRIDGE_ROOM]);

      // Waiting for the bot's answer; nothing opened yet.
      const waiting = page.getByTestId("discord-waiting");
      await expect(waiting).toBeVisible();
      await expect(waiting).toContainText("Asking the bridge bot");
      await expect(waiting).toContainText("#bridge");
      expect(await opened(page)).toEqual([]);

      // The bot answers in that channel; the realtime wake moves the page on and Discord opens once.
      await page.evaluate((g) => (window as unknown as { __discordBotAnswers: (g: string) => boolean }).__discordBotAnswers(g), WORK);
      const authorize = page.getByTestId("discord-authorize");
      await expect(authorize).toBeVisible();
      await expect(authorize).toContainText("Only servers where you have Manage Server are listed.");
      await expect.poll(() => opened(page)).toEqual([AUTHORIZE_URL]);
      await page.getByTestId("discord-open-again").click();
      await expect.poll(() => opened(page)).toEqual([AUTHORIZE_URL, AUTHORIZE_URL]);

      // "I've added it" before Discord is done: waiting, then Check again finds the server.
      await page.getByTestId("discord-added").click();
      await expect(page.getByTestId("discord-preview-pending")).toContainText("Waiting for Discord");
      await guildLinked(page);
      await page.getByTestId("discord-check-again").click();

      const form = page.getByTestId("discord-preview-form");
      await expect(form).toBeVisible();
      await expect(page.getByTestId("discord-guild-name")).toHaveText("Rust club");
      // Suggested selection, the new-channel marks and the private warning.
      await expect(page.getByTestId("discord-channel-toggle-d_general")).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("discord-channel-toggle-d_help")).toHaveAttribute("aria-checked", "true");
      await expect(page.getByTestId("discord-channel-toggle-d_rules")).toHaveAttribute("aria-checked", "false");
      await expect(page.getByTestId("discord-channel-new-d_help")).toBeVisible();
      await expect(page.getByTestId("discord-channel-new-d_general")).toHaveCount(0);
      await expect(page.getByTestId("discord-channel-private-d_mods")).toHaveText(
        "Private on Discord. Every member of this Pollis group will see it.",
      );
      await expect(page.getByTestId("discord-channel-private-d_help")).toHaveCount(0);
      await expect(page.getByTestId("discord-visibility-notice")).toHaveText(VISIBILITY);
      await expect(page.getByTestId("discord-speed")).toHaveText("Backfill runs at about 24 messages a minute (about 34,000 a day).");

      // Select and deselect.
      await page.getByTestId("discord-channel-toggle-d_mods").click();
      await page.getByTestId("discord-channel-toggle-d_general").click();
      await expect(page.getByTestId("discord-channel-toggle-d_general")).toHaveAttribute("aria-checked", "false");

      // History: a vertical radio list; "From a date" needs a date before Start forwarding.
      await expect(page.getByTestId("discord-history-all")).toHaveAttribute("aria-checked", "true");
      await page.getByTestId("discord-history-since").click();
      await expect(page.getByTestId("discord-apply")).toBeDisabled();
      await page.getByTestId("discord-history-date").fill("2025-03-09");
      await expect(page.getByTestId("discord-apply")).toBeEnabled();

      await page.getByTestId("discord-apply").click();
      const configured = page.getByTestId("discord-configured");
      await expect(configured).toBeVisible();
      await expect(configured).toContainText("Forwarding Rust club");
      await expect(configured).toContainText("New Discord messages appear here within about a minute.");
      await expect(page.getByTestId("discord-forwarded-d_help")).toHaveText("#help");
      await expect(page.getByTestId("discord-forwarded-d_mods")).toHaveText("#mods");
      await expect(page.getByTestId("discord-forwarded-d_general")).toHaveCount(0);
      await expect(page.getByTestId("discord-history-summary")).toContainText("History: from");

      const mock = await bridgeMock(page);
      expect(mock.applies).toHaveLength(1);
      const applied = mock.applies[0] as { channels: string[]; backfill: { mode: string; sinceMs: number } };
      expect(applied.channels).toEqual(["d_help", "d_mods"]);
      expect(applied.backfill.mode).toBe("since");
      const since = await page.evaluate(() => new Date(2025, 2, 9).getTime());
      expect(applied.backfill.sinceMs).toBe(since);
    });
  });

  agnosticTest("with no bridge bot the page explains and links to Add a bot", async ({ page }) => {
    await boot(page, skin, { withBot: false });
    await openSetup(page);
    const noBot = page.getByTestId("discord-no-bot");
    await expect(noBot).toContainText("Discord forwarding runs as a Pollis App that this group runs itself");
    await expect(page.getByTestId("discord-begin")).toHaveCount(0);
    await page.getByTestId("discord-learn-more").click();
    await expect.poll(() => opened(page)).toEqual([
      "https://github.com/pollis-app/pollis/blob/main/docs/bots/discord-bridge.md",
    ]);
    await page.getByTestId("discord-add-bot").click();
    await expect(page.getByTestId("add-bot-page")).toBeVisible();
  });

  agnosticTest("while the relay is not live, an admin sees no entry either", async ({ page }) => {
    await page.addInitScript(() => {
      (window as unknown as Record<string, unknown>).__discordRelayAvailable = false;
    });
    await boot(page, skin);
    await page.getByTestId("menu-item-groups").click();
    await page.getByTestId(`group-option-${WORK}`).click();
    await expect(page.getByTestId("menu-item-bots")).toBeVisible();
    await expect(page.getByTestId("menu-item-discord")).toHaveCount(0);
  });

  agnosticTest("a member sees no entry in the group menu", async ({ page }) => {
    await boot(page, skin, { role: "member" });
    await page.getByTestId("menu-item-groups").click();
    await page.getByTestId(`group-option-${WORK}`).click();
    await expect(page.getByTestId("menu-item-members")).toBeVisible();
    await expect(page.getByTestId("menu-item-discord")).toHaveCount(0);
  });

  agnosticTest("change channels, stop forwarding with an in-page confirmation, and start over", async ({ page }) => {
    await boot(page, skin);
    await openSetup(page);
    await page.getByTestId("discord-begin").click();
    await expect(page.getByTestId("discord-waiting")).toBeVisible();

    // Start over from waiting forgets the link.
    await page.getByTestId("discord-start-over").click();
    await expect(page.getByTestId("discord-start")).toBeVisible();
    expect((await bridgeMock(page)).resets).toBe(1);

    await page.getByTestId("discord-begin").click();
    await expect(page.getByTestId("discord-waiting")).toBeVisible();
    await page.evaluate((g) => (window as unknown as { __discordBotAnswers: (g: string) => boolean }).__discordBotAnswers(g), WORK);
    await guildLinked(page);
    await page.getByTestId("discord-added").click();
    await page.getByTestId("discord-history-none").click();
    await page.getByTestId("discord-apply").click();
    await expect(page.getByTestId("discord-history-summary")).toHaveText("History: only new messages");

    // Change channels: the current choice, saved as changes; Cancel goes back.
    await page.getByTestId("discord-change").click();
    await expect(page.getByTestId("discord-history-none")).toHaveAttribute("aria-checked", "true");
    await expect(page.getByTestId("discord-apply")).toHaveText("Save changes");
    await page.getByTestId("discord-change-cancel").click();
    await expect(page.getByTestId("discord-configured")).toBeVisible();

    // Stop forwarding confirms in the page column, never in a dialog; Cancel keeps it.
    await page.getByTestId("discord-stop").click();
    const confirm = page.getByTestId("discord-stop-confirm");
    await expect(confirm).toContainText("Stop forwarding Rust club?");
    await expect(page.locator("dialog, [role=dialog]")).toHaveCount(0);
    await page.getByTestId("discord-stop-cancel").click();
    expect((await bridgeMock(page)).unlinks).toBe(0);
    await page.getByTestId("discord-stop").click();
    await page.getByTestId("discord-stop-submit").click();
    await expect(page.getByTestId("discord-start")).toBeVisible();
    expect((await bridgeMock(page)).unlinks).toBe(1);
  });

  agnosticTest("an expired link says so and offers only Start over", async ({ page }) => {
    await boot(page, skin);
    await openSetup(page);
    await page.getByTestId("discord-begin").click();
    await expect(page.getByTestId("discord-waiting")).toBeVisible();
    await page.evaluate((g) => (window as unknown as { __discordBotAnswers: (g: string) => boolean }).__discordBotAnswers(g), WORK);
    // The relay forgot the pending link (its 15 minutes passed).
    await page.evaluate((g) => {
      (window as unknown as { __tauriMock: { discordBridge: Record<string, MockBridge> } }).__tauriMock.discordBridge[g].relay.status = "expired";
    }, WORK);
    await page.getByTestId("discord-added").click();
    const error = page.getByTestId("discord-preview-error");
    await expect(error).toContainText("The Discord link expired. Start over to get a new one.");
    await expect(page.getByTestId("discord-check-again")).toHaveCount(0);
    await page.getByTestId("discord-start-over").click();
    await expect(page.getByTestId("discord-start")).toBeVisible();
  });
}
