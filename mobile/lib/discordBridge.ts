/*
 * Discord forwarding setup (#1180): the types of pollis-core's `discord_bridge_*` commands and the
 * pure rules of the "Bring in a Discord server" page. A copy of desktop's
 * frontend/src/types/discordBridge.ts and frontend/src/utils/discordBridge.ts (mobile imports no
 * frontend TypeScript); mobile/tests/discord-bridge.test.ts pins it, and that it stays a copy.
 */

/** The group's Discord bridge bot (the approved App named "discord-bridge") and the channels it reads. */
export interface DiscordBridgeBot {
  userId: string;
  username: string;
  channels: { id: string; name: string }[];
}

export type DiscordLinkState = "waiting_for_bot" | "ready_to_authorize" | "configured";

/** The link this device started for the group. */
export interface DiscordLinkSession {
  state: DiscordLinkState;
  /** The Pollis channel the setup command was sent in. */
  channelId: string;
  commandMessageId: string;
  linkId: string | null;
  /** Discord's "Add to server" URL, once the bot has answered. */
  authorizeUrl: string | null;
  guildName: string | null;
  startedAt: string;
}

export interface DiscordBridgeStatus {
  /** null: no bridge bot is installed in the group. */
  bot: DiscordBridgeBot | null;
  session: DiscordLinkSession | null;
}

export interface DiscordPreviewChannel {
  discordChannelId: string;
  name: string;
  category: string | null;
  /** Hidden from some members on Discord, but every Pollis member sees it once forwarded. */
  privateOnDiscord: boolean;
  /** The Pollis channel it maps to; null = one will be created. */
  pollisChannelId: string | null;
  /** Suggested, or current once configured. */
  selected: boolean;
}

export type DiscordBackfill = { mode: "all" } | { mode: "since"; sinceMs: number } | { mode: "none" };

export interface DiscordBridgePreview {
  /** `pending`: the Discord step is not done yet. */
  status: "pending" | "linked" | "configured";
  guild: { id: string; name: string } | null;
  /** Text-like channels, in Discord's order. */
  channels: DiscordPreviewChannel[];
  /** The current choice, once configured. */
  backfill: DiscordBackfill | null;
}

export interface DiscordBridgeApplyInput {
  /** Discord channel ids. */
  channels: string[];
  backfill: DiscordBackfill;
}

export interface DiscordBridgeApplyResult {
  categoriesCreated: number;
  channelsCreated: number;
  mapped: { discordChannelId: string; pollisChannelId: string; name: string }[];
  failures: { kind: string; name: string; error: string }[];
}

/** The user-facing guide to the bridge, opened from the page's "Learn more". */
export const DISCORD_BRIDGE_DOCS_URL =
  "https://github.com/pollis-app/pollis/blob/main/docs/bots/discord-bridge.md";

/**
 * Where the page is. `noBot`: no bridge App in the group. `start`: a bot, no link from this
 * device. `waiting`: the setup command is sent and the bot has not answered. `authorize`: the
 * admin adds the bot on Discord's page. `preview`: the channel and history choices.
 * `configured`: forwarding runs.
 */
export type DiscordSetupStep = "loading" | "noBot" | "start" | "waiting" | "authorize" | "preview" | "configured";

/**
 * The step for a status. `reviewing` is the page's own state: the admin chose "I've added it"
 * (from `authorize`) or "Change channels" (from `configured`), so the choices show instead.
 */
export function discordSetupStep(status: DiscordBridgeStatus | null | undefined, reviewing: boolean): DiscordSetupStep {
  if (!status) {
    return "loading";
  }
  if (!status.bot) {
    return "noBot";
  }
  const session = status.session;
  if (!session) {
    return "start";
  }
  switch (session.state) {
    case "waiting_for_bot":
      return "waiting";
    case "ready_to_authorize":
      return reviewing ? "preview" : "authorize";
    case "configured":
      return reviewing ? "preview" : "configured";
    default:
      return "start";
  }
}

/**
 * Whether the page should open Discord's page by itself: once per link, when the bot's answer
 * first arrives. `opened` holds the links already opened on this device.
 */
export function shouldAutoOpen(session: DiscordLinkSession | null | undefined, opened: ReadonlySet<string>): boolean {
  if (!session || session.state !== "ready_to_authorize" || !session.authorizeUrl) {
    return false;
  }
  return !opened.has(autoOpenKey(session));
}

/** The link's identity for `shouldAutoOpen`: its id, else its URL. */
export function autoOpenKey(session: DiscordLinkSession): string {
  return session.linkId ?? session.authorizeUrl ?? session.commandMessageId;
}

/**
 * Whether an invalidated query means a message may have landed in the setup command's channel,
 * so the bot's answer may be there: that channel's messages, or the unread counts and last
 * messages every ingest refreshes (a channel never opened has no message query to invalidate).
 */
