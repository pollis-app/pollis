// Claiming Discord messages (#2465, #1180), desktop: "Claim your messages" on a Discord message
// opens the claims page, which waits in place while Discord's sign-in runs in the system browser
// (#2545), never an app window, with Copy link, Check again and Cancel. The result is picked up
// when the window regains focus or the relay page's `pollis://discord-claim` link arrives. Once claimed, that Discord author's messages show the member's
// name and avatar, still with the Discord badge. A member unclaims their own claim; an admin
// revokes anyone's; a Discord account another member holds is refused as taken. No dialogs.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const BOB = "u_bob";
const WORK = "g_work";
const GENERAL = "c_general";
const BRIDGE = "u_bot_bridge";

const SHOTS = "artifacts/discord-claim";
const POSTED = Date.parse("2026-11-17T08:00:00Z");
const SENT = Date.parse("2026-11-17T07:00:00Z");

type Skin = "terminal" | "modern";

function origin(authorId: string, name: string, sentAt: number, isBot = false) {
  return {
    source: "discord",
    author_id: authorId,
    author_name: name,
    author_username: null,
    author_is_bot: isBot,
    message_id: `d_${authorId}_${sentAt}`,
    sent_at: sentAt,
    edited_at: null,
    reply_to: null,
  };
}

function fwd(id: string, i: number, content: string, o: ReturnType<typeof origin>) {
  return {
    id,
    conversation_id: GENERAL,
    sender_id: BRIDGE,
    sender_username: "bridge_bot",
    sender_display_name: "Bridge",
    content,
    sent_at: new Date(POSTED + i * 1000).toISOString(),
    origin: o,
  };
}

interface Opts {
  skin?: Skin;
  role?: "admin" | "member";
  claims?: { claimId: string; discordUserId: string; userId: string; claimedAt: number }[];
}

function preloadFor(opts: Opts = {}) {
  const role = opts.role ?? "member";
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: BOB, created_at: "2026-01-01T00:00:00Z", current_user_role: role }],
    channels: { [WORK]: [{ id: GENERAL, group_id: WORK, name: "general" }] },
    groupMembers: {
      [WORK]: [
        { user_id: ME.id, username: "mia", display_name: "Mia", role, joined_at: "2026-01-01T00:00:00Z" },
        { user_id: BOB, username: "bob", display_name: "Bob", role: "admin", joined_at: "2026-01-01T00:00:00Z" },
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
        fwd("m_a1", 0, "hello from discord", origin("1001", "Alice", SENT)),
        fwd("m_c1", 1, "carol here", origin("1002", "Carol", SENT + 60_000)),
        fwd("m_gh", 2, "build passed", origin("1003", "GitHub", SENT + 120_000, true)),
      ],
    },
    discordClaims: opts.claims ? { [WORK]: opts.claims } : {},
    // The group moved from Discord (#1180), so its menu offers the claims page.
    discordMoves: {
      [WORK]: {
        status: {
          state: "finished",
          server_name: "Rust club",
          server_id: "gld_1",
          channels: { done: 1, total: 1 },
          messages: { done: 3, total: 3 },
          files: { done: 0, total: 0 },
          eta_seconds: null,
          people: { moved: 0, total: 2 },
          invite_pinned: true,
          lock_channels: true,
        },
        preview: null,
        begins: 0,
        completes: [],
        mapping: null,
        reminds: 0,
        undos: 0,
        finishes: [],
      },
    },
    preferences: { skin: opts.skin ?? "modern" },
  };
}

async function boot(page: Page, opts: Opts = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(opts));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await expect(page.getByTestId("message-list")).toBeVisible();
}

/** Back to the channel through the sidebar: an in-app navigation, so the mock keeps its state. */
async function openChannel(page: Page) {
  await page.getByTestId(`sidebar-row-channel-${GENERAL}`).click();
  await expect(page.getByTestId("message-list")).toBeVisible();
}

async function openMenu(page: Page, id: string) {
  const row = page.getByTestId(`message-${id}`);
  await row.hover();
  await row.getByTestId("message-actions-more").click();
  await expect(page.getByTestId("message-actions-menu")).toBeVisible();
}

async function claimFrom(page: Page, id: string) {
  await openMenu(page, id);
  await page.getByTestId("claim-discord-button").click();
  await expect(page.getByTestId("discord-claims-page")).toBeVisible();
}

