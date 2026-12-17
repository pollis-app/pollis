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

/** Discord's id for every account deleted before the copy ("Deleted User"). */
export const DELETED_USER_ID = "456226577798135808";

/** Bits the relay sets or reads. */
export const SEND_MESSAGES = 1n << 11n;
export const VIEW_CHANNEL = 1n << 10n;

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
  attachments: RelayAttachment[];
  reply_to: string | null;
  sticker_names: string[];
}

/**
 * An attachment as the App sees it. `url` is Discord's signed CDN link
 * (#2462): passed through on a pull for the App to download the file while it
 * is valid, never stored here.
 */
export interface RelayAttachment {
  /** Discord's attachment id: notes which files a re-fetch should try again (#2545). */
  id?: string;
  filename: string;
  size: number;
  content_type: string | null;
  url: string | null;
  width?: number;
  height?: number;
}

/** Discord's attachment host: the only one whose links are passed on. */
export const ATTACHMENT_HOST = "cdn.discordapp.com";

/** An https link on Discord's attachment host, or null. */
export function attachmentUrl(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }
  try {
    const u = new URL(value);
    return u.protocol === "https:" && u.hostname === ATTACHMENT_HOST && !u.port && !u.username && !u.password
      ? u.toString()
      : null;
  } catch {
    return null;
  }
}

/** An attachment an edited message still has, without its link (#2462). */
export interface EditAttachment {
  filename: string;
  size: number;
  content_type: string | null;
}

/** At most this many attachments are kept with a buffered edit (Discord allows 10 a message). */
export const MAX_EDIT_ATTACHMENTS = 10;

/** A message's attachments without their links: what an edit carries (#2462). */
export function attachmentMeta(raw: unknown): EditAttachment[] {
  const list = Array.isArray(raw) ? (raw as Record<string, unknown>[]) : [];
  return list
    .filter((a): a is Record<string, unknown> => typeof a === "object" && a !== null)
    .slice(0, MAX_EDIT_ATTACHMENTS)
    .map((a) => ({
      filename: String(a.filename ?? "").slice(0, 255),
      size: typeof a.size === "number" && Number.isFinite(a.size) && a.size >= 0 ? a.size : 0,
      content_type: typeof a.content_type === "string" ? a.content_type.slice(0, 127) : null,
    }));
}

export function isoToMs(value: unknown): number | null {
  if (typeof value !== "string") {
    return null;
  }
  const ms = Date.parse(value);
  return Number.isFinite(ms) ? ms : null;
}

/**
 * Keeps only the listed fields. An attachment's signed CDN link passes, for
 * the App to download the file now (#2462); nothing here keeps it.
 */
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
      ...(isSnowflake(a.id) ? { id: a.id } : {}),
      filename: String(a.filename ?? ""),
      size: typeof a.size === "number" ? a.size : 0,
      content_type: typeof a.content_type === "string" ? a.content_type : null,
      url: attachmentUrl(a.url),
      ...(typeof a.width === "number" && typeof a.height === "number" ? { width: a.width, height: a.height } : {}),
    })),
    reply_to: type === 19 && ref && typeof ref.message_id === "string" ? ref.message_id : null,
    sticker_names: stickers.map((s) => String(s.name ?? "")),
  };
}
