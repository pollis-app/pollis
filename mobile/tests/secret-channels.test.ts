// Secret channels (#2555): the room a conversation rides, who a picker offers, when leaving
// deletes, and the screens that must never show a secret channel the group's roster.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  PICKER_SEARCH_FROM,
  conversationRoomName,
  isSecretChannel,
  leavingDeletes,
  pickableMembers,
} from "../lib/secretChannels.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p: string) => readFileSync(join(root, p), "utf8");

test("a secret channel is only `visibility: secret`; absent (an older core) is public", () => {
  assert.equal(isSecretChannel({ visibility: "secret" }), true);
  assert.equal(isSecretChannel({ visibility: "public" }), false);
  assert.equal(isSecretChannel({}), false);
  assert.equal(isSecretChannel(null), false);
});

test("typing and live events ride a secret channel's own room, never the group's", () => {
  assert.equal(conversationRoomName("channel", "c1", "g1", { visibility: "secret" }), "c1");
  assert.equal(conversationRoomName("channel", "c1", "g1", { visibility: "public" }), "g1");
  // Not listed yet: the group's room until the listing says otherwise (core overrides meanwhile).
  assert.equal(conversationRoomName("channel", "c1", "g1", null), "g1");
  assert.equal(conversationRoomName("channel", "c1", undefined, null), null);
  assert.equal(conversationRoomName("dm", "d1", "g1", null), "d1");
  assert.equal(conversationRoomName(null, "d1", "g1", null), null);
});

test("a picker offers the group's humans who are not you and not already in, by name", () => {
  const roster = [
    { user_id: "me", username: "me" },
    { user_id: "b", username: "zed", display_name: "Bea" },
    { user_id: "a", username: "amy" },
    { user_id: "bot", username: "helper", is_bot: true },
    { user_id: "in", username: "already" },
  ];
  const ids = (q?: string) =>
    pickableMembers(roster, { me: "me", exclude: new Set(["in"]), query: q }).map((m) => m.user_id);
  assert.deepEqual(ids(), ["a", "b"]);
  assert.deepEqual(ids("bea"), ["b"]);
  assert.deepEqual(ids("@ZED"), ["b"]);
  assert.deepEqual(ids("nobody"), []);
  assert.ok(PICKER_SEARCH_FROM > 0);
});

test("leaving deletes only when you are the one member left", () => {
  assert.equal(leavingDeletes([{ user_id: "me" }], "me"), true);
  assert.equal(leavingDeletes([{ user_id: "me" }, { user_id: "x" }], "me"), false);
  // Not loaded: never claim it deletes.
  assert.equal(leavingDeletes([], "me"), false);
});

test("the member page reads the channel's own roster for a secret channel, never the group's", () => {
  const info = read("app/conversation/info.tsx");
  assert.match(info, /useSecretChannelMembers\(secret \? conversationId : null\)/);
  assert.match(info, /useGroupMembers\(secret \? null : groupId\)/);
  // After leaving, away from a channel this account can no longer read.
  assert.match(info, /onSuccess: \(\) => router\.exitConversation\(\)/);
});

test("create sends visibility and members; anyone may open it, public stays an admin's", () => {
  const hook = read("hooks/queries/useUserGroups.ts");
  assert.match(hook, /visibility: secret \? "secret" : "public",\s*memberIds: secret \? vars\.memberIds \?\? \[\] : \[\],/);
  const sheet = read("components/groups/CreateChannelSheet.tsx");
  assert.match(sheet, /useState<Visibility>\(isAdmin \? "public" : "secret"\)/);
  assert.match(sheet, /accessibilityRole="radiogroup"/);
  const panel = read("components/groups/GroupPanel.tsx");
  assert.match(panel, /isAdmin=\{isAdmin\}/);
});

test("a realtime membership change re-reads every secret channel's members", () => {
  const inbox = read("hooks/useInboxRealtime.ts");
  const arm = inbox.slice(inbox.indexOf('case "membership_changed"'), inbox.indexOf('case "all_mention"'));
  assert.match(arm, /secretChannelQueryKeys\.all/);
  assert.match(read("hooks/queries/useSecretChannels.ts"), /all: \["secret-channel-members"\] as const/);
});

test("a secret channel's header count and @mention list are its own members", () => {
  const chat = read("app/chat/[id].tsx");
  assert.match(chat, /const headerMemberCount = secretChannel \? secretMembers\?\.length : groupMembers\?\.length;/);
  const mentions = read("hooks/useMentionCandidates.ts");
  assert.match(mentions, /useSecretChannelMembers\(secret \? conversationId : null\)/);
  assert.match(mentions, /\.filter\(\(m\) => !inChannel \|\| inChannel\.has\(m\.user_id\)\)/);
});

test("an admin's hidden secret channels show as a count with Delete, and only for admins", () => {
  const settings = read("app/group/settings.tsx");
  assert.match(settings, /\{iAmAdmin && hidden\.length > 0 \? \(/);
  assert.match(settings, /secretChannel\.admin\.count", \{ count: hidden\.length \}/);
  assert.match(settings, /onDeleteChannel\(h\.id\)/);
});
