// Discord forwarding (#1180): the setup page's view of the group's Discord bridge bot, this
// device's link and the relay's preview. Mirrors pollis-core's `discord_bridge_*` commands
// (camelCase, like every bot command). mobile/lib/discordBridge.ts carries the same types.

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
