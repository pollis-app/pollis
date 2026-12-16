/* Renderer-side guards for inbox pings, kept pure so they are unit-tested. */

/** A mention is for a channel this account can see; anything else is dropped (the DS checks too). */
export function isKnownChannel(channelId: string | null | undefined, known: ReadonlySet<string>): boolean {
  return typeof channelId === "string" && known.has(channelId);
}

/** At most one "is this device still registered?" read per this window, however many nudges arrive. */
export const REVOKE_RECHECK_MS = 5000;

/** A device-revoked nudge triggers a re-check unless one is running or ran within the window. */
export function shouldRecheckRevocation(lastAt: number | null, inFlight: boolean, now: number): boolean {
  if (inFlight) {
    return false;
  }
  return lastAt === null || now - lastAt >= REVOKE_RECHECK_MS;
}
