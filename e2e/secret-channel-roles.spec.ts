// Secret channels that follow a role (#2581), desktop. The browser mock stands in for pollis-core
// and the DS (`syncRoleChannels`, `set_secret_channel_roles` in frontend/src/__mocks__/tauri-core.ts);
// the real rules are proved by `pollis-delivery/tests/secret_channels.rs` (the migration's
// triggers, the endpoint) and the flows test `secret_channels.rs` (MLS joins and removals).
// Mobile's half is Maestro `flows/secret-channel-roles.yaml`.
//
// Covers: New channel gives a secret channel to roles (the picker's role rows), whose people show
// as chosen; the Members page says who is there through a role and lists the channel's roles; an
// admin takes a role off (its people leave, a direct member stays); Add people or roles gives it
// to another role; someone a role keeps in it is told why instead of offered Leave; a role change
// elsewhere reaches the page; a member who is not an admin sees the roles but no Remove.
// With ROLE_SHOTS_DIR set, the screens and the existing ones they mirror are saved there.

import { test, expect, type Page } from "./lib/zero-loss";

const SHOTS = process.env.ROLE_SHOTS_DIR;
const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_studio";
const NOW = "2026-12-01T09:00:00.000Z";

const MEMBERS = [
  { user_id: ME.id, username: "mia", role: "admin", joined_at: NOW },
  { user_id: "u_bo", username: "bo", display_name: "Bo Builder", role: "member", joined_at: NOW },
  { user_id: "u_cy", username: "cy", role: "member", joined_at: NOW },
  { user_id: "u_dee", username: "dee", role: "member", joined_at: NOW },
];

const ROLES = [
  { id: "t_mods", group_id: GROUP_ID, name: "mods", mentionable: true, discord_role_id: null, member_ids: ["u_cy"] },
  { id: "t_raid", group_id: GROUP_ID, name: "raid", mentionable: true, discord_role_id: null, member_ids: ["u_dee"] },
];

const member = (user_id: string, direct = true) => ({ user_id, added_by: ME.id, added_at: NOW, direct });

async function boot(page: Page, { role = "admin", channels = [] as Record<string, unknown>[], roles = ROLES } = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: GROUP_ID, name: "Studio", owner_id: ME.id, created_at: NOW, current_user_role: role }],
    channels: { [GROUP_ID]: [{ id: "c_general", group_id: GROUP_ID, name: "general" }, ...channels] },
    groupMembers: { [GROUP_ID]: MEMBERS.map((m) => (m.user_id === ME.id ? { ...m, role } : m)) },
    groupRoles: roles,
    preferences: { skin: "modern" },
  });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function openGroup(page: Page) {
  await page.getByTestId(`sidebar-row-group-${GROUP_ID}`).click();
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
}

async function shot(page: Page, name: string) {
  if (SHOTS) {
    await page.screenshot({ path: `${SHOTS}/desktop-${name}.png`, fullPage: true, animations: "disabled" });
  }
}

/** A secret channel `c_mods` given to @mods: you and Bo directly, Cy through the role. */
const MODS_ROOM = {
  id: "c_mods",
  group_id: GROUP_ID,
  name: "mod-room",
  visibility: "secret",
  members: [member(ME.id), member("u_bo"), member("u_cy", false)],
  role_ids: ["t_mods"],
};

async function openMembers(page: Page) {
  await openGroup(page);
  await page.getByTestId("channel-option-c_mods").click();
  await page.getByTestId("secret-channel-members-trigger").click();
  await expect(page.getByTestId("secret-members-list")).toBeVisible();
}

function mockChannel(page: Page, id: string) {
  return page.evaluate(
    (cid) => {
      const mock = (window as unknown as { __tauriMock: { channels: Record<string, { id: string; role_ids?: string[]; members?: { user_id: string; direct?: boolean }[] }[]> } }).__tauriMock;
      return Object.values(mock.channels).flat().find((c) => c.id === cid) ?? null;
    },
    id,
  );
}

test("New channel gives a secret channel to a role: its people show as chosen and start in it", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-create-channel").click();
  await page.getByTestId("create-channel-visibility-secret").click();
  // One heading and one line on roles over one list, the roles first (#2580).
  const members = page.getByTestId("create-channel-members");
  await expect(members).toContainText("You're in it. A role adds everyone with it, now and later.");
  await expect(members.locator("p.font-medium")).toHaveCount(1);
  const rows = page.getByTestId("create-channel-member-picker").getByRole("checkbox");
  await expect(rows.first()).toHaveAttribute("data-testid", "create-channel-member-picker-role-admin");
  // The built-in Admin role is offered too, first.
  await expect(page.getByTestId("create-channel-member-picker-role-admin")).toBeVisible();
  const mods = page.getByTestId("create-channel-member-picker-role-mods");
  await expect(mods).toHaveAttribute("aria-checked", "false");
  await mods.click();
  await expect(mods).toHaveAttribute("aria-checked", "true");
  // Cy has @mods: chosen, and only the role changes that.
  const cy = page.getByTestId("create-channel-member-picker-option-u_cy");
  await expect(cy).toHaveAttribute("aria-checked", "true");
  // Named by the role that brings them in, as on the Members page.
  await expect(cy).toContainText("In through @mods");
  // Only the role changes that: the row is picked and cannot be tapped.
  await expect(cy).toBeDisabled();
  await expect(cy).toHaveAttribute("aria-checked", "true");
  await page.getByTestId("create-channel-member-picker-option-u_bo").click();
  await page.locator("#create-channel-name").fill("mod-room");
  await page.getByTestId("create-channel-member-picker").scrollIntoViewIfNeeded();
  await shot(page, "new-channel-roles");
  await page.getByTestId("create-channel-submit-button").click();
  await expect(page.getByTestId("channel-header-secret")).toBeVisible();

  await page.getByTestId("secret-channel-members-trigger").click();
  await expect(page.getByTestId("secret-members-list").locator("li")).toHaveCount(3);
  await expect(page.getByTestId("secret-member-u_cy-note")).toHaveText("In through @mods");
  await expect(page.getByTestId("secret-member-u_bo-note")).toHaveCount(0);
  await expect(page.getByTestId("secret-role-mods")).toBeVisible();
});

