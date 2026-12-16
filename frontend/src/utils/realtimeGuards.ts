/* Renderer-side guards for inbox pings, kept pure so they are unit-tested. */

/** A mention is for a channel this account can see; anything else is dropped (the DS checks too). */
export function isKnownChannel(channelId: string | null | undefined, known: ReadonlySet<string>): boolean {
  return typeof channelId === "string" && known.has(channelId);
}

/** The channel ids in a `list_user_groups_with_channels` answer. */
export function channelIdsOf(groups: ReadonlyArray<{ channels: ReadonlyArray<{ id: string }> }>): Set<string> {
  const ids = new Set<string>();
  for (const group of groups) {
    for (const channel of group.channels) {
      ids.add(channel.id);
    }
  }
  return ids;
}

/**
 * Whether a mention's channel is one this account can see: the cached list first, then ONE
 * fresh read (the list may not have loaded yet, or the channel was just created), never a drop
 * on a stale cache alone.
 */
export async function mentionChannelKnown(
  channelId: string | null | undefined,
  cached: ReadonlySet<string>,
  fresh: () => Promise<ReadonlySet<string>>,
): Promise<boolean> {
  if (isKnownChannel(channelId, cached)) {
    return true;
  }
  if (typeof channelId !== "string") {
    return false;
  }
  try {
    return isKnownChannel(channelId, await fresh());
  } catch {
    return false;
  }
}

/** Settle within `ms` whatever `promise` does, so a hung call cannot pin a guard. */
export function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timed out")), ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

/** The longest a registration re-check may hold the debounce. */
export const REVOKE_RECHECK_TIMEOUT_MS = 15000;

/** At most one "is this device still registered?" read per this window, however many nudges arrive. */
export const REVOKE_RECHECK_MS = 5000;

/** A device-revoked nudge triggers a re-check unless one is running or ran within the window. Times are `performance.now()`. */
export function shouldRecheckRevocation(lastAt: number | null, inFlight: boolean, now: number): boolean {
  if (inFlight) {
    return false;
  }
  return lastAt === null || now - lastAt >= REVOKE_RECHECK_MS;
}
