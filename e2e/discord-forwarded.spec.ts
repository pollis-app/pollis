// Forwarded messages (#1180), desktop, both skins: messages a bridge bot forwards from Discord
// are drawn as their Discord authors (name, Discord tag, letter avatar, original time), never as
// the bot; two Discord authors never share a run; hovering says who forwarded it and when; a
// Discord bot author also wears the Bot badge; a reply's quote and the composer's reply bar name
// the forwarded original's author.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const WORK = "g_work";
const GENERAL = "c_general";
const BRIDGE = "u_bot_bridge";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

const SHOTS = "artifacts/discord-forwarded";

// Posted in Pollis at 08:00; sent on Discord an hour earlier, one backfilled from October.
const POSTED = Date.parse("2026-11-17T08:00:00Z");
const SENT = Date.parse("2026-11-17T07:00:00Z");
const OLD = Date.parse("2026-10-01T15:30:00Z");

function origin(authorId: string, name: string, sentAt: number, extra: Record<string, unknown> = {}) {
  return {
    source: "discord",
    author_id: authorId,
    author_name: name,
    author_username: null,
    author_is_bot: false,
    message_id: `d_${authorId}_${sentAt}`,
    sent_at: sentAt,
    edited_at: null,
    reply_to: null,
    ...extra,
  };
}

function fwd(id: string, i: number, content: string, o: ReturnType<typeof origin>, extra: Record<string, unknown> = {}) {
  return {
    id,
    conversation_id: GENERAL,
    sender_id: BRIDGE,
    sender_username: "bridge_bot",
    sender_display_name: "Bridge",
    content,
    sent_at: new Date(POSTED + i * 1000).toISOString(),
    origin: o,
    ...extra,
  };
}

