/* Group tags (#294): the pure rules the tag pages, the mention picker and the renderer share. */

import test from "node:test";
import assert from "node:assert/strict";

import { mentionableTags, membersOfTags, tagNamesOf, tagSummary } from "../src/utils/tags.ts";
import type { GroupTag } from "../src/types/index.ts";

const tag = (id: string, name: string, mentionable: boolean, member_ids: string[], discord_role_id: string | null = null): GroupTag => ({
  id,
  group_id: "g",
  name,
  mentionable,
  discord_role_id,
  member_ids,
});

const TAGS = [tag("t1", "mods", true, ["u_a", "u_b"]), tag("t2", "staff", false, ["u_c"], "3001")];

test("a member may mention the mentionable tags only; an admin every one, as the core resolves them", () => {
  assert.deepEqual(mentionableTags(TAGS, false).map((t) => t.name), ["mods"]);
  assert.deepEqual(mentionableTags(TAGS, true).map((t) => t.name), ["mods", "staff"]);
});

test("the viewer's own tags, so a mention of one draws as theirs", () => {
  assert.deepEqual([...tagNamesOf(TAGS, "u_c")], ["staff"]);
  assert.deepEqual([...tagNamesOf(TAGS, undefined)], []);
});

test("a picked tag chooses only the people the picker offers", () => {
  const offered = new Set(["u_a", "u_c"]);
  assert.deepEqual([...membersOfTags(TAGS, new Set(["t1"]), offered)], ["u_a"]);
  assert.deepEqual([...membersOfTags(TAGS, new Set(["t1", "t2"]), offered)].sort(), ["u_a", "u_c"]);
});

test("the summary says how many, who may mention it and where it came from", () => {
  const t = (key: string, opts?: Record<string, unknown>) => (opts ? `${key}:${opts.count}` : key);
  assert.equal(tagSummary(TAGS[0], t), "channels:tags.people:2");
  assert.equal(tagSummary(TAGS[1], t), "channels:tags.people:1 · channels:tags.adminsOnlyMark · channels:tags.fromDiscord");
});
