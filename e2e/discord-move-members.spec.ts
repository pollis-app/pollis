// A group that moved from Discord (#1180), desktop, both skins: what members see and do.
// - Labels: every imported message reads "from Discord" (Terminal: `[from discord]`). An author who
//   never moved adds "not on Pollis". A claimed author is drawn as the member.
// - Members: "From Discord, not claimed" lists the authors. An admin assigns one in place, with no
//   dialog: a pick-one list of members. The labels and the name follow. Unassign undoes it.
// - Joining: the invite pinned on Discord admits through Connect Discord, in the system browser.
//   The claim joins the group and the member's old messages show as theirs. "Ask an admin" sends
//   an ordinary join request instead.
// - The prompt in a moved group: "Connect Discord to show your old messages as yours". It goes
//   once claimed, and "Not now" is remembered.
// - Connected accounts lists the moved groups, with Connect Discord for each.
// - The server's custom emoji came across as the group's: a moved message draws them as images,
//   and one the move could not bring reads as its plain shortcode.
// - Pins: a message pinned on Discord is pinned in Pollis (an admin's device applied it), listed
//   under its Discord author, and its row's menu offers Unpin.
// - Reactions: a message's Discord reactions show as counts, one pill per emoji with the Pollis
//   ones; reacting with the same emoji adds to its pill, and "View reactions" counts the Discord
//   ones without naming anyone.
// - Authors' pictures: an unclaimed author is drawn with their picture in the Discord server, which
//   the move stored in Pollis and the app opens like a shared file; without one, their letter.
// - Roles as tags (#294): the server's roles came across as the group's tags, marked "From
//   Discord", mentionable as on Discord; a member's claim puts them in the tags of the roles they
//   hold there, and the tag's page lists them.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const CARA = "u_cara";
const WORK = "g_work";
const GENERAL = "c_general";
const RUST = "g_rust";
const RUST_GENERAL = "c_rust_general";
const SHOTS = "artifacts/discord-move-members";
const SENT = Date.parse("2026-03-02T09:00:00Z");
const TOKEN = `${"R".repeat(16)}.${"s".repeat(43)}`;
// The server's :Dragon:, brought into the group as :dragon_2: (the group had a :dragon:).
const DRAGON_HASH = "d".repeat(64);
const MOVED_EMOJI = [
  { group_id: "g_work", group_name: "Work", shortcode: "dragon_2", content_hash: DRAGON_HASH, content_type: "image/webp", animated: false, size_bytes: 900, created_by: "u_me" },
];

// Ann's picture in the Discord server, as the core gives it (a shared object), and the file the
// media server serves for it (an 8 × 8 PNG).
const ANN_AVATAR = {
  object_key: `media/v2-${"a".repeat(64)}.enc`,
  content_hash: `v2-${"a".repeat(64)}`,
  sha256: "b".repeat(64),
  content_type: "image/png",
};
const PNG_8 = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGM4EaCBFTEMLQkAaplQAc/OcKAAAAAASUVORK5CYII=";

const SKINS = ["modern", "terminal"] as const;
type Skin = (typeof SKINS)[number];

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

function imported(channel: string, id: string, i: number, content: string, o: ReturnType<typeof origin>) {
  return {
    id,
    conversation_id: channel,
    sender_id: "discord-import",
    content,
    sent_at: new Date(Date.parse("2026-12-10T10:00:00Z") + i * 1000).toISOString(),
    origin: o,
  };
}

