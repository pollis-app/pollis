// Reopening rooms LiveKit gave up on (#2604), as desktop does in pollis-core's livekit/realtime.rs:
// one lost room is the probe, on a backoff; the rest follow it back. An outage costs one attempt a
// step, not one per room. Pure: the client wires it to the rooms and the app state.

const FIRST_MS = 5_000;
const FLAPPING_MS = 30_000;
const MAX_MS = 300_000;
/** A room that lasted less than this was accepted and dropped: come back slowly. */
const SHORT_LIVED_MS = 10_000;

export interface ReconnectDeps {
  /** Open `room` again; false when it could not be. */
  reopen(room: string): Promise<boolean>;
  /** Still subscribed to, and still closed. */
  isWanted(room: string): boolean;
  /** Nothing is retried in the background; `resume` picks up. */
  isForeground(): boolean;
  schedule(run: () => void, ms: number): void;
}

export interface Reconnector {
  lost(room: string, aliveMs: number): void;
  /** The app is on screen again: try now. */
  resume(): void;
}

export function createReconnector(deps: ReconnectDeps): Reconnector {
  // Insertion order: a probe that fails goes to the back, so a room refused for good never blocks the others.
  const waiting = new Set<string>();
  let backoff = FIRST_MS;
  let running = false;
  let timer = 0;

  function arm(): void {
    timer += 1;
    const mine = timer;
    deps.schedule(() => {
      if (mine === timer) {
        void run();
      }
    }, backoff);
  }

  async function attempt(room: string): Promise<boolean> {
    waiting.delete(room);
    if (!deps.isWanted(room)) {
      return false;
    }
    if (await deps.reopen(room)) {
      return true;
    }
    if (deps.isWanted(room)) {
      waiting.add(room);
    }
    return false;
  }

  async function run(): Promise<void> {
    if (running || !deps.isForeground()) {
      return;
    }
    for (const room of [...waiting]) {
      if (!deps.isWanted(room)) {
        waiting.delete(room);
      }
    }
    const [probe, ...rest] = waiting;
    if (probe === undefined) {
      return;
    }
    running = true;
    try {
      if (await attempt(probe)) {
        backoff = FIRST_MS;
        await Promise.all(rest.map(attempt));
      } else {
        backoff = Math.min(backoff * 2, MAX_MS);
      }
    } finally {
      running = false;
    }
    if (waiting.size > 0) {
      arm();
    }
  }

  return {
    lost(room, aliveMs) {
      const first = waiting.size === 0;
      waiting.add(room);
      if (aliveMs < SHORT_LIVED_MS) {
        backoff = Math.max(backoff, FLAPPING_MS);
      }
      if (first && !running) {
        arm();
      }
    },
    resume() {
      backoff = FIRST_MS;
      void run();
    },
  };
}
