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

/** A role as the guild lists it, with what decides whether it becomes a Pollis role (#294). */
interface ImportableRoleLike {
  id: string;
  managed?: boolean;
  tags?: unknown;
}

/**
 * The roles of `member` that a moved group has roles for (#294): not `@everyone` (its id is the
 * server's), not one an integration manages (a bot's own role, the booster role, a linked
 * role), and only roles the server still lists. Ids only, in the member's order.
 */
export function importableRoles(guild: { id: string; roles?: ImportableRoleLike[] }, member: { roles?: unknown } | null): string[] {
  const listed = new Map((guild.roles ?? []).map((r) => [r.id, r]));
  const held = Array.isArray(member?.roles) ? member.roles : [];
  const out: string[] = [];
  for (const id of held) {
    const role = typeof id === "string" ? listed.get(id) : undefined;
    if (!role || role.id === guild.id || role.managed === true) {
      continue;
    }
    const tags = role.tags;
    if (tags && typeof tags === "object" && Object.keys(tags).length > 0) {
      continue;
    }
    if (!out.includes(role.id)) {
      out.push(role.id);
    }
  }
  return out;
}

function overwriteBits(v: unknown): bigint {
  return typeof v === "string" && /^[0-9]+$/.test(v) ? BigInt(v) : 0n;
}

/**
 * May `userId`, holding `member.roles`, view `channel`? Discord's own computation (#2555): the
 * owner and Administrator see everything; otherwise the union of `@everyone` and the member's
 * roles, then the channel's `@everyone` overwrite, then its role overwrites together, then its
 * member overwrite. A channel synced with its category holds a copy of the category's
 * overwrites, so its own are the ones that count.
 */
export function canViewChannel(
  guild: { id: string; owner_id?: string; roles?: RoleLike[] },
  member: { roles?: string[] } | null,
  userId: string,
  channel: { permission_overwrites?: unknown },
): boolean {
  if (guild.owner_id !== undefined && guild.owner_id === userId) {
    return true;
  }
  if (!member) {
    return false;
  }
  const held = new Set(member.roles ?? []);
  let perms = 0n;
  for (const role of guild.roles ?? []) {
    if ((role.id === guild.id || held.has(role.id)) && typeof role.permissions === "string" && /^[0-9]+$/.test(role.permissions)) {
      perms |= BigInt(role.permissions);
    }
  }
  if ((perms & ADMINISTRATOR) !== 0n) {
    return true;
  }
  const overwrites = Array.isArray(channel.permission_overwrites)
    ? (channel.permission_overwrites as Record<string, unknown>[]).filter((o) => typeof o === "object" && o !== null)
    : [];
  const everyone = overwrites.find((o) => o.id === guild.id);
  if (everyone) {
    perms = (perms & ~overwriteBits(everyone.deny)) | overwriteBits(everyone.allow);
  }
  let allow = 0n;
  let deny = 0n;
  for (const o of overwrites) {
    // Type 0 is a role (also sent as the string "role" by older API versions), 1 a member.
    const isRole = o.type === 0 || o.type === "0" || o.type === "role";
    if (isRole && o.id !== guild.id && typeof o.id === "string" && held.has(o.id)) {
      allow |= overwriteBits(o.allow);
      deny |= overwriteBits(o.deny);
    }
  }
  perms = (perms & ~deny) | allow;
  const mine = overwrites.find((o) => o.id === userId && (o.type === 1 || o.type === "1" || o.type === "member"));
  if (mine) {
    perms = (perms & ~overwriteBits(mine.deny)) | overwriteBits(mine.allow);
  }
  return (perms & VIEW_CHANNEL) !== 0n;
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
  /** `avatar`: the user's own picture hash, or null. */
  author: { id: string; username: string; global_name: string | null; bot: boolean; avatar: string | null };
  /**
   * The author's profile in this server, when the message carries it: the Gateway's
   * MESSAGE_CREATE does, the REST message list does not (the relay reads the member then).
   */
  member: ServerProfile | null;
  content: string;
  timestamp: number;
  edited_timestamp: number | null;
  attachments: RelayAttachment[];
  reply_to: string | null;
  sticker_names: string[];
  /** Pinned in its Discord channel: the move pins it in Pollis too. */
  pinned: boolean;
  /** Its reactions, as counts per emoji (Discord's `reactions`); never who reacted. */
  reactions: RelayReaction[];
}

/** One emoji's reactions on a Discord message: a custom emoji has its `id`. */
export interface RelayReaction {
  id: string | null;
  name: string;
  count: number;
}

/** At most this many emoji are kept per message (Discord allows 20). */
export const MAX_REACTIONS = 64;

/** Discord's `reactions` as counts per emoji: total `count` (super reactions included). */
export function reactionsOf(raw: unknown): RelayReaction[] {
  const list = Array.isArray(raw) ? (raw as Record<string, unknown>[]) : [];
  const out: RelayReaction[] = [];
  for (const r of list) {
    if (typeof r !== "object" || r === null) {
      continue;
    }
    const emoji = (r.emoji ?? {}) as Record<string, unknown>;
    const count = typeof r.count === "number" && Number.isFinite(r.count) ? Math.floor(r.count) : 0;
    const name = typeof emoji.name === "string" ? emoji.name.slice(0, 64) : "";
    if (count <= 0 || (!name && !isSnowflake(emoji.id))) {
      continue;
    }
    out.push({ id: isSnowflake(emoji.id) ? emoji.id : null, name, count: Math.min(count, 1_000_000) });
    if (out.length >= MAX_REACTIONS) {
      break;
    }
  }
  return out;
}

/** A member's own profile in one server: its nickname and server picture hash, each or null. */
export interface ServerProfile {
  nick: string | null;
  avatar: string | null;
}

/** A server profile from Discord's member object, or null for anything else. */
export function serverProfile(raw: unknown): ServerProfile | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const m = raw as Record<string, unknown>;
  return {
    nick: typeof m.nick === "string" && m.nick.trim() !== "" ? m.nick : null,
    avatar: typeof m.avatar === "string" && m.avatar !== "" ? m.avatar : null,
  };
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
      avatar: typeof author.avatar === "string" && author.avatar !== "" ? author.avatar : null,
    },
    member: serverProfile(raw.member),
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
    pinned: raw.pinned === true,
    reactions: reactionsOf(raw.reactions),
  };
}
