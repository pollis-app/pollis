// Moving a group from another app (#1180): the wire types of pollis-core's `move_sources`,
// `discord_move_*`, `imported_authors` and `assign_imported_author` commands (docs/discord-move.md),
// and the pure rules of the mobile screens built on them. No React, no bridge: tests/discord-move.test.ts.

import type { QueryClient } from "@tanstack/react-query";

/** A source the Bring in history list offers: Discord moves live, the rest import an export file. */
export interface MoveSource {
  id: "discord" | "slack" | "telegram" | "matrix";
  kind: "live" | "file";
}

type MoveState = "none" | "linking" | "review" | "copying" | "live" | "finished";

/** What the relay proposes for one Discord channel, or what the admin chose instead. */
export type ChannelChoice =
  | { action: "merge"; pollis_channel_id: string }
  | { action: "create" }
  | { action: "skip" };

export interface PreviewChannel {
  discord_id: string;
  name: string;
  /** The name reduced the way Pollis channel names are (`pollis_api::channel_slug`). */
  slug: string;
  category: string | null;
  /** Hidden from some members on Discord: off unless the admin opts it in. */
  private: boolean;
  proposed: ChannelChoice;
}

export interface MovePreview {
  server: { id: string; name: string };
  /** Set when the group's retention would remove part of the history being brought in. */
  retention_warning: string | null;
  channels: PreviewChannel[];
}

export interface MappingEntry {
  discord_id: string;
  action: ChannelChoice["action"];
  pollis_channel_id?: string;
}

interface Count {
  done: number;
  total: number | null;
}

export interface MoveStatus {
  state: MoveState;
  server_name: string | null;
  server_id: string | null;
  channels: { done: number; total: number };
  messages: Count;
  files: Count;
  eta_seconds: number | null;
  people: { moved: number; total: number };
  invite_pinned: boolean;
  /** The Finish move choice, once made. */
  lock_channels: boolean | null;
  /** Why linking the server failed, while the move is still `linking` (#2545); absent on older cores. */
  link_error?: "access_denied" | "not_allowed" | "server_taken" | "expired" | "busy" | "failed" | null;
}

/** One author of imported messages: a Discord account, until someone claims or is assigned it. */
export interface ImportedAuthor {
  source: string;
  external_id: string;
  display_name: string;
  message_count: number;
  claimed_by: string | null;
  assigned_by_admin: boolean;
  deleted: boolean;
}

/**
 * Where the app link `pollis://discord-move?group=<id>&result=ok` (or `&error=<code>`) lands; the
 * relay sends the browser there after Discord's screen.
 */
const MOVE_RETURN_URL = "pollis://discord-move";

/** The choices the review starts from: the relay's proposals, keyed by Discord channel. */
export function initialChoices(preview: MovePreview): Record<string, ChannelChoice> {
  const out: Record<string, ChannelChoice> = {};
  for (const c of preview.channels) {
    // What the core proposed: a channel private on Discord proposes a new secret channel (#2555).
    out[c.discord_id] = allowedChoice(c, c.proposed);
  }
  return out;
}

/**
 * A choice the channel may take. A channel private on Discord is only ever created, as a secret
 * channel, or skipped (#2555): merged, it would show its history to people who could not see it
 * there. A merge asked for one becomes a new channel.
 */
export function allowedChoice(channel: Pick<PreviewChannel, "private">, choice: ChannelChoice): ChannelChoice {
  return channel.private && choice.action === "merge" ? { action: "create" } : choice;
}

/** The `mapping` argument of `discord_move_configure`, in the preview's order. */
export function mappingFromChoices(
  preview: MovePreview,
  choices: Readonly<Record<string, ChannelChoice>>,
): MappingEntry[] {
  return preview.channels.map((c) => {
    const choice = choices[c.discord_id] ?? { action: "skip" as const };
    return choice.action === "merge"
      ? { discord_id: c.discord_id, action: "merge", pollis_channel_id: choice.pollis_channel_id }
      : { discord_id: c.discord_id, action: choice.action };
  });
}

