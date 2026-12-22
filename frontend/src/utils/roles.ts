// Group roles (#294): pure helpers the role pages, the mention picker and the message renderer share.

import type { GroupRole } from "../types";

type T = (key: string, options?: Record<string, unknown>) => string;

/** The built-in Admin role's id (Rust `pollis_api::roles::ADMIN_ROLE_ID`). */
export const ADMIN_ROLE_ID = "admin";

/** A role's one-line summary under its name: how many people, who may mention it, where it came from. */
export function roleSummary(tag: GroupRole, t: T): string {
  const parts = [t("channels:roles.people", { count: tag.member_ids.length })];
  if (tag.builtin) {
    parts.push(t("channels:roles.builtIn"));
  }
  if (!tag.mentionable) {
    parts.push(t("channels:roles.adminsOnlyMark"));
  }
  if (tag.discord_role_id) {
    parts.push(t("channels:roles.fromDiscord"));
  }
  return parts.join(" · ");
}

/**
 * The roles `isAdmin` may mention: every one for an admin, the mentionable ones for anyone else.
 * As pollis-core resolves them on send (`groups::roles::mention_audience`).
 */
export function mentionableRoles(tags: ReadonlyArray<GroupRole>, isAdmin: boolean): GroupRole[] {
  return tags.filter((tag) => isAdmin || tag.mentionable);
}

/** The lower-case names of the roles `userId` is in, so a mention of one draws as theirs. */
export function roleNamesOf(tags: ReadonlyArray<GroupRole>, userId: string | undefined): Set<string> {
  const out = new Set<string>();
  if (!userId) {
    return out;
  }
  for (const tag of tags) {
    if (tag.member_ids.includes(userId)) {
      out.add(tag.name);
    }
  }
  return out;
}

/**
 * #2581: `@name` of each role of `roleIds` the group has, in the group's order (Admin first).
 * Ids the list does not know (a role deleted a moment ago) are left out.
 */
export function roleHandles(tags: ReadonlyArray<GroupRole>, roleIds: ReadonlyArray<string>): string[] {
  return tags.filter((tag) => roleIds.includes(tag.id)).map((tag) => `@${tag.name}`);
}

/**
 * The names of the roles only admins may mention (#2580), minus any a member's handle takes (a
 * handle wins the clash, as the core resolves it). A mention of one draws only from an admin.
 */
export function adminOnlyRoleNames(tags: ReadonlyArray<GroupRole>, handles: Iterable<string>): Set<string> {
  const taken = new Set<string>();
  for (const h of handles) {
    taken.add(h.toLowerCase());
  }
  return new Set(tags.filter((tag) => !tag.mentionable && !taken.has(tag.name)).map((tag) => tag.name));
}

/**
 * Whether `@name` in a message from `senderId` is a mention (#2580): a role only admins may
 * mention is one only when its sender is an admin, so anyone else's is plain text for every
 * reader, the sender included, as the core resolved it on send. Any other name is unaffected.
 */
export function mentionDraws(
  name: string,
  senderId: string | undefined,
  adminOnly: ReadonlySet<string> | undefined,
  adminIds: ReadonlySet<string> | undefined,
): boolean {
  if (!adminOnly?.has(name)) {
    return true;
  }
  return !!senderId && !!adminIds?.has(senderId);
}

/** The roles `userId` holds, in the group's order (the Admin role first). */
export function rolesOf(tags: ReadonlyArray<GroupRole>, userId: string): GroupRole[] {
  return tags.filter((tag) => tag.member_ids.includes(userId));
}

/**
 * A member's roles as the one line under their name on the Members page (#2580), e.g.
 * `Admin · Moderators`: the built-in role as `adminLabel` (its translated name), the others with
 * their first letter up, in the group's order. Empty when they hold none.
 */
export function roleLine(tags: ReadonlyArray<GroupRole>, userId: string, adminLabel: string): string {
  return rolesOf(tags, userId)
    .map((tag) => (tag.builtin ? adminLabel : tag.name.charAt(0).toLocaleUpperCase() + tag.name.slice(1)))
    .join(" · ");
}

/**
 * #2580: the ids of the picked roles (`roleIds`) that `userId` holds, in the group's order: the
 * roles a secret channel's picker and member page name for someone in it "through" a role.
 */
export function rolesBringingIn(tags: ReadonlyArray<GroupRole>, roleIds: ReadonlySet<string>, userId: string): string[] {
  return tags.filter((tag) => roleIds.has(tag.id) && tag.member_ids.includes(userId)).map((tag) => tag.id);
}

/** Every person in the roles `roleIds` picks, among `offered` (whoever the picker may offer). */
export function membersOfRoles(
  tags: ReadonlyArray<GroupRole>,
  roleIds: ReadonlySet<string>,
  offered: ReadonlySet<string>,
): Set<string> {
  const out = new Set<string>();
  for (const tag of tags) {
    if (roleIds.has(tag.id)) {
      for (const id of tag.member_ids) {
        if (offered.has(id)) {
          out.add(id);
        }
      }
    }
  }
  return out;
}
