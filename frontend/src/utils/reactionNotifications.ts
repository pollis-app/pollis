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
}

export interface ReactionNoticeInput {
  event: ReactionEvent;
  selfId: string | null | undefined;
  pref: ReactionNotifications;
  /** The conversation is on screen and being actively read (#2056). */
  activelyReading: boolean;
  /** The local copy says someone else wrote the message: the reactor named the wrong author. */
  notMine: boolean;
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
  return true;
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