/** How many channels the move brings in; Start stays off at zero. */
export function includedCount(choices: Readonly<Record<string, ChannelChoice>>): number {
  return Object.values(choices).filter((c) => c.action !== "skip").length;
}

/**
 * Two Discord channels merged into the same Pollis channel are allowed (both land there), but a
 * channel merged into a Pollis channel that no longer exists is not: it falls back to "create".
 */
export function reconcileChoices(
  choices: Readonly<Record<string, ChannelChoice>>,
  channelIds: ReadonlySet<string>,
): Record<string, ChannelChoice> {
  const out: Record<string, ChannelChoice> = {};
  for (const [id, c] of Object.entries(choices)) {
    out[id] = c.action === "merge" && !channelIds.has(c.pollis_channel_id) ? { action: "create" } : c;
  }
  return out;
}

/** Channels grouped by their Discord category, uncategorised first, each keeping Discord's order. */
export function groupByCategory(channels: readonly PreviewChannel[]): { category: string | null; channels: PreviewChannel[] }[] {
  const groups: { category: string | null; channels: PreviewChannel[] }[] = [];
  const index = new Map<string | null, number>();
  const sorted = [...channels].sort((a, b) => (a.category === null ? 0 : 1) - (b.category === null ? 0 : 1));
  for (const c of sorted) {
    let i = index.get(c.category);
    if (i === undefined) {
      i = groups.length;
      index.set(c.category, i);
      groups.push({ category: c.category, channels: [] });
    }
    groups[i].channels.push(c);
  }
  return groups;
}

export const discordMoveQueryKeys = {
  all: ["discordMove"] as const,
  sources: ["discordMove", "sources"] as const,
  status: (groupId: string | null) => ["discordMove", "status", groupId] as const,
  preview: (groupId: string | null) => ["discordMove", "preview", groupId] as const,
  authors: (groupId: string | null) => ["discordMove", "authors", groupId] as const,
};

/**
 * After a move action: re-read the status, and drop the review's channel matches outright. Each
 * linking binds its own Discord server, so a preview kept from an earlier one (before an Undo) would
 * show that server's channels on the next review, and Start copying would send ids the relay no
 * longer knows. Reset, not invalidate: an invalidated query keeps showing its old data while it
 * refetches; a reset one shows the spinner until the fresh matches arrive (desktop removes it).
 */
export function refreshMoveQueries(queryClient: QueryClient, groupId: string | null): void {
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
  void queryClient.resetQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
}

/** The page a Discord move shows for its state. */
export type MoveStep = "loading" | "start" | "linking" | "review" | "progress" | "finished";

export function moveStep(status: MoveStatus | null | undefined): MoveStep {
  if (!status) {
    return "loading";
  }
  switch (status.state) {
    case "none":
      return "start";
    case "linking":
      return "linking";
    case "review":
      return "review";
    case "copying":
    case "live":
      return "progress";
    case "finished":
      return "finished";
    default:
      return "start";
  }
}

/** A move is under way (or done) in this group: members are offered Connect Discord. */
export function isMovedGroup(status: MoveStatus | null | undefined): boolean {
  return !!status && (status.state === "copying" || status.state === "live" || status.state === "finished");
}

/** 0..1 for a progress bar, or null when the total is not known yet. */
export function fraction(count: { done: number; total: number | null }): number | null {
  if (count.total === null || count.total <= 0) {
    return null;
  }
  return Math.max(0, Math.min(1, count.done / count.total));
}

/** Whole minutes left, rounded up; 0 under a minute ("less than a minute"). Null when unknown. */
export function etaMinutes(seconds: number | null | undefined): number | null {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) {
    return null;
  }
  return seconds < 60 ? 0 : Math.ceil(seconds / 60);
}

