// Forwarded messages (#1180): a message a bridge bot posts for someone outside Pollis carries an
// `origin`, and every client shows it as that person (the import design's "unclaimed" author),
// never as a Pollis member. Pure. mobile/lib/messageOrigin.ts is a byte copy
// (mobile/tests/message-origin.test.ts fails on drift).

/** Where a forwarded message came from; snake_case, as the core sends it. */
export interface MessageOrigin {
  source: "discord";
  /** The author's Discord user id: kept so a later claim can re-attribute the message. */
  author_id: string;
  /** Their display name when the message was forwarded. */
  author_name: string;
  author_username?: string | null;
  author_is_bot: boolean;
  /** The Discord message id. */
  message_id: string;
  /** Unix ms: when it was sent on Discord. */
  sent_at: number;
  edited_at?: number | null;
  /** The Discord message it replies to; the core links the reply itself when it can. */
  reply_to?: string | null;
}

/** The fields the rules here read; both clients' message types have them. */
export interface OriginRow {
  sender_id: string;
  origin?: MessageOrigin | null;
  /** Unix ms: when it was posted in Pollis. */
  created_at: number;
}

const SOURCES = new Set(["discord"]);

/** A wire `origin` this build can show, or null (absent, malformed, or from an unknown source). */
export function originFromWire(raw: unknown): MessageOrigin | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const o = raw as Record<string, unknown>;
  if (
    typeof o.source !== "string" ||
    !SOURCES.has(o.source) ||
    typeof o.author_id !== "string" ||
    o.author_id === "" ||
    typeof o.author_name !== "string" ||
    o.author_name.trim() === "" ||
    typeof o.message_id !== "string" ||
    typeof o.sent_at !== "number" ||
    !Number.isFinite(o.sent_at)
  ) {
    return null;
  }
  return {
    source: "discord",
    author_id: o.author_id,
    author_name: o.author_name.trim(),
    author_username:
      typeof o.author_username === "string" && o.author_username !== "" ? o.author_username : null,
    author_is_bot: o.author_is_bot === true,
    message_id: o.message_id,
    sent_at: o.sent_at,
    edited_at: typeof o.edited_at === "number" && Number.isFinite(o.edited_at) ? o.edited_at : null,
    reply_to: typeof o.reply_to === "string" && o.reply_to !== "" ? o.reply_to : null,
  };
}

/** The name the row shows for a forwarded message, or null for an ordinary one (the caller's own rule). */
export function forwardedAuthorName(m: { origin?: MessageOrigin | null }): string | null {
  return m.origin ? m.origin.author_name : null;
}

/**
 * Who a row is drawn as: the Pollis sender, or the Discord author of a forwarded message. Runs
 * group by this, so two Discord authors forwarded by the same bot never share a header.
 */
export function displayAuthorKey(m: OriginRow): string {
  return m.origin ? `${m.origin.source}:${m.origin.author_id}` : m.sender_id;
}

/** The time the row shows: when a forwarded message was sent at its source, else when it was posted. */
export function displayTime(m: OriginRow): number {
  return m.origin ? m.origin.sent_at : m.created_at;
}

/**
 * Was a forwarded message sent on a different local day from the one it was posted on (a
 * backfill)? Then its time is shown with its date, since the day separator above it is the
 * posting day.
 */
export function shownOnOtherDay(m: OriginRow): boolean {
  if (!m.origin) {
    return false;
  }
  return new Date(m.origin.sent_at).toDateString() !== new Date(m.created_at).toDateString();
}

/** Does `next` continue `prev`'s run? Same displayed author, shown times within `windowMs`. */
export function continuesRun(prev: OriginRow, next: OriginRow, windowMs: number): boolean {
  if (displayAuthorKey(prev) !== displayAuthorKey(next)) {
    return false;
  }
  const gap = displayTime(next) - displayTime(prev);
  return gap >= 0 && gap < windowMs;
}
