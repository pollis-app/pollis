// Where the bot posts on the Discord server (#2545): one channel, never every channel. The
// invite at the start, each reminder and the closing message all go there.
//
// The public text channel whose slug is `general`; else the first public text channel in
// Discord's order (category position, then channel position); else the first channel the
// move copies. "Public" means `@everyone` is not denied View Channel on it or its category.

import { VIEW_CHANNEL } from "./discord.ts";

/** Discord's plain text channel type. */
export const TEXT_CHANNEL = 0;
/** Discord's category channel type. */
export const CATEGORY_CHANNEL = 4;

interface ChannelLike {
  id?: unknown;
  type?: unknown;
  name?: unknown;
  position?: unknown;
  parent_id?: unknown;
  permission_overwrites?: unknown;
}

/**
 * A channel name's slug, as `pollis_api::channel_slug::derive_channel_slug` makes it for
 * ASCII names: lowercase letters and digits kept, every other run one `-`, trimmed. Only used
 * to recognise `general` (Discord already lowercases and hyphenates text channel names).
 */
export function channelSlug(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** Whether `@everyone` (role id = server id) is denied View Channel by these overwrites. */
function hidden(overwrites: unknown, guildId: string): boolean {
  if (!Array.isArray(overwrites)) {
    return false;
  }
  const everyone = (overwrites as Record<string, unknown>[]).find((o) => o?.id === guildId);
  const deny = typeof everyone?.deny === "string" && /^[0-9]+$/.test(everyone.deny) ? BigInt(everyone.deny) : 0n;
  return (deny & VIEW_CHANNEL) !== 0n;
}

const pos = (c: ChannelLike | undefined) => (typeof c?.position === "number" ? c.position : Number.MAX_SAFE_INTEGER);

/**
 * The one channel the bot posts in. `channels` is Discord's `GET /guilds/{id}/channels`;
 * `mapped` the Discord ids the move copies, in the app's order (the fallback).
 */
export function announceChannel(guildId: string, channels: unknown[], mapped: string[]): string | null {
  const all = channels.filter((c): c is ChannelLike => typeof c === "object" && c !== null);
  const byId = new Map(all.map((c) => [String(c.id), c]));
  const publicText = all.filter((c) => {
    if (c.type !== TEXT_CHANNEL || typeof c.id !== "string") {
      return false;
    }
    const parent = typeof c.parent_id === "string" ? byId.get(c.parent_id) : undefined;
    return !hidden(c.permission_overwrites, guildId) && !(parent && hidden(parent.permission_overwrites, guildId));
  });
  const general = publicText.find((c) => typeof c.name === "string" && channelSlug(c.name) === "general");
  if (general) {
    return general.id as string;
  }
  // Discord's order: channels with no category first, then by category position, then by
  // their own position (and id, as Discord breaks ties).
  const categoryPos = (c: ChannelLike) => (typeof c.parent_id === "string" ? pos(byId.get(c.parent_id)) : -1);
  const sorted = [...publicText].sort(
    (a, b) =>
      categoryPos(a) - categoryPos(b) ||
      pos(a) - pos(b) ||
      (BigInt(a.id as string) < BigInt(b.id as string) ? -1 : 1),
  );
  if (sorted.length > 0) {
    return sorted[0].id as string;
  }
  return mapped[0] ?? null;
}

/** Discord markdown's special characters, escaped, so a group name prints as written. */
export function escapeMarkdown(s: string): string {
  return s.replace(/([\\*_~`|>#\[\]()-])/g, "\\$1");
}
