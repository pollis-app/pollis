/** The `Intl.PluralRules` stand-in Hermes needs (i18n/pluralRules.ts), checked against Node's ICU. */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import i18next from "i18next";

import { CldrPluralRules, installPluralRules, pluralLanguages } from "../i18n/pluralRules.ts";

const LOCALES_DIR = join(import.meta.dirname, "..", "..", "frontend", "src", "i18n", "locales");
const LOCALES = readdirSync(LOCALES_DIR).filter((d) => statSync(join(LOCALES_DIR, d)).isDirectory());
const SAMPLES = [
  ...Array.from({ length: 1201 }, (_, i) => i),
  1000000,
  2000000,
  1000001,
  0.5,
  1.5,
  2.5,
  1.1,
  0.1,
  21.3,
  101.7,
];

test("every catalogue language has a rule", () => {
  const covered = new Set(pluralLanguages());
  for (const code of LOCALES) {
    assert.ok(covered.has(code.split("-")[0]), `${code} has no plural rule in i18n/pluralRules.ts`);
  }
});

test("each rule matches ICU's categories and choices", () => {
  for (const code of LOCALES) {
    const ours = new CldrPluralRules(code);
    const icu = new Intl.PluralRules(code);
    assert.deepEqual(
      [...ours.resolvedOptions().pluralCategories].sort(),
      [...icu.resolvedOptions().pluralCategories].sort(),
      `${code} categories`,
    );
    for (const n of SAMPLES) {
      assert.equal(ours.select(n), icu.select(n), `${code} select(${n})`);
    }
  }
});

test("an unknown language falls back to English; ordinals are refused", () => {
  assert.equal(new CldrPluralRules("xx").select(1), "one");
  assert.equal(new CldrPluralRules("xx").resolvedOptions().locale, "en");
  assert.throws(() => new CldrPluralRules("en", { type: "ordinal" }), RangeError);
});

test("installs only where the engine has none", () => {
  assert.equal(installPluralRules({ Intl: { PluralRules: Intl.PluralRules } }), false);
  const bare: { Intl: { PluralRules?: unknown } } = { Intl: {} };
  assert.equal(installPluralRules(bare), true);
  assert.equal(bare.Intl.PluralRules, CldrPluralRules);
});

test("i18n/index.ts installs it before i18next initialises", () => {
  const index = readFileSync(join(import.meta.dirname, "..", "i18n", "index.ts"), "utf8");
  const install = index.indexOf("installPluralRules();");
  assert.ok(install > 0, "i18n/index.ts calls installPluralRules()");
  assert.ok(install < index.indexOf(".init("), "before i18n.init");
});

test("i18next picks every CLDR form through it (as on Hermes)", async () => {
  const real = Intl.PluralRules;
  // What Hermes looks like: no PluralRules until the stand-in is installed.
  delete (Intl as { PluralRules?: unknown }).PluralRules;
  try {
    assert.equal(installPluralRules(), true);
    const catalogue = (code: string) => JSON.parse(readFileSync(join(LOCALES_DIR, code, "mobile.json"), "utf8"));
    const resources = Object.fromEntries(["en", "ru", "ar", "ja"].map((c) => [c, { mobile: catalogue(c) }]));
    const i18n = i18next.createInstance();
    await i18n.init({ resources, lng: "ru", fallbackLng: "en", ns: ["mobile"], defaultNS: "mobile" });
    const ru = resources.ru.mobile.share;
    assert.equal(i18n.t("share.pinIncorrect", { count: 1 }), ru.pinIncorrect_one.replace("{{count}}", "1"));
    assert.equal(i18n.t("share.pinIncorrect", { count: 3 }), ru.pinIncorrect_few.replace("{{count}}", "3"));
    assert.equal(i18n.t("share.pinIncorrect", { count: 5 }), ru.pinIncorrect_many.replace("{{count}}", "5"));
    await i18n.changeLanguage("ar");
    const ar = resources.ar.mobile.share;
    assert.equal(i18n.t("share.pinIncorrect", { count: 2 }), ar.pinIncorrect_two.replace("{{count}}", "2"));
    assert.equal(i18n.t("share.pinIncorrect", { count: 11 }), ar.pinIncorrect_many.replace("{{count}}", "11"));
    // No `_one` in Japanese: a count of 1 uses its `_other`, not English.
    await i18n.changeLanguage("ja");
    const ja = resources.ja.mobile.share;
    assert.equal(i18n.t("share.pinIncorrect", { count: 1 }), ja.pinIncorrect_other.replace("{{count}}", "1"));
  } finally {
    Object.defineProperty(Intl, "PluralRules", { value: real, configurable: true, writable: true });
  }
});
