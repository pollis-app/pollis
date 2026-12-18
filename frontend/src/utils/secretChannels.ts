// Secret channels (#2555): channels of a group only their own members see, each its own MLS group.

import type { Channel } from "../types";

/** Only its own members see and read it. */
export function isSecretChannel(channel: Pick<Channel, "visibility">): boolean {
  return channel.visibility === "secret";
}

/**
 * One channel id per MLS group the group's channels stand for: the first public channel (every
 * public channel shares the group's MLS group) and each secret channel (its own). Catching each
 * of these up covers every channel the viewer can see.
 */
export function mlsGroupHandles(channels: ReadonlyArray<Pick<Channel, "id" | "visibility">>): string[] {
  const out: string[] = [];
  const firstPublic = channels.find((c) => !isSecretChannel(c));
  if (firstPublic) {
    out.push(firstPublic.id);
  }
  for (const c of channels) {
    if (isSecretChannel(c)) {
      out.push(c.id);
    }
  }
  return out;
}

/**
 * The realtime room a channel's typing and call presence go to: a secret channel's own (its id),
 * a public channel's group's. Core overrides a wrong one once it has resolved the channel; this
 * keeps the renderer from naming the group's room for a secret channel in the first place.
 */
export function channelRoomId(
  groupId: string,
  channel: Pick<Channel, "id" | "visibility"> | null | undefined,
): string {
  return channel && isSecretChannel(channel) ? channel.id : groupId;
}

/** A person a secret channel's picker may offer. */
export interface PickableMember {
  user_id: string;
  username?: string | null;
  display_name?: string | null;
  is_bot?: boolean | null;
}

/**
 * The group's people a picker offers: no bots, nobody in `exclude` (you, or who is already in),
 * filtered by `query` over name and handle, sorted by the name shown.
 */
export function pickableMembers<T extends PickableMember>(
  members: ReadonlyArray<T>,
  exclude: ReadonlySet<string>,
  query: string,
  locale?: string,
): T[] {
  const q = query.trim().toLocaleLowerCase(locale);
  return members
    .filter((m) => !m.is_bot && !exclude.has(m.user_id))
    .filter((m) => {
      if (!q) {
        return true;
      }
      return [m.display_name, m.username].some((s) => (s ?? "").toLocaleLowerCase(locale).includes(q));
    })
    .sort((a, b) => memberName(a).localeCompare(memberName(b), locale));
}

/** The name a row shows for someone: their display name when set, else their handle. */
export function memberName(m: Pick<PickableMember, "user_id" | "username" | "display_name">): string {
  return m.display_name || m.username || m.user_id;
}

/** The first public channel: where something for the whole group goes (a claim record). */
export function firstPublicTextChannel<T extends Pick<Channel, "id" | "visibility">>(
  channels: ReadonlyArray<T>,
): T | undefined {
  return channels.find((c) => !isSecretChannel(c));
}
