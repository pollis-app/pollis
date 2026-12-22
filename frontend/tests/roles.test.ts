/* Group roles (#294): the pure rules the role pages, the mention picker and the renderer share. */

import test from "node:test";
import assert from "node:assert/strict";

import {
  adminOnlyRoleNames,
  mentionDraws,
  mentionableRoles,
  membersOfRoles,
  roleLine,
  roleNamesOf,
  rolesOf,
  roleSummary,
} from "../src/utils/roles.ts";
import type { GroupRole } from "../src/types/index.ts";

const tag = (id: string, name: string, mentionable: boolean, member_ids: string[], discord_role_id: string | null = null): GroupRole => ({
  id,
  group_id: "g",
  name,
  mentionable,
  discord_role_id,
  member_ids,
});

const TAGS = [tag("t1", "mods", true, ["u_a", "u_b"]), tag("t2", "staff", false, ["u_c"], "3001")];

test("a member may mention the mentionable tags only; an admin every one, as the core resolves them", () => {
  assert.deepEqual(mentionableRoles(TAGS, false).map((t) => t.name), ["mods"]);
  assert.deepEqual(mentionableRoles(TAGS, true).map((t) => t.name), ["mods", "staff"]);
});

test("the viewer's own tags, so a mention of one draws as theirs", () => {
  assert.deepEqual([...roleNamesOf(TAGS, "u_c")], ["staff"]);
  assert.deepEqual([...roleNamesOf(TAGS, undefined)], []);
});

test("a picked tag chooses only the people the picker offers", () => {
  const offered = new Set(["u_a", "u_c"]);
  assert.deepEqual([...membersOfRoles(TAGS, new Set(["t1"]), offered)], ["u_a"]);
  assert.deepEqual([...membersOfRoles(TAGS, new Set(["t1", "t2"]), offered)].sort(), ["u_a", "u_c"]);
});

test("the summary says how many, who may mention it and where it came from", () => {
  const t = (key: string, opts?: Record<string, unknown>) => (opts ? `${key}:${opts.count}` : key);
  assert.equal(roleSummary(TAGS[0], t), "channels:roles.people:2");
  assert.equal(roleSummary(TAGS[1], t), "channels:roles.people:1 · channels:roles.adminsOnlyMark · channels:roles.fromDiscord");
});

// #2580: a role only admins may mention is a mention only in an admin's message, for every reader.
test("an admin-only role's mention draws only from an admin; a handle that takes its name always draws", () => {
  const adminOnly = adminOnlyRoleNames(TAGS, ["Ann"]);
  assert.deepEqual([...adminOnly], ["staff"]);
  const admins = new Set(["u_admin"]);
  assert.equal(mentionDraws("staff", "u_admin", adminOnly, admins), true);
  assert.equal(mentionDraws("staff", "u_a", adminOnly, admins), false);
  assert.equal(mentionDraws("staff", undefined, adminOnly, admins), false);
  // A mentionable role, or a person, draws from anyone.
  assert.equal(mentionDraws("mods", "u_a", adminOnly, admins), true);
  assert.equal(mentionDraws("ann", "u_a", adminOnly, admins), true);
  // A member named like the admin-only role: the handle wins, so it is a mention of them.
  assert.deepEqual([...adminOnlyRoleNames(TAGS, ["staff"])], []);
});

test("a member's role line lists their roles in the group's order, the Admin role by its name", () => {
  const admin = { ...tag("admin", "admin", true, ["u_a"]), builtin: true } as GroupRole;
  const roles = [admin, ...TAGS, tag("t3", "raid-team", true, ["u_a"])];
  assert.deepEqual(rolesOf(roles, "u_a").map((r) => r.name), ["admin", "mods", "raid-team"]);
  assert.equal(roleLine(roles, "u_a", "Admin"), "Admin · Mods · Raid-team");
  assert.equal(roleLine(roles, "u_nobody", "Admin"), "");
});
