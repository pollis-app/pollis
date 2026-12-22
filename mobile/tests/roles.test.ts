// Group roles (#294): what the composer offers, which mentions are the viewer's, how a role picks
// people in a member picker, a picker's tap, and the realtime nudge.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  ROLE_CANDIDATE_PREFIX,
  adminOnlyRoleNames,
  mentionDraws,
  mentionNamesFor,
  roleLine,
  rolesOf,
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

// #2580: a role only admins may mention is a mention only in an admin's message, for every reader.
test("an admin-only role's mention draws only from an admin; a handle that takes its name always draws", () => {
  const adminOnly = adminOnlyRoleNames(TAGS, ["Ann"]);
  assert.deepEqual([...adminOnly], ["staff"]);
  const admins = new Set(["u_admin"]);
  assert.equal(mentionDraws("staff", "u_admin", adminOnly, admins), true);
  assert.equal(mentionDraws("staff", "u_bo", adminOnly, admins), false);
  assert.equal(mentionDraws("mods", "u_bo", adminOnly, admins), true);
  assert.deepEqual([...adminOnlyRoleNames(TAGS, ["staff"])], []);
  const all = new Set(["mods", "staff", "ann"]);
  const forMembers = new Set(["mods", "ann"]);
  assert.equal(mentionNamesFor(all, forMembers, admins, "u_admin"), all);
  assert.equal(mentionNamesFor(all, forMembers, admins, "u_bo"), forMembers);
  assert.equal(mentionNamesFor(all, forMembers, admins, null), forMembers);
});

test("a member's role line lists their roles in the group's order, the Admin role by its name", () => {
  const admin: GroupRole = { ...tag("admin", ["u_ann"]), id: "admin", builtin: true };
  const roles = [admin, ...TAGS];
  assert.deepEqual(rolesOf(roles, "u_ann").map((r) => r.name), ["admin", "mods"]);
  assert.equal(roleLine(roles, "u_ann", "Admin"), "Admin · Mods");
  assert.equal(roleLine(roles, "u_nobody", "Admin"), "");
});

test("a picker and the profile draw the one list-choice row, never a bare checkbox (#2580)", () => {
  const picker = read("components/groups/MemberPicker.tsx");
  assert.match(picker, /<RadioRow[\s\S]*kind="checkbox"/);
  assert.doesNotMatch(read("components/ui.tsx"), /export function Checkbox\b/);
  assert.match(read("components/groups/MemberRoles.tsx"), /kind="checkbox"/);
});
