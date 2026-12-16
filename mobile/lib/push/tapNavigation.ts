// How a notification tap reaches its conversation on a phone. Import-free for node tests.

export type TapNavigation = "none" | "replace" | "push";

/** The resolved kind of a pending DM request's push (#1734). Never a chat: it opens the request list. */
export const DM_REQUEST_KIND = "dm_request";

export const DM_REQUESTS_PATH = "/dm/requests";

/**
 * Where a tap goes, from the handle's resolved kind: a pending DM request opens the request list
 * (never a chat the user has not accepted), anything else its conversation.
 */
export type TapTarget =
  | { to: "requests" }
  | { to: "conversation"; conversationId: string; messageId?: string };

/** The resolved kind of a reaction push (#2531): it opens the conversation at the reacted message. */
export const REACTION_KIND = "reaction";

export function tapTarget(kind: string, conversationId: string, messageId?: string | null): TapTarget {
  if (kind === DM_REQUEST_KIND) {
    return { to: "requests" };
  }
  // An older DS resolves a reaction without the message: then just open the conversation.
  if (kind === REACTION_KIND && typeof messageId === "string" && messageId.length > 0) {
    return { to: "conversation", conversationId, messageId };
  }
  return { to: "conversation", conversationId };
}

/**
 * Whether a tapped conversation is a DM or a channel. A message handle resolves to the
 * conversation's own kind; a reaction handle's kind is "reaction", so it uses the resolved `isDm`
 * when the core gives it, else whether a loaded group lists the conversation as a channel.
 * Null = not a conversation this build knows how to open.
 */
export function conversationKindOf(
  kind: string,
  isDm: boolean | undefined,
  isKnownChannel: boolean,
): "dm" | "channel" | null {
  if (kind === "dm" || kind === "channel") {
    return kind;
  }
  if (kind === REACTION_KIND) {
    if (typeof isDm === "boolean") {
      return isDm ? "dm" : "channel";
    }
    return isKnownChannel ? "channel" : "dm";
  }
  return null;
}

/** A foreground push that brings new messages to ingest; a request or a reaction brings none. */
export function ingestsOnArrival(kind: string): boolean {
  return kind === "dm" || kind === "channel";
}

/** The request list already on top stays; from a chat it replaces it, as a chat tap does. */
export function requestsTapNavigation(pathname: string): TapNavigation {
  if (pathname === DM_REQUESTS_PATH) {
    return "none";
  }
  if (pathname.startsWith("/chat/")) {
    return "replace";
  }
  return "push";
}

/**
 * `pathname` is expo-router's current one. A tap for the chat already on top must not stack a
 * duplicate (back would return to the same chat); a tap from another chat replaces it, so back
 * goes to the list as in Slack/Discord.
 */
export function tapNavigation(pathname: string, conversationId: string): TapNavigation {
  if (pathname === `/chat/${conversationId}`) {
    return "none";
  }
  if (pathname.startsWith("/chat/")) {
    return "replace";
  }
  return "push";
}
