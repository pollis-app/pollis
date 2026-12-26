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
 * The names of the roles only admins may mention (#2580), minus any a member's handle takes (a
 * handle wins the clash, as the core resolves it). A mention of one draws only from an admin.
 */
export function adminOnlyRoleNames(tags: readonly GroupRole[], handles: Iterable<string>): Set<string> {
  const taken = new Set<string>();
  for (const h of handles) {
    taken.add(h.toLowerCase());
  }
  return new Set(tags.filter((t) => !t.mentionable && !taken.has(t.name)).map((t) => t.name));
}

/**
 * Whether `@name` in a message from `senderId` is a mention (#2580): a role only admins may
 * mention is one only when its sender is an admin, so anyone else's is plain text for every
 * reader, the sender included, as the core resolved it on send. Any other name is unaffected.
 */
export function mentionDraws(
  name: string,
  senderId: string | null | undefined,
  adminOnly: ReadonlySet<string> | undefined,
  adminIds: ReadonlySet<string> | undefined,
): boolean {
  if (!adminOnly?.has(name)) {
    return true;
  }
  return !!senderId && !!adminIds?.has(senderId);
}

/**
 * The names `@` may resolve to in a message from `senderId` (#2580): all of them from an admin,
 * else `forMembers`, the same set without the roles only admins may mention.
 */
export function mentionNamesFor(
  all: ReadonlySet<string>,
  forMembers: ReadonlySet<string>,
  adminIds: ReadonlySet<string>,
  senderId: string | null | undefined,
): ReadonlySet<string> {
  return senderId && adminIds.has(senderId) ? all : forMembers;
}

/** The roles `userId` holds, in the group's order (the Admin role first). */
export function rolesOf(tags: readonly GroupRole[], userId: string): GroupRole[] {
  return tags.filter((t) => t.member_ids.includes(userId));
}

/**
 * A member's roles as the one line under their name on the Members page (#2580), e.g.
 * `Admin · Moderators`: the built-in role as `adminLabel` (its translated name), the others with
 * their first letter up, in the group's order. Empty when they hold none.
 */
export function roleLine(tags: readonly GroupRole[], userId: string, adminLabel: string): string {
  return rolesOf(tags, userId)
    .map((t) => (t.builtin ? adminLabel : t.name.charAt(0).toLocaleUpperCase() + t.name.slice(1)))
    .join(" · ");
}

/**
 * #2581: everyone a secret channel's picked roles bring in (`roleIds`), as desktop's
 * `membersOfRoles`: the people a member picker shows as chosen through a role.
 */
export function peopleOfRoles(tags: readonly GroupRole[], roleIds: ReadonlySet<string>): Set<string> {
  const out = new Set<string>();
  for (const tag of tags) {
    if (roleIds.has(tag.id)) {
      for (const id of tag.member_ids) {
        out.add(id);
      }
    }
  }
  return out;
}

/** #2581: `@name` of each role of `roleIds` the group has, in the group's order (Admin first). */
export function roleHandles(tags: readonly GroupRole[], roleIds: readonly string[]): string[] {
  return tags.filter((tag) => roleIds.includes(tag.id)).map((tag) => `@${tag.name}`);
}

/**
 * #2580: the ids of the picked roles (`roleIds`) that `userId` holds, in the group's order: the
 * roles a secret channel's picker and member page name for someone in it "through" a role.
 */
export function rolesBringingIn(tags: readonly GroupRole[], roleIds: ReadonlySet<string>, userId: string): string[] {
  return tags.filter((tag) => roleIds.has(tag.id) && tag.member_ids.includes(userId)).map((tag) => tag.id);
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

