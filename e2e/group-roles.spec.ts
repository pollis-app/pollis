// Group roles (#294), desktop: the built-in Admin role (the group's admins) and named sets of a
// group's members that its admins manage.
// The browser mock stands in for pollis-core and the DS (`list_group_roles` … in
// frontend/src/__mocks__/tauri-core.ts); the real rules are proved by `pollis-delivery/tests/group_roles.rs`
// and the flows test `group_roles.rs`. Mobile's half is its own tests.
//
// Covers: the group menu's Roles for an admin (none for a member), the Admin role first; New role
// (the name is normalized, `admin` is refused, who may mention it is a radio list, its first people);
// a role's page: rename, who may mention it, add and remove people, delete confirmed in the page
// column (no dialog); the Admin role's page (no name, no Delete, its people the group's admins, as
// the Members page's toggle sets them); the Members page lists no roles; the mention picker offers a role (with how many people), only admins get one only
// admins may mention; a `@role` the viewer is in draws as their mention; New channel's secret
// member picker chooses a role's people at once, each still theirs to clear.
// Screenshots of the role screens beside the screens they mirror land in `artifacts/group-roles/`.

import { test, expect, type Page } from "./lib/zero-loss";

const SHOTS = "artifacts/group-roles";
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

const ROLES = [
  { id: "t_mods", group_id: GROUP_ID, name: "mods", mentionable: true, discord_role_id: null, member_ids: [ME.id, "u_bo"] },
  { id: "t_staff", group_id: GROUP_ID, name: "staff", mentionable: false, discord_role_id: null, member_ids: ["u_cy"] },
];

interface Boot {
  role?: "admin" | "member";
  roles?: typeof ROLES;
  messages?: Record<string, unknown>[];
  channels?: Record<string, unknown>[];
  skin?: "modern" | "terminal";
}

async function boot(page: Page, { role = "admin", roles = ROLES, messages = [], channels = [], skin = "modern" }: Boot = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: GROUP_ID, name: "Studio", owner_id: "u_bo", created_at: NOW, current_user_role: role }],
    channels: { [GROUP_ID]: [{ id: GENERAL, group_id: GROUP_ID, name: "general" }, ...channels] },
    groupMembers: { [GROUP_ID]: MEMBERS.map((m) => (m.user_id === ME.id ? { ...m, role } : m)) },
    groupRoles: roles,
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

function mockRoles(page: Page) {
  return page.evaluate(() => (window as unknown as { __tauriMock: { groupRoles: typeof ROLES } }).__tauriMock.groupRoles);
}

test("an admin makes a role, renames it, sets who may mention it, adds and removes people, and deletes it", async ({ page }) => {
  await boot(page, { roles: [] });
  await openGroup(page);
  await page.getByTestId("menu-item-roles").click();
  await expect(page.getByTestId("roles-page")).toBeVisible();
  // A group with no roles of its own still has the built-in Admin role.
  await expect(page.getByTestId("role-summary-admin")).toHaveText("1 person · Built in · Only admins can mention");
  await shot(page, "roles-admin-only");

  await page.getByTestId("roles-new").click();
  await expect(page.getByTestId("role-new-form")).toBeVisible();
  // Who may mention it: a vertical radio list, anyone by default.
  await expect(page.getByTestId("role-new-mention-anyone")).toHaveAttribute("aria-checked", "true");
  await page.locator("#role-new-name").fill("Raid Team");
  // Bots are never offered.
  await expect(page.getByTestId("role-new-picker-option-u_bot")).toHaveCount(0);
  await page.getByTestId("role-new-picker-option-u_bo").click();
  await shot(page, "role-new");
  await page.getByTestId("role-new-submit").click();

  // The core's name: lower case, spaces to `-`.
  await expect(page.getByTestId("role-page")).toBeVisible();
  await expect(page.locator("h1")).toContainText("@raid-team — Studio");
  await expect(page.getByTestId("role-members-list")).toContainText("Bo Builder");
  await shot(page, "role-page");

  // Rename: Save only once the name changed; a taken name says so under the field.
  await expect(page.getByTestId("role-rename")).toBeDisabled();
  await page.locator("#role-name").fill("raiders");
  await page.getByTestId("role-rename").click();
  await expect(page.locator("h1")).toContainText("@raiders — Studio");

  // Only admins may mention it: saved at once.
  await page.getByTestId("role-mention-admins").click();
  await expect(page.getByTestId("role-mention-admins")).toHaveAttribute("aria-checked", "true");
  await expect.poll(async () => (await mockRoles(page))[0].mentionable).toBe(false);

  // Add people: the secret channel's picker, without those already in it.
  await page.getByTestId("role-members-add").click();
  await expect(page.getByTestId("role-add-form")).toBeVisible();
  await expect(page.getByTestId("role-add-picker-option-u_bo")).toHaveCount(0);
  await page.getByTestId("role-add-picker-option-u_cy").click();
  await shot(page, "role-add");
  await page.getByTestId("role-add-submit").click();
  await expect(page.getByTestId("role-member-u_cy")).toBeVisible();

  // Remove: in place.
  await page.getByTestId("role-member-remove-u_bo").click();
  await expect(page.getByTestId("role-member-u_bo")).toHaveCount(0);
  await expect.poll(async () => (await mockRoles(page))[0].member_ids).toEqual(["u_cy"]);

  // Delete: confirmed in the page column, never a dialog.
  await page.getByTestId("role-delete").click();
  await expect(page.getByTestId("role-delete-confirm")).toContainText("Delete @raiders?");
  await expect(page.locator("dialog, [role='dialog']")).toHaveCount(0);
  await shot(page, "role-delete-confirm");
  await page.getByTestId("role-delete-confirm-button").click();
  await expect(page.getByTestId("roles-page")).toBeVisible();
  await expect(page.getByTestId("role-row-raiders")).toHaveCount(0);
  await expect(page.getByTestId("role-row-admin")).toBeVisible();
});

