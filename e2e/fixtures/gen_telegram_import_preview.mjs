#!/usr/bin/env node
// Regenerates telegram-import-preview.json (#2416): the dry run of pollis-import's
// `telegram-forum` fixture as `import_preview` returns it for a new group, from the real
// planner (`pollis-import plan --json` and `--sheet`). The fixture's folder on this machine
// is replaced with a stand-in path, so nothing machine-specific is committed.
//
//   node e2e/fixtures/gen_telegram_import_preview.mjs

import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const exportDir = path.join(root, "pollis-import/tests/fixtures/telegram-forum");
const STAND_IN = "/Users/you/Downloads/Telegram Desktop/ChatExport_2024-03-01";

const run = (flag) =>
  execFileSync("cargo", ["run", "-q", "-p", "pollis-import", "--", "plan", "--telegram", exportDir, flag], {
    cwd: root,
    encoding: "utf8",
  });

const plan = JSON.parse(run("--json").split(exportDir).join(STAND_IN));
const preview = {
  source: "telegram",
  path: STAND_IN,
  plan,
  invite_sheet: run("--sheet"),
  target: null,
  candidates: [],
  include_archived: false,
};
writeFileSync(path.join(here, "telegram-import-preview.json"), `${JSON.stringify(preview, null, 2)}\n`);
console.log("wrote e2e/fixtures/telegram-import-preview.json");
