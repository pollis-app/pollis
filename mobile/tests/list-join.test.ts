/** Spoken labels and lists join translated parts with the language's separator (i18n/list.ts). */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import i18next from "i18next";

import { joinList, joinParts } from "../i18n/list.ts";

const MOBILE = join(import.meta.dirname, "..");
const LOCALES_DIR = join(MOBILE, "..", "frontend", "src", "i18n", "locales");
const catalogue = (code: string) => JSON.parse(readFileSync(join(LOCALES_DIR, code, "mobile.json"), "utf8"));

test("joinParts drops empty parts", () => {
  assert.equal(joinParts(["Ana", null, "", undefined, false, "admin"], ", "), "Ana, admin");
  assert.equal(joinParts(["Ana"], ", "), "Ana");
  assert.equal(joinParts([], ", "), "");
});

test("joinList uses the active language's separator", async () => {
  await i18next.init({
    lng: "ar",
    fallbackLng: "en",
    resources: Object.fromEntries(["en", "ar", "ja"].map((c) => [c, { mobile: catalogue(c) }])),
  });
  assert.equal(joinList("أنا", "مشرف"), "أنا، مشرف");
  await i18next.changeLanguage("ja");
  assert.equal(joinList("アナ", null, "管理者"), "アナ、管理者");
  await i18next.changeLanguage("en");
  assert.equal(joinList("Ana", "Admin"), "Ana, Admin");
});

test("every locale has a list separator that is punctuation, not a word", () => {
  for (const code of readdirSync(LOCALES_DIR).filter((d) => statSync(join(LOCALES_DIR, d)).isDirectory())) {
    const sep = catalogue(code).a11y?.listSeparator;
    assert.equal(typeof sep, "string", `${code} mobile:a11y.listSeparator`);
    assert.ok(sep.length > 0 && sep.length <= 2 && !/\p{L}/u.test(sep), `${code}: ${JSON.stringify(sep)}`);
  }
});

function sources(dir: string, out: string[] = []): string[] {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) {
      sources(path, out);
    } else if (/\.tsx?$/.test(name)) {
      out.push(path);
    }
  }
  return out;
}

test("no English comma or full stop glued between interpolated parts", () => {
  // `${a}, ${b}`, `${a}. ${b}` and .join(", ") put English punctuation between translated parts.
  const glued = /\}[,.] \$\{|\.join\(\s*["'`][,.] ["'`]\s*\)/;
  const offenders: string[] = [];
  for (const dir of ["app", "components", "hooks", "lib"]) {
    for (const file of sources(join(MOBILE, dir))) {
      readFileSync(file, "utf8")
        .split("\n")
        .forEach((line, i) => {
          if (glued.test(line)) {
            offenders.push(`${relative(MOBILE, file)}:${i + 1}: ${line.trim()}`);
          }
        });
    }
  }
  assert.deepEqual(offenders, [], "use joinList (i18n/list.ts) or one translated template with placeholders");
});