function clipboard(page: Page): Promise<string> {
  return page.evaluate(() => (window as unknown as { __tauriMock: { clipboard: string } }).__tauriMock.clipboard);
}

/** The member comes back from the browser: the window regains focus. */
function backToApp(page: Page) {
  return page.evaluate(() => window.dispatchEvent(new Event("focus")));
}

/** What the system browser was asked to open. */
function opened(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __pollisOpened?: string[] }).__pollisOpened ?? []);
}

function discordReturns(page: Page, outcome: { discordUserId?: string; error?: string; appLink?: boolean }) {
  return page.evaluate(
    (o) => (window as unknown as { __discordClaimReturns: (o: unknown) => number }).__discordClaimReturns(o),
    outcome,
  );
}

for (const skin of ["modern", "terminal"] as const) {
  test(`claiming re-attributes a Discord author's messages and keeps the badge — ${skin}`, async ({ page }) => {
    await boot(page, { skin });
    const a1 = page.getByTestId("message-m_a1");
    await expect(a1.getByTestId("message-author")).toHaveText("Alice");

    await claimFrom(page, "m_a1");
    await page.getByTestId("discord-claim-start").click();
    // Waits in place while the system browser shows Discord's page; the link is there to copy.
    await expect(page.getByTestId("discord-claim-waiting")).toBeVisible();
    await expect.poll(() => opened(page)).toContainEqual(expect.stringContaining("/claim/start?n="));
    const [url] = await opened(page);
    await page.getByTestId("discord-claim-copy-link").click();
    await expect(page.getByTestId("discord-claim-copy-link")).toHaveText("Link copied");
    expect(await clipboard(page)).toBe(url);
    await expect(page.getByTestId("discord-claim-check-again")).toBeVisible();
    // Coming back before Discord is done: still waiting.
    await backToApp(page);
    await expect(page.getByTestId("discord-claim-waiting")).toBeVisible();
    await page.screenshot({ path: `${SHOTS}/${skin}-waiting.png` });
    expect(await discordReturns(page, { discordUserId: "1001" })).toBe(1);
    await backToApp(page);
    await expect(page.getByTestId("discord-claim-done")).toBeVisible();
    await expect(page.getByTestId("discord-claims-list")).toContainText("Mia (you)");
    await expect(page.getByTestId("discord-claims-list")).toContainText("1001");
    await page.screenshot({ path: `${SHOTS}/${skin}-claimed-page.png` });

    await openChannel(page);
    // Alice's message is now drawn as Mia, still from Discord.
    await expect(a1.getByTestId("message-author")).toHaveText("Mia");
    await expect(a1.getByTestId("message-source-badge")).toHaveText(skin === "terminal" ? "[from discord]" : "from Discord");
    const title = await a1.getByTestId("message-timestamp").getAttribute("title");
    expect(title).toContain("From Discord as Alice");
    if (skin === "modern") {
      // The member's avatar, not the neutral Discord letter tile.
      await expect(a1.getByTestId("message-source-avatar")).toHaveCount(0);
    }
    // Another Discord author is untouched.
    await expect(page.getByTestId("message-m_c1").getByTestId("message-author")).toHaveText("Carol");
    await page.screenshot({ path: `${SHOTS}/${skin}-channel.png` });

    // Mia holds it now: the menu no longer offers to claim it.
    await openMenu(page, "m_a1");
    await expect(page.getByTestId("claim-discord-button")).toHaveCount(0);
    await page.keyboard.press("Escape");
  });
}

test("a Discord bot's messages cannot be claimed", async ({ page }) => {
  await boot(page);
  await openMenu(page, "m_gh");
  await expect(page.getByTestId("claim-discord-button")).toHaveCount(0);
});

test("cancelling while Discord's page is open ends the wait in place", async ({ page }) => {
  await boot(page);
  await claimFrom(page, "m_a1");
  await page.getByTestId("discord-claim-start").click();
  await expect(page.getByTestId("discord-claim-waiting")).toBeVisible();
  await page.getByTestId("discord-claim-cancel").click();
  await expect(page.getByTestId("discord-claim-error")).toHaveText("Signing in with Discord was cancelled.");
  await expect(page.getByTestId("discord-claim-start")).toBeEnabled();
});

test("the relay page's Open Pollis link picks the claim up", async ({ page }) => {
  await boot(page);
  await claimFrom(page, "m_a1");
  await page.getByTestId("discord-claim-start").click();
  await expect(page.getByTestId("discord-claim-waiting")).toBeVisible();
  expect(await discordReturns(page, { discordUserId: "1001", appLink: true })).toBe(1);
  await expect(page.getByTestId("discord-claim-done")).toBeVisible();
});

