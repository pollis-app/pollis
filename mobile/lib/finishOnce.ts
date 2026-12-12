// One app-link return finished once (lib/authSheet.ts): the sheet's answer and the router's copy
// of the same link share one promise. Pure: tests/discord-move.test.ts.

const inflight = new Map<string, Promise<unknown>>();
// Keep the finished ones too: the router's copy of a link can arrive after the sheet's has finished.
const finished = new Map<string, Promise<unknown>>();

/** Run `fn` once per `key`; a second caller with the same key gets the first one's promise. */
export function finishOnce<T>(key: string, fn: () => Promise<T>): Promise<T> {
  const known = inflight.get(key) ?? finished.get(key);
  if (known) {
    return known as Promise<T>;
  }
  const p = fn().finally(() => {
    inflight.delete(key);
    finished.set(key, p);
    if (finished.size > 16) {
      const oldest = finished.keys().next().value;
      if (oldest !== undefined) {
        finished.delete(oldest);
      }
    }
  });
  inflight.set(key, p);
  return p;
}
