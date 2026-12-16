/* #2531: when a reaction to one of your messages notifies you, kept pure so it is unit-tested. */

/** Synced preference key (the preferences blob), shared with mobile and read by the DS. */
export const REACTION_NOTIFICATIONS_PREF = "reaction_notifications";

/** `off`: never; `dms`: reactions in DMs; `all`: DMs and group channels. */
export type ReactionNotifications = "off" | "dms" | "all";

/** Absent or unknown means the default, `dms`, exactly as the DS reads it. */
export const REACTION_NOTIFICATIONS_DEFAULT: ReactionNotifications = "dms";

export function normalizeReactionNotifications(v: unknown): ReactionNotifications {
  return v === "off" || v === "all" || v === "dms" ? v : REACTION_NOTIFICATIONS_DEFAULT;
}

/** Whether the setting lets a reaction in a DM (`isDm`) or a group channel through. */
export function reactionNotificationsAllow(pref: ReactionNotifications, isDm: boolean): boolean {
  if (pref === "off") {
    return false;
  }
  if (pref === "dms") {
    return isDm;
  }
  return true;
}

export interface ReactionEvent {
  conversation_id: string;
  message_id: string;
  emoji: string;
  sender_id: string;
  sender_username?: string | null;
  is_dm: boolean;
  /** A two-member DM: the only place an unheld message may still be "your message". */
  one_to_one?: boolean;
}

/** Longest emoji a notification shows, in UTF-8 bytes (the DS's `NOTIFIABLE_EMOJI_MAX_BYTES`). */
const EMOJI_MAX_BYTES = 64;
const CUSTOM_EMOJI = /^<:([a-z0-9_]{2,32}):[0-9a-f]{64}>$/;
const PICTOGRAPH = /\p{Extended_Pictographic}|\p{Regional_Indicator}|[0-9#*]\uFE0F?\u20E3/u;

/**
 * What a notification shows for a reaction's emoji: the emoji when it is ONE emoji, `:name:` for
 * a custom emoji token, else null (then nothing notifies). Mirrors `reaction_emoji_display` in
 * pollis-api, which the DS enforces; this is the renderer's own check of what it puts in a banner.
 */
export function reactionEmojiDisplay(emoji: string): string | null {
  const custom = CUSTOM_EMOJI.exec(emoji);
  if (custom) {
    return `:${custom[1]}:`;
  }
  if (emoji.length === 0 || new TextEncoder().encode(emoji).length > EMOJI_MAX_BYTES) {
    return null;
  }
  const graphemes = [...new Intl.Segmenter(undefined, { granularity: "grapheme" }).segment(emoji)];
  if (graphemes.length !== 1 || !PICTOGRAPH.test(emoji) || /[\p{L}\p{Z}\p{P}]/u.test(emoji.replace(/[0-9#*]\uFE0F?\u20E3/u, ""))) {
    return null;
  }
  return emoji;
}

export interface ReactionNoticeInput {
  event: ReactionEvent;
  selfId: string | null | undefined;
  pref: ReactionNotifications;
  /** The conversation is on screen and being actively read (#2056). */
  activelyReading: boolean;
  /** The local copy says someone else wrote the message (or files it elsewhere). */
  notMine: boolean;
  /** This device holds the message; without it, only a one-to-one DM can vouch for the author. */
  held: boolean;
}

/** Whether a `reaction` ping should notify at all. Mutes and OS prefs are `notify()`'s. */
export function shouldNotifyReaction(input: ReactionNoticeInput): boolean {
  const { event, selfId, pref, activelyReading, notMine } = input;
  if (!selfId || event.sender_id === selfId) {
    return false;
  }
  if (!reactionNotificationsAllow(pref, event.is_dm)) {
    return false;
  }
  if (activelyReading || notMine) {
    return false;
  }
  if (!input.held && !event.one_to_one) {
    return false;
  }
  return reactionEmojiDisplay(event.emoji) !== null;
}

/** Which copy a reaction notification uses: with the quoted text, or "your message". */
export type ReactionCopy =
  | { title: "name"; name: string }
  | { title: "nameInChannel"; name: string; channel: string };

export function reactionTitle(name: string, isDm: boolean, channel: string | null | undefined): ReactionCopy {
  if (isDm || !channel) {
    return { title: "name", name };
  }
  return { title: "nameInChannel", name, channel };
}
