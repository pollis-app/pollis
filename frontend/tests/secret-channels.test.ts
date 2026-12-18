/* Secret channels (#2555): each is its own MLS group with its own room, so the app catches each
   one up on its own and never lets one stand for its group (whose MLS group is the public
   channels'). A claim record, which is for the whole group, never goes to one. */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  channelRoomId,
  firstPublicTextChannel,
  isSecretChannel,
  memberName,
  mlsGroupHandles,
  pickableMembers,
} from "../src/utils/secretChannels.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p: string) => readFileSync(join(root, p), "utf8");

const channels = [
  { id: "plans", visibility: "secret" as const },
  { id: "lounge", visibility: "public" as const },
  { id: "general", visibility: "public" as const },
  { id: "mods", visibility: "secret" as const },
];

test("one handle for the group's MLS group, then one per secret channel", () => {
  assert.deepEqual(mlsGroupHandles(channels), ["lounge", "plans", "mods"]);
  assert.deepEqual(mlsGroupHandles([{ id: "only", visibility: "secret" }]), ["only"]);
  assert.deepEqual(mlsGroupHandles([]), []);
  // An older core sends no visibility: public.
  assert.equal(isSecretChannel({}), false);
});

test("a claim goes to the first public channel, never a secret one", () => {
  assert.equal(firstPublicTextChannel(channels)?.id, "lounge");
  assert.equal(firstPublicTextChannel([channels[0]]), undefined);
});

test("every secret channel's room is kept open, and the app catches each one up", () => {
  const realtime = read("src/hooks/useLiveKitRealtime.ts");
  assert.match(realtime, /if \(channel\.visibility === 'secret'\) \{\s*ids\.push\(channel\.id\);/);
  const shell = read("src/components/Layout/AppShell.tsx");
  assert.doesNotMatch(shell, /group\.channels\[0\]/, "the first channel may be a secret one");
  assert.match(shell, /mlsGroupHandles\(group\.channels\)/);
});

test("typing and call presence go to a secret channel's own room, a public one's to the group's", () => {
  assert.equal(channelRoomId("g1", { id: "plans", visibility: "secret" }), "plans");
  assert.equal(channelRoomId("g1", { id: "lounge", visibility: "public" }), "g1");
  // Not known yet (or an older core): the group's room, which core corrects once resolved.
  assert.equal(channelRoomId("g1", undefined), "g1");
  const main = read("src/components/Layout/MainContent.tsx");
  assert.match(main, /channelRoomId\(chatGroupId, selectedChannel\)/);
  const call = read("src/voice/channelCall.ts");
  assert.match(call, /groupId: channelRoomId\(groupId, known\)/);
});

test("the picker offers the group's people, never bots or anyone already in, by the name shown", () => {
  const members = [
    { user_id: "u_me", username: "mia" },
    { user_id: "u_bot", username: "helper", is_bot: true },
    { user_id: "u_zed", username: "zed", display_name: "Zed" },
    { user_id: "u_ann", username: "ann" },
    { user_id: "u_bo", username: "bo", display_name: "Bo Builder" },
  ];
  const offered = pickableMembers(members, new Set(["u_me"]), "", "en");
  assert.deepEqual(offered.map((m) => m.user_id), ["u_ann", "u_bo", "u_zed"]);
  // Search matches the display name or the handle.
  assert.deepEqual(pickableMembers(members, new Set(), "build", "en").map((m) => m.user_id), ["u_bo"]);
  assert.deepEqual(pickableMembers(members, new Set(), "ZE", "en").map((m) => m.user_id), ["u_zed"]);
  assert.deepEqual(pickableMembers(members, new Set(), "helper", "en"), []);
  assert.equal(memberName({ user_id: "x", username: "zed", display_name: "Zed" }), "Zed");
  assert.equal(memberName({ user_id: "x", username: "zed" }), "zed");
  assert.equal(memberName({ user_id: "x" }), "x");
});

test("a Discord channel never merges into a secret channel, and a private one is never merged", () => {
  const page = read("src/pages/BringInHistoryPage.tsx");
  assert.match(page, /group\.channels\.filter\(\(c\) => !isSecretChannel\(c\)\)/);
  const review = read("src/components/Move/MoveReview.tsx");
  assert.match(review, /choice\.include && c\.private \?/);
});