/**
 * The relay's answer, read from the app link's query (`pollis://discord-move?group=…&result=ok`).
 * Every parameter is passed through to `discord_move_complete` untouched: the core checks them.
 * The key identifies one return, so the auth sheet's answer and the same link arriving through
 * the router are finished once.
 */
export function moveReturnParams(url: string): Record<string, string> | null {
  return appLinkParams(url, MOVE_RETURN_URL);
}

/** The query of an app link under `base` (`pollis://discord-claim`, …), or null for another link. */
export function appLinkParams(url: string, base: string): Record<string, string> | null {
  if (!url.startsWith(base)) {
    return null;
  }
  const rest = url.slice(base.length);
  if (rest !== "" && !rest.startsWith("?") && !rest.startsWith("/?")) {
    return null;
  }
  const q = rest.slice(rest.indexOf("?") + 1);
  const out: Record<string, string> = {};
  if (rest === "") {
    return out;
  }
  for (const part of q.split("&")) {
    if (part === "") {
      continue;
    }
    const eq = part.indexOf("=");
    const k = eq < 0 ? part : part.slice(0, eq);
    const v = eq < 0 ? "" : part.slice(eq + 1);
    try {
      out[decodeURIComponent(k.replace(/\+/g, " "))] = decodeURIComponent(v.replace(/\+/g, " "));
    } catch {
      return null;
    }
  }
  return out;
}

/** One key per distinct return: the same parameters in any order. */
export function returnKey(params: Readonly<Record<string, string>>): string {
  return Object.keys(params)
    .sort()
    .map((k) => `${k}=${params[k]}`)
    .join("&");
}

/** The router's params, as strings (expo-router may hand over arrays for repeated keys). */
export function flatParams(raw: Readonly<Record<string, string | string[] | undefined>>): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw)) {
    const s = Array.isArray(v) ? v[0] : v;
    if (typeof s === "string") {
      out[k] = s;
    }
  }
  return out;
}

/** "From Discord, not claimed": the authors no member holds yet, most messages first. */
export function unclaimedAuthors(authors: readonly ImportedAuthor[] | null | undefined): ImportedAuthor[] {
  if (!authors) {
    return [];
  }
  return authors
    .filter((a) => a.claimed_by === null)
    .sort((a, b) => b.message_count - a.message_count || a.display_name.localeCompare(b.display_name));
}

/** Has this member already claimed (or been assigned) a Discord author in the group? */
export function hasClaimed(
  authors: readonly ImportedAuthor[] | null | undefined,
  selfId: string | null | undefined,
  claims?: readonly { userId: string; accepted: boolean }[] | null,
): boolean {
  if (!selfId) {
    return false;
  }
  // The group's claims answer at once; the authors list catches up as the imported messages land.
  if (claims?.some((c) => c.accepted && c.userId === selfId)) {
    return true;
  }
  return !!authors?.some((a) => a.source === "discord" && a.claimed_by === selfId);
}

/**
 * The join prompt ("Connect Discord to show your old messages as yours"): in a moved group, for a
 * member who has not claimed, until they connect or dismiss it.
 */
export function showJoinPrompt(input: {
  status: MoveStatus | null | undefined;
  authors: readonly ImportedAuthor[] | null | undefined;
  selfId: string | null | undefined;
  dismissed: boolean;
  claims?: readonly { userId: string; accepted: boolean }[] | null;
}): boolean {
  if (input.dismissed || !isMovedGroup(input.status)) {
    return false;
  }
  return !hasClaimed(input.authors, input.selfId, input.claims);
}

/**
 * The one source this app offers: Discord's live move, while the relay answers. Slack, Telegram
 * and Matrix come from an export file read by the on-device importer, which only desktop has, so
 * Bring in history leaves them out here (#2545).
 */
export function discordSource(sources: readonly MoveSource[] | null | undefined): MoveSource | null {
  return sources?.find((s) => s.id === "discord" && s.kind === "live") ?? null;
}

