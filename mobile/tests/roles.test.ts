// Group roles (#294): what the composer offers, which mentions are the viewer's, how a role picks
// people in a member picker, a picker's tap, and the realtime nudge.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  ROLE_CANDIDATE_PREFIX,
  togglePick,
  myRoleNames,
  peopleOfRoles,
  roleHandles,
  roleMentionCandidates,
  type GroupRole,
} from "../lib/roles.ts";
import { rankMentionCandidates } from "../lib/mentions.ts";
import { decodeRealtimeEvent, isTrustedOrigin } from "../lib/realtime/events.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (p: string) => readFileSync(join(root, p), "utf8");

function tag(name: string, members: string[], mentionable = true): GroupRole {
  return { id: `t_${name}`, group_id: "g1", name, mentionable, discord_role_id: null, member_ids: members, builtin: false };
}

const TAGS = [tag("mods", ["u_ann", "u_bo"]), tag("staff", ["u_me"], false), tag("raid-team", [])];

test("the composer offers every tag to an admin and the mentionable ones to anyone else", () => {
  assert.deepEqual(
    roleMentionCandidates(TAGS, false).map((c) => c.username),
    ["mods", "raid-team"],
  );
  const admin = roleMentionCandidates(TAGS, true);
  assert.deepEqual(admin.map((c) => c.username), ["mods", "staff", "raid-team"]);
  // Never a user id, and it says how many people it reaches.
  assert.ok(admin.every((c) => c.userId.startsWith(ROLE_CANDIDATE_PREFIX)));
  assert.equal(admin[0].roleMembers, 2);
});

test("a tag ranks with the people by its name", () => {
  const people = [{ userId: "u_mo", username: "mona" }];
  const ranked = rankMentionCandidates([...people, ...roleMentionCandidates(TAGS, false)], "mo");
  assert.deepEqual(ranked.map((c) => c.username), ["mods", "mona"]);
});

test("a mention of a tag the viewer is in is theirs", () => {
  assert.deepEqual([...myRoleNames(TAGS, "u_me")], ["staff"]);
  assert.deepEqual([...myRoleNames(TAGS, "u_bo")], ["mods"]);
  assert.equal(myRoleNames(TAGS, null).size, 0);
});

test("#2581: a secret channel's picked roles bring in their people, and are named in the group's order", () => {
  assert.deepEqual([...peopleOfRoles(TAGS, new Set(["t_mods", "t_staff"]))].sort(), ["u_ann", "u_bo", "u_me"]);
  // An empty role brings nobody now; whoever gets it later joins.
  assert.equal(peopleOfRoles(TAGS, new Set(["t_raid-team"])).size, 0);
  assert.deepEqual(roleHandles(TAGS, ["t_staff", "t_mods", "t_gone"]), ["@mods", "@staff"]);
});

test("a picker's tap flips one person, leaving the rest", () => {
  assert.deepEqual([...togglePick(new Set(["u_ann"]), "u_bo")].sort(), ["u_ann", "u_bo"]);
  assert.deepEqual([...togglePick(new Set(["u_ann", "u_bo"]), "u_ann")], ["u_bo"]);
});

test("the DS's tags nudge decodes with its group, only from the DS, and the inbox re-reads", () => {
  const event = decodeRealtimeEvent(JSON.stringify({ type: "roles_changed", group_id: "g1" }));
  assert.deepEqual(event, { type: "roles_changed", group_id: "g1" });
  assert.ok(isTrustedOrigin(event!, false));
  assert.equal(isTrustedOrigin(event!, true), false);
  assert.equal(decodeRealtimeEvent(JSON.stringify({ type: "roles_changed" })), null);
  assert.match(read("hooks/useInboxRealtime.ts"), /case "roles_changed":[\s\S]*?roleQueryKeys\.group\(event\.group_id\)/);
});

test("every Tags page is a registered route and opens in the iPad pane", () => {
  const layout = read("app/_layout.tsx");
  const pane = read("components/pane/paneContext.ts");
  const md = read("components/MasterDetail.tsx");
  for (const route of ["group/roles", "group/role"]) {
    assert.match(layout, new RegExp(`name="${route}"`), route);
    assert.match(pane, new RegExp(`"/${route}"`), route);
    assert.match(md, new RegExp(`"/${route}": `), route);
  }
});

test("a pick-one setting is a radio list, and only an admin's pickers offer tags", () => {
  const page = read("app/group/role.tsx");
  assert.match(page, /accessibilityRole="radiogroup"/);
  assert.match(page, /<RadioRow[\s\S]*testID="radio-role-anyone"/);
  // #2581: the role rows give a secret channel to roles; only an admin gets them.
  assert.match(read("components/groups/CreateChannelSheet.tsx"), /roles=\{isAdmin \? \{ tags,/);
  assert.match(read("app/conversation/add-members.tsx"), /roles=\{iAmAdmin \? \{ tags,/);
});
