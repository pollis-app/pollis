// Diagnostics (#1305): OTP errors arrive as plain strings; sign-in errors offer "Copy diagnostics".

import { test, expect, type Page } from "./lib/zero-loss";

const USER = { id: "u-alice", email: "alice@example.com", username: "alice" };
const WRONG_CODE = "111111";
const POST_VERIFY_FAILURE_CODE = "500500";

async function boot(page: Page, signedIn: boolean, extra: Record<string, unknown> = {}) {
  const base = signedIn
    ? {
        session: USER,
        profile: { id: USER.id, username: USER.username, email: USER.email },
        preferences: JSON.stringify({ skin: "terminal" }),
      }
    : { session: null, preferences: JSON.stringify({ skin: "terminal" }) };
  const state = { ...base, ...extra };
  await page.addInitScript((preload) => {
    (window as unknown as Record<string, unknown>).__POLLIS_PRELOAD__ = preload;
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { windowLabel: "main", label: "main" },
      },
      plugins: {},
      transformCallback: () => 0,
      convertFileSrc: (path: string) => path,
      registerListener: () => {},
      unregisterListener: () => {},
      runCallback: () => {},
      invoke: () => Promise.resolve(null),
    };
  }, state);
  await page.goto("/");
}

async function clipboard(page: Page): Promise<string> {
  return page.evaluate(
    () => (window as unknown as { __tauriMock: { clipboard: string } }).__tauriMock.clipboard,
  );
}

/// Email step, then one fill per OTP cell (see device-link.spec.ts for why).
async function enterCode(page: Page, code: string) {
  await expect(page.getByTestId("email-form-container")).toBeVisible();
  await page.getByTestId("email-input").fill(USER.email);
  await page.getByTestId("send-otp-button").click();
  await expect(page.getByTestId("otp-form-container")).toBeVisible();
  const cells = page.getByTestId("otp-form").locator("input:not([type=hidden])");
  for (let i = 0; i < code.length; i++) {
    await cells.nth(i).fill(code[i]);
    if (i < code.length - 1) {
      await expect(cells.nth(i)).not.toHaveValue("");
    }
  }
}

test("a failure after the code was accepted is not reported as an invalid code", async ({ page }) => {
  await boot(page, false);
  await enterCode(page, POST_VERIFY_FAILURE_CODE);

  const error = page.getByTestId("auth-error");
  // The DS's 500 reads as a sentence, never the raw request line.
  await expect(error).toHaveText("The Pollis server isn't available right now. Try again in a moment.");
  await expect(error).not.toContainText("establish-identity");
});

test("a wrong code still says so, worded from the core's code (#2340)", async ({ page }) => {
  await boot(page, false);
  await enterCode(page, WRONG_CODE);

  // The mock fails as the core does, `core_error:otp_invalid: …`; the bridge words the code.
  await expect(page.getByTestId("auth-error")).toHaveText("That code isn't right. Check it and try again.");
  await expect(page.getByTestId("auth-error")).not.toContainText("core_error");
  await expect(page.getByTestId("otp-form-container")).toBeVisible();
});

test("a sign-in error offers the diagnostics log, before any session exists", async ({ page }) => {
  await boot(page, false);
  await enterCode(page, POST_VERIFY_FAILURE_CODE);

  const copy = page.getByTestId("copy-diagnostics-button");
  await expect(copy).toBeVisible();
  await copy.click();
  await expect(copy).toHaveAttribute("data-copy-state", "copied");
  expect(await clipboard(page)).toContain("Pollis diagnostics");
});

test("the Diagnostics page shows exactly what it copies", async ({ page }) => {
  await boot(page, true);
  await expect(page.getByTestId("sidebar")).toBeVisible();
  await page.getByTestId("breadcrumb-settings-button").first().click();
  // Diagnostics lives in the Settings hub only — the sidebar has no row for it.
  await expect(page.getByTestId("sidebar-row-preferences")).toBeVisible();
  await expect(page.getByTestId("sidebar-row-diagnostics")).toHaveCount(0);
  await page.getByTestId("menu-item-diagnostics").click();
  await expect(page.getByTestId("diagnostics-page")).toBeVisible();

  const preview = page.getByTestId("diagnostics-preview");
  await expect(preview).toContainText("Pollis diagnostics");
  await page.getByTestId("copy-diagnostics-button").click();
  await expect(page.getByTestId("copy-diagnostics-button")).toHaveAttribute("data-copy-state", "copied");
  expect(await clipboard(page)).toBe(await preview.innerText());
});

async function openDiagnostics(page: Page) {
  await expect(page.getByTestId("sidebar")).toBeVisible();
  await page.getByTestId("breadcrumb-settings-button").first().click();
  await page.getByTestId("menu-item-diagnostics").click();
  await expect(page.getByTestId("diagnostics-page")).toBeVisible();
}

test("a long log shows and copies its NEWEST lines, and says what it left out", async ({ page }) => {
  await boot(page, true, { longDiagnostics: 5000 });
  await openDiagnostics(page);

  const preview = page.getByTestId("diagnostics-preview");
  await expect(preview).toContainText("line 5000");
  await expect(preview).not.toContainText("line 1\n");
  await expect(page.getByTestId("diagnostics-trimmed")).toHaveText("Showing the most recent entries. Download saves the full log.");
  await page.getByTestId("copy-diagnostics-button").click();
  await expect(page.getByTestId("copy-diagnostics-button")).toHaveAttribute("data-copy-state", "copied");
  const copied = await clipboard(page);
  expect(copied.startsWith("Pollis diagnostics")).toBe(true);
  expect(copied).toContain("line 5000");
  await page.screenshot({ path: "artifacts/playwright/diagnostics-trimmed.png" });
});

test("Download writes the whole log where the save panel points", async ({ page }) => {
  await boot(page, true, { exportSavePath: "/Users/alice/Downloads/pollis-diagnostics.txt" });
  await openDiagnostics(page);

  await page.getByTestId("save-diagnostics-button").click();
  await expect(page.getByTestId("save-diagnostics-button")).toHaveText("Downloaded");
  const saved = await page.evaluate(
    () => (window as unknown as { __tauriMock: { savedDiagnosticsPath: string | null } }).__tauriMock.savedDiagnosticsPath,
  );
  expect(saved).toBe("/Users/alice/Downloads/pollis-diagnostics.txt");
});

test("cancelling the save panel saves nothing", async ({ page }) => {
  await boot(page, true, { exportSavePath: null });
  await openDiagnostics(page);

  await page.getByTestId("save-diagnostics-button").click();
  await expect(page.getByTestId("save-diagnostics-button")).toHaveText("Download");
  const saved = await page.evaluate(
    () => (window as unknown as { __tauriMock: { savedDiagnosticsPath: string | null } }).__tauriMock.savedDiagnosticsPath,
  );
  expect(saved).toBeNull();
});
