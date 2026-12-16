// Reactions to my messages (#2531): an account setting in the synced preferences blob, read by the
// Delivery Service when it decides whom a reaction pushes. Import-free for node tests.

export type ReactionNotifications = "off" | "dms" | "all";

/** The synced preferences key, shared with desktop. */
export const REACTION_NOTIFICATIONS_KEY = "reaction_notifications";

export const REACTION_NOTIFICATIONS_OPTIONS: readonly ReactionNotifications[] = ["off", "dms", "all"];

export const DEFAULT_REACTION_NOTIFICATIONS: ReactionNotifications = "dms";

/** Absent (or a value this build does not know) reads as the default, "dms", as the server reads it. */
export function coerceReactionNotifications(raw: unknown): ReactionNotifications {
  if (raw === "off" || raw === "dms" || raw === "all") {
    return raw;
  }
  return DEFAULT_REACTION_NOTIFICATIONS;
}
