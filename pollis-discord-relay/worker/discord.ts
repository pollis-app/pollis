// Pure Discord helpers: snowflakes, permission checks, and the shapes the relay passes on.

export const DISCORD_EPOCH = 1420070400000n;
export const SNOWFLAKE_RE = /^[0-9]{1,20}$/;

export function isSnowflake(value: unknown): value is string {
  return typeof value === "string" && SNOWFLAKE_RE.test(value) && BigInt(value) < 1n << 64n;
}

/** The smallest snowflake at `ms`, minus nothing: messages after it are from `ms` on. */
export function snowflakeAt(ms: number): string {
  const v = (BigInt(Math.floor(ms)) - DISCORD_EPOCH) << 22n;
  return v < 0n ? "0" : v.toString();
}

export function snowflakeGt(a: string, b: string): boolean {
  return BigInt(a) > BigInt(b);
}

export const ADMINISTRATOR = 1n << 3n;
export const MANAGE_GUILD = 1n << 5n;

interface RoleLike {
  id: string;
  permissions?: string;
}

/**
 * May `userId` link this server? Owner, or the union of @everyone (role id == guild id) and the
 * member's roles holds Administrator or Manage Server.
 */
export function canManageGuild(
  guild: { id: string; owner_id?: string; roles?: RoleLike[] },
  member: { roles?: string[] } | null,
  userId: string,
): boolean {
  if (guild.owner_id !== undefined && guild.owner_id === userId) {
    return true;
  }
  if (!member) {
    return false;
  }
  const held = new Set([guild.id, ...(member.roles ?? [])]);
  let perms = 0n;
  for (const role of guild.roles ?? []) {
    if (held.has(role.id) && typeof role.permissions === "string" && /^[0-9]+$/.test(role.permissions)) {
      perms |= BigInt(role.permissions);
    }
  }
  return (perms & ADMINISTRATOR) !== 0n || (perms & MANAGE_GUILD) !== 0n;
}

function pick(obj: Record<string, unknown>, fields: readonly string[]): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const f of fields) {
    if (f in obj) {
      out[f] = obj[f];
    }
  }
  return out;
}

export const GUILD_FIELDS = ["id", "name", "icon", "owner_id", "roles", "emojis"] as const;
export const CHANNEL_FIELDS = [
  "id",
  "type",
  "name",
  "position",
  "parent_id",
  "topic",
  "permission_overwrites",
  "last_message_id",
] as const;

export function previewGuild(guild: Record<string, unknown>): Record<string, unknown> {
  return pick(guild, GUILD_FIELDS);
}

export function previewChannels(channels: unknown[]): Record<string, unknown>[] {
  return channels
    .filter((c): c is Record<string, unknown> => typeof c === "object" && c !== null)
    .map((c) => pick(c, CHANNEL_FIELDS));
}

/** Channel types whose messages can be read: text, voice text chat, announcement, stage text chat. */
export const READABLE_CHANNEL_TYPES = new Set([0, 2, 5, 13]);

export interface RelayMessage {
  channel_id: string;
  id: string;
  type: number;
  author: { id: string; username: string; global_name: string | null; bot: boolean };
  content: string;
  timestamp: number;
  edited_timestamp: number | null;
  attachments: { filename: string; size: number; content_type: string | null }[];
  reply_to: string | null;
  sticker_names: string[];
}

export function isoToMs(value: unknown): number | null {
  if (typeof value !== "string") {
    return null;
  }
  const ms = Date.parse(value);
  return Number.isFinite(ms) ? ms : null;
}

/** Keeps only the listed fields. Attachment URLs are signed and expire, so they never pass. */
export function normalizeMessage(raw: Record<string, unknown>, channelId: string): RelayMessage {
  const author = (raw.author ?? {}) as Record<string, unknown>;
  const attachments = Array.isArray(raw.attachments) ? (raw.attachments as Record<string, unknown>[]) : [];
  const stickers = Array.isArray(raw.sticker_items) ? (raw.sticker_items as Record<string, unknown>[]) : [];
  const ref = (raw.message_reference ?? null) as Record<string, unknown> | null;
  const type = typeof raw.type === "number" ? raw.type : 0;
  return {
    channel_id: typeof raw.channel_id === "string" ? raw.channel_id : channelId,
    id: String(raw.id),
    type,
    author: {
      id: String(author.id ?? ""),
      username: String(author.username ?? ""),
      global_name: typeof author.global_name === "string" ? author.global_name : null,
      bot: author.bot === true,
    },
    content: typeof raw.content === "string" ? raw.content : "",
    timestamp: isoToMs(raw.timestamp) ?? 0,
    edited_timestamp: isoToMs(raw.edited_timestamp),
    attachments: attachments.map((a) => ({
      filename: String(a.filename ?? ""),
      size: typeof a.size === "number" ? a.size : 0,
      content_type: typeof a.content_type === "string" ? a.content_type : null,
    })),
    reply_to: type === 19 && ref && typeof ref.message_id === "string" ? ref.message_id : null,
    sticker_names: stickers.map((s) => String(s.name ?? "")),
  };
}
