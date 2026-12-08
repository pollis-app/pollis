// The Discord bridge's rules, with no SDK calls: what a pulled Discord message
// becomes, and how a pull moves the App's cursors. `app.ts` wires them to the
// runtime; `bridge.test.ts` tests them directly in Node.

/** The Pollis-run Discord relay, per environment. Both are listed in `egress`. */
export const RELAYS = {
  prod: "discord-relay.pollis.com",
  dev: "discord-relay-dev.pollis.com",
} as const;
export type RelayName = keyof typeof RELAYS;

/** Discord's attachment host: the bridge downloads each file from here, while its signed link is valid. Listed in `egress`. */
export const DISCORD_CDN = "cdn.discordapp.com";

/** The most one file may hold, as for a member's upload. A larger one stays a line of text. */
export const MAX_FILE_BYTES = 104 * 1024 * 1024;
/** Files a run copies at most: the runtime allows 32 file downloads a job. */
export const MAX_FILES_PER_RUN = 30;
/** Bytes a run copies at most: what the runtime holds for one job, and one message's limit. */
export const MAX_FILE_BYTES_PER_RUN = 4 * MAX_FILE_BYTES;

/** At most this many messages a run: the runtime allows 32 queued actions a job. */
export const MAX_MESSAGES = 24;
/** Every action a run may queue, messages and edits/deletes together. */
export const MAX_ACTIONS = 30;
/** The runtime refuses longer posts. */
export const MAX_TEXT = 4000;

/** What the App keeps in its sealed state. */
export interface Installation {
  id: string;
  secret: string;
  relay: RelayName;
}

export interface RelayAuthor {
  id: string;
  username: string;
  global_name: string | null;
  bot: boolean;
}

export interface RelayAttachment {
  filename: string;
  size: number;
  content_type: string | null;
  /** Discord's signed CDN link, valid for a while after the pull; absent from an older relay. */
  url?: string | null;
}

export interface RelayMessage {
  channel_id: string;
  id: string;
  type: number;
  author: RelayAuthor;
  content: string;
  timestamp: number;
  edited_timestamp: number | null;
  attachments: RelayAttachment[];
  reply_to: string | null;
  sticker_names: string[];
}

export type RelayEvent =
  | {
      seq: number;
      kind: "edit";
      channel_id: string;
      id: string;
      content: string;
      edited_timestamp: number | null;
      /** The files the message still has (names and sizes); null or absent when the edit did not say. */
      attachments?: RelayAttachment[] | null;
    }
  | { seq: number; kind: "delete"; channel_id: string; id: string };

export interface RelayChannel {
  discord_channel_id: string;
  name: string;
  pollis_channel_id: string;
  start_after: string;
}

export interface RelayLink {
  link_id: string;
  guild_id: string;
  guild_name: string;
  status: "linked" | "configured";
}

export interface PullResponse {
  links: RelayLink[];
  channels: RelayChannel[];
  messages: RelayMessage[];
  events: RelayEvent[];
  more: boolean;
  retry_after_ms: number | null;
}

/** The origin a forwarded message carries: the unclaimed Discord author. */
export interface Origin {
  source: "discord";
  authorId: string;
  authorName: string;
  authorUsername: string | null;
  authorIsBot: boolean;
  messageId: string;
  sentAt: number;
  editedAt: number | null;
  replyTo: string | null;
}

/** A file an edited forwarded message keeps. */
export interface Kept {
  name: string;
  size: number;
}

/**
 * One thing a pull asks the bot to do, in order. A forward's `copy` are the
 * attachments to download and attach; the rest of its `attachments` become
 * lines of text, as does any of `copy` whose download fails
 * ({@link forwardText}).
 */
export type Step =
  | {
      kind: "forward";
      channel: string;
      body: string;
      attachments: RelayAttachment[];
      copy: RelayAttachment[];
      stickers: string[];
      origin: Origin;
    }
  | { kind: "edit"; channel: string; sourceMessageId: string; text: string; keep: Kept[] | null }
  | { kind: "delete"; channel: string; sourceMessageId: string };

/** Discord message types that carry something a person wrote: DEFAULT and REPLY. */
const FORWARDED_TYPES = new Set([0, 19]);

/** A challenge is the base64url SHA-256 of the admin device's verifier: 43 characters. */
export function isChallenge(s: string): boolean {
  return /^[A-Za-z0-9_-]{43}$/.test(s);
}

