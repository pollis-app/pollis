// Secret channels (#2555), desktop: channels of a group only their own members see or read.
// The browser mock stands in for pollis-core and the DS (`visibleChannels`, `hiddenSecretChannels`,
// `refuseNeedsUpdate` in frontend/src/__mocks__/tauri-core.ts); the real rules are proved by the
// flows test `secret_channels.rs` and `pollis-delivery/tests/secret_channels.rs`. Mobile's half is
// Maestro `flows/secret-channels*.yaml`.
//
// Covers: the create screen's Public / Secret radio list and its copy, picking members; the lock in
// the sidebar, the group menu and the header; the member page (list, add, leave, last one out
// deletes it); a member who isn't in one never sees it; an admin's count and delete; the
// needs-update refusal; anyone (not only an admin) may make a secret channel.

import { test, expect, type Page } from "./lib/zero-loss";

const SHOTS = process.env.SECRET_SHOTS_DIR;
const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_studio";
const NOW = "2026-12-01T09:00:00.000Z";

const MEMBERS = [
  { user_id: ME.id, username: "mia", role: "admin", joined_at: NOW },
  { user_id: "u_bo", username: "bo", display_name: "Bo Builder", role: "member", joined_at: NOW },
  { user_id: "u_cy", username: "cy", role: "member", joined_at: NOW },
  { user_id: "u_dee", username: "dee", role: "member", joined_at: NOW },
  { user_id: "u_bot", username: "helper", role: "member", joined_at: NOW, is_bot: true },
];

interface Boot {
  role?: "admin" | "member";
  channels?: Record<string, unknown>[];
  needsUpdate?: string[];
}