test("a name that is taken, reserved or has nothing to keep is refused under the field", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-roles").click();
  await page.getByTestId("roles-new").click();
  await page.locator("#role-new-name").fill("Mods");
  await page.getByTestId("role-new-submit").click();
  await expect(page.getByTestId("role-new-error")).toHaveText("There's already a role with that name.");
  await page.locator("#role-new-name").fill("Admin");
  await page.getByTestId("role-new-submit").click();
  await expect(page.getByTestId("role-new-error")).toContainText("Admin is built in");
  await page.locator("#role-new-name").fill("!!!");
  await page.getByTestId("role-new-submit").click();
  await expect(page.getByTestId("role-new-error")).toHaveText("A role name needs a letter or a number.");
});

test("the roles list shows each role's people and who may mention it, Admin first; the Members page lists no roles", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-roles").click();
  await expect(page.locator("[data-testid^=\"role-row-\"]").first()).toHaveAttribute("data-testid", "role-row-admin");
  await expect(page.getByTestId("role-summary-mods")).toHaveText("2 people");
  await expect(page.getByTestId("role-summary-staff")).toHaveText("1 person · Only admins can mention");
  await shot(page, "roles-list");
  await page.getByTestId("role-row-staff").click();
  await expect(page.getByTestId("role-page")).toBeVisible();
  await expect(page.getByTestId("role-mention-admins")).toHaveAttribute("aria-checked", "true");

  // Roles are managed in one place, the group menu's Roles page.
  await openGroup(page);
  await page.getByTestId("menu-item-members").click();
  await expect(page.getByTestId("members-list")).toBeVisible();
  await expect(page.getByTestId("member-roles-section")).toHaveCount(0);
});

test("a member has no Roles row", async ({ page }) => {
  await boot(page, { role: "member" });
  await openGroup(page);
  await expect(page.getByTestId("menu-item-roles")).toHaveCount(0);
  await page.getByTestId("menu-item-members").click();
  await expect(page.getByTestId("members-list")).toBeVisible();
  await expect(page.getByTestId("member-roles-section")).toHaveCount(0);
});

const composer = (page: Page) => page.getByTestId("message-input");

async function openChannel(page: Page) {
  await openGroup(page);
  await page.getByTestId(`channel-option-${GENERAL}`).click();
  await expect(composer(page)).toBeVisible();
}

test("the mention picker offers a role with its people; only admins get one only admins may mention", async ({ page }) => {
  await boot(page);
  await openChannel(page);
  await composer(page).click();
  await composer(page).pressSequentially("hey @mo");
  await expect(page.getByTestId("mention-option-mods")).toBeVisible();
  await expect(page.getByTestId("mention-option-role-mods")).toHaveText("@mods · 2 people");
  await shot(page, "mention-picker");
  await composer(page).press("Enter");
  await expect(composer(page)).toHaveAttribute("data-value", "hey @mods ");
  // An admin may mention @staff.
  await composer(page).pressSequentially("@st");
  await expect(page.getByTestId("mention-option-staff")).toBeVisible();
});

test("a member is not offered a role only admins may mention", async ({ page }) => {
  await boot(page, { role: "member" });
  await openChannel(page);
  await composer(page).click();
  await composer(page).pressSequentially("hey @st");
  await expect(page.getByTestId("mention-option-staff")).toHaveCount(0);
  // Nor @admin, which only admins may mention until an admin opens it.
  await composer(page).pressSequentially(" @adm");
  await expect(page.getByTestId("mention-option-admin")).toHaveCount(0);
});

