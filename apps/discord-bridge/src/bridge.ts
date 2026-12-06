// The Discord bridge's rules, with no SDK calls: what a pulled Discord message
// becomes, and how a pull moves the App's cursors. `app.ts` wires them to the
// runtime; `bridge.test.ts` tests them directly in Node.

/** The Pollis-run Discord relay, per environment. Both are listed in `egress`. */
export const RELAYS = {
  prod: "discord-relay.pollis.com",
  dev: "discord-relay-dev.pollis.com",
} as const;
export type RelayName = keyof typeof RELAYS;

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
  | { seq: number; kind: "edit"; channel_id: string; id: string; content: string; edited_timestamp: number | null }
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

/** One thing a pull asks the bot to do, in order. */
export type Step =
  | { kind: "forward"; channel: string; text: string; origin: Origin }
  | { kind: "edit"; channel: string; sourceMessageId: string; text: string }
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

/** The text a Discord message becomes: its words, then a line per attachment and sticker. */
export function messageText(m: RelayMessage, channelNames: Map<string, string>): string {
  const lines: string[] = [];
  const body = plainMarkup(m.content ?? "", channelNames).trim();
  if (body) {
    lines.push(body);
  }
  for (const a of m.attachments ?? []) {
    lines.push(`Attachment: ${a.filename} (${humanSize(a.size)})`);
  }
  for (const s of m.sticker_names ?? []) {
    lines.push(`Sticker: ${s}`);
  }
  return fitText(lines.join("\n"));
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
    next[m.channel_id] = m.id;
    if (!FORWARDED_TYPES.has(m.type)) {
      continue;
    }
    const text = messageText(m, channelNames);
    if (!text) {
      continue;
    }
    steps.push({ kind: "forward", channel: channel.pollis_channel_id, text, origin: originOf(m) });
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
      const text = fitText(plainMarkup(e.content ?? "", channelNames).trim());
      if (text) {
        steps.push({ kind: "edit", channel: channel.pollis_channel_id, sourceMessageId: e.id, text });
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
