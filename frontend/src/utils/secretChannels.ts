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

/** The first public channel: where something for the whole group goes (a claim record). */
export function firstPublicTextChannel<T extends Pick<Channel, "id" | "visibility">>(
  channels: ReadonlyArray<T>,
): T | undefined {
  return channels.find((c) => !isSecretChannel(c));
}