test("a @role the viewer is in draws as their mention; another role as anyone's; an unknown one as text", async ({ page }) => {
  await boot(page, {
    messages: [
      { id: "m1", conversation_id: GENERAL, sender_id: "u_bo", sender_username: "bo", ciphertext: "", content: "heads up @mods and @staff, @admin", sent_at: NOW },
      { id: "m2", conversation_id: GENERAL, sender_id: "u_bo", sender_username: "bo", ciphertext: "", content: "ping @nobody", sent_at: NOW },
    ],
  });
  await openChannel(page);
  await expect(page.locator('[data-testid="mention-self"][data-mention="mods"]')).toBeVisible();
  await expect(page.locator('[data-testid="mention-other"][data-mention="staff"]')).toBeVisible();
  // You are an admin: @admin is yours.
  await expect(page.locator('[data-testid="mention-self"][data-mention="admin"]')).toBeVisible();
  await expect(page.locator('[data-mention="nobody"]')).toHaveCount(0);
  await shot(page, "role-mentions");
});

test("New channel's secret member picker chooses a role's people at once, each still theirs to clear", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-create-channel").click();
  await page.getByTestId("create-channel-visibility-secret").click();
  const role = page.getByTestId("create-channel-member-picker-role-mods");
  // You are left out of the picker, so @mods offers Bo alone.
  await expect(page.getByTestId("create-channel-member-picker-roles")).toContainText("@mods · 1 person");
  await role.click();
  const bo = page.getByTestId("create-channel-member-picker-option-u_bo");
  await expect(bo).toHaveAttribute("aria-checked", "true");
  await expect(role).toHaveAttribute("aria-checked", "true");
  await shot(page, "secret-picker-roles");
  // Clearing Bo clears the role's tick; the role again chooses everyone.
  await bo.click();
  await expect(role).toHaveAttribute("aria-checked", "false");
  await page.locator("#create-channel-name").fill("raid-plans");
  await role.click();
  await expect(bo).toHaveAttribute("aria-checked", "true");
  await page.getByTestId("create-channel-submit-button").click();
  await expect(page.getByTestId("channel-header-secret")).toBeVisible();
  const channels = await page.evaluate(
    () => (window as unknown as { __tauriMock: { channels: Record<string, { name: string; members?: { user_id: string }[] }[]> } }).__tauriMock.channels,
  );
  const made = channels[GROUP_ID].find((c) => c.name === "raid-plans");
  expect((made?.members ?? []).map((m) => m.user_id).sort()).toEqual([ME.id, "u_bo"].sort());
});

test("screens the role pages mirror, for side-by-side review", async ({ page }) => {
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

test("the built-in Admin role: its page has no name or Delete, and its people are the group's admins", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-roles").click();
  await page.getByTestId("role-row-admin").click();
  await expect(page.getByTestId("role-page")).toBeVisible();
  await expect(page.locator("h1")).toContainText("@admin — Studio");
  await expect(page.getByTestId("role-members-section")).toContainText("Admins manage the group");
  await expect(page.getByTestId("role-name-section")).toHaveCount(0);
  await expect(page.getByTestId("role-delete-section")).toHaveCount(0);
  // No Remove on yourself, as the Members page has no role control for you.
  await expect(page.getByTestId(`role-member-${ME.id}`)).toBeVisible();
  await expect(page.getByTestId(`role-member-remove-${ME.id}`)).toHaveCount(0);
  await expect(page.getByTestId("role-mention-admins")).toHaveAttribute("aria-checked", "true");
  await shot(page, "role-admin");

  // Add Bo: he is an admin, as the Members page then shows.
  await page.getByTestId("role-members-add").click();
  await expect(page.getByTestId("role-add-picker-option-u_bot")).toHaveCount(0);
  await page.getByTestId("role-add-picker-option-u_bo").click();
  await page.getByTestId("role-add-submit").click();
  await expect(page.getByTestId("role-member-u_bo")).toBeVisible();
  const roleOf = (id: string) =>
    page.evaluate(
      (who) =>
        (window as unknown as { __tauriMock: { groupMembers: Record<string, { user_id: string; role: string }[]> } }).__tauriMock.groupMembers[
          "g_studio"
        ].find((m) => m.user_id === who)?.role,
      id,
    );
  await expect.poll(() => roleOf("u_bo")).toBe("admin");
  // Remove him: a member again.
  await page.getByTestId("role-member-remove-u_bo").click();
  await expect(page.getByTestId("role-member-u_bo")).toHaveCount(0);
  await expect.poll(() => roleOf("u_bo")).toBe("member");

  // Who may mention @admin changes like any role's.
  await page.getByTestId("role-mention-anyone").click();
  await expect
    .poll(() =>
      page.evaluate(() => (window as unknown as { __tauriMock: { adminRoleMentionable: Record<string, boolean> } }).__tauriMock.adminRoleMentionable["g_studio"]),
    )
    .toBe(true);
});
