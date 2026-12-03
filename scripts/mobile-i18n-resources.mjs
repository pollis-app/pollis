#!/usr/bin/env node
// Generates mobile/i18n/resources.ts (Metro has no import.meta.glob); --check exits 1 if stale.

import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const LOCALES_DIR = join(ROOT, "frontend/src/i18n/locales");
export const OUTPUT_PATH = join(ROOT, "mobile/i18n/resources.ts");

/** Namespaces no app loads: `server` is the Delivery Service's email copy, compiled into it. */
export const SERVER_ONLY_NAMESPACES = ["server"];

/** `{ en: ["auth", "chat", …], … }`, both levels sorted. */
export function listCatalogues(localesDir = LOCALES_DIR) {
  const out = {};
  for (const code of readdirSync(localesDir).sort()) {
    if (!statSync(join(localesDir, code)).isDirectory()) {
      continue;
    }
    out[code] = readdirSync(join(localesDir, code))
      .filter((f) => f.endsWith(".json"))
      .filter((f) => !SERVER_ONLY_NAMESPACES.includes(f.replace(/\.json$/, "")))
      .map((f) => f.replace(/\.json$/, ""))
      .sort();
  }
  return out;
}

export function render(catalogues) {
  const lines = [
    "// GENERATED FILE — DO NOT EDIT BY HAND.",
    "//",
    "// Produced by `scripts/mobile-i18n-resources.mjs` from the directory listing",
    "// of frontend/src/i18n/locales/ — the catalogues are SHARED with desktop (see",
    "// metro.config.js). Regenerate after adding a locale or a namespace:",
    "//",
    "//     node scripts/mobile-i18n-resources.mjs",
    "//",
    "// One loader per language (#2187). Each `require` is synchronous, but Metro runs a",
    "// catalogue's module only when its loader is first called, so a launch builds the",
    "// active language and English, not every language. `i18n/load.ts` is the only caller.",
    "",
    "type Catalogue = Record<string, unknown>;",
    "",
    "export type LanguageBundle = Record<string, Catalogue>;",
    "",
    "export const LANGUAGE_LOADERS: Readonly<Record<string, () => LanguageBundle>> = {",
  ];
  for (const [code, namespaces] of Object.entries(catalogues)) {
    lines.push(`  ${JSON.stringify(code)}: () => ({`);
    for (const ns of namespaces) {
      lines.push(
        `    ${JSON.stringify(ns)}: require("../../frontend/src/i18n/locales/${code}/${ns}.json"),`,
      );
    }
    lines.push("  }),");
  }
  lines.push("};");
  lines.push("");
  return lines.join("\n");
}

function main() {
  const rendered = render(listCatalogues());
  if (process.argv.includes("--check")) {
    let current = "";
    try {
      current = readFileSync(OUTPUT_PATH, "utf8");
    } catch {
      // Missing counts as stale.
    }
    if (current !== rendered) {
      console.error(
        `${OUTPUT_PATH} is stale — run \`node scripts/mobile-i18n-resources.mjs\` and commit the result.`,
      );
      process.exit(1);
    }
    console.log("mobile/i18n/resources.ts is up to date.");
    return;
  }
  writeFileSync(OUTPUT_PATH, rendered);
  console.log(`wrote ${OUTPUT_PATH}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
