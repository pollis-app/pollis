// Bots (#1182): the bridge's wire types and the pure rules the Bots pages share. Desktop's twin is
// `frontend/src/` (lane D); the shapes are the lane contract's, camelCase as the core serializes them.

import type { AdminGrants, BotAppView, ChannelGrant, PendingAppView } from "./botApps";

/** What `list_group_bots` returns per bot, and what `create_bot` returns. */
export interface BotSummary {
  userId: string;
  groupId: string;
  displayName: string;
  username: string;
  createdBy: string;
  createdAt: string;
  hostCount: number;
}

/** One machine running a bot: a device under the bot's user. */
export interface BotHost {
  deviceId: string;
  /** The name given when it paired (`--name`); "host" when none was given. */
  name: string;
  /** Its operating system as it filed it when pairing (#2389): "linux", "macos", …; null from an older runtime. */
  platform?: string | null;
  lastSeenAt: string | null;
  createdAt: string;
}

/** `get_bot`: the summary, its hosts, and the group's bot cap. */
export interface BotDetail extends BotSummary {
  hosts: BotHost[];
  groupBotCap: number;
}

/**
 * The command an admin runs on a further machine for an existing bot (#2383): the bot's App, which
 * is one file named after the App (`appName`, its manifest name), with `add-host`. It prints that
 * host's code. Before the App is known the placeholder `<app>` stands in for the file.
 */
export function botAddHostCommand(botUserId: string, appName?: string | null): string {
  return `${appName ? `./${appName}` : "<app>"} add-host --bot ${botUserId}`;
}

/** `create_bot`'s input (#2383): adding the bot approves the App its host filed, with these grants. */
export interface CreateBotInput {
  groupId: string;
  code: string;
  displayName: string;
  appHash: string;
  manifestHash: string;
  grants: AdminGrants;
}

/** `preview_bot_pairing` (#2383): the App a new bot's host filed, before anything is created. */
export interface PairingAppView {
  /** What the host calls itself. Untrusted display text. */
  deviceName: string | null;
  /** The App, shaped like an App waiting for its first approval. */
  app: PendingAppView;
  /** The group's text channels the manifest asks for. */
  channels: ChannelGrant[];
}

/**
 * The App view the approval controls read (`grantOptions`, `plainLines`), for a bot that does not
 * exist yet: nothing approved, the filed App pending as a first approval.
 */
export function pairingAsAppView(groupId: string, preview: PairingAppView): BotAppView {
  return {
    botUserId: "",
    groupId,
    approved: null,
    approvalRefusal: null,
    report: null,
    pending: preview.app,
    running: null,
    channels: preview.channels,
    latestSeq: 0,
  };
}

/** Error codes the core puts at the start of a refused pairing (lane contract). */
const BOT_ERROR_KEYS: [prefix: string, key: string][] = [
  ["pairing_code_mismatch", "mobile:bots.errors.codeMismatch"],
  ["bot_cap_reached", "mobile:bots.errors.capReached"],
  ["pairing_request_expired", "mobile:bots.errors.expired"],
  // #2383: the host's runtime is too old to say which App it runs; there is no bot without one.
  ["pairing_needs_app", "mobile:bots.errors.needsApp"],
  // #2383: the bot was added but its App approval was not stored; its page offers it again.
  ["bot_app_not_approved", "mobile:bots.errors.notApproved"],
  ["app_approval_changed", "mobile:bots.app.errors.changed"],
];

/**
 * The catalogue key for a refused pairing, or null for any other failure (whose message the core
 * already wrote for people). Matched on the message's start, after a uniffi prefix if one is left.
 */
export function botErrorKey(message: string | null | undefined): string | null {
  if (!message) {
    return null;
  }
  const bare = message.replace(/^BridgeError\.\w+:\s*/, "").trim();
  // #2387: Pollis no longer serves this App, so adding it (which approves it) is refused.
  if (bare.includes("app_not_available")) {
    return "channels:bots.app.errors.notAvailable";
  }
  for (const [prefix, key] of BOT_ERROR_KEYS) {
    if (bare.startsWith(prefix)) {
      return key;
    }
  }
  return null;
}

/** A user row as the roster, an author or a mention carries it; old cores send no flag. */
export interface MaybeBot {
  is_bot?: boolean | null;
  isBot?: boolean | null;
}

/** Whether a roster row is a bot. Absent means human: an old core never sends the flag. */
export function isBotUser(row: MaybeBot | null | undefined): boolean {
  return !!(row && (row.is_bot === true || row.isBot === true));
}

/** The ids of the bots in a roster, for tagging their messages and mentions. */
export function botIds<T extends MaybeBot & { user_id: string }>(rows: readonly T[]): ReadonlySet<string> {
  const out = new Set<string>();
  for (const row of rows) {
    if (isBotUser(row)) {
      out.add(row.user_id);
    }
  }
  return out;
}

/** The lowercased handles of the bots in a roster, as a message body's mentions name them. */
export function botHandles<T extends MaybeBot & { username?: string | null }>(
  rows: readonly T[],
): ReadonlySet<string> {
  const out = new Set<string>();
  for (const row of rows) {
    if (isBotUser(row) && row.username) {
      out.add(row.username.toLowerCase());
    }
  }
  return out;
}

/** True once the group holds as many bots as its cap allows; an unknown cap never blocks. */
export function botCapReached(count: number, cap: number | null | undefined): boolean {
  return typeof cap === "number" && cap > 0 && count >= cap;
}

/** Revoking this host leaves the bot with none, so it can never run again. */
export function isLastHost(hosts: readonly BotHost[], deviceId: string): boolean {
  return hosts.length === 1 && hosts[0].deviceId === deviceId;
}
