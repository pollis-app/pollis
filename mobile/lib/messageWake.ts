// Which ingests a wake-up, a resume or a reconnect runs. Pure. A wake never counts unread itself
// (#1628): Rust's ingest stores what is new and the badges are re-read from Rust's counts.

import type { ConversationKind } from "../hooks/queries/useMessages";

export interface CatchUpTarget {
  id: string;
  kind: ConversationKind;
}

type ListedChannel = { id: string; visibility?: string };

/**
 * One channel per MLS group a group's channels stand for: its first public channel (every public
 * channel shares the group's) and each secret channel (#2555, its own MLS group).
 */
export function mlsGroupHandles(channels: ReadonlyArray<ListedChannel>): string[] {
  const out: string[] = [];
  const firstPublic = channels.find((c) => c.visibility !== "secret");
  if (firstPublic) {
    out.push(firstPublic.id);
  }
  for (const c of channels) {
    if (c.visibility === "secret") {
      out.push(c.id);
    }
  }
  return out;
}

/** ONE ingest per group (it catches up every public channel), one per secret channel, one per DM. */
export function catchUpTargets(
  groups: ReadonlyArray<{ channels: ReadonlyArray<ListedChannel> }>,
  dms: ReadonlyArray<{ id: string }>,
): CatchUpTarget[] {
  const out: CatchUpTarget[] = [];
  for (const g of groups) {
    for (const id of mlsGroupHandles(g.channels)) {
      out.push({ id, kind: "channel" });
    }
  }
  for (const d of dms) {
    out.push({ id: d.id, kind: "dm" });
  }
  return out;
}

/** A DM room is named by conversation id, a group room by group id; the inbox has no messages. */
export function roomCatchUpTarget(
  roomName: string,
  groups: ReadonlyArray<{ id: string; channels: ReadonlyArray<ListedChannel> }>,
  dms: ReadonlyArray<{ id: string }>,
): CatchUpTarget | null {
  if (roomName.startsWith("inbox-")) {
    return null;
  }
  const group = groups.find((g) => g.id === roomName);
  if (group) {
    const first = group.channels.find((c) => c.visibility !== "secret");
    return first ? { id: first.id, kind: "channel" } : null;
  }
  // A secret channel's own room (#2555).
  if (groups.some((g) => g.channels.some((c) => c.id === roomName && c.visibility === "secret"))) {
    return { id: roomName, kind: "channel" };
  }
  if (dms.some((d) => d.id === roomName)) {
    return { id: roomName, kind: "dm" };
  }
  return null;
}
