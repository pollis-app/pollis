/* The reason a transparency check came out as it did, in the user's language (#2340). */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import i18n from "i18next";

import { checkReasonText } from "../lib/checkReason.ts";

const here = import.meta.dirname;
const catalogue = (lng: string) =>
  JSON.parse(readFileSync(join(here, `../../frontend/src/i18n/locales/${lng}/errors.json`), "utf8"));

await i18n.init({
  lng: "en",
  fallbackLng: "en",
  ns: ["errors"],
  resources: { en: { errors: catalogue("en") }, fr: { errors: catalogue("fr") } },
});

test("the mobile copy is the desktop module, byte for byte", () => {
  assert.equal(
    readFileSync(join(here, "../lib/checkReason.ts"), "utf8"),
    readFileSync(join(here, "../../frontend/src/utils/checkReason.ts"), "utf8"),
  );
});

test("every reason the core can send is worded", () => {
  const rust = readFileSync(join(here, "../../pollis-core/src/commands/transparency.rs"), "utf8");
  const body = rust.slice(rust.indexOf("pub enum CheckReason {"), rust.indexOf("/// Result of [`self_audit_account_key`]"));
  const variants = [...body.matchAll(/^\s{4}([A-Z][A-Za-z]+)\b/gm)].map((m) => m[1]);
  assert.ok(variants.length >= 12, `parsed ${variants.length} variants`);
  const mapped = readFileSync(join(here, "../lib/checkReason.ts"), "utf8");
  for (const variant of variants) {
    const kind = variant.replace(/[A-Z]/g, (c, i) => (i ? "_" : "") + c.toLowerCase());
    assert.ok(mapped.includes(`case "${kind}":`), `CheckReason::${variant} (${kind}) has no wording`);
  }
});

test("a reason is worded with its parameters, in the app's language", async () => {
  await i18n.changeLanguage("en");
  assert.equal(
    checkReasonText({ kind: "self_newer_key", published: 4, local: 3 }, "english detail"),
    "The log publishes a newer key version (4) than this device holds (3). Your key may have been changed without your knowledge.",
  );
  assert.equal(
    checkReasonText({ kind: "build_not_attested", release: "v1.2.3" }, "english detail"),
    "This build's fingerprint isn't in the published log for v1.2.3, so it isn't a build Pollis released publicly.",
  );
  await i18n.changeLanguage("fr");
  assert.equal(
    checkReasonText({ kind: "log_unreachable" }, "english detail"),
    "Impossible de joindre le journal de transparence. Réessayez plus tard.",
  );
  await i18n.changeLanguage("en");
});

test("no reason, or one this build does not know, shows the core's detail", () => {
  assert.equal(checkReasonText(undefined, "the detail"), "the detail");
  assert.equal(checkReasonText(null, "the detail"), "the detail");
  assert.equal(
    checkReasonText({ kind: "from_the_future" } as unknown as Parameters<typeof checkReasonText>[0], "the detail"),
    "the detail",
  );
});
