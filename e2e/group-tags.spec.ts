// Group tags (#294), desktop: named subsets of a group's members that its admins manage.
// The browser mock stands in for pollis-core and the DS (`list_group_tags` … in
// frontend/src/__mocks__/tauri-core.ts); the real rules are proved by `pollis-delivery/tests/group_tags.rs`
// and the flows test `group_tags.rs`. Mobile's half is its own tests.
//
// Covers: Group settings → Tags for an admin (none for a member); New tag (the name is normalized,
// who may mention it is a radio list, its first people); a tag's page: rename, who may mention it,
// add and remove people, delete confirmed in the page column (no dialog); the Members page lists
// the tags; the mention picker offers a tag (with how many people), only admins get one only
// admins may mention; a `@tag` the viewer is in draws as their mention; New channel's secret
// member picker chooses a tag's people at once, each still theirs to clear.
// Screenshots of the tag screens beside the screens they mirror land in `artifacts/group-tags/`.

import { test, expect, type Page } from "./lib/zero-loss";

const SHOTS = "artifacts/group-tags";
const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_studio";
const GENERAL = "c_general";
const NOW = "2026-12-01T09:00:00.000Z";

const MEMBERS = [
  { user_id: ME.id, username: "mia", role: "admin", joined_at: NOW },
  { user_id: "u_bo", username: "bo", display_name: "Bo Builder", role: "member", joined_at: NOW },
  { user_id: "u_cy", username: "cy", role: "member", joined_at: NOW },
  { user_id: "u_dee", username: "dee", role: "member", joined_at: NOW },
  { user_id: "u_bot", username: "helper", role: "member", joined_at: NOW, is_bot: true },
];

const TAGS = [
  { id: "t_mods", group_id: GROUP_ID, name: "mods", mentionable: true, discord_role_id: null, member_ids: [ME.id, "u_bo"] },
  { id: "t_staff", group_id: GROUP_ID, name: "staff", mentionable: false, discord_role_id: null, member_ids: ["u_cy"] },
];

interface Boot {
  role?: "admin" | "member";
  tags?: typeof TAGS;
  messages?: Record<string, unknown>[];
  channels?: Record<string, unknown>[];
  skin?: "modern" | "terminal";
}

async function boot(page: Page, { role = "admin", tags = TAGS, messages = [], channels = [], skin = "modern" }: Boot = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: GROUP_ID, name: "Studio", owner_id: "u_bo", created_at: NOW, current_user_role: role }],
    channels: { [GROUP_ID]: [{ id: GENERAL, group_id: GROUP_ID, name: "general" }, ...channels] },
    groupMembers: { [GROUP_ID]: MEMBERS.map((m) => (m.user_id === ME.id ? { ...m, role } : m)) },
    groupTags: tags,
    messages: { [GENERAL]: messages },
    dmChannels: [],
    customEmoji: [],
    preferences: { skin },
  });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

/** The group's page, from the sidebar (there from any page). */
async function openGroup(page: Page) {
  await page.getByTestId(`sidebar-row-group-${GROUP_ID}`).click();
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
}

async function shot(page: Page, name: string) {
  // Finished, so a list that fades in on arrival is drawn as it settles.
  await page.screenshot({ path: `${SHOTS}/desktop-${name}.png`, fullPage: true, animations: "disabled" });
}

function mockTags(page: Page) {
  return page.evaluate(() => (window as unknown as { __tauriMock: { groupTags: typeof TAGS } }).__tauriMock.groupTags);
}

