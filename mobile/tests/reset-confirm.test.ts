/* Account reset from sign-in (#2466): the same confirmation as desktop, and the same command. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { resetConfirmMatches } from "../lib/resetConfirm.ts";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel: string) => readFileSync(join(ROOT, rel), "utf8");

test("the typed email must be the account's, ignoring case and padding", () => {
  assert.equal(resetConfirmMatches("ada@example.com", "ada@example.com"), true);
  assert.equal(resetConfirmMatches("  ADA@Example.com ", "ada@example.com"), true);
  assert.equal(resetConfirmMatches("ada@example.co", "ada@example.com"), false);
  assert.equal(resetConfirmMatches("", "ada@example.com"), false);
  // No known email arms nothing, even an empty match.
  assert.equal(resetConfirmMatches("", ""), false);
  assert.equal(resetConfirmMatches("  ", " "), false);
});

test("the reset needs the acknowledgement AND the email, and shows the new Secret Key after the PIN", () => {
  const s = read("app/(auth)/enrollment.tsx");
  assert.match(s, /const canReset = resetAcknowledged && resetConfirmMatches\(resetEmail, accountEmail\);/);
  assert.match(s, /testID="btn-confirm-reset"[\s\S]{0,120}disabled=\{!canReset\}/);
  assert.match(s, /appStore\.setPendingSecretKey\(newKey\);\s*router\.replace\("\/\(auth\)\/pin"\);/);
  const hook = read("hooks/queries/useEnrollment.ts");
  assert.match(hook, /invoke<string>\("reset_identity_and_recover", \{\s*userId: currentUser\.id,\s*confirmEmail,/);
});
