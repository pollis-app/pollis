// Which tray notifications to clear once read (#1508), matched by opaque handle `h`; pure. Android system-posted ones keep only their tag.

export interface Presented {
  identifier: string;
  data: unknown;
  /** When the system posted it, in epoch ms (expo's `Notification.date`; Android's postTime). */
  postedAt?: number;
  /** iOS: the thread the notification service extension put it in, which is the conversation id. */
  threadId?: string | null;
}

/** `RichPushNotifier`'s local-only extras: the conversation a message or a reaction is in. */
const CONVERSATION_EXTRAS = ["pollis.conversation", "pollis.reaction_conversation"] as const;

/**
 * The conversation a tray notification names itself, so a read clears it with no network (#2612).
 * Null for the generic "New message" and anything else posted without knowing it: ask the DS.
 */
export function conversationOfPresented(n: Presented): string | null {
  if (typeof n.data === "object" && n.data !== null) {
    for (const key of CONVERSATION_EXTRAS) {
      const id = (n.data as Record<string, unknown>)[key];
      if (typeof id === "string" && id.length > 0) {
        return id;
      }
    }
  }
  return typeof n.threadId === "string" && n.threadId.length > 0 ? n.threadId : null;
}

/**
 * Whether a tray notification was already there when the read happened (#2531). A read clears
 * only what it could have covered: on Android a backgrounded app is frozen, so a dismissal begun
 * as the user left a chat can finish only when the next push wakes the process, and must not
 * take that push's notification with it. Unknown time (an older SDK) keeps the old behaviour.
 */
export function postedBy(n: Presented, readAt: number): boolean {
  return typeof n.postedAt !== "number" || !Number.isFinite(n.postedAt) || n.postedAt <= readAt;
}

export const MAX_HANDLES = 100;

/** A handle is the DS's 16 random bytes, base64url without padding. */
function isHandle(v: unknown): v is string {
  return typeof v === "string" && v.length > 0 && v.length <= 64 && /^[A-Za-z0-9_-]+$/.test(v);
}

const FOREIGN_PREFIX = "expo-notifications://foreign_notifications?";

export function handleOfPresented(n: Presented): string | null {
  if (typeof n.data === "object" && n.data !== null) {
    const h = (n.data as { h?: unknown }).h;
    if (isHandle(h)) {
      return h;
    }
  }
  if (typeof n.identifier === "string" && n.identifier.startsWith(FOREIGN_PREFIX)) {
    const query = n.identifier.slice(FOREIGN_PREFIX.length);
    for (const pair of query.split("&")) {
      const eq = pair.indexOf("=");
      if (eq > 0 && pair.slice(0, eq) === "tag") {
        let tag: string;
        try {
          tag = decodeURIComponent(pair.slice(eq + 1));
        } catch {
          return null;
        }
        return isHandle(tag) ? tag : null;
      }
    }
  }
  return null;
}

/** The handles a silent dismissal push names, as the listener or the background task sees it; null otherwise. */
export function readDismissPayload(payload: unknown): string[] | null {
  if (typeof payload !== "object" || payload === null) {
    return null;
  }
  let data: unknown = payload;
  const wrapped = (payload as { data?: unknown }).data;
  if (typeof wrapped === "object" && wrapped !== null) {
    data = wrapped;
  }
  let d = (data as { d?: unknown }).d;
  const dataString = (data as { dataString?: unknown }).dataString;
  if (d === undefined && typeof dataString === "string") {
    try {
      d = (JSON.parse(dataString) as { d?: unknown } | null)?.d;
    } catch {
      return null;
    }
  }
  if (typeof d === "string") {
    // FCM data values are strings; tolerate the array arriving encoded.
    try {
      d = JSON.parse(d);
    } catch {
      return null;
    }
  }
  if (!Array.isArray(d)) {
    return null;
  }
  const handles = d.filter(isHandle).slice(0, MAX_HANDLES);
  return handles.length > 0 ? handles : null;
}

export function pickDismissals(presented: Presented[], handles: Iterable<string>): string[] {
  const wanted = new Set(handles);
  const out: string[] = [];
  for (const n of presented) {
    const h = handleOfPresented(n);
    if (h !== null && wanted.has(h)) {
      out.push(n.identifier);
    }
  }
  return out;
}

export function trayHandles(presented: Presented[]): string[] {
  const out = new Set<string>();
  for (const n of presented) {
    const h = handleOfPresented(n);
    if (h !== null) {
      out.add(h);
    }
    if (out.size >= MAX_HANDLES) {
      break;
    }
  }
  return [...out];
}

/** The resolved kind of a reaction push's handle (#2531). */
const REACTION_KIND = "reaction";

/**
 * Whether a tray notification resolved to `routing` is cleared when `conversationId` is read.
 * `fromCursorSync`: the read was learned from another device's cursor (#1508 path 4), which
 * carries no time, so a reaction that arrived after that read would go too; it stays (#2531).
 * The DS never dismisses a reaction either: it leaves the tray on a tap, when its conversation is
 * read on this device, or at the handle's TTL.
 */
export function dismissesOnRead(
  routing: { conversationId: string; kind: string } | null,
  conversationId: string,
  fromCursorSync: boolean,
): boolean {
  if (!routing || routing.conversationId !== conversationId) {
    return false;
  }
  return !(fromCursorSync && routing.kind === REACTION_KIND);
}