test("an admin makes a tag, renames it, sets who may mention it, adds and removes people, and deletes it", async ({ page }) => {
  await boot(page, { tags: [] });
  await openGroup(page);
  await page.getByTestId("menu-item-tags").click();
  await expect(page.getByTestId("tags-page")).toBeVisible();
  await expect(page.getByTestId("tags-page")).toContainText("No tags yet.");
  await shot(page, "tags-empty");

  await page.getByTestId("tags-new").click();
  await expect(page.getByTestId("tag-new-form")).toBeVisible();
  // Who may mention it: a vertical radio list, anyone by default.
  await expect(page.getByTestId("tag-new-mention-anyone")).toHaveAttribute("aria-checked", "true");
  await page.locator("#tag-new-name").fill("Raid Team");
  // Bots are never offered.
  await expect(page.getByTestId("tag-new-picker-option-u_bot")).toHaveCount(0);
  await page.getByTestId("tag-new-picker-option-u_bo").click();
  await shot(page, "tag-new");
  await page.getByTestId("tag-new-submit").click();

  // The core's name: lower case, spaces to `-`.
  await expect(page.getByTestId("tag-page")).toBeVisible();
  await expect(page.locator("h1")).toContainText("@raid-team — Studio");
  await expect(page.getByTestId("tag-members-list")).toContainText("Bo Builder");
  await shot(page, "tag-page");

  // Rename: Save only once the name changed; a taken name says so under the field.
  await expect(page.getByTestId("tag-rename")).toBeDisabled();
  await page.locator("#tag-name").fill("raiders");
  await page.getByTestId("tag-rename").click();
  await expect(page.locator("h1")).toContainText("@raiders — Studio");

  // Only admins may mention it: saved at once.
  await page.getByTestId("tag-mention-admins").click();
  await expect(page.getByTestId("tag-mention-admins")).toHaveAttribute("aria-checked", "true");
  await expect.poll(async () => (await mockTags(page))[0].mentionable).toBe(false);

  // Add people: the secret channel's picker, without those already in it.
  await page.getByTestId("tag-members-add").click();
  await expect(page.getByTestId("tag-add-form")).toBeVisible();
  await expect(page.getByTestId("tag-add-picker-option-u_bo")).toHaveCount(0);
  await page.getByTestId("tag-add-picker-option-u_cy").click();
  await shot(page, "tag-add");
  await page.getByTestId("tag-add-submit").click();
  await expect(page.getByTestId("tag-member-u_cy")).toBeVisible();

  // Remove: in place.
  await page.getByTestId("tag-member-remove-u_bo").click();
  await expect(page.getByTestId("tag-member-u_bo")).toHaveCount(0);
  await expect.poll(async () => (await mockTags(page))[0].member_ids).toEqual(["u_cy"]);

  // Delete: confirmed in the page column, never a dialog.
  await page.getByTestId("tag-delete").click();
  await expect(page.getByTestId("tag-delete-confirm")).toContainText("Delete @raiders?");
  await expect(page.locator("dialog, [role='dialog']")).toHaveCount(0);
  await shot(page, "tag-delete-confirm");
  await page.getByTestId("tag-delete-confirm-button").click();
  await expect(page.getByTestId("tags-page")).toBeVisible();
  await expect(page.getByTestId("tags-page")).toContainText("No tags yet.");
});

test("a name that is taken or has nothing to keep is refused under the field", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-tags").click();
  await page.getByTestId("tags-new").click();
  await page.locator("#tag-new-name").fill("Mods");
  await page.getByTestId("tag-new-submit").click();
  await expect(page.getByTestId("tag-new-error")).toHaveText("There's already a tag with that name.");
  await page.locator("#tag-new-name").fill("!!!");
  await page.getByTestId("tag-new-submit").click();
  await expect(page.getByTestId("tag-new-error")).toHaveText("A tag name needs a letter or a number.");
});

test("the tags list shows each tag's people and who may mention it; the Members page lists no tags", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-tags").click();
  await expect(page.getByTestId("tag-summary-mods")).toHaveText("2 people");
  await expect(page.getByTestId("tag-summary-staff")).toHaveText("1 person · Only admins can mention");
  await shot(page, "tags-list");
  await page.getByTestId("tag-row-staff").click();
  await expect(page.getByTestId("tag-page")).toBeVisible();
  await expect(page.getByTestId("tag-mention-admins")).toHaveAttribute("aria-checked", "true");

  // Tags are managed in one place, the group menu's Tags page.
  await openGroup(page);
  await page.getByTestId("menu-item-members").click();
  await expect(page.getByTestId("members-list")).toBeVisible();
  await expect(page.getByTestId("member-tags-section")).toHaveCount(0);
});

test("a member has no Tags row", async ({ page }) => {
  await boot(page, { role: "member" });
  await openGroup(page);
  await expect(page.getByTestId("menu-item-tags")).toHaveCount(0);
  await page.getByTestId("menu-item-members").click();
  await expect(page.getByTestId("members-list")).toBeVisible();
  await expect(page.getByTestId("member-tags-section")).toHaveCount(0);
});

const composer = (page: Page) => page.getByTestId("message-input");

async function openChannel(page: Page) {
  await openGroup(page);
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await expect(composer(page)).toBeVisible();
}

