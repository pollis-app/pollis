// A channel name whose slug another channel of the group has is refused (#2525), on create and on
// rename, in BOTH skins. pollis-core makes the check (`refuse_taken_name`) and sends a coded
// failure; the bridge words it from `errors:core.channelNameTaken`, naming the channel already
// there. The browser mock stands in for the core (`refuseTakenChannelName`). Mobile's half is
// Maestro `flows/duplicate-channel-name.yaml`; the real check over the dispatch path is the flow
// test `channel_slugs_are_unique_in_the_group_and_follow_renames`.

import { test, expect, type Page } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_dupes";
const RANDOM_ID = "c_random";
const NOW = "2026-12-01T09:00:00.000Z";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

async function boot(page: Page, skin: Skin) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [
      { id: GROUP_ID, name: "Studio", owner_id: ME.id, created_at: NOW, current_user_role: "admin" },
    ],
    channels: {
      [GROUP_ID]: [
        { id: "c_general", group_id: GROUP_ID, name: "General", channel_type: "text" },
        { id: RANDOM_ID, group_id: GROUP_ID, name: "random", channel_type: "text" },
      ],
    },
    groupMembers: {
      [GROUP_ID]: [{ user_id: ME.id, username: "mia", role: "admin", joined_at: NOW }],
    },
    preferences: { skin },
  });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
}

async function openGroup(page: Page) {
  await page.getByTestId("menu-item-groups").click();
  await page.getByTestId(`group-option-${GROUP_ID}`).click();
  await expect(page.getByTestId("menu-item-rename-group")).toBeVisible();
}

const TAKEN = "There's already a channel called General.";

/** The refusal reads as an error inside the form, on a single readable line. */
async function expectRefusal(page: Page, errorTestId: string, formTestId: string) {
  const error = page.getByTestId(errorTestId);
  await expect(error).toHaveText(TAKEN);
  await expect(error).toBeVisible();
  const [errorBox, formBox] = [await error.boundingBox(), await page.getByTestId(formTestId).boundingBox()];
  expect(errorBox && formBox).toBeTruthy();
  expect(errorBox!.x).toBeGreaterThanOrEqual(formBox!.x);
  expect(errorBox!.x + errorBox!.width).toBeLessThanOrEqual(formBox!.x + formBox!.width + 1);
  // The danger colour, not the body text's.
  const [errorColour, bodyColour] = await page.evaluate(
    ([id, form]) => [
      getComputedStyle(document.querySelector(`[data-testid="${id}"]`)!).color,
      getComputedStyle(document.querySelector(`[data-testid="${form}"]`)!).color,
    ],
    [errorTestId, formTestId],
  );
  expect(errorColour).not.toBe(bodyColour);
}

for (const skin of SKINS) {
  test.describe(`duplicate channel names — ${skin} skin`, () => {
    test("create: a name another channel's slug has is refused, naming that channel", async ({ page }) => {
      await boot(page, skin);
      await openGroup(page);
      await page.getByTestId("menu-item-create-channel").click();
      await expect(page.getByTestId("create-channel-form")).toBeVisible();

      await page.locator("#create-channel-name").fill("GENERAL!");
      await page.getByTestId("create-channel-submit-button").click();
      await expectRefusal(page, "create-channel-error", "create-channel-form");
      await expect(page.getByTestId("create-channel-form")).toBeVisible();

      // A free name goes through.
      await page.locator("#create-channel-name").fill("standup");
      await page.getByTestId("create-channel-submit-button").click();
      await expect(page.getByTestId("create-channel-form")).toHaveCount(0);
    });

    test("rename: onto another channel's slug is refused; onto its own is fine", async ({ page }) => {
      await boot(page, skin);
      await openGroup(page);
      await page.getByTestId(`channel-option-${RANDOM_ID}`).click();
      await page.getByTestId("rename-channel-trigger").click();
      await expect(page.getByTestId("rename-channel-form")).toBeVisible();

      await page.locator("#rename-channel-name").fill("general");
      await page.getByTestId("rename-channel-submit-button").click();
      await expectRefusal(page, "rename-channel-error", "rename-channel-form");
      await expect(page.getByTestId("rename-channel-form")).toBeVisible();

      // Recasing its own name collides with nothing.
      await page.locator("#rename-channel-name").fill("Random");
      await page.getByTestId("rename-channel-submit-button").click();
      await expect(page.getByTestId("rename-channel-form")).toHaveCount(0);
    });
  });
}
