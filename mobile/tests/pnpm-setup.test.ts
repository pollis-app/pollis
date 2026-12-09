/** mobile/ pins CI's pnpm and keeps its settings where every pnpm reads them (#2515). */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const mobile = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel: string) => readFileSync(join(mobile, rel), "utf8");
const pkg = JSON.parse(read("package.json"));
const workflow = read("../.github/workflows/mobile-core-check.yml");

test("packageManager pins the pnpm CI installs with", () => {
  const versions = [...workflow.matchAll(/pnpm\/action-setup@\S+.*\n\s+with:\n\s+version: (\S+)/g)].map((m) => m[1]);
  assert.ok(versions.length > 0, "mobile-core-check.yml sets up no pnpm");
  for (const version of versions) {
    assert.equal(pkg.packageManager, `pnpm@${version}`);
  }
});

test("pnpm settings live in pnpm-workspace.yaml, never package.json's legacy field", () => {
  // Newer pnpm ignores the `pnpm` field, and would drop its overrides and patches from the lockfile.
  assert.equal(pkg.pnpm, undefined);
  const workspace = read("pnpm-workspace.yaml");
  assert.match(workspace, /^overrides:$/m);
  assert.match(workspace, /^patchedDependencies:$/m);
  // A `packages` list would turn mobile/ into a multi-package workspace.
  assert.doesNotMatch(workspace, /^packages:/m);
});

test("no mobile install skips pnpm-workspace.yaml", () => {
  // --ignore-workspace skips that file's settings, so a frozen install fails on the lockfile.
  assert.doesNotMatch(workflow, /pnpm [^\n]*--ignore-workspace/);
  assert.doesNotMatch(read("scripts/store-build.sh"), /--ignore-workspace/);
});
