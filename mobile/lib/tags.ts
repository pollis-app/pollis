// Group tags (#294): named subsets of a group's members (`@moderators`) its admins manage. A tag
// mentions its members who can see the channel, and an admin may pick one to choose all its
// members for a secret channel; it grants nothing. Pure rules, shared by the screens and pinned by
// tests/tags.test.ts. Desktop's twin lives in frontend/src.

import type { MentionCandidate } from "./mentions";

/** One tag, as `list_group_tags` returns it (Rust `GroupTag`). */
export interface GroupTag {
  id: string;
  group_id: string;
  /** What follows `@`: `a-z`, `0-9`, `_` and `-`. */
  name: string;
  /** `false`: only the group's admins may mention it. */
  mentionable: boolean;
  /** The Discord role a move seeded it from (#1180). */
  discord_role_id: string | null;
  member_ids: string[];
}

/** The prefix a tag's mention candidate id carries, so it never collides with a user id. */
export const TAG_CANDIDATE_PREFIX = "tag:";

/**
 * The tags a composer offers after `@`: every tag for an admin, the mentionable ones for anyone
 * else (a mention an admin-only tag would not notify anyone from them). Ranked with the people
 * by `rankMentionCandidates`, which matches on `username`, the tag's name here.
 */
export function tagMentionCandidates(tags: readonly GroupTag[], isAdmin: boolean): MentionCandidate[] {
  return tags
    .filter((t) => isAdmin || t.mentionable)
    .map((t) => ({ userId: `${TAG_CANDIDATE_PREFIX}${t.id}`, username: t.name, tagMembers: t.member_ids.length }));
}

/** Lower-case names of the tags `me` is in: a mention of one draws as a mention of you. */
export function myTagNames(tags: readonly GroupTag[], me: string | null | undefined): Set<string> {
  return new Set(me ? tags.filter((t) => t.member_ids.includes(me)).map((t) => t.name) : []);
}

/**
 * Picking a tag in a member picker: its members the picker offers (`pickable`), and whether all of
 * them are picked already (the tag's row then reads checked and a tap un-picks them).
 */
export function tagPick(
  tag: GroupTag,
  pickable: readonly string[],
  selected: ReadonlySet<string>,
): { ids: string[]; all: boolean } {
  const offered = new Set(pickable);
  const ids = tag.member_ids.filter((id) => offered.has(id));
  return { ids, all: ids.length > 0 && ids.every((id) => selected.has(id)) };
}

/** `selected` with a tag's `ids` all picked (`on`) or all un-picked. */
/** `selected` with `id` flipped: in when it was out, out when it was in (a member picker's tap). */
export function togglePick(selected: ReadonlySet<string>, id: string): Set<string> {
  const next = new Set(selected);
  if (next.has(id)) {
    next.delete(id);
  } else {
    next.add(id);
  }
  return next;
}

export function applyTagPick(selected: ReadonlySet<string>, ids: readonly string[], on: boolean): Set<string> {
  const next = new Set(selected);
  for (const id of ids) {
    if (on) {
      next.add(id);
    } else {
      next.delete(id);
    }
  }
  return next;
}

/** What a save of the tag page sends: who joins and who leaves, from the tag's members and the picks. */
export function memberChanges(
  current: readonly string[],
  picked: ReadonlySet<string>,
): { add: string[]; remove: string[] } {
  const had = new Set(current);
  return {
    add: [...picked].filter((id) => !had.has(id)),
    remove: current.filter((id) => !picked.has(id)),
  };
}
