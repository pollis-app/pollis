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