/** `/discord link <challenge> [dev]`, `/discord status`, `/discord unlink`. */
export type DiscordCommand =
  | { kind: "link"; challenge: string; relay: RelayName }
  | { kind: "status" }
  | { kind: "unlink" }
  | { kind: "help" };

export function parseCommand(args: string): DiscordCommand {
  const words = args.trim().split(/\s+/).filter(Boolean);
  const verb = (words[0] ?? "").toLowerCase();
  if (verb === "link" && words[1] && isChallenge(words[1])) {
    return { kind: "link", challenge: words[1], relay: words[2]?.toLowerCase() === "dev" ? "dev" : "prod" };
  }
  if (verb === "status") {
    return { kind: "status" };
  }
  if (verb === "unlink") {
    return { kind: "unlink" };
  }
  return { kind: "help" };
}

/** Bytes as people read them: "512 B", "1.2 KB", "3.4 MB". */
export function humanSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 1024) {
    return `${Math.max(0, Math.round(bytes || 0))} B`;
  }
  const units = ["KB", "MB", "GB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${units[unit]}`;
}

/**
 * Discord's markup that names things by id, written the way a reader sees it:
 * `<@123>` → `@someone`, `<#456>` → `#general` (when the channel is known),
 * `<:nat20:789>` → `:nat20:`, `<t:1700000000:R>` → the date.
 */
export function plainMarkup(content: string, channelNames: Map<string, string>): string {
  return content
    .replace(/<a?:([A-Za-z0-9_]{2,32}):\d+>/g, ":$1:")
    .replace(/<#(\d+)>/g, (_m, id: string) => {
      const name = channelNames.get(id);
      return name ? `#${name}` : "#channel";
    })
    .replace(/<@&\d+>/g, "@role")
    .replace(/<@!?\d+>/g, "@someone")
    .replace(/<t:(-?\d+)(?::[tTdDfFR])?>/g, (_m, secs: string) => new Date(Number(secs) * 1000).toISOString().slice(0, 16).replace("T", " ") + " UTC");
}

/** Cut to the runtime's limit on a character boundary. */
export function fitText(text: string): string {
  const chars = Array.from(text);
  if (chars.length <= MAX_TEXT) {
    return text;
  }
  return chars.slice(0, MAX_TEXT - 1).join("") + "…";
}

/** The line a file that is not copied becomes. */
export function attachmentLine(a: RelayAttachment): string {
  return `Attachment: ${a.filename} (${humanSize(a.size)})`;
}

/** The text a forward carries: its words, then a line per file not attached and per sticker. */
export function forwardText(body: string, notCopied: RelayAttachment[], stickers: string[]): string {
  const lines: string[] = [];
  if (body) {
    lines.push(body);
  }
  for (const a of notCopied) {
    lines.push(attachmentLine(a));
  }
  for (const s of stickers) {
    lines.push(`Sticker: ${s}`);
  }
  return fitText(lines.join("\n"));
}

/** The text a Discord message becomes when none of its files are attached. */
export function messageText(m: RelayMessage, channelNames: Map<string, string>): string {
  return forwardText(plainMarkup(m.content ?? "", channelNames).trim(), m.attachments ?? [], m.sticker_names ?? []);
}

/** Whether a file can be copied at all: a Discord CDN link, and within a member's upload limit. */
export function copiable(a: RelayAttachment): boolean {
  if (!a.url || !(a.size > 0) || a.size > MAX_FILE_BYTES) {
    return false;
  }
  try {
    const u = new URL(a.url);
    return u.protocol === "https:" && u.hostname === DISCORD_CDN;
  } catch {
    return false;
  }
}

export function originOf(m: RelayMessage): Origin {
  const display = (m.author.global_name ?? "").trim() || m.author.username;
  return {
    source: "discord",
    authorId: m.author.id,
    authorName: display,
    authorUsername: m.author.username || null,
    authorIsBot: !!m.author.bot,
    messageId: m.id,
    sentAt: m.timestamp,
    editedAt: m.edited_timestamp,
    replyTo: m.reply_to,
  };
}

/** Compare two snowflakes (decimal strings of up to 20 digits). */
export function snowflakeAfter(a: string, b: string): boolean {
  return BigInt(a) > BigInt(b);
}

/**
 * What one pull asks for, and the state after it. Pure: same input, same
 * output, so every host of the bot queues the same steps for the same slot.
 *
 * - Every pulled message advances its channel's cursor, forwarded or not
 *   (a join notice is skipped, never pulled again).
 * - Edits and deletes are applied up to the action budget; `ack` is the last
 *   one taken, so the rest come back on the next pull.
 * - Cursors of channels no longer forwarded are dropped.
 */
