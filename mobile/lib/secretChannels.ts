// Secret channels (#2555): channels of a group only their own members see or read, each its own
// MLS group with its own realtime room. Pure rules, shared by the screens and pinned by
// tests/secret-channels.test.ts. Desktop's twin is frontend/src/utils/secretChannels.ts.

type Visible = { visibility?: string | null };

/** Only its own members see and read it. */
export function isSecretChannel(channel: Visible | null | undefined): boolean {
  return channel?.visibility === "secret";
}

/**
 * The realtime room a conversation's typing and live events ride: a DM's own id, a public
 * channel's group, a secret channel's own id (it is its own MLS group, so the group's room
 * would tell every member of the group someone is typing in it).
 */
export function conversationRoomName(
  kind: "channel" | "dm" | null,
  conversationId: string | null,
  groupId: string | null | undefined,
  channel: Visible | null | undefined,
): string | null {
  if (kind === "dm") {
    return conversationId;
  }
  if (kind !== "channel") {
    return null;
  }
  if (isSecretChannel(channel)) {
    return conversationId;
  }
  return groupId ?? null;
}

/** A group member as the pickers read them (the roster's row). */
export interface PickableMember {
  user_id: string;
  username?: string | null;
  display_name?: string | null;
  is_bot?: boolean;
}

/**
 * The people a picker offers: group members who are not the viewer, not a bot and not already
 * in the channel, by name. A search narrows by display name or handle, ignoring case and `@`.
 */
export function pickableMembers<T extends PickableMember>(
  roster: readonly T[],
  opts: { me: string | null | undefined; exclude?: ReadonlySet<string>; query?: string },
): T[] {
  const q = (opts.query ?? "").trim().replace(/^@/, "").toLocaleLowerCase();
  const name = (m: T) => (m.display_name?.trim() || m.username || m.user_id).toLocaleLowerCase();
  return roster
    .filter((m) => m.user_id !== opts.me && m.is_bot !== true && !(opts.exclude?.has(m.user_id) ?? false))
    .filter((m) => {
      if (!q) {
        return true;
      }
      return (
        (m.display_name ?? "").toLocaleLowerCase().includes(q) ||
        (m.username ?? "").toLocaleLowerCase().includes(q)
      );
    })
    .sort((a, b) => name(a).localeCompare(name(b)));
}

/** A picker with more people than this shows a search field above them. */
export const PICKER_SEARCH_FROM = 6;

/** Whether the viewer leaving would empty the channel (the DS then deletes it and its history). */
export function leavingDeletes(members: readonly { user_id: string }[], me: string | null | undefined): boolean {
  return members.length > 0 && members.every((m) => m.user_id === me);
}