function preloadFor(skin: Skin) {
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" }],
    channels: { [WORK]: [{ id: GENERAL, group_id: WORK, name: "general" }] },
    groupMembers: {
      [WORK]: [
        { user_id: ME.id, username: "mia", role: "admin", joined_at: "2026-01-01T00:00:00Z" },
        {
          user_id: BRIDGE,
          username: "bridge_bot",
          display_name: "Bridge",
          role: "member",
          joined_at: "2026-01-01T00:00:00Z",
          is_bot: true,
        },
      ],
    },
    messages: {
      [GENERAL]: [
        {
          id: "m_bot_own",
          conversation_id: GENERAL,
          sender_id: BRIDGE,
          sender_username: "bridge_bot",
          sender_display_name: "Bridge",
          content: "Bridge connected",
          sent_at: new Date(POSTED - 1000).toISOString(),
        },
        fwd("m_a1", 0, "hello from discord", origin("1001", "Alice", SENT, { author_username: "alice_d" })),
        fwd("m_a2", 1, "second line from alice", origin("1001", "Alice", SENT + 30_000, { author_username: "alice_d" })),
        fwd("m_b1", 2, "bob here", origin("1002", "Bob", SENT + 60_000, { edited_at: SENT + 90_000 })),
        fwd("m_gh", 3, "build passed", origin("1003", "GitHub", SENT + 120_000, { author_is_bot: true })),
        fwd("m_c1", 4, "replying to alice", origin("1004", "Carol", SENT + 180_000, { reply_to: `d_1001_${SENT}` }), {
          reply_to_id: "m_a1",
        }),
        fwd("m_old", 5, "from the backfill", origin("1001", "Alice", OLD, { author_username: "alice_d" })),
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

/** The app's own time label for `ms` (`formatTimeOfDay`), in the page's locale and zone. */
function timeOfDay(page: Page, ms: number) {
  return page.evaluate(
    (t) => new Intl.DateTimeFormat("en", { hour: "numeric", minute: "2-digit" }).format(t),
    ms,
  );
}

for (const skin of SKINS) {
  test.describe(`forwarded messages — ${skin} skin`, () => {
    test("each is drawn as its Discord author, with the Discord tag and the original time", async ({ page }) => {
      await boot(page, skin);
      const row = (id: string) => page.getByTestId(`message-${id}`);

      // The bot's own message is the bot's, Bot badge and all.
      await expect(row("m_bot_own").getByTestId("message-author")).toHaveText("Bridge");
      await expect(row("m_bot_own").getByTestId("message-bot-badge")).toBeVisible();
      await expect(row("m_bot_own").getByTestId("message-source-badge")).toHaveCount(0);

      // Alice: her name, the Discord tag, no Bot badge, a fresh run after the bot's own message.
      const a1 = row("m_a1");
      await expect(a1.getByTestId("message-author")).toHaveText("Alice");
      await expect(a1.getByTestId("message-source-badge")).toHaveText(skin === "terminal" ? "[from discord]" : "from Discord");
      await expect(a1.getByTestId("message-bot-badge")).toHaveCount(0);
      await expect(a1).toHaveAttribute("aria-label", /Alice/);
      // The time she sent it on Discord, not when the bot posted it.
      await expect(a1.getByTestId("message-timestamp")).toHaveText(await timeOfDay(page, SENT));
      const title = await a1.getByTestId("message-timestamp").getAttribute("title");
      expect(title).toContain("Forwarded from Discord by Bridge");
      expect(title).toContain("@alice_d on Discord");

      if (skin === "modern") {
        // A neutral letter avatar, never the bot's picture.
        await expect(a1.getByTestId("message-source-avatar")).toHaveText("A");
        // Same Discord author within the window: one run.
        await expect(row("m_a2").getByTestId("message-author")).toHaveCount(0);
      }

      // Another Discord author, same bot: a new run, and the source edit shows.
      const b1 = row("m_b1");
      await expect(b1.getByTestId("message-author")).toHaveText("Bob");
      await expect(b1.getByTestId("message-content")).toContainText("(edited)");

      // A Discord bot: the Discord tag and the Bot badge.
      const gh = row("m_gh");
      await expect(gh.getByTestId("message-author")).toHaveText("GitHub");
      await expect(gh.getByTestId("message-source-badge")).toBeVisible();
      await expect(gh.getByTestId("message-bot-badge")).toBeVisible();

      // The reply quote names the forwarded original by its Discord author.
      const c1 = row("m_c1");
      await expect(c1.getByTestId("message-author")).toHaveText("Carol");
      await expect(c1.getByTestId("reply-preview-m_a1")).toContainText("Alice:");
      await expect(c1.getByTestId("reply-preview-m_a1")).toContainText("hello from discord");

      // A backfilled message from another day shows its date (Modern's header line).
      const old = row("m_old");
      await expect(old.getByTestId("message-author")).toHaveText("Alice");
      if (skin === "modern") {
        const dated = await page.evaluate(
          (t) =>
            new Date(t).toLocaleString("en", { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }),
          OLD,
        );
        await expect(old.getByTestId("message-timestamp")).toHaveText(dated);
      }

      await page.screenshot({ path: `${SHOTS}/${skin}-channel.png` });

      // Replying to a forwarded message: the composer's bar names its Discord author.
      await b1.hover();
      await b1.getByTestId("reply-button").click();
      await expect(page.getByTestId("reply-preview")).toContainText("Bob");
      await expect(page.getByTestId("reply-preview")).not.toContainText("Bridge");
    });

    test("a pinned forwarded message is listed under its Discord author and time (#2430)", async ({ page }) => {
      await boot(page, skin);
      const bob = page.getByTestId("message-m_b1");
      await bob.hover();
      await bob.getByTestId("message-actions-more").click();
      await page.getByTestId("pin-button").click();
      await page.getByTestId("channel-pins-trigger").click();
      await expect(page.getByTestId("pinned-panel-row")).toHaveCount(1);
      await expect(page.getByTestId("pinned-panel-author")).toHaveText("Bob");
      await expect(page.getByTestId("pinned-panel-row")).toContainText(await timeOfDay(page, SENT + 60_000));
      await expect(page.getByTestId("pinned-panel-row")).not.toContainText("Bridge");
    });
  });
}
