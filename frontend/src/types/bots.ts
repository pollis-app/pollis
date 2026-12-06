// Bots (#1182): a bot is a user scoped to one group; its hosts are its devices.
// Mirrors the bot command types in pollis-core (serde `rename_all = "camelCase"`).

export interface BotSummary {
  userId: string;
  groupId: string;
  displayName: string;
  username: string;
  createdBy: string;
  createdAt: string;
  hostCount: number;
}

/** One computer the bot runs on (a `user_device` row under the bot). */
export interface BotHost {
  deviceId: string;
  /** The name given when it paired (`--name`); "host" when none was given. */
  name: string;
  /** Its operating system as it filed it when pairing (#2389): "linux", "macos", …; null from an older runtime. */
  platform?: string | null;
  lastSeenAt: string | null;
  createdAt: string;
}

export interface BotDetail extends BotSummary {
  hosts: BotHost[];
  groupBotCap: number;
}
