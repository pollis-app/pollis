// Forwarded messages (#1180) and imported history (#1179 Slack, #2416 Telegram, #2417 Matrix): a message posted for someone
// outside Pollis carries an `origin`, and every client shows it as that person (the import
// design's "unclaimed" author), never as a Pollis member. Pure. mobile/lib/messageOrigin.ts is a byte copy
// (mobile/tests/message-origin.test.ts fails on drift).

/**
 * The `sender_id` of a message a moved group brought in from Discord (#1180): posted by no Pollis
 * account, so rows draw the origin's author (or the member who claimed them) instead.
 */
const IMPORT_SENDER_ID = "discord-import";

/** Whether a message was brought in by a group's move rather than posted or forwarded in Pollis. */
export function isMovedIn(m: { sender_id: string; origin?: MessageOrigin | null }): boolean {
  return !!m.origin && m.sender_id === IMPORT_SENDER_ID;
}

/** The platforms an origin may name. */
type OriginSource = "discord" | "slack" | "telegram" | "matrix";

/** One reaction the message had at its source: shown as a read-only count (#1179). */
interface OriginReaction {
  /** The emoji itself, or a custom emoji's name without colons. */
  name: string;
  count: number;
}

/**
 * A moved group's author picture (#1180): their picture in the Discord server, which the move
 * stored in Pollis as a shared file. Opened as a shared attachment is, never from Discord.
 */
export interface OriginAvatar {
  object_key: string;
  /** The shared object's id (`v2-…`). */
  content_hash: string;
  /** The picture's SHA-256, checked after it is opened. */
  sha256: string;
  content_type: string;
}

/** Where a forwarded message came from; snake_case, as the core sends it. */
export interface MessageOrigin {
  source: OriginSource;
  /** The author's user id there: kept so a later claim can re-attribute the message. */
  author_id: string;
  /** Their display name when the message was forwarded. */
  author_name: string;
  author_username?: string | null;
  author_is_bot: boolean;
  /** The message's id there. */
  message_id: string;
  /** Unix ms: when it was sent there. */
  sent_at: number;
  edited_at?: number | null;
  /** The source message it replies to; the core links the reply itself when it can. */
  reply_to?: string | null;
  /** The source id of its thread's root message; the core threads it. */
  thread_parent?: string | null;
  reactions?: OriginReaction[];
  /**
   * A moved group's history (#1180): the member this author's messages are attributed to, by their
   * own claim or an admin's assignment, as the core resolved it. Null or absent: unclaimed.
   */
  claimed_user_id?: string | null;
  /** A moved group's history: false when the author never joined Pollis ("not on Pollis"). Absent: unknown. */
  on_pollis?: boolean | null;
  /** A moved group's history: the author's picture in the Discord server. Absent: none. */
  author_avatar?: OriginAvatar | null;
}

/** The fields the rules here read; both clients' message types have them. */
export interface OriginRow {
  sender_id: string;
  origin?: MessageOrigin | null;
  /** Unix ms: when it was posted in Pollis. */
  created_at: number;
}

/** Each source's own name, as the badge and hover text show it (a brand, never translated). */
const SOURCE_NAMES: Record<OriginSource, string> = {
  discord: "Discord",
  slack: "Slack",
  telegram: "Telegram",
  matrix: "Matrix",
};

const SOURCES: ReadonlySet<string> = new Set(Object.keys(SOURCE_NAMES));

/** The most reaction counts shown; the core sends no more. */
const MAX_REACTIONS = 12;

const HEX64 = /^[0-9a-f]{64}$/;

/** A wire `author_avatar` this build can open, or null. */
function avatarFromWire(raw: unknown): OriginAvatar | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const a = raw as Record<string, unknown>;
  if (
    typeof a.object_key !== "string" ||
    a.object_key === "" ||
    typeof a.content_hash !== "string" ||
    !/^v2-[0-9a-f]{64}$/.test(a.content_hash) ||
    typeof a.sha256 !== "string" ||
    !HEX64.test(a.sha256) ||
    typeof a.content_type !== "string" ||
    !a.content_type.startsWith("image/")
  ) {
    return null;
  }
  return { object_key: a.object_key, content_hash: a.content_hash, sha256: a.sha256, content_type: a.content_type };
}

function reactionsFromWire(raw: unknown): OriginReaction[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const out: OriginReaction[] = [];
  for (const r of raw.slice(0, MAX_REACTIONS)) {
    if (!r || typeof r !== "object") {
      continue;
    }
    const { name, count } = r as Record<string, unknown>;
    if (typeof name === "string" && name.trim() !== "" && typeof count === "number" && Number.isInteger(count) && count > 0) {
      out.push({ name: name.trim(), count });
    }
  }
  return out;
}

/** Sources whose messages reach Pollis only through a history import; Discord's come through the bridge's forwarding. */
const IMPORT_SOURCES: ReadonlySet<OriginSource> = new Set<OriginSource>(["slack", "telegram", "matrix"]);

/**
 * The values the `chat:forwarded.*` strings take: `source` is the platform's name ("Slack"), `tag`
 * its id for the Terminal skin's `[slack]`.
 */
export function originLabels(origin: Pick<MessageOrigin, "source">): { source: string; tag: string } {
  return { source: SOURCE_NAMES[origin.source], tag: origin.source };
}

/**
 * The source badge's keys: Discord's history comes over by a group's move and reads "from Discord"
 * (#1180); an imported export keeps its platform's name ("Slack").
 */
export function originBadgeKeys(origin: Pick<MessageOrigin, "source">): {
  label: "import:move.label.from" | "chat:forwarded.badge";
  terminal: "import:move.label.fromTerminal" | "chat:forwarded.badgeTerminal";
} {
  return origin.source === "discord"
    ? { label: "import:move.label.from", terminal: "import:move.label.fromTerminal" }
    : { label: "chat:forwarded.badge", terminal: "chat:forwarded.badgeTerminal" };
}

/** The hover line's key: "Imported from …" for an imported message, "Forwarded from …" for a forwarded one. */
export function originViaKey(origin: Pick<MessageOrigin, "source">): "forwarded.importedVia" | "forwarded.via" {
  return IMPORT_SOURCES.has(origin.source) ? "forwarded.importedVia" : "forwarded.via";
}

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
    source: o.source as OriginSource,
    author_id: o.author_id,
    author_name: o.author_name.trim(),
    author_username:
      typeof o.author_username === "string" && o.author_username !== "" ? o.author_username : null,
    author_is_bot: o.author_is_bot === true,
    message_id: o.message_id,
    sent_at: o.sent_at,
    edited_at: typeof o.edited_at === "number" && Number.isFinite(o.edited_at) ? o.edited_at : null,
    reply_to: typeof o.reply_to === "string" && o.reply_to !== "" ? o.reply_to : null,
    thread_parent: typeof o.thread_parent === "string" && o.thread_parent !== "" ? o.thread_parent : null,
    reactions: reactionsFromWire(o.reactions),
    claimed_user_id: typeof o.claimed_user_id === "string" && o.claimed_user_id !== "" ? o.claimed_user_id : null,
    on_pollis: typeof o.on_pollis === "boolean" ? o.on_pollis : null,
    author_avatar: avatarFromWire(o.author_avatar),
  };
}

/**
 * Whether a row carries "not on Pollis" (#1180): the core says its author never joined, and no
 * member holds their messages (`claimantId`, the claim or assignment the caller resolved).
 */
export function notOnPollis(origin: Pick<MessageOrigin, "on_pollis"> | null | undefined, claimantId: string | null): boolean {
  return !!origin && origin.on_pollis === false && !claimantId;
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
