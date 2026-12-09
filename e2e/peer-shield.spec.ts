// The peer's shield in the DM lists and member lists (#874, #2481): an alert while their key
// changed, a check while they are verified, nothing for yourself or an unpinned peer. Verifying
// the changed peer re-pins their key, and every list then shows the check.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_crew";
const CHANNEL_ID = "c_general";

const SKINS = ["modern", "terminal"] as const;
type Skin = (typeof SKINS)[number];

const member = (user_id: string, username: string, role: string) => ({
  user_id,
  username,
  role,
  joined_at: "2026-01-01T00:00:00Z",
});

const dm = (id: string, peerId: string, peer: string) => ({
  id,
  created_by: peerId,
  created_at: "2026-08-01T09:00:00Z",
  members: [
    { user_id: ME.id, username: ME.username, added_by: peerId, added_at: "2026-08-01T09:00:00Z" },
    { user_id: peerId, username: peer, added_by: peerId, added_at: "2026-08-01T09:00:00Z" },
  ],
});

async function boot(page: Page, skin: Skin) {
  test.info().annotations.push({ type: "skin", description: skin });
  await page.addInitScript(
    (data) => {
      (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
    },
    {
      session: ME,
      profile: { id: ME.id, username: ME.username },
      groups: [
        { id: GROUP_ID, name: "crew", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" },
      ],
      channels: { [GROUP_ID]: [{ id: CHANNEL_ID, group_id: GROUP_ID, name: "general" }] },
      groupMembers: {
        [GROUP_ID]: [
          member(ME.id, ME.username, "admin"),
          member("u_bob", "bob", "member"),
          member("u_carol", "carol", "member"),
          member("u_dan", "dan", "member"),
        ],
      },
      dmChannels: [dm("dm_bob", "u_bob", "bob"), dm("dm_carol", "u_carol", "carol"), dm("dm_dan", "u_dan", "dan")],
      messages: {},
      // bob's key moved past the pin; carol is verified; dan is pinned but neither.
      keyChangedPeers: ["u_bob"],
      verifiedPeers: ["u_carol"],
      preferences: JSON.stringify({ skin, right_panel_open_by_default: true }),
    },
  );
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

for (const skin of SKINS) {
  test(`${skin}: the key-change and verified shields agree across the DM lists and member lists`, async ({ page }) => {
    await boot(page, skin);

    // The sidebar's DM rows.
    const changed = page.getByTestId("dm-verification-changed-dm_bob");
    await expect(changed).toBeVisible();
    await expect(changed).toHaveAttribute("aria-label", "Identity key changed — re-verify");
    await expect(page.getByTestId("dm-verification-verified-dm_bob")).toHaveCount(0);
    await expect(page.getByTestId("dm-verification-verified-dm_carol")).toBeVisible();
    await expect(page.locator("[data-testid$='-dm_dan'][data-testid^='dm-verification-']")).toHaveCount(0);
    // Warning-toned from the theme, not a hard-coded colour.
    const warning = await page.evaluate(() =>
      getComputedStyle(document.documentElement).getPropertyValue("--c-warning").trim(),
    );
    expect(warning).not.toBe("");
    const shieldColour = await changed.evaluate((el) => getComputedStyle(el).color);
    const warningColour = await page.evaluate((value) => {
      const probe = document.createElement("span");
      probe.style.color = value;
      document.body.appendChild(probe);
      const colour = getComputedStyle(probe).color;
      probe.remove();
      return colour;
    }, warning);
    expect(shieldColour).toBe(warningColour);

    // The group's Members page.
    await page.getByTestId("sidebar").getByRole("button", { name: "crew", exact: true }).click();
    await page.getByTestId("menu-item-members").click();
    await expect(page.getByTestId("member-verification-changed-u_bob")).toBeVisible();
    await expect(page.getByTestId("member-verification-verified-u_carol")).toBeVisible();
    await expect(page.locator("[data-testid$='-u_dan'][data-testid^='member-verification-']")).toHaveCount(0);
    await expect(page.locator("[data-testid$='-u_me'][data-testid^='member-verification-']")).toHaveCount(0);

    // The DMs hub.
    await page.getByTestId("sidebar-row-dms").click();
    await expect(page.getByTestId("dm-option-dm_bob").getByTestId("dm-verification-changed-dm_bob")).toBeVisible();
    await expect(page.getByTestId("dm-option-dm_carol").getByTestId("dm-verification-verified-dm_carol")).toBeVisible();

    // The DM's member list in the right panel; never a shield on yourself.
    await page.getByTestId("sidebar-row-dm-dm_bob").click();
    await expect(page.getByTestId("right-panel-verification-changed-u_bob")).toBeVisible();
    await expect(page.locator("[data-testid$='-u_me'][data-testid^='right-panel-verification-']")).toHaveCount(0);

    // Verifying re-pins bob's key: the alert clears everywhere and the check takes its place.
    await page.getByTestId("right-panel-verify-safety-u_bob").click();
    await expect(page.getByTestId("safety-status")).toHaveText("Changed — re-verify");
    await page.getByTestId("safety-verify-toggle").click();
    await expect(page.getByTestId("safety-status")).toHaveText("Verified");
    await expect(page.getByTestId("dm-verification-changed-dm_bob")).toHaveCount(0);
    await expect(page.getByTestId("dm-verification-verified-dm_bob")).toBeVisible();
    await page.getByTestId("safety-panel-back").click();
    await expect(page.getByTestId("right-panel-verification-changed-u_bob")).toHaveCount(0);
    await expect(page.getByTestId("right-panel-verification-verified-u_bob")).toBeVisible();
  });
}