test("the Members page says who is there through a role, and taking the role off keeps direct members", async ({ page }) => {
  await boot(page, { channels: [MODS_ROOM] });
  await openMembers(page);
  await expect(page.getByTestId("secret-member-u_cy-note")).toHaveText("In through @mods");
  const section = page.getByTestId("secret-roles-section");
  await expect(section).toContainText(
    "People with these roles are in this channel, and leave if the role is taken away. People you added directly stay.",
  );
  await expect(page.getByTestId("secret-role-mods")).toContainText("@mods");
  await expect(page.getByTestId("secret-role-mods")).toContainText("1 person");
  await expect(page.getByTestId("secret-members-add")).toHaveText("Add people or roles");
  await shot(page, "members-roles");

  await page.getByTestId("secret-role-remove-mods").click();
  await expect(page.getByTestId("secret-roles-empty")).toBeVisible();
  await expect(page.getByTestId("secret-member-u_cy")).toHaveCount(0);
  await expect(page.getByTestId("secret-member-u_bo")).toBeVisible();
  const channel = await mockChannel(page, "c_mods");
  expect(channel?.role_ids).toEqual([]);
  expect((channel?.members ?? []).map((m) => m.user_id).sort()).toEqual([ME.id, "u_bo"].sort());
  await shot(page, "members-no-roles");
});

test("Add people or roles gives the channel to another role", async ({ page }) => {
  await boot(page, { channels: [MODS_ROOM] });
  await openMembers(page);
  await page.getByTestId("secret-members-add").click();
  await expect(page.getByTestId("secret-add-form")).toBeVisible();
  // @mods is already its role: not offered again.
  await expect(page.getByTestId("secret-add-picker-role-mods")).toHaveCount(0);
  await page.getByTestId("secret-add-picker-role-raid").click();
  await expect(page.getByTestId("secret-add-picker-option-u_dee")).toHaveAttribute("aria-checked", "true");
  await shot(page, "add-people-or-roles");
  await page.getByTestId("secret-add-submit").click();
  await expect(page.getByTestId("secret-members-list")).toBeVisible();
  await expect(page.getByTestId("secret-role-raid")).toBeVisible();
  await expect(page.getByTestId("secret-member-u_dee-note")).toHaveText("In through @raid");
});

test("someone a role keeps in it is told why instead of offered Leave; a member sees roles but no Remove", async ({ page }) => {
  await boot(page, {
    role: "member",
    channels: [{ ...MODS_ROOM, members: [member(ME.id, false), member("u_bo")], role_ids: ["t_mods"] }],
    roles: [{ ...ROLES[0], member_ids: [ME.id] }, ROLES[1]],
  });
  await openMembers(page);
  await expect(page.getByTestId("secret-leave-through-role")).toHaveText(
    "You're in this channel through @mods. An admin can take you out of the role.",
  );
  await expect(page.getByTestId("secret-leave-button")).toHaveCount(0);
  await expect(page.getByTestId("secret-role-mods")).toBeVisible();
  await expect(page.getByTestId("secret-role-remove-mods")).toHaveCount(0);
  await expect(page.getByTestId("secret-members-add")).toHaveText("Add people");
  await shot(page, "members-through-role");
});

test("a role change elsewhere reaches the open Members page", async ({ page }) => {
  await boot(page, { channels: [MODS_ROOM] });
  await openMembers(page);
  await expect(page.getByTestId("secret-member-u_dee")).toHaveCount(0);
  // An admin gives Dee @mods on another device: the DS moves the roster and wakes the channel's
  // room (`membership_changed`), which refetches the list. No reload, no timer.
  await page.evaluate(() => {
    const w = window as unknown as {
      __tauriMock: {
        groupRoles: { id: string; member_ids: string[] }[];
        channels: Record<string, { id: string; members?: Record<string, unknown>[] }[]>;
      };
      __emitRealtimeEvent: (e: unknown) => number;
    };
    w.__tauriMock.groupRoles.find((r) => r.id === "t_mods")!.member_ids.push("u_dee");
    const channel = w.__tauriMock.channels.g_studio.find((c) => c.id === "c_mods")!;
    channel.members = [...(channel.members ?? []), { user_id: "u_dee", added_by: "u_me", added_at: new Date().toISOString(), direct: false }];
    w.__emitRealtimeEvent({ type: "membership_changed", conversation_id: "c_mods" });
  });
  await expect(page.getByTestId("secret-member-u_dee-note")).toHaveText("In through @mods");
});

test("the screens these mirror, for side-by-side review", async ({ page }) => {
  test.skip(!SHOTS, "screenshots only");
  await boot(page, { channels: [{ ...MODS_ROOM, role_ids: [], members: [member(ME.id), member("u_bo")] }] });
  await openGroup(page);
  await page.getByTestId("menu-item-roles").click();
  await page.getByTestId("role-row-mods").click();
  await expect(page.getByTestId("role-page")).toBeVisible();
  await shot(page, "existing-role-page");
  await openMembers(page);
  await shot(page, "existing-secret-members");
});
