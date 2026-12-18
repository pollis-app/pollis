/* Secret channels (#2555): each is its own MLS group with its own room, so the app catches each
   one up on its own and never lets one stand for its group (whose MLS group is the public
   channels'). A claim record, which is for the whole group, never goes to one. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { firstPublicTextChannel, isSecretChannel, mlsGroupHandles } from "../src/utils/secretChannels.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p: string) => readFileSync(join(root, p), "utf8");

const channels = [
  { id: "plans", visibility: "secret" as const, channel_type: "text" as const },
  { id: "lounge", visibility: "public" as const, channel_type: "voice" as const },
  { id: "general", visibility: "public" as const, channel_type: "text" as const },
  { id: "mods", visibility: "secret" as const, channel_type: "text" as const },
];

test("one handle for the group's MLS group, then one per secret channel", () => {
  assert.deepEqual(mlsGroupHandles(channels), ["lounge", "plans", "mods"]);
  assert.deepEqual(mlsGroupHandles([{ id: "only", visibility: "secret" }]), ["only"]);
  assert.deepEqual(mlsGroupHandles([]), []);
  // An older core sends no visibility: public.
  assert.equal(isSecretChannel({}), false);
});

test("a claim goes to the first public text channel, never a secret one", () => {
  assert.equal(firstPublicTextChannel(channels)?.id, "general");
  assert.equal(firstPublicTextChannel([channels[0]]), undefined);
});

test("every secret channel's room is kept open, and the app catches each one up", () => {
  const realtime = read("src/hooks/useLiveKitRealtime.ts");
  assert.match(realtime, /if \(channel\.visibility === 'secret'\) \{\s*ids\.push\(channel\.id\);/);
  const shell = read("src/components/Layout/AppShell.tsx");
  assert.doesNotMatch(shell, /group\.channels\[0\]/, "the first channel may be a secret one");
  assert.match(shell, /mlsGroupHandles\(group\.channels\)/);
});
