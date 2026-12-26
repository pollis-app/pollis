// Controls are filled, never bordered (#2545), both looks: secondary buttons, chips, radios,
// switches and inputs draw no edge at rest; the only edge is the keyboard focus ring. Checkboxes
// are covered by `bot-app-approval.spec.ts`. Element shots land in `e2e/artifacts/controls/`.

import { test, expect, type Page, type Locator } from "./lib/zero-loss";

const ME = { id: "u_me", email: "me@pollis.test", username: "mia" };
const GROUP_ID = "g_ctl";

const SKINS = ["terminal", "modern"] as const;
type Skin = (typeof SKINS)[number];

const SHOTS = "artifacts/controls";

async function boot(page: Page, skin: Skin) {
  await page.addInitScript((data) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = data;
  }, {
    session: ME,
    profile: { id: ME.id, username: ME.username },
    groups: [{ id: GROUP_ID, name: "studio", owner_id: ME.id, created_at: "2026-01-01T00:00:00Z", current_user_role: "admin" }],
    channels: { [GROUP_ID]: [{ id: "c_general", group_id: GROUP_ID, name: "general", channel_type: "text" }] },
    dmChannels: [],
    preferences: { skin },
  });
  await page.goto("/");
  await expect(page.getByTestId("app-ready")).toBeAttached();
  await page.addStyleTag({
    content: "*, *::before, *::after { transition: none !important; animation: none !important; }",
  });
}

async function openPreferences(page: Page) {
  await page.keyboard.press(process.platform === "darwin" ? "Meta+KeyK" : "Control+KeyK");
  await expect(page.getByTestId("search-panel")).toBeVisible();
  await page.getByTestId("search-panel-input").fill("appearance");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("preferences-page")).toBeVisible();
  // Nothing focused, so no ring is drawn in the shots.
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
}

/** The widths of an element's four edges, summed. */
async function edge(l: Locator): Promise<number> {
  return l.evaluate((el) => {
    const s = getComputedStyle(el);
    return ["Top", "Right", "Bottom", "Left"].reduce(
      (sum, side) => sum + (s.getPropertyValue(`border-${side.toLowerCase()}-style`) === "none" ? 0 : parseFloat(s.getPropertyValue(`border-${side.toLowerCase()}-width`))),
      0,
    );
  });
}

for (const skin of SKINS) {
  test(`controls are filled, never bordered — ${skin}`, async ({ page }) => {
    await boot(page, skin);
    await openPreferences(page);

    const rebuild = page.getByTestId("pref-rebuild-search-index");
    await rebuild.scrollIntoViewIfNeeded();
    await rebuild.screenshot({ path: `${SHOTS}/${skin}-button-secondary.png` });
    const chips = page.getByTestId("pref-accent-amber").locator("xpath=..");
    await chips.scrollIntoViewIfNeeded();
    await chips.screenshot({ path: `${SHOTS}/${skin}-chips-accent.png` });
    const bgChips = page.getByTestId("pref-background-warm").locator("xpath=..");
    await bgChips.screenshot({ path: `${SHOTS}/${skin}-chips-background.png` });
    const radios = page.getByTestId("pref-reaction-notifications");
    await radios.scrollIntoViewIfNeeded();
    await radios.screenshot({ path: `${SHOTS}/${skin}-radios.png` });

    // Secondary buttons, chips (chosen and not), list-choice marks and the hex field: no edge.
    expect(await edge(rebuild)).toBe(0);
    expect(await edge(page.getByTestId("pref-accent-amber"))).toBe(0);
    expect(await edge(page.getByTestId("pref-accent-mint"))).toBe(0);
    expect(await edge(page.getByTestId("pref-background-warm"))).toBe(0);
    expect(await edge(page.getByTestId("pref-background-cool"))).toBe(0);
    for (const dot of await radios.locator("[role='radio'] > span[aria-hidden]").all()) {
      expect(await edge(dot)).toBe(0);
    }
    expect(await edge(page.locator("input[maxlength='7']").first())).toBe(0);
    // A secondary button is told from the ground by its fill.
    const fill = await rebuild.evaluate((el) => getComputedStyle(el).backgroundColor);
    expect(fill).not.toBe("rgba(0, 0, 0, 0)");
    // The chosen chip is the accent fill; the others are not.
    const chosen = await page.getByTestId("pref-accent-amber").evaluate((el) => getComputedStyle(el).backgroundColor);
    const other = await page.getByTestId("pref-accent-mint").evaluate((el) => getComputedStyle(el).backgroundColor);
    expect(chosen).not.toBe(other);

    // Keyboard focus still draws the ring.
    await rebuild.focus();
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Tab");
    await expect(rebuild).toBeFocused();
    const ring = await rebuild.evaluate((el) => getComputedStyle(el).boxShadow);
    expect(ring).not.toBe("none");
  });
}
