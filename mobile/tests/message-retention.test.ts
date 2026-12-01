/* Message retention on mobile (#2292): the same choices desktop offers and the core accepts, and the
   setting stays on the device (read and written through the core's local DB only). */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { MESSAGE_RETENTION_DAYS, RETENTION_FOREVER, retentionChoice } from "../lib/messageRetention.ts";

const here = dirname(fileURLToPath(import.meta.url));
const read = (p: string) => readFileSync(join(here, p), "utf8");

test("the choices are the core's allowed values, in desktop's order", () => {
  const core = read("../../pollis-core/src/db/local.rs").match(/ALLOWED_RETENTION_DAYS: \[i64; \d+\] = \[([^\]]+)\]/);
  assert.ok(core, "ALLOWED_RETENTION_DAYS not found in pollis-core");
  const allowed = core[1].split(",").map((s) => Number(s.trim())).sort((a, b) => a - b);
  assert.deepEqual([...MESSAGE_RETENTION_DAYS].sort((a, b) => a - b), allowed);

  const desktop = read("../../frontend/src/hooks/queries/useMessageRetention.ts");
  const order = [...desktop.matchAll(/\{ days: (RETENTION_FOREVER|\d+) \}/g)].map((m) =>
    m[1] === "RETENTION_FOREVER" ? RETENTION_FOREVER : Number(m[1]),
  );
  assert.deepEqual([...MESSAGE_RETENTION_DAYS], order, "same options, same order as desktop");
});

test("labels: Forever, years, days", () => {
  assert.deepEqual(retentionChoice(0), { kind: "forever", count: 0 });
  assert.deepEqual(retentionChoice(365), { kind: "years", count: 1 });
  assert.deepEqual(retentionChoice(90), { kind: "days", count: 90 });
  assert.deepEqual(retentionChoice(30), { kind: "days", count: 30 });
});

test("the setting is device-local: only the core's local commands, never the synced preferences", () => {
  const hook = read("../hooks/queries/useMessageRetention.ts");
  const invoked = [...hook.matchAll(/invoke(?:<[^>]*>)?\("([a-z_]+)"/g)].map((m) => m[1]).sort();
  assert.deepEqual(invoked, ["get_message_retention", "set_message_retention"]);
  assert.ok(!/usePreferences|update_preferences|save_preferences/.test(hook), "retention must not ride the synced preferences");
  const prefs = read("../app/self/preferences.tsx");
  assert.ok(!/update\(\{[^}]*retention/.test(prefs), "retention must not be written into the preferences blob");
});
