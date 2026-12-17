// One app-link return finished once (`pollis://discord-move`): the same link delivered twice (a
// cold start and the router, a double tap on the relay's page) shares one promise. Pure:
// tests/discord-move.test.ts.

const inflight = new Map<string, Promise<unknown>>();
// A finished one is kept briefly: a second copy of a link can arrive just after the first
// has finished. Not for long, since a later attempt may come back with the very same link.
const finished = new Map<string, { p: Promise<unknown>; at: number }>();
const KEEP_MS = 30_000;

function recent(key: string, now: number): Promise<unknown> | undefined {
  const f = finished.get(key);
  if (!f) {
    return undefined;
  }
  if (now - f.at > KEEP_MS) {
    finished.delete(key);
    return undefined;
  }
  return f.p;
}

/** Run `fn` once per `key`; a second caller with the same key gets the first one's promise. */
export function finishOnce<T>(key: string, fn: () => Promise<T>, now: () => number = Date.now): Promise<T> {
  const known = inflight.get(key) ?? recent(key, now());
  if (known) {
    return known as Promise<T>;
  }
  const p: Promise<T> = fn().finally(() => {
    inflight.delete(key);
    finished.set(key, { p, at: now() });
  });
  inflight.set(key, p);
  return p;
}

/** Whether a return under `key` is being, or was just, finished by another caller. */
export function finishStarted(key: string, now: () => number = Date.now): boolean {
  return inflight.has(key) || recent(key, now()) !== undefined;
}
