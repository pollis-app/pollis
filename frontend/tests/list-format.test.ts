/** Lists of user-facing parts join in the app language (utils/listFormat.ts), never with an English ", ". */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";

import { formatList } from "../src/utils/listFormat.ts";

const SRC = join(import.meta.dirname, "..", "src");
// Not copy: CSS values.
const NOT_COPY = [/gridTemplateColumns/];

test("joins with each language's own words and separators", () => {
  assert.equal(formatList(["Ana", "Ben", "Cy"], "en"), "Ana, Ben, and Cy");
  assert.equal(formatList(["Ana", "Ben"], "es"), "Ana y Ben");
  assert.equal(formatList(["أ", "ب", "ج"], "ar"), "أ وب وج");
  assert.equal(formatList(["A", "B", "C"], "ja"), "A、B、C");
  assert.equal(formatList(["png", "gif"], "en", "unit"), "png, gif");
  assert.equal(formatList(["png", "gif"], "ja", "unit"), "png gif");
});

function sources(dir: string, out: string[] = []): string[] {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) {
      if (name !== "locales") {
        sources(path, out);
      }
    } else if (/\.tsx?$/.test(name)) {
      out.push(path);
    }
  }
  return out;
}

test("the renderer never glues parts with a literal comma", () => {
  const offenders: string[] = [];
  for (const file of sources(SRC)) {
    readFileSync(file, "utf8")
      .split("\n")
      .forEach((line, i) => {
        const comment = /^\s*(\/\/|\*|\/\*)/.test(line);
        if (comment || NOT_COPY.some((re) => re.test(line))) {
          return;
        }
        if (/\.join\(\s*["'`], ["'`]\s*\)/.test(line) || /\$\{[^}]+\}, \$\{/.test(line)) {
          offenders.push(`${relative(SRC, file)}:${i + 1}: ${line.trim()}`);
        }
      });
  }
  assert.deepEqual(offenders, [], "use formatList(items, activeLocale()) or a translated template");
});
