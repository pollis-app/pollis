// Group tags (#294): pure helpers the tag pages, the mention picker and the message renderer share.

import type { GroupTag } from "../types";

type T = (key: string, options?: Record<string, unknown>) => string;

/** A tag's one-line summary under its name: how many people, who may mention it, where it came from. */
export function tagSummary(tag: GroupTag, t: T): string {
  const parts = [t("channels:tags.people", { count: tag.member_ids.length })];
  if (!tag.mentionable) {
    parts.push(t("channels:tags.adminsOnlyMark"));
  }
  if (tag.discord_role_id) {
    parts.push(t("channels:tags.fromDiscord"));
  }
  return parts.join(" · ");
}

/**
 * The tags `isAdmin` may mention: every one for an admin, the mentionable ones for anyone else.
 * As pollis-core resolves them on send (`groups::tags::mention_audience`).
 */
export function mentionableTags(tags: ReadonlyArray<GroupTag>, isAdmin: boolean): GroupTag[] {
  return tags.filter((tag) => isAdmin || tag.mentionable);
}

/** The lower-case names of the tags `userId` is in, so a mention of one draws as theirs. */
export function tagNamesOf(tags: ReadonlyArray<GroupTag>, userId: string | undefined): Set<string> {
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

/** Every person in the tags `tagIds` picks, among `offered` (whoever the picker may offer). */
export function membersOfTags(
  tags: ReadonlyArray<GroupTag>,
  tagIds: ReadonlySet<string>,
  offered: ReadonlySet<string>,
): Set<string> {
  const out = new Set<string>();
  for (const tag of tags) {
    if (tagIds.has(tag.id)) {
      for (const id of tag.member_ids) {
        if (offered.has(id)) {
          out.add(id);
        }
      }
    }
  }
  return out;
}
