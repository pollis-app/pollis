// One coalesced cross-device sync: `refresh` asks the core what changed here, `onChanged` shows it.
// Concurrent callers share one run plus at most one trailing run; a failed refresh is only warned
// about, since the next focus, reconnect or nudge retries. Shared by read cursors (#1628) and
// safety-number verifications (#2482). Mirrors mobile's `createCoalescedSync` in `lib/unread.ts`.

export function createCoalescedSync<A>(deps: {
  refresh: (arg: A) => Promise<string[] | null | undefined>;
  onChanged: (changed: string[], arg: A) => Promise<void> | void;
  warn: (error: unknown) => void;
}): (arg: A) => Promise<string[]> {
  let inFlight: Promise<string[]> | null = null;
  let again = false;
  return (arg) => {
    if (inFlight) {
      again = true;
      return inFlight;
    }
    inFlight = (async () => {
      const changed: string[] = [];
      do {
        again = false;
        try {
          changed.push(...((await deps.refresh(arg)) ?? []));
        } catch (e) {
          deps.warn(e);
        }
      } while (again);
      if (changed.length > 0) {
        await deps.onChanged(changed, arg);
      }
      return changed;
    })().finally(() => {
      inFlight = null;
    });
    return inFlight;
  };
}