async function boot(page: Page, { role = "admin", channels = [], needsUpdate = [] }: Boot = {}) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: GROUP_ID, name: "Studio", owner_id: "u_bo", created_at: NOW, current_user_role: role }],
    channels: {
      [GROUP_ID]: [{ id: "c_general", group_id: GROUP_ID, name: "general" }, ...channels],
    },
    groupMembers: {
      [GROUP_ID]: MEMBERS.map((m) => (m.user_id === ME.id ? { ...m, role } : m)),
    },
    needsUpdate,
    preferences: { skin: "modern" },
  });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function openGroup(page: Page) {
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${GROUP_ID}`).click();
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
}

async function shot(page: Page, name: string) {
  if (SHOTS) {
    await page.screenshot({ path: `${SHOTS}/desktop-${name}.png`, fullPage: true });
  }
}

const member = (user_id: string) => ({ user_id, added_by: ME.id, added_at: NOW });

test("create a secret channel with a member: the screen says who can see it, and it wears a lock", async ({ page }) => {
  await boot(page);
  await openGroup(page);
  await page.getByTestId("menu-item-create-channel").click();
  await expect(page.getByTestId("create-channel-form")).toBeVisible();

  // A vertical radio list, Public first and chosen for an admin, with the plain copy.
  const list = page.getByTestId("create-channel-visibility");
  await expect(list.getByRole("radio")).toHaveCount(2);
  await expect(page.getByTestId("create-channel-visibility-public")).toHaveAttribute("aria-checked", "true");
  await expect(page.getByTestId("create-channel-visibility-public")).toContainText("Everyone in Studio can see and read it.");
  await expect(page.getByTestId("create-channel-visibility-secret")).toContainText(
    "Only the people you add, on their own or through a role, can see or read it. Others in the group, admins included, won't see it.",
  );
  await expect(page.getByTestId("create-channel-visibility-fixed")).toHaveText("You can't change this later.");
  const [pub, sec] = [
    await page.getByTestId("create-channel-visibility-public").boundingBox(),
    await page.getByTestId("create-channel-visibility-secret").boundingBox(),
  ];
  expect(pub && sec && sec.y > pub.y + pub.height - 1 && Math.abs(sec.x - pub.x) < 1).toBe(true);
  // No member picker for a public channel.
  await expect(page.getByTestId("create-channel-members")).toHaveCount(0);

  await page.getByTestId("create-channel-visibility-secret").click();
  await expect(page.getByTestId("create-channel-visibility-secret")).toHaveAttribute("aria-checked", "true");
  // The group's people, never you or a bot, by the name shown.
  const picker = page.getByTestId("create-channel-member-picker");
  // People only: an admin also gets the role rows above them (#2581).
  await expect(picker.locator('[data-testid^="create-channel-member-picker-option-"]')).toHaveCount(3);
  await expect(page.getByTestId("create-channel-member-picker-option-u_me")).toHaveCount(0);
  await expect(page.getByTestId("create-channel-member-picker-option-u_bot")).toHaveCount(0);
  await expect(page.getByTestId("create-channel-member-picker-option-u_bo")).toContainText("Bo Builder");
  await expect(page.getByTestId("create-channel-member-picker-option-u_bo")).toContainText("@bo");
  await page.getByTestId("create-channel-member-picker-option-u_bo").click();
  await expect(page.getByTestId("create-channel-member-picker-option-u_bo")).toHaveAttribute("aria-checked", "true");

  await page.locator("#create-channel-name").fill("plans");
  await shot(page, "create-secret");
  await page.getByTestId("create-channel-submit-button").click();
  await expect(page.getByTestId("create-channel-form")).toHaveCount(0);

  // It opens, and shows its lock in the header and the sidebar.
  await expect(page.getByTestId("channel-header-secret")).toBeVisible();
  const row = page.locator('[data-testid^="sidebar-row-channel-"]', { hasText: "plans" });
  await expect(row).toBeVisible();
  await expect(row.locator('[data-testid^="sidebar-channel-secret-"]')).toBeVisible();
  await shot(page, "secret-channel");

  // Bo is in it, with you.
  await page.getByTestId("secret-channel-members-trigger").click();
  await expect(page.getByTestId("secret-members-list").locator("li")).toHaveCount(2);
  await expect(page.getByTestId("secret-member-u_bo")).toContainText("Bo Builder");
  await expect(page.getByTestId("secret-member-u_me")).toContainText("(you)");
});

test("the member page lists who is in it, adds someone, and leaving takes you out of it", async ({ page }) => {
  await boot(page, {
    channels: [{ id: "c_plans", group_id: GROUP_ID, name: "plans", visibility: "secret", members: [member(ME.id), member("u_bo")] }],
  });
  await openGroup(page);
  // The group menu shows the lock too.
  await expect(page.getByTestId("channel-option-secret-c_plans")).toBeAttached();
  await page.getByTestId("channel-option-c_plans").click();
  await page.getByTestId("secret-channel-members-trigger").click();
  await expect(page.getByTestId("secret-members-page")).toBeVisible();
  await expect(page.getByTestId("secret-members-list").locator("li")).toHaveCount(2);
  await shot(page, "secret-members");

  // Add people: only who isn't in it yet, and never a bot.
  await page.getByTestId("secret-members-add").click();
  await expect(page.getByTestId("secret-add-form")).toBeVisible();
  await expect(page.getByTestId("secret-add-submit")).toBeDisabled();
  const picker = page.getByTestId("secret-add-picker");
  await expect(picker.locator('[data-testid^="secret-add-picker-option-"]')).toHaveCount(2);
  await expect(page.getByTestId("secret-add-picker-option-u_bo")).toHaveCount(0);
  await page.getByTestId("secret-add-picker-option-u_cy").click();
  await shot(page, "secret-add");
  await page.getByTestId("secret-add-submit").click();
  await expect(page.getByTestId("secret-members-page")).toBeVisible();
  await expect(page.getByTestId("secret-member-u_cy")).toBeVisible();
  await expect(page.getByTestId("secret-members-list").locator("li")).toHaveCount(3);

  // Leave: a confirmation in place, Cancel focused, then out of the channel.
  await page.getByTestId("secret-leave-button").click();
  const confirm = page.getByTestId("secret-leave-confirm");
  await expect(confirm).toContainText("Leave plans?");
  await expect(confirm).toContainText("You'll stop seeing it. Someone still in it can add you back.");
  await expect(page.getByTestId("secret-leave-cancel")).toBeFocused();
  await shot(page, "secret-leave");
  await page.getByTestId("secret-leave-confirm-button").click();
  await expect(page.getByTestId("secret-members-page")).toHaveCount(0);
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
  await expect(page.getByTestId("channel-option-c_plans")).toHaveCount(0);
  await expect(page.locator('[data-testid="sidebar-row-channel-c_plans"]')).toHaveCount(0);
});

test("the last one out is told leaving deletes the channel and its history, and it is gone", async ({ page }) => {
  await boot(page, {
    role: "member",
    channels: [{ id: "c_solo", group_id: GROUP_ID, name: "solo", visibility: "secret", members: [member(ME.id)] }],
  });
  await openGroup(page);
  await page.getByTestId("channel-option-c_solo").click();
  await page.getByTestId("secret-channel-members-trigger").click();
  await page.getByTestId("secret-leave-button").click();
  await expect(page.getByTestId("secret-leave-confirm")).toContainText(
    "You're the last one in it, so leaving deletes the channel and its history.",
  );
  await expect(page.getByTestId("secret-leave-confirm-button")).toHaveText("Leave and delete");
  await shot(page, "secret-leave-last");
  await page.getByTestId("secret-leave-confirm-button").click();
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
  await expect(page.getByTestId("channel-option-c_solo")).toHaveCount(0);
  // Deleted outright, not merely hidden: the mock DS no longer holds it.
  const left = await page.evaluate(
    (groupId) =>
      ((window as unknown as { __tauriMock: { channels: Record<string, { id: string }[]> } }).__tauriMock.channels[groupId] ?? []).map(
        (c) => c.id,
      ),
    GROUP_ID,
  );
  expect(left).toEqual(["c_general"]);
});

test("someone not in a secret channel never sees it, and a member who isn't an admin sees no count", async ({ page }) => {
  await boot(page, {
    role: "member",
    channels: [{ id: "c_hidden", group_id: GROUP_ID, name: "hidden-plans", visibility: "secret", members: [member("u_bo")] }],
  });
  await openGroup(page);
  await expect(page.getByTestId("channel-option-c_general")).toBeVisible();
  await expect(page.getByTestId("channel-option-c_hidden")).toHaveCount(0);
  await expect(page.locator('[data-testid="sidebar-row-channel-c_hidden"]')).toHaveCount(0);
  await expect(page.getByText("hidden-plans")).toHaveCount(0);
  await expect(page.getByTestId("menu-item-secret-channels")).toHaveCount(0);
});

test("anyone in the group may make a secret channel; a public one stays an admin's", async ({ page }) => {
  await boot(page, { role: "member" });
  await openGroup(page);
  await page.getByTestId("menu-item-create-channel").click();
  await expect(page.getByTestId("create-channel-visibility-secret")).toHaveAttribute("aria-checked", "true");
  await expect(page.getByTestId("create-channel-visibility-public")).toBeDisabled();
  await expect(page.getByTestId("create-channel-visibility-public")).toContainText(
    "Only an admin can make a channel everyone in the group sees.",
  );
  await expect(page.getByTestId("create-channel-members")).toBeVisible();
  await shot(page, "create-secret-member");
  // Alone is fine.
  await page.locator("#create-channel-name").fill("my-notes");
  await page.getByTestId("create-channel-submit-button").click();
  await expect(page.getByTestId("channel-header-secret")).toBeVisible();
});

test("an admin sees how many secret channels they aren't in, and can delete one", async ({ page }) => {
  await boot(page, {
    channels: [
      { id: "c_s1", group_id: GROUP_ID, name: "hush", visibility: "secret", members: [member("u_bo")] },
      { id: "c_s2", group_id: GROUP_ID, name: "quiet", visibility: "secret", members: [member("u_cy")] },
    ],
  });
  await openGroup(page);
  // Never named, never in the list of channels.
  await expect(page.getByTestId("channel-option-c_s1")).toHaveCount(0);
  await expect(page.getByText("hush")).toHaveCount(0);
  const row = page.getByTestId("menu-item-secret-channels");
  await expect(row).toContainText("2 secret channels you're not in");
  await row.click();
  await expect(page.getByTestId("hidden-secret-count")).toHaveText("2 secret channels you're not in");
  await expect(page.getByTestId("hidden-secret-list").locator("li")).toHaveCount(2);
  await expect(page.getByTestId("hidden-secret-c_s1")).toContainText("Secret channel");
  await expect(page.getByTestId("hidden-secret-page")).not.toContainText("hush");
  await shot(page, "admin-secret-count");

  await page.getByTestId("hidden-secret-delete-c_s1").click();
  await expect(page.getByTestId("hidden-secret-confirm-c_s1")).toContainText("Delete this secret channel?");
  await expect(page.getByTestId("hidden-secret-cancel-c_s1")).toBeFocused();
  await shot(page, "admin-secret-delete");
  await page.getByTestId("hidden-secret-confirm-button-c_s1").click();
  await expect(page.getByTestId("hidden-secret-c_s1")).toHaveCount(0);
  await expect(page.getByTestId("hidden-secret-count")).toHaveText("1 secret channel you're not in");

  // The last one deleted: the page says so, and the group menu drops the row.
  await page.getByTestId("hidden-secret-delete-c_s2").click();
  await page.getByTestId("hidden-secret-confirm-button-c_s2").click();
  await expect(page.getByTestId("hidden-secret-empty")).toBeVisible();
  await page.getByTestId("breadcrumb-trail").getByRole("button", { name: "Studio" }).click();
  await expect(page.getByTestId("menu-item-members")).toBeVisible();
  await expect(page.getByTestId("menu-item-secret-channels")).toHaveCount(0);
});

test("someone on an older build is named: they need to update before they can be added", async ({ page }) => {
  await boot(page, { needsUpdate: ["u_bo"] });
  await openGroup(page);
  await page.getByTestId("menu-item-create-channel").click();
  await page.getByTestId("create-channel-visibility-secret").click();
  await page.getByTestId("create-channel-member-picker-option-u_bo").click();
  await page.locator("#create-channel-name").fill("plans");
  await page.getByTestId("create-channel-submit-button").click();
  await expect(page.getByTestId("create-channel-error")).toHaveText("Bo Builder needs to update Pollis first.");
  await expect(page.getByTestId("create-channel-form")).toBeVisible();
  await shot(page, "needs-update");

  // The same on Add people.
  await page.getByTestId("create-channel-member-picker-option-u_bo").click();
  await page.getByTestId("create-channel-submit-button").click();
  await page.getByTestId("secret-channel-members-trigger").click();
  await page.getByTestId("secret-members-add").click();
  await page.getByTestId("secret-add-picker-option-u_bo").click();
  await page.getByTestId("secret-add-submit").click();
  await expect(page.getByTestId("secret-add-error")).toHaveText("Bo Builder needs to update Pollis first.");
});

function lastArgs(page: Page, command: string) {
  return page.evaluate(
    (c) => (window as unknown as { __tauriLastArgs: Record<string, Record<string, unknown>> }).__tauriLastArgs[c] ?? null,
    command,
  );
}

test("typing and a call in a secret channel go to its own room, never the group's", async ({ page }) => {
  await boot(page, {
    channels: [{ id: "c_plans", group_id: GROUP_ID, name: "plans", visibility: "secret", members: [member(ME.id), member("u_bo")] }],
  });
  await openGroup(page);

  // A public channel's typing goes to the group's room.
  await page.getByTestId("channel-option-c_general").click();
  await page.getByTestId("message-input").click();
  await page.keyboard.type("hi", { delay: 5 });
  await expect.poll(() => lastArgs(page, "publish_typing")).toMatchObject({ roomId: GROUP_ID, channelId: "c_general" });

  // A secret channel's to its own.
  await page.locator('[data-testid="sidebar-row-channel-c_plans"]').click();
  await expect(page.getByTestId("channel-header-secret")).toBeVisible();
  await page.getByTestId("message-input").click();
  await page.keyboard.type("psst", { delay: 5 });
  await expect.poll(() => lastArgs(page, "publish_typing")).toMatchObject({ roomId: "c_plans", channelId: "c_plans" });

  // Its call is keyed and announced from the channel, not the group.
  await page.getByTestId("channel-start-call").click();
  await expect.poll(() => lastArgs(page, "join_voice_channel")).toMatchObject({ channelId: "c_plans", groupId: "c_plans" });
});

/** Someone else changes the channel's members on the mock DS, then its room wakes this device. */
async function remoteMembership(page: Page, channelId: string, change: { add?: string; remove?: string }) {
  await page.evaluate(
    ({ groupId, channelId, change }) => {
      const w = window as unknown as {
        __tauriMock: { channels: Record<string, { id: string; members?: { user_id: string; added_by: string; added_at: string }[] }[]> };
        __emitRealtimeEvent: (event: unknown) => number;
      };
      const channel = w.__tauriMock.channels[groupId].find((c) => c.id === channelId)!;
      if (change.add) {
        channel.members = [...(channel.members ?? []), { user_id: change.add, added_by: "u_bo", added_at: new Date().toISOString() }];
      }
      if (change.remove) {
        channel.members = (channel.members ?? []).filter((m) => m.user_id !== change.remove);
      }
      // The core's `membership_changed` on the secret channel's own room (`kind: "leave"` for a leave).
      w.__emitRealtimeEvent({ type: "membership_changed", conversation_id: channelId, kind: change.remove ? "leave" : null });
    },
    { groupId: GROUP_ID, channelId, change },
  );
}

test("someone else adding or leaving while you're on the member page updates the list live", async ({ page }) => {
  await boot(page, {
    channels: [{ id: "c_plans", group_id: GROUP_ID, name: "plans", visibility: "secret", members: [member(ME.id), member("u_bo")] }],
  });
  await openGroup(page);
  await page.getByTestId("channel-option-c_plans").click();
  await page.getByTestId("secret-channel-members-trigger").click();
  const list = page.getByTestId("secret-members-list");
  await expect(list.locator("li")).toHaveCount(2);
  const reads = await page.evaluate(
    () => (window as unknown as { __tauriInvokeCounts: Record<string, number> }).__tauriInvokeCounts.list_secret_channel_members ?? 0,
  );

  // Bo adds Dee from their own device: the room's wake refetches the list, no reload, no timer.
  await remoteMembership(page, "c_plans", { add: "u_dee" });
  await expect(page.getByTestId("secret-member-u_dee")).toBeVisible();
  await expect(list.locator("li")).toHaveCount(3);
  await shot(page, "secret-members-live-add");

  // Bo leaves: gone from the list, and with two of you left, leaving is no longer the last one out.
  await remoteMembership(page, "c_plans", { remove: "u_bo" });
  await expect(page.getByTestId("secret-member-u_bo")).toHaveCount(0);
  await expect(list.locator("li")).toHaveCount(2);

  // Dee leaves too: now you are the last one, and the confirmation says so.
  await remoteMembership(page, "c_plans", { remove: "u_dee" });
  await expect(list.locator("li")).toHaveCount(1);
  await page.getByTestId("secret-leave-button").click();
  await expect(page.getByTestId("secret-leave-confirm")).toContainText("leaving deletes the channel and its history");
  const after = await page.evaluate(
    () => (window as unknown as { __tauriInvokeCounts: Record<string, number> }).__tauriInvokeCounts.list_secret_channel_members ?? 0,
  );
  // One read per wake.
  expect(after - reads).toBe(3);
});
