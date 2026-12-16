// Unread badges from the persisted read cursors (#1422), the pure half; the hook is hooks/queries/useUnread.ts.

export interface UnreadCount {
  conversation_id: string;
  count: number;
}

/** Whole-set replacement, not a merge: an absent conversation has nothing. The one on screen never badges. */
export function unreadBadges(
  counts: ReadonlyArray<UnreadCount> | null | undefined,
  openConversationId: string | null,
): Record<string, number> {
  const next: Record<string, number> = {};
  for (const c of counts ?? []) {
    if (c.count <= 0 || c.conversation_id === openConversationId) {
      continue;
    }
    next[c.conversation_id] = c.count;
  }
  return next;
}

export function resumedToForeground(previous: string, next: string): boolean {
  return previous !== "active" && next === "active";
}

/**
 * Can anything read a conversation on this phone right now (#2531)? Only with the app in the
 * foreground: a read moves the account's cursor, sends read receipts and clears notifications,
 * so code that runs while the app is in the background (a push wake thawing a frozen process,
 * a background ingest) must never count as the user looking. The chat reads on returning.
 */
export function readsNow(appState: string | null | undefined): boolean {
  return appState === "active";
}

/**
 * Does a message arriving in `conversationId` read it on this phone (#2056)? Only while that chat
 * is on screen AND the app is in the foreground: a background ingest (a push wake, a reconnect)
 * must not mark read what nobody saw. Returning to the foreground reads it then.
 */
export function readsOnArrival(
  openConversationId: string | null,
  conversationId: string,
  appState: string,
): boolean {
  return appState === "active" && openConversationId === conversationId;
}

/**
 * One coalesced cross-device sync: `refresh` asks the core what changed here, `onChanged` shows
 * it. Concurrent callers share one run plus at most one trailing run; a failed refresh is only
 * warned about, since the next unlock, foreground, reconnect or nudge retries. Shared by read
 * cursors (#1628) and safety-number verifications (#2482).
 */
export function createCoalescedSync(deps: {
  refresh: () => Promise<string[] | null | undefined>;
  onChanged: (ids: string[]) => Promise<void> | void;
  warn: (error: unknown) => void;
}): () => Promise<string[]> {
  let inFlight: Promise<string[]> | null = null;
  let again = false;
  return () => {
    if (inFlight) {
      again = true;
      return inFlight;
    }
    inFlight = (async () => {
      const changed: string[] = [];
      do {
        again = false;
        try {
          changed.push(...((await deps.refresh()) ?? []));
        } catch (e) {
          deps.warn(e);
        }
      } while (again);
      if (changed.length > 0) {
        await deps.onChanged([...new Set(changed)]);
      }
      return changed;
    })().finally(() => {
      inFlight = null;
    });
    return inFlight;
  };
}

/**
 * One cross-device converge (#1628), with its effects injected: ask the core which conversations
 * were read elsewhere, then re-read the badges and clear those conversations' notifications.
 */
export function createReadCursorConverge(deps: {
  refresh: () => Promise<string[] | null | undefined>;
  refreshUnread: () => void;
  dismiss: (conversationId: string) => Promise<void>;
  warn: (message: string, error: unknown) => void;
}): () => Promise<string[]> {
  return createCoalescedSync({
    refresh: deps.refresh,
    onChanged: async (moved) => {
      deps.refreshUnread();
      await Promise.all(moved.map((id) => deps.dismiss(id)));
    },
    warn: (e) => deps.warn("[unread] read-cursor sync skipped:", e),
  });
}
