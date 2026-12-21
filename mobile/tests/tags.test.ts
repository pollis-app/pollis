// Group tags (#294): what the composer offers, which mentions are the viewer's, how a tag picks
// people in a member picker, what a tag page's save sends, and the realtime nudge.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  TAG_CANDIDATE_PREFIX,
  applyTagPick,
  memberChanges,
  myTagNames,
  tagMentionCandidates,
  tagPick,
  type GroupTag,
} from "../lib/tags.ts";
import { rankMentionCandidates } from "../lib/mentions.ts";
import { decodeRealtimeEvent, isTrustedOrigin } from "../lib/realtime/events.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p: string) => readFileSync(join(root, p), "utf8");

function tag(name: string, members: string[], mentionable = true): GroupTag {
  return { id: `t_${name}`, group_id: "g1", name, mentionable, discord_role_id: null, member_ids: members };
}

const TAGS = [tag("mods", ["u_ann", "u_bo"]), tag("staff", ["u_me"], false), tag("raid-team", [])];

test("the composer offers every tag to an admin and the mentionable ones to anyone else", () => {
  assert.deepEqual(
    tagMentionCandidates(TAGS, false).map((c) => c.username),
    ["mods", "raid-team"],
  );
  const admin = tagMentionCandidates(TAGS, true);
  assert.deepEqual(admin.map((c) => c.username), ["mods", "staff", "raid-team"]);
  // Never a user id, and it says how many people it reaches.
  assert.ok(admin.every((c) => c.userId.startsWith(TAG_CANDIDATE_PREFIX)));
  assert.equal(admin[0].tagMembers, 2);
});

test("a tag ranks with the people by its name", () => {
  const people = [{ userId: "u_mo", username: "mona" }];
  const ranked = rankMentionCandidates([...people, ...tagMentionCandidates(TAGS, false)], "mo");
  assert.deepEqual(ranked.map((c) => c.username), ["mods", "mona"]);
});

test("a mention of a tag the viewer is in is theirs", () => {
  assert.deepEqual([...myTagNames(TAGS, "u_me")], ["staff"]);
  assert.deepEqual([...myTagNames(TAGS, "u_bo")], ["mods"]);
  assert.equal(myTagNames(TAGS, null).size, 0);
});

test("picking a tag picks its people the picker offers, and un-picks them once all are in", () => {
  const mods = TAGS[0];
  // Bo is already in the channel, so the picker does not offer them.
  const first = tagPick(mods, ["u_ann", "u_cy"], new Set());
  assert.deepEqual(first, { ids: ["u_ann"], all: false });
  const after = applyTagPick(new Set(["u_cy"]), first.ids, true);
  assert.deepEqual([...after].sort(), ["u_ann", "u_cy"]);
  assert.equal(tagPick(mods, ["u_ann", "u_cy"], after).all, true);
  assert.deepEqual([...applyTagPick(after, ["u_ann"], false)], ["u_cy"]);
  // A tag with no one the picker offers picks nothing and is never "all picked".
  assert.deepEqual(tagPick(TAGS[2], ["u_ann"], new Set()), { ids: [], all: false });
});

test("a tag page's save sends only who joins and who leaves", () => {
  assert.deepEqual(memberChanges(["u_ann", "u_bo"], new Set(["u_bo", "u_cy"])), { add: ["u_cy"], remove: ["u_ann"] });
  assert.deepEqual(memberChanges(["u_ann"], new Set(["u_ann"])), { add: [], remove: [] });
});

test("the DS's tags nudge decodes with its group, only from the DS, and the inbox re-reads", () => {
  const event = decodeRealtimeEvent(JSON.stringify({ type: "tags_changed", group_id: "g1" }));
  assert.deepEqual(event, { type: "tags_changed", group_id: "g1" });
  assert.ok(isTrustedOrigin(event!, false));
  assert.equal(isTrustedOrigin(event!, true), false);
  assert.equal(decodeRealtimeEvent(JSON.stringify({ type: "tags_changed" })), null);
  assert.match(read("hooks/useInboxRealtime.ts"), /case "tags_changed":[\s\S]*?tagQueryKeys\.group\(event\.group_id\)/);
});

test("every Tags page is a registered route and opens in the iPad pane", () => {
  const layout = read("app/_layout.tsx");
  const pane = read("components/pane/paneContext.ts");
  const md = read("components/MasterDetail.tsx");
  for (const route of ["group/tags", "group/tag"]) {
    assert.match(layout, new RegExp(`name="${route}"`), route);
    assert.match(pane, new RegExp(`"/${route}"`), route);
    assert.match(md, new RegExp(`"/${route}": `), route);
  }
});

test("a pick-one setting is a radio list, and only an admin's pickers offer tags", () => {
  const page = read("app/group/tag.tsx");
  assert.match(page, /accessibilityRole="radiogroup"/);
  assert.match(page, /<RadioRow[\s\S]*testID="radio-tag-anyone"/);
  assert.match(read("components/groups/CreateChannelSheet.tsx"), /tags=\{isAdmin \? tags : undefined\}/);
  assert.match(read("app/conversation/add-members.tsx"), /tags=\{iAmAdmin \? tags : undefined\}/);
});