function finishedStatus(server: string) {
  return {
    status: {
      state: "finished",
      server_name: server,
      server_id: "gld_1",
      channels: { done: 1, total: 1 },
      messages: { done: 3, total: 3 },
      files: { done: 0, total: 0 },
      eta_seconds: null,
      people: { moved: 1, total: 3 },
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

const AUTHORS = [
  { source: "discord", external_id: "2001", display_name: "Ann", message_count: 12, claimed_by: null, assigned_by_admin: false, deleted: false },
  { source: "discord", external_id: "2002", display_name: "Bo", message_count: 4, claimed_by: CARA, assigned_by_admin: false, deleted: false },
  { source: "discord", external_id: "2003", display_name: "Deleted User", message_count: 2, claimed_by: null, assigned_by_admin: false, deleted: true },
];

function preloadFor(skin: Skin, opts: { role?: "admin" | "member"; withRustInvite?: boolean; mine?: boolean; avatar?: boolean } = {}) {
  const role = opts.role ?? "admin";
  return {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: WORK, name: "Work", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: role }],
    channels: { [WORK]: [{ id: GENERAL, group_id: WORK, name: "general" }] },
    groupMembers: {
      [WORK]: [
        { user_id: ME.id, username: "mia", display_name: "Mia", role, joined_at: "2026-01-01T00:00:00Z" },
        { user_id: CARA, username: "cara", display_name: "Cara", role: "member", joined_at: "2026-12-11T00:00:00Z" },
      ],
    },
    messages: {
      [GENERAL]: [
        imported(GENERAL, "m_ann", 0, "first post on the old server", origin("2001", "Ann", 0, opts.avatar ? { author_avatar: ANN_AVATAR } : {})),
        imported(GENERAL, "m_bo", 1, "bo was here", origin("2002", "Bo", 1, { claimed_user_id: CARA, on_pollis: true })),
        imported(GENERAL, "m_mine", 2, "mine from back then", origin("2004", "mia_on_discord", 2, opts.mine ? { claimed_user_id: ME.id, on_pollis: true } : {})),
        imported(GENERAL, "m_emoji", 3, `here be <:dragon_2:${DRAGON_HASH}> and :nitro:`, origin("2001", "Ann", 3)),
      ],
    },
    customEmoji: MOVED_EMOJI,
    mediaUrls: opts.avatar ? { [ANN_AVATAR.object_key]: PNG_8 } : {},
    discordMoves: { [WORK]: finishedStatus("Rust club") },
    importedAuthors: {
      [WORK]: [
        ...AUTHORS,
        { source: "discord", external_id: "2004", display_name: "mia_on_discord", message_count: 1, claimed_by: opts.mine ? ME.id : null, assigned_by_admin: false, deleted: false },
      ],
    },
    // Discord's reactions on a moved message, merged by pollis-core with the Pollis ones.
    reactions: {
      m_ann: [
        { emoji: "👍", user_ids: [CARA], count: 4, imported: 3 },
        { emoji: "🔥", user_ids: [], count: 2, imported: 2 },
      ],
    },
    // A message pinned on Discord, as pollis-core lists it once an admin's device applied it.
    pins: [
      {
        id: "pin_ann",
        conversation_id: GENERAL,
        message_id: "m_ann",
        pinned_by: ME.id,
        pinned_at: "2026-12-11T09:00:00Z",
        content: "first post on the old server",
        sender_id: "discord-import",
        sent_at: new Date(Date.parse("2026-12-10T10:00:00Z")).toISOString(),
        origin: origin("2001", "Ann", 0),
      },
    ],
    discordInvites: opts.withRustInvite
      ? {
          [TOKEN]: {
            group_id: RUST,
            group_name: "Rustaceans",
            server_name: "Rust club",
            channels: [{ id: RUST_GENERAL, group_id: RUST, name: "general" }],
          },
        }
      : {},
    preferences: { skin },
  };
}

async function boot(page: Page, skin: Skin, opts: Parameters<typeof preloadFor>[1] = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, preloadFor(skin, opts));
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function openChannel(page: Page) {
  await page.getByTestId(`sidebar-row-channel-${GENERAL}`).click();
  await expect(page.getByTestId("message-list")).toBeVisible();
}

async function openMembers(page: Page) {
  await page.getByTestId(`sidebar-row-group-${WORK}`).click();
  await page.getByTestId("menu-item-members").click();
  await expect(page.getByTestId("members-list")).toBeVisible();
}

/** What the system browser was asked to open (#2545): Discord's sign-in. */
function opened(page: Page): Promise<string[]> {
  return page.evaluate(() => (window as unknown as { __pollisOpened?: string[] }).__pollisOpened ?? []);
}

/** Discord's page goes through in the browser, and the member comes back to the app (focus). */
async function claimReturns(page: Page, outcome: { discordUserId: string; admin?: boolean; roles?: string[] }) {
  const settled = await page.evaluate(
    (o) => (window as unknown as { __discordClaimReturns: (o: unknown) => number }).__discordClaimReturns(o),
    outcome,
  );
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  return settled;
}

const FROM = { modern: "from Discord", terminal: "[from discord]" };
const AWAY = { modern: "not on Pollis", terminal: "[not on pollis]" };

for (const skin of SKINS) {
  test.describe(`moved group — ${skin} skin`, () => {
    test("message rows carry their origin labels", async ({ page }) => {
      await boot(page, skin);
      await page.getByTestId("menu-item-groups").click();
      await page.getByTestId(`group-option-${WORK}`).click();
      await page.getByTestId(`channel-option-${GENERAL}`).click();
      await expect(page.getByTestId("message-list")).toBeVisible();

      const ann = page.getByTestId("message-m_ann");
      await expect(ann.getByTestId("message-author")).toHaveText("Ann");
      await expect(ann.getByTestId("message-source-badge")).toHaveText(FROM[skin]);
      await expect(ann.getByTestId("message-not-on-pollis")).toHaveText(AWAY[skin]);
      const title = await ann.getByTestId("message-timestamp").getAttribute("title");
      expect(title).toContain("Brought in from Discord");

      // Bo claimed: drawn as Cara, still from Discord, no "not on Pollis".
      const bo = page.getByTestId("message-m_bo");
      await expect(bo.getByTestId("message-author")).toHaveText("Cara");
      await expect(bo.getByTestId("message-source-badge")).toHaveText(FROM[skin]);
      await expect(bo.getByTestId("message-not-on-pollis")).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/${skin}-labels.png` });
    });

    test("a moved message draws the server's custom emoji", async ({ page }) => {
      await boot(page, skin);
      await openChannel(page);
      const body = page.getByTestId("message-m_emoji").getByTestId("message-content");
      const image = body.getByTestId("custom-emoji");
      await expect(image).toBeVisible();
      await expect(image).toHaveAttribute("data-shortcode", "dragon_2");
      await expect.poll(() => image.evaluate((el) => (el as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
      const text = await body.innerText();
      expect(text).toContain("here be");
      expect(text).toContain(":nitro:");
      expect(text).not.toContain(DRAGON_HASH);
      await page.screenshot({ path: `${SHOTS}/${skin}-emoji.png` });
    });

    test("an admin assigns an unclaimed author in place, and can undo it", async ({ page }) => {
      await boot(page, skin);
      await openMembers(page);
      const section = page.getByTestId("imported-authors");
      await expect(section).toContainText("From Discord, not claimed");
      await expect(page.getByTestId("imported-author-2001")).toContainText("12 messages");
      // Bo is claimed: not listed. The deleted account is listed, with nothing to assign.
      await expect(page.getByTestId("imported-author-2002")).toHaveCount(0);
      await expect(page.getByTestId("imported-author-name-2003")).toHaveText("Deleted User");
      await expect(page.getByTestId("imported-author-assign-2003")).toHaveCount(0);
      await page.screenshot({ path: `${SHOTS}/${skin}-members.png`, fullPage: true });

      await page.getByTestId("imported-author-assign-2001").click();
      const panel = page.getByTestId("imported-author-panel-2001");
      await expect(panel).toContainText("Pick the member who wrote as Ann on Discord");
      await expect(page.locator("dialog, [role='dialog']")).toHaveCount(0);
      // Nothing is picked yet, so Assign waits.
      await expect(page.getByTestId("imported-author-assign-submit-2001")).toBeDisabled();
      await page.getByTestId(`imported-author-pick-2001-${CARA}`).click();
      await page.screenshot({ path: `${SHOTS}/${skin}-assign-panel.png`, fullPage: true });
      await page.getByTestId("imported-author-assign-submit-2001").click();

      await expect(page.getByTestId("imported-author-panel-2001")).toHaveCount(0);
      const assigned = page.getByTestId("imported-authors-assigned");
      await expect(assigned).toContainText("Ann");
      await expect(assigned).toContainText("Shown as Cara");
      const log = await page.evaluate(() => (window as unknown as { __tauriMock: { assignments: unknown[] } }).__tauriMock.assignments);
      expect(log).toEqual([{ groupId: WORK, source: "discord", externalId: "2001", userId: CARA }]);

      // The rows follow: Ann's message is Cara's now, and no longer "not on Pollis".
      await openChannel(page);
      const ann = page.getByTestId("message-m_ann");
      await expect(ann.getByTestId("message-author")).toHaveText("Cara");
      await expect(ann.getByTestId("message-not-on-pollis")).toHaveCount(0);

      // Unassign.
      await openMembers(page);
      await page.getByTestId("imported-author-unassign-2001").click();
      await expect(page.getByTestId("imported-author-assign-2001")).toBeVisible();
      await openChannel(page);
      await expect(page.getByTestId("message-m_ann").getByTestId("message-author")).toHaveText("Ann");
    });

    test("a member sees the authors but cannot assign them", async ({ page }) => {
      await boot(page, skin, { role: "member" });
      await openMembers(page);
      await expect(page.getByTestId("imported-author-2001")).toBeVisible();
      await expect(page.getByTestId("imported-author-assign-2001")).toHaveCount(0);
    });

    test("the moved group prompts to connect Discord; claiming re-attributes the member's messages", async ({ page }) => {
      await boot(page, skin, { role: "member" });
      await page.getByTestId("menu-item-groups").click();
      await page.getByTestId(`group-option-${WORK}`).click();
      await page.getByTestId(`channel-option-${GENERAL}`).click();
      const prompt = page.getByTestId("move-prompt");
      await expect(prompt).toContainText("Connect Discord to show your old messages as yours");
      await expect(prompt).toContainText("This group moved from Rust club");
      await page.screenshot({ path: `${SHOTS}/${skin}-prompt.png` });

      await page.getByTestId("move-prompt-connect").click();
      await expect.poll(async () => (await opened(page)).length).toBe(1);
      await expect(page.getByTestId("move-prompt-copy-link")).toBeVisible();
      await expect(page.getByTestId("move-prompt-cancel")).toBeVisible();
      expect(await claimReturns(page, { discordUserId: "2004" })).toBe(1);
      await expect(page.getByTestId("move-prompt-done")).toHaveText("Your Discord messages now show as yours.");
      await expect(page.getByTestId("message-m_mine").getByTestId("message-author")).toHaveText("Mia");
      await expect(page.getByTestId("message-m_mine").getByTestId("message-not-on-pollis")).toHaveCount(0);
    });
  });
}

test("an unclaimed author is drawn with their Discord server picture, stored in Pollis", async ({ page }) => {
  await boot(page, "modern", { avatar: true });
  await openChannel(page);
  const picture = page.getByTestId("message-m_ann").getByTestId("message-source-avatar").locator("img");
  await expect(picture).toHaveAttribute("src", PNG_8);
  await expect.poll(() => picture.evaluate((el) => (el as HTMLImageElement).naturalWidth)).toBeGreaterThan(0);
  // No picture came across for this author: their letter.
  const mine = page.getByTestId("message-m_mine").getByTestId("message-source-avatar");
  await expect(mine).toHaveText("M");
  await expect(mine.locator("img")).toHaveCount(0);
  await page.screenshot({ path: `${SHOTS}/modern-author-picture.png` });
});

// The tags configure made from the server's roles (#294): Bo's claim (Cara) already put Cara in
// @moderators; @raid-team, which anyone may mention on Discord, has nobody yet.
const SEEDED_TAGS = [
  { id: "t_mods", group_id: WORK, name: "moderators", mentionable: false, discord_role_id: "3001", member_ids: [CARA] },
  { id: "t_raid", group_id: WORK, name: "raid-team", mentionable: true, discord_role_id: "3002", member_ids: [] },
];

test("the server's roles are the group's tags, and a claim puts the member in the tags of their roles", async ({ page }) => {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, { ...preloadFor("modern"), groupRoles: SEEDED_TAGS });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();

  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId("menu-item-roles").click();
  await expect(page.getByTestId("role-summary-moderators")).toHaveText("1 person · Only admins can mention · From Discord");
  await expect(page.getByTestId("role-summary-raid-team")).toHaveText("0 people · From Discord");
  await page.screenshot({ path: `${SHOTS}/modern-tags.png`, fullPage: true, animations: "disabled" });

  // Mia claims her Discord account, which holds the Raid Team role.
  await page.getByTestId(`sidebar-row-group-${WORK}`).click();
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await page.getByTestId("move-prompt-connect").click();
  await expect.poll(async () => (await opened(page)).length).toBe(1);
  expect(await claimReturns(page, { discordUserId: "2004", roles: ["3002"] })).toBe(1);
  await expect(page.getByTestId("move-prompt-done")).toBeVisible();

  await page.getByTestId(`sidebar-row-group-${WORK}`).click();
  await page.getByTestId("menu-item-roles").click();
  await expect(page.getByTestId("role-summary-raid-team")).toHaveText("1 person · From Discord");
  await page.getByTestId("role-row-raid-team").click();
  await expect(page.getByTestId("role-members-section")).toContainText("Made from a Discord role.");
  await expect(page.getByTestId(`role-member-${ME.id}`)).toContainText("Mia");
  await expect(page.getByTestId("role-mention-anyone")).toHaveAttribute("aria-checked", "true");
  await page.screenshot({ path: `${SHOTS}/modern-role-from-discord.png`, fullPage: true, animations: "disabled" });

  // And the moderators' tag, mentionable by admins only as on Discord, lists Cara.
  await page.getByTestId(`sidebar-row-group-${WORK}`).click();
  await page.getByTestId("menu-item-roles").click();
  await page.getByTestId("role-row-moderators").click();
  await expect(page.getByTestId(`role-member-${CARA}`)).toContainText("Cara");
  await expect(page.getByTestId("role-mention-admins")).toHaveAttribute("aria-checked", "true");
});

test("Not now hides the prompt for good on this device", async ({ page }) => {
  await boot(page, "modern", { role: "member" });
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await page.getByTestId("move-prompt-dismiss").click();
  await expect(page.getByTestId("move-prompt")).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await expect(page.getByTestId("message-list")).toBeVisible();
  await expect(page.getByTestId("move-prompt")).toHaveCount(0);
});

test("a member who already claimed sees no prompt", async ({ page }) => {
  await boot(page, "terminal", { role: "member", mine: true });
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${WORK}`).click();
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await expect(page.getByTestId("message-list")).toBeVisible();
  await expect(page.getByTestId("message-m_mine").getByTestId("message-author")).toHaveText("Mia");
  await expect(page.getByTestId("move-prompt")).toHaveCount(0);
});

for (const skin of SKINS) {
  test(`the Discord invite joins through Connect Discord — ${skin}`, async ({ page }) => {
    await boot(page, skin, { withRustInvite: true });
    await page.getByTestId("menu-item-join").click();
    await page.getByTestId("invite-token-input").fill(`https://pollis.com/invite/${TOKEN}`);
    const join = page.getByTestId("discord-invite-join");
    await expect(join).toContainText("Rustaceans moved from the Discord server Rust club");
    // The ordinary Join button gives way to Connect Discord.
    await expect(page.getByTestId("redeem-invite-link")).toHaveCount(0);
    await page.screenshot({ path: `${SHOTS}/${skin}-invite.png` });

    await page.getByTestId("discord-invite-connect").click();
    await expect.poll(async () => (await opened(page)).length).toBe(1);
    await expect(page.getByTestId("discord-invite-copy-link")).toBeVisible();
    const args = await page.evaluate(() => (window as unknown as { __tauriLastArgs: Record<string, unknown> }).__tauriLastArgs);
    expect((args as Record<string, Record<string, unknown>>).discord_claim_begin).toEqual({ groupId: RUST, inviteToken: TOKEN });
    expect(await claimReturns(page, { discordUserId: "3001", admin: true })).toBe(1);
    // Joined, and in the group.
    await expect(page.getByTestId(`sidebar-row-group-${RUST}`)).toBeVisible();
  });
}

test("without Discord access, Ask an admin sends a join request", async ({ page }) => {
  await boot(page, "modern", { withRustInvite: true });
  await page.getByTestId("menu-item-join").click();
  await page.getByTestId("invite-token-input").fill(TOKEN);
  await page.getByTestId("discord-invite-ask-admin").click();
  await expect(page.getByTestId("discord-invite-asked")).toHaveText("Request sent. An admin will let you in.");
});

for (const skin of SKINS) {
  test(`a message pinned on Discord is pinned here, under its Discord author — ${skin}`, async ({ page }) => {
    await boot(page, skin);
    await page.getByTestId("menu-item-groups").click();
    await page.getByTestId(`group-option-${WORK}`).click();
    await page.getByTestId(`channel-option-${GENERAL}`).click();
    await expect(page.getByTestId("message-list")).toBeVisible();
    await page.getByTestId("channel-pins-trigger").click();
    const row = page.getByTestId("pinned-panel-row");
    await expect(row).toHaveCount(1);
    await expect(page.getByTestId("pinned-panel-author")).toHaveText("Ann");
    await expect(page.getByTestId("pinned-panel-text")).toHaveText("first post on the old server");
    await page.screenshot({ path: `${SHOTS}/${skin}-pinned.png` });
    // The row itself reads as pinned: its menu offers Unpin.
    const ann = page.getByTestId("message-m_ann");
    await ann.hover();
    await ann.getByTestId("message-actions-more").click();
    await expect(page.getByTestId("pin-button")).toContainText(/unpin/i);
  });
}

for (const skin of SKINS) {
  test(`Discord reactions are counts in the same pills as Pollis reactions — ${skin}`, async ({ page }) => {
    await boot(page, skin);
    await page.getByTestId("menu-item-groups").click();
    await page.getByTestId(`group-option-${WORK}`).click();
    await page.getByTestId(`channel-option-${GENERAL}`).click();
    const ann = page.getByTestId("message-m_ann");
    await expect(ann).toBeVisible();
    const pills = ann.getByTestId("reaction-pill");
    await expect(pills).toHaveCount(2);
    await expect(pills.nth(0).getByTestId("reaction-count")).toHaveText("4");
    await expect(pills.nth(1).getByTestId("reaction-count")).toHaveText("2");
    await page.screenshot({ path: `${SHOTS}/${skin}-reactions.png` });
    // Reacting with the same emoji adds to its pill; taking it back leaves Discord's.
    await pills.nth(0).click();
    await expect(pills.nth(0).getByTestId("reaction-count")).toHaveText("5");
    await expect(pills.nth(0)).toHaveAttribute("aria-pressed", "true");
    await pills.nth(0).click();
    await expect(pills.nth(0).getByTestId("reaction-count")).toHaveText("4");
    // A Discord-only pill is a pill like any: a tap adds the member's own reaction.
    await pills.nth(1).click();
    await expect(pills.nth(1).getByTestId("reaction-count")).toHaveText("3");
    // "View reactions" counts Discord's reactors without naming anyone.
    await pills.nth(1).click({ button: "right" });
    await expect(page.getByTestId("reaction-breakdown")).toBeVisible();
    await expect(page.getByTestId("reaction-breakdown-imported")).toHaveText("2 reactions from Discord");
    await expect(page.getByTestId("reaction-breakdown-row")).toHaveCount(1);
  });
}

for (const skin of SKINS) {
  test(`Connected accounts lists the moved groups — ${skin}`, async ({ page }) => {
    await boot(page, skin, { role: "member" });
    await page.getByTestId("breadcrumb-settings-button").click();
    await page.getByTestId("menu-item-connected-accounts").click();
    await expect(page.getByTestId("connected-accounts-page")).toBeVisible();
    const row = page.getByTestId(`connected-group-${WORK}`);
    await expect(row).toContainText("Work");
    await expect(row).toContainText("Moved from Rust club");
    await page.screenshot({ path: `${SHOTS}/${skin}-connected-accounts.png` });
    await page.getByTestId(`connected-group-connect-${WORK}`).click();
    await expect.poll(async () => (await opened(page)).length).toBe(1);
    await expect(page.getByTestId(`connected-group-${WORK}-copy-link`)).toBeVisible();
    await claimReturns(page, { discordUserId: "2004" });
    await expect(page.getByTestId(`connected-group-state-${WORK}`)).toHaveText("Your messages show as yours.");
    await expect(page.getByTestId(`connected-group-connect-${WORK}`)).toHaveCount(0);
  });
}
