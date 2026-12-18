// Moving a group off Discord (#1180): the review step's choices and the progress card's numbers.
// Pure.

import type { MoveMappingEntry, MovePreviewChannel, MoveStatus } from "../types/discordMove";

/** The review's "goes to" value for a channel that is created. */
export const NEW_CHANNEL = "__new__";

/** One Discord channel's choice on the review step. */
export interface ChannelChoice {
  include: boolean;
  /** `NEW_CHANNEL`, or the Pollis channel it merges into. */
  target: string;
}

/** The review's starting choices: what the core proposed (a private channel proposes a new secret channel, #2555). */
export function initialChoices(channels: readonly MovePreviewChannel[]): Record<string, ChannelChoice> {
  const out: Record<string, ChannelChoice> = {};
  for (const c of channels) {
    const p = c.proposed;
    out[c.discord_id] =
      p.action === "merge"
        ? { include: true, target: p.pollis_channel_id }
        : { include: p.action === "create", target: NEW_CHANNEL };
  }
  return out;
}

/** `discord_move_configure`'s mapping for the choices, every channel named, in Discord's order. */
export function mappingFrom(
  channels: readonly MovePreviewChannel[],
  choices: Readonly<Record<string, ChannelChoice>>,
): MoveMappingEntry[] {
  return channels.map((c) => {
    const choice = choices[c.discord_id];
    if (!choice || !choice.include) {
      return { discord_id: c.discord_id, action: "skip" };
    }
    if (choice.target === NEW_CHANNEL) {
      return { discord_id: c.discord_id, action: "create" };
    }
    return { discord_id: c.discord_id, action: "merge", pollis_channel_id: choice.target };
  });
}

/** Whole minutes left, rounded up; null when unknown, 0 under a minute. */
export function etaMinutes(status: Pick<MoveStatus, "eta_seconds">): number | null {
  const s = status.eta_seconds;
  if (s === null || !Number.isFinite(s) || s < 0) {
    return null;
  }
  return s < 60 ? 0 : Math.ceil(s / 60);
}

/** A share of the way, 0–1, for the copy's bar: messages when their total is known, else channels. */
export function progressShare(status: Pick<MoveStatus, "messages" | "channels" | "state">): number {
  if (status.state === "live" || status.state === "finished") {
    return 1;
  }
  const { done, total } = status.messages;
  if (total !== null && total > 0) {
    return Math.min(1, Math.max(0, done / total));
  }
  if (status.channels.total > 0) {
    return Math.min(1, Math.max(0, status.channels.done / status.channels.total));
  }
  return 0;
}