test("the claims list uses the settings section heading", async ({ page }) => {
  await boot(page, { claims: [{ claimId: "c_mine", discordUserId: "1001", userId: ME.id, claimedAt: SENT }] });
  await page.getByTestId(`sidebar-row-group-${WORK}`).click();
  await page.getByTestId("menu-item-discord-claims").click();
  const title = page.getByTestId("discord-claims-title");
  await expect(title).toHaveText("Claims in this group");
  // The Preferences heading: a hairline under it, not the panel bar.
  await expect(title).toHaveCSS("border-bottom-style", "solid");
  await expect(title).toHaveClass(/border-b/);
  await expect(title).not.toHaveClass(/sticky/);
});

test("a member unclaims their own claim in place", async ({ page }) => {
  await boot(page, { claims: [{ claimId: "c_mine", discordUserId: "1001", userId: ME.id, claimedAt: SENT }] });
  await expect(page.getByTestId("message-m_a1").getByTestId("message-author")).toHaveText("Mia");
  await page.getByTestId(`sidebar-row-group-${WORK}`).click();
  await page.getByTestId("menu-item-discord-claims").click();
  await expect(page.getByTestId("discord-claims-page")).toBeVisible();
  await page.getByTestId("discord-claim-unclaim-c_mine").click();
  await expect(page.getByTestId("discord-claim-confirm-c_mine")).toContainText("Unclaim Discord account 1001?");
  await page.getByTestId("discord-claim-withdraw-confirm").click();
  await expect(page.getByTestId("discord-claims-empty")).toBeVisible();
  await openChannel(page);
  await expect(page.getByTestId("message-m_a1").getByTestId("message-author")).toHaveText("Alice");
});

test("a member cannot revoke someone else's claim; a Discord account held by another is refused", async ({ page }) => {
  await boot(page, { claims: [{ claimId: "c_bob", discordUserId: "1001", userId: BOB, claimedAt: SENT }] });
  // Bob holds Alice's Discord account: her messages show Bob.
  await expect(page.getByTestId("message-m_a1").getByTestId("message-author")).toHaveText("Bob");
  await claimFrom(page, "m_a1");
  await expect(page.getByTestId("discord-claim-held")).toContainText("Bob");
  await expect(page.getByTestId("discord-claim-revoke-c_bob")).toHaveCount(0);
  await page.getByTestId("discord-claim-start").click();
  await expect(page.getByTestId("discord-claim-waiting")).toBeVisible();
  await discordReturns(page, { discordUserId: "1001" });
  await page.getByTestId("discord-claim-check-again").click();
  await expect(page.getByTestId("discord-claim-error")).toContainText("Another member has already claimed this Discord account");
  await page.screenshot({ path: `${SHOTS}/taken.png` });
});

test("an admin revokes a disputed claim in place", async ({ page }) => {
  await boot(page, {
    role: "admin",
    claims: [
      { claimId: "c_bob", discordUserId: "1001", userId: BOB, claimedAt: SENT },
      { claimId: "c_mine", discordUserId: "1001", userId: ME.id, claimedAt: SENT + 1000 },
    ],
  });
  await expect(page.getByTestId("message-m_a1").getByTestId("message-author")).toHaveText("Bob");
  await claimFrom(page, "m_a1");
  // The later claim is listed as pending behind the earlier one.
  await expect(page.getByTestId("discord-claim-c_mine")).toContainText("claimed earlier by someone else");
  await page.getByTestId("discord-claim-revoke-c_bob").click();
  await expect(page.getByTestId("discord-claim-confirm-c_bob")).toContainText("Revoke Bob's claim of Discord account 1001?");
  await page.screenshot({ path: `${SHOTS}/revoke-confirm.png` });
  await page.getByTestId("discord-claim-withdraw-confirm").click();
  await expect(page.getByTestId("discord-claim-c_bob")).toHaveCount(0);
  // Mia's claim is now the earliest, so it stands.
  await expect(page.getByTestId("discord-claim-c_mine")).toContainText("Discord account 1001");
  await expect(page.getByTestId("discord-claim-c_mine")).not.toContainText("someone else");
  await openChannel(page);
  await expect(page.getByTestId("message-m_a1").getByTestId("message-author")).toHaveText("Mia");
});