export function isMessageWake(queryKey: readonly unknown[], channelId: string): boolean {
  const head = queryKey[0];
  if (head === "unread" || head === "last-message") {
    return true;
  }
  return head === "messages" && queryKey.includes(channelId);
}

export interface DiscordChannelGroup {
  category: string | null;
  channels: DiscordPreviewChannel[];
}

/** The preview's channels under their Discord categories, both in Discord's order. */
export function groupByCategory(channels: readonly DiscordPreviewChannel[]): DiscordChannelGroup[] {
  const groups: DiscordChannelGroup[] = [];
  const byName = new Map<string | null, DiscordChannelGroup>();
  for (const channel of channels) {
    const key = channel.category ?? null;
    let group = byName.get(key);
    if (!group) {
      group = { category: key, channels: [] };
      byName.set(key, group);
      groups.push(group);
    }
    group.channels.push(channel);
  }
  return groups;
}

/** The ids the preview suggests (or forwards now), in Discord's order. */
export function initialSelection(channels: readonly DiscordPreviewChannel[]): string[] {
  return channels.filter((c) => c.selected).map((c) => c.discordChannelId);
}

/** `selection` with `id` switched on or off, kept in Discord's order. */
export function toggleSelection(
  channels: readonly DiscordPreviewChannel[],
  selection: readonly string[],
  id: string,
  on: boolean,
): string[] {
  const next = new Set(selection);
  if (on) {
    next.add(id);
  } else {
    next.delete(id);
  }
  return channels.map((c) => c.discordChannelId).filter((c) => next.has(c));
}

export type BackfillChoice = "all" | "since" | "none";

export interface BackfillForm {
  choice: BackfillChoice;
  /** `YYYY-MM-DD`, the date field's value; "" when none is chosen. */
  date: string;
}

/** The history choice as the form shows it; no choice yet reads as "All history". */
export function backfillToForm(backfill: DiscordBackfill | null | undefined): BackfillForm {
  if (!backfill) {
    return { choice: "all", date: "" };
  }
  if (backfill.mode === "since") {
    return { choice: "since", date: dateInputValue(backfill.sinceMs) };
  }
  return { choice: backfill.mode, date: "" };
}

/** The form's history choice for `discord_bridge_apply`; null while "From a date" has no valid date. */
export function formToBackfill(form: BackfillForm): DiscordBackfill | null {
  if (form.choice === "since") {
    const sinceMs = parseDateInput(form.date);
    return sinceMs === null ? null : { mode: "since", sinceMs };
  }
  return { mode: form.choice };
}

/** Local midnight of a `YYYY-MM-DD` date, or null for anything else. */
export function parseDateInput(value: string): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value.trim());
  if (!m) {
    return null;
  }
  const year = Number(m[1]);
  const month = Number(m[2]) - 1;
  const day = Number(m[3]);
  const date = new Date(year, month, day);
  if (date.getFullYear() !== year || date.getMonth() !== month || date.getDate() !== day) {
    return null;
  }
  return date.getTime();
}

/** `YYYY-MM-DD` for a time, in local time. */
export function dateInputValue(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** Whether "Start forwarding" can go: at least one channel and a complete history choice. */
export function canApply(selection: readonly string[], form: BackfillForm): boolean {
  return selection.length > 0 && formToBackfill(form) !== null;
}

/** The refusals the page acts on, beyond showing their words. */
export type DiscordErrorKind = "noBot" | "relayUnreachable" | "linkExpired" | "linkNotFound" | "adminOnly";

const DISCORD_ERROR_CODES: ReadonlyArray<[string, DiscordErrorKind]> = [
  ["discord_bridge_no_bot", "noBot"],
  ["discord_relay_unreachable", "relayUnreachable"],
  ["discord_link_expired", "linkExpired"],
  ["discord_link_not_found", "linkNotFound"],
  ["group_admin_only", "adminOnly"],
];

/**
 * Which refusal `err` is. The bridge has already put a coded core error into the user's
 * language, so `localized` gives each kind's catalogue text to match as well as the raw code.
 */
export function discordErrorKind(
  err: unknown,
  localized: Partial<Record<DiscordErrorKind, string>> = {},
): DiscordErrorKind | null {
  const message = err instanceof Error ? err.message : typeof err === "string" ? err : "";
  if (!message) {
    return null;
  }
  for (const [code, kind] of DISCORD_ERROR_CODES) {
    if (message.startsWith(`core_error:${code}:`) || message === localized[kind]) {
      return kind;
    }
  }
  return null;
}

/** Whether a refusal means this device's link is gone, so the way on is "Start over". */
export function needsStartOver(kind: DiscordErrorKind | null): boolean {
  return kind === "linkExpired" || kind === "linkNotFound";
}