export function planPull(
  pull: PullResponse,
  cursors: Record<string, string>,
  ack: number | null,
): { steps: Step[]; cursors: Record<string, string>; ack: number | null } {
  const byDiscord = new Map(pull.channels.map((c) => [c.discord_channel_id, c]));
  const channelNames = new Map(pull.channels.map((c) => [c.discord_channel_id, c.name]));
  const next: Record<string, string> = {};
  for (const [id, cursor] of Object.entries(cursors)) {
    if (byDiscord.has(id)) {
      next[id] = cursor;
    }
  }
  const steps: Step[] = [];
  let files = 0;
  let bytes = 0;
  for (const m of pull.messages.slice(0, MAX_MESSAGES)) {
    const channel = byDiscord.get(m.channel_id);
    if (!channel) {
      continue;
    }
    const current = next[m.channel_id] ?? channel.start_after;
    if (!snowflakeAfter(m.id, current)) {
      // Already forwarded (a relay that answered twice): never post it again.
      continue;
    }
    const attachments = m.attachments ?? [];
    const wanted = FORWARDED_TYPES.has(m.type) ? attachments.filter(copiable) : [];
    const wantedBytes = wanted.reduce((sum, a) => sum + a.size, 0);
    const forwarding = steps.some((s) => s.kind === "forward");
    if (forwarding && (files + wanted.length > MAX_FILES_PER_RUN || bytes + wantedBytes > MAX_FILE_BYTES_PER_RUN)) {
      // This run's file budget is spent: the message waits for the next run (its cursor stays).
      break;
    }
    next[m.channel_id] = m.id;
    if (!FORWARDED_TYPES.has(m.type)) {
      continue;
    }
    // The first message of a run always goes; past the budget its extra files are lines.
    const copy: RelayAttachment[] = [];
    for (const a of wanted) {
      if (files + 1 <= MAX_FILES_PER_RUN && bytes + a.size <= MAX_FILE_BYTES_PER_RUN) {
        copy.push(a);
        files += 1;
        bytes += a.size;
      }
    }
    const body = plainMarkup(m.content ?? "", channelNames).trim();
    const stickers = m.sticker_names ?? [];
    if (!body && attachments.length === 0 && stickers.length === 0) {
      continue;
    }
    steps.push({
      kind: "forward",
      channel: channel.pollis_channel_id,
      body,
      attachments,
      copy,
      stickers,
      origin: originOf(m),
    });
  }
  let lastAck = ack;
  for (const e of [...pull.events].sort((a, b) => a.seq - b.seq)) {
    if (steps.length >= MAX_ACTIONS) {
      break;
    }
    if (lastAck !== null && e.seq <= lastAck) {
      continue;
    }
    lastAck = e.seq;
    const channel = byDiscord.get(e.channel_id);
    if (!channel) {
      continue;
    }
    if (e.kind === "edit") {
      const body = plainMarkup(e.content ?? "", channelNames).trim();
      const remaining = e.attachments ?? null;
      if (remaining === null) {
        // The edit did not say which files remain: the message keeps them all.
        const text = fitText(body);
        if (text) {
          steps.push({ kind: "edit", channel: channel.pollis_channel_id, sourceMessageId: e.id, text, keep: null });
        }
        continue;
      }
      // Every file still on the Discord message is kept; one it dropped goes. The runtime
      // names a kept file the message never carried (too large, or its download failed when it
      // was forwarded) by its line, so an edit never loses one.
      const text = fitText(body);
      const keep = remaining.map((a) => ({ name: a.filename, size: a.size }));
      if (text || keep.length) {
        steps.push({ kind: "edit", channel: channel.pollis_channel_id, sourceMessageId: e.id, text, keep });
      }
    } else {
      steps.push({ kind: "delete", channel: channel.pollis_channel_id, sourceMessageId: e.id });
    }
  }
  return { steps, cursors: next, ack: lastAck };
}

/** What `/discord status` says. */
export function statusText(installation: Installation | undefined, links: RelayLink[], channels: number): string {
  if (!installation) {
    return "Not linked to a Discord server yet. An admin starts from the group's settings: Bring in a Discord server.";
  }
  const configured = links.filter((l) => l.status === "configured");
  if (configured.length === 0) {
    return "Registered with the Discord relay; no Discord server is forwarding here yet.";
  }
  const names = configured.map((l) => l.guild_name).join(", ");
  return `Forwarding ${channels} Discord channel${channels === 1 ? "" : "s"} from ${names}.`;
}