test("the mention picker offers a tag with its people; only admins get one only admins may mention", async ({ page }) => {
  await boot(page);
  await openChannel(page);
  await composer(page).click();
  await composer(page).pressSequentially("hey @mo");
  await expect(page.getByTestId("mention-option-mods")).toBeVisible();
  await expect(page.getByTestId("mention-option-tag-mods")).toHaveText("@mods · 2 people");
  await shot(page, "mention-picker");
  await composer(page).press("Enter");
  await expect(composer(page)).toHaveAttribute("data-value", "hey @mods ");
  // An admin may mention @staff.
  await composer(page).pressSequentially("@st");
  await expect(page.getByTestId("mention-option-staff")).toBeVisible();
});

test("a member is not offered a tag only admins may mention", async ({ page }) => {
  await boot(page, { role: "member" });
  await openChannel(page);
  await composer(page).click();
  await composer(page).pressSequentially("hey @st");
  await expect(page.getByTestId("mention-option-staff")).toHaveCount(0);
});

test("a @tag the viewer is in draws as their mention; another tag as anyone's; an unknown one as text", async ({ page }) => {
  await boot(page, {
    messages: [
      { id: "m1", conversation_id: GENERAL, sender_id: "u_bo", sender_username: "bo", ciphertext: "", content: "heads up @mods and @staff", sent_at: NOW },
      { id: "m2", conversation_id: GENERAL, sender_id: "u_bo", sender_username: "bo", ciphertext: "", content: "ping @nobody", sent_at: NOW },
    ],
  });
  await openChannel(page);
  await expect(page.locator('[data-testid="mention-self"][data-mention="mods"]')).toBeVisible();
  await expect(page.locator('[data-testid="mention-other"][data-mention="staff"]')).toBeVisible();
  await expect(page.locator('[data-mention="nobody"]')).toHaveCount(0);
  await shot(page, "tag-mentions");
});

test("New channel's secret member picker chooses a tag's people at once, each still theirs to clear", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-create-channel").click();
  await page.getByTestId("create-channel-visibility-secret").click();
  const tag = page.getByTestId("create-channel-member-picker-tag-mods");
  // You are left out of the picker, so @mods offers Bo alone.
  await expect(page.getByTestId("create-channel-member-picker-tags")).toContainText("@mods · 1 person");
  await tag.click();
  const bo = page.getByTestId("create-channel-member-picker-option-u_bo");
  await expect(bo).toHaveAttribute("aria-checked", "true");
  await expect(tag).toHaveAttribute("aria-checked", "true");
  await shot(page, "secret-picker-tags");
  // Clearing Bo clears the tag's tick; the tag again chooses everyone.
  await bo.click();
  await expect(tag).toHaveAttribute("aria-checked", "false");
  await page.locator("#create-channel-name").fill("raid-plans");
  await tag.click();
  await expect(bo).toHaveAttribute("aria-checked", "true");
  await page.getByTestId("create-channel-submit-button").click();
  await expect(page.getByTestId("channel-header-secret")).toBeVisible();
  const channels = await page.evaluate(
    () => (window as unknown as { __tauriMock: { channels: Record<string, { name: string; members?: { user_id: string }[] }[]> } }).__tauriMock.channels,
  );
  const made = channels[GROUP_ID].find((c) => c.name === "raid-plans");
  expect((made?.members ?? []).map((m) => m.user_id).sort()).toEqual([ME.id, "u_bo"].sort());
});

test("screens the tag pages mirror, for side-by-side review", async ({ page }) => {
  await boot(page, {
    channels: [{ id: "c_s1", group_id: GROUP_ID, name: "hush", visibility: "secret", members: [{ user_id: ME.id, added_by: ME.id, added_at: NOW }, { user_id: "u_bo", added_by: ME.id, added_at: NOW }] }],
  });
  await openGroup(page);
  await page.getByTestId("menu-item-bots").click();
  await expect(page.getByTestId("bots-page")).toBeVisible();
  await shot(page, "existing-bots");
  await openGroup(page);
  await page.getByTestId("menu-item-members").click();
  await expect(page.getByTestId("members-list")).toBeVisible();
  await shot(page, "existing-members");
  await openGroup(page);
  await page.getByTestId("menu-item-group-emoji").click();
  await shot(page, "existing-emoji");
  await openGroup(page);
  await page.getByTestId("channel-option-c_s1").click();
  await page.getByTestId("secret-channel-members-trigger").click();
  await expect(page.getByTestId("secret-members-page")).toBeVisible();
  await expect(page.getByTestId("secret-members-list")).toBeVisible();
  await shot(page, "existing-secret-members");
  await page.getByTestId("secret-members-add").click();
  await expect(page.getByTestId("secret-add-form")).toBeVisible();
  await shot(page, "existing-secret-add");
});
