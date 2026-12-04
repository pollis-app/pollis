// Which rows of a log update arrived live at its end (#2125): those slide in when the reader is
// following the newest message, and count toward "N new messages" when they have scrolled up. And
// whether the reader is following at all (#2263). Pure, so `tests/live-append.test.ts` pins it;
// mobile's twin is `mobile/lib/chatFollow.ts`.

export interface LogSnapshot {
  /** Which conversation the rows belong to. */
  logKey: string;
  /** Row keys, oldest first. */
  keys: readonly string[];
}

export interface AppendContext {
  /** The reader was following the newest message just before this update (#2263). */
  following: boolean;
  /** The log holds the live tail, not an anchored window on older history (#1039). */
  liveTail: boolean;
  /** Rows the reader wrote themselves never count as unseen. */
  isOwn: (key: string) => boolean;
}

export interface AppendResult {
  /** Rows to slide in. */
  animate: string[];
  /** Rows the reader has not seen yet (scrolled up). */
  unseen: number;
  /** The reader just sent one of them while scrolled up: take them to it, as Slack does. */
  jumpToEnd: boolean;
}

const NONE: AppendResult = { animate: [], unseen: 0, jumpToEnd: false };

/** The keys appended after the last row both snapshots share, minus rows that replace a vanished one. */
export function appendedKeys(prev: readonly string[], next: readonly string[]): string[] {
  if (prev.length === 0) {
    return [];
  }
  const before = new Set(prev);
  let anchor = -1;
  for (let i = next.length - 1; i >= 0; i -= 1) {
    if (before.has(next[i])) {
      anchor = i;
      break;
    }
  }
  // Nothing in common: the log was replaced (a jump, a re-open), not appended to.
  if (anchor < 0) {
    return [];
  }
  const tail = next.slice(anchor + 1).filter((k) => !before.has(k));
  // A row that vanished in the same update was swapped for one of these (an optimistic stub for
  // its confirmed row): the replacement already showed, so it does not arrive again.
  const after = new Set(next);
  let swapped = prev.filter((k) => !after.has(k)).length;
  const fresh: string[] = [];
  for (const key of tail) {
    if (swapped > 0) {
      swapped -= 1;
      continue;
    }
    fresh.push(key);
  }
  return fresh;
}

/** What a log update means for the reader. */
export function classifyAppend(
  prev: LogSnapshot | null,
  next: LogSnapshot,
  ctx: AppendContext,
): AppendResult {
  if (!prev || prev.logKey !== next.logKey || !ctx.liveTail) {
    return NONE;
  }
  const fresh = appendedKeys(prev.keys, next.keys);
  if (fresh.length === 0) {
    return NONE;
  }
  if (ctx.following) {
    return { animate: fresh, unseen: 0, jumpToEnd: false };
  }
  if (fresh.some(ctx.isOwn)) {
    return { animate: [], unseen: 0, jumpToEnd: true };
  }
  return { animate: [], unseen: fresh.length, jumpToEnd: false };
}

interface ScrollBox {
  scrollHeight: number;
  scrollTop: number;
  clientHeight: number;
}

/** How far the log's viewport sits above its end, in px. */
export function distanceFromEnd(el: ScrollBox): number {
  return Math.max(0, el.scrollHeight - el.scrollTop - el.clientHeight);
}

/**
 * Following is a state, not a measurement taken when a message lands (#2263). Only a scroll moves
 * it: content growing below the reader fires no scroll event, and while following, the log is
 * re-pinned to its end on every size change, so growth never releases it. A scroll ends it when it
 * leaves the reader more than the threshold from the end, and starts it again when they come back.
 * An anchored window on older history (#1039) never follows: rows appended below it are unread
 * history, not arrivals. Nor does a reader held somewhere on purpose (walking the log by keyboard,
 * a jump on its way). While the log seeks its end for the reader (the new-messages button, their
 * own send), the scroll frames on the way there do not release it.
 */
export function followingAfterScroll(args: {
  distancePx: number;
  thresholdPx: number;
  liveTail: boolean;
  seekingEnd: boolean;
  held: boolean;
}): boolean {
  if (!args.liveTail || args.held) {
    return false;
  }
  return args.seekingEnd || args.distancePx <= args.thresholdPx;
}

/** Re-pin to the end after a commit: following, at the live tail, and not already there. */
export function shouldPinToEnd(args: { following: boolean; liveTail: boolean; distancePx: number }): boolean {
  return args.following && args.liveTail && args.distancePx > 1;
}
