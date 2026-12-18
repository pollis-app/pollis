// Where the bot posts on the Discord server (#2545): one channel, never every channel. The
// invite at the start, each reminder and the closing message all go there.
//
// The public text channel whose slug is `general`; else the first public text channel in
// Discord's order (category position, then channel position). "Public" means `@everyone` can
// view it: the `@everyone` role holds View Channel (or Administrator), and the channel's own
// `@everyone` overwrite does not deny it. A channel's overwrites are its own (one synced with
// its category holds a copy of the category's), so only those count, as Discord counts them.
// When no channel is verifiably public, or Discord did not answer, the bot posts nothing.

import { ADMINISTRATOR, VIEW_CHANNEL } from "./discord.ts";

/** Discord's plain text channel type. */
export const TEXT_CHANNEL = 0;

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

function bits(v: unknown): bigint {
  return typeof v === "string" && /^[0-9]+$/.test(v) ? BigInt(v) : 0n;
}

/** The `@everyone` role's permissions (its id is the server's), or null when not listed. */
export function everyonePermissions(guild: unknown, guildId: string): bigint | null {
  const roles = (guild as { roles?: unknown } | null)?.roles;
  if (!Array.isArray(roles)) {
    return null;
  }
  const everyone = (roles as Record<string, unknown>[]).find((r) => r?.id === guildId);
  return everyone ? bits(everyone.permissions) : null;
}

/** Whether `@everyone` can view `c`: the role's permissions with the channel's own overwrite. */
export function visibleToEveryone(c: ChannelLike, guildId: string, everyone: bigint): boolean {
  if ((everyone & ADMINISTRATOR) !== 0n) {
    return true;
  }
  let perms = everyone;
  if (Array.isArray(c.permission_overwrites)) {
    const o = (c.permission_overwrites as Record<string, unknown>[]).find((x) => x?.id === guildId);
    if (o) {
      perms = (perms & ~bits(o.deny)) | bits(o.allow);
    }
  }
  return (perms & VIEW_CHANNEL) !== 0n;
}

const pos = (c: ChannelLike | undefined) => (typeof c?.position === "number" ? c.position : Number.MAX_SAFE_INTEGER);

/**
 * The one channel the bot posts in, or null (post nothing). `channels` is Discord's
 * `GET /guilds/{id}/channels`; `everyone` the `@everyone` role's permissions (null: unknown).
 */
export function announceChannel(guildId: string, channels: unknown[], everyone: bigint | null): string | null {
  if (everyone === null) {
    return null;
  }
  const all = channels.filter((c): c is ChannelLike => typeof c === "object" && c !== null);
  const byId = new Map(all.map((c) => [String(c.id), c]));
  const publicText = all.filter((c) => c.type === TEXT_CHANNEL && typeof c.id === "string" && visibleToEveryone(c, guildId, everyone));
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
  return sorted.length > 0 ? (sorted[0].id as string) : null;
}

/** Discord markdown's special characters, escaped, so a group name prints as written. */
export function escapeMarkdown(s: string): string {
  return s.replace(/([\\*_~`|>#\[\]()-])/g, "\\$1");
}
