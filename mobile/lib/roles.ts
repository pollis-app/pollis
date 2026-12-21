// Group roles (#294): named subsets of a group's members (`@moderators`) its admins manage. A role
// mentions its members who can see the channel, and an admin may pick one to choose all its
// members for a secret channel; it grants nothing. Pure rules, shared by the screens and pinned by
// tests/roles.test.ts. Desktop's twin lives in frontend/src.

import type { MentionCandidate } from "./mentions";

/** One role, as `list_group_roles` returns it (Rust `GroupRole`). */
export interface GroupRole {
  id: string;
  group_id: string;
  /** What follows `@`: `a-z`, `0-9`, `_` and `-`. */
  name: string;
  /** `false`: only the group's admins may mention it. */
  mentionable: boolean;
  /** The Discord role a move seeded it from (#1180). */
  discord_role_id: string | null;
  member_ids: string[];
  /** The built-in Admin role ([`ADMIN_ROLE_ID`]): its members are the group's admins; no rename, no delete. */
  builtin: boolean;
}

/** The built-in Admin role's id (Rust `pollis_api::roles::ADMIN_ROLE_ID`). */
export const ADMIN_ROLE_ID = "admin";

/** The prefix a role's mention candidate id carries, so it never collides with a user id. */
export const ROLE_CANDIDATE_PREFIX = "tag:";

/**
 * The roles a composer offers after `@`: every role for an admin, the mentionable ones for anyone
 * else (a mention an admin-only role would not notify anyone from them). Ranked with the people
 * by `rankMentionCandidates`, which matches on `username`, the role's name here.
 */
export function roleMentionCandidates(tags: readonly GroupRole[], isAdmin: boolean): MentionCandidate[] {
  return tags
    .filter((t) => isAdmin || t.mentionable)
    .map((t) => ({ userId: `${ROLE_CANDIDATE_PREFIX}${t.id}`, username: t.name, roleMembers: t.member_ids.length }));
}

/** Lower-case names of the roles `me` is in: a mention of one draws as a mention of you. */
export function myRoleNames(tags: readonly GroupRole[], me: string | null | undefined): Set<string> {
  return new Set(me ? tags.filter((t) => t.member_ids.includes(me)).map((t) => t.name) : []);
}

/**
 * Picking a role in a member picker: its members the picker offers (`pickable`), and whether all of
 * them are picked already (the role's row then reads checked and a tap un-picks them).
 */
export function rolePick(
  tag: GroupRole,
  pickable: readonly string[],
  selected: ReadonlySet<string>,
): { ids: string[]; all: boolean } {
  const offered = new Set(pickable);
  const ids = tag.member_ids.filter((id) => offered.has(id));
  return { ids, all: ids.length > 0 && ids.every((id) => selected.has(id)) };
}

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

/** `selected` with a role's `ids` all picked (`on`) or all un-picked. */
export function applyRolePick(selected: ReadonlySet<string>, ids: readonly string[], on: boolean): Set<string> {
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
