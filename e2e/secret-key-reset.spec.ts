/** #2466: lost Secret Key, no other device: reset the account from sign-in (mobile has the same, Maestro `secret-key-reset`). */

import { test, expect, type Page } from "./lib/zero-loss";

const EMAIL = "known@pollis.test";
// The mock's `newAccount` key, which `reset_identity_and_recover` also hands back.
const NEW_SECRET_KEY = "A3-MOCK42-SECRET-KEY00-FOR-SIGNUP";

async function boot(page: Page) {
  await page.addInitScript((d) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = d;
  }, {
    session: null,
    profile: null,
    groups: [],
    channels: {},
    messages: {},
    dmChannels: [],
    preferences: {},
    enrollmentRequired: true,
  });
  await page.goto("/");
}

/** Fill an InputOtp one cell at a time (per-key typing races its focus move). */
async function fillCells(page: Page, scope: string, digits: string) {
  const cells = page.getByTestId(scope).locator("input:not([type=hidden])");
  for (let i = 0; i < digits.length; i++) {
    await cells.nth(i).fill(digits[i]);
    if (i < digits.length - 1) {
      await expect(cells.nth(i)).not.toHaveValue("");
    }
  }
}

function resets(page: Page): Promise<{ userId: string; confirmEmail: string }[]> {
  return page.evaluate(
    () => (window as unknown as { __tauriMock: { identityResets: { userId: string; confirmEmail: string }[] } })
      .__tauriMock.identityResets,
  );
}

/** A known account on a new device lands on enrollment; open the reset from the Secret Key step. */
async function openReset(page: Page) {
  await boot(page);
  await page.getByTestId("email-input").fill(EMAIL);
  await page.getByTestId("send-otp-button").click();
  await fillCells(page, "otp-form", "123456");
  await expect(page.getByTestId("enrollment-gate-screen")).toBeVisible();
  await page.getByTestId("enroll-via-secret-key-button").click();
  await expect(page.getByTestId("want-reset-identity-button")).toHaveText(
    "I've lost my Secret Key — reset my account",
  );
  await page.getByTestId("want-reset-identity-button").click();
}

test("the reset needs the acknowledgement and the account's email", async ({ page }) => {
  await openReset(page);
  const confirm = page.getByTestId("confirm-reset-identity-button");
  const email = page.getByTestId("reset-confirm-email-input");

  await expect(confirm).toBeDisabled();
  await email.fill(EMAIL);
  // The email alone does not arm it.
  await expect(confirm).toBeDisabled();
  await page.getByTestId("reset-acknowledge-checkbox").click();
  await expect(confirm).toBeEnabled();
  // Nor the acknowledgement with another address.
  await email.fill("someone-else@pollis.test");
  await expect(confirm).toBeDisabled();
  expect(await resets(page)).toEqual([]);
});

test("a reset shows the new Secret Key once, then a PIN", async ({ page }) => {
  await openReset(page);
  await page.getByTestId("reset-acknowledge-checkbox").click();
  // Case and padding are not part of the address.
  await page.getByTestId("reset-confirm-email-input").fill("  KNOWN@pollis.test ");
  await page.getByTestId("confirm-reset-identity-button").click();

  await page.getByTestId("save-secret-key-acknowledge-button").click();
  await expect(page.getByTestId("secret-key-display")).toHaveText(NEW_SECRET_KEY);
  expect((await resets(page)).length).toBe(1);
  await page.getByTestId("secret-key-saved-button").click();
  await page.getByTestId("secret-key-confirm-input").fill(NEW_SECRET_KEY);
  await page.getByTestId("confirm-secret-key-button").click();
  await expect(page.getByTestId("pin-create-screen")).toBeVisible();
});
