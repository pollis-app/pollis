// Message retention choices (#2292), the same four desktop offers (`useMessageRetention.ts` in
// frontend) and the core accepts (`ALLOWED_RETENTION_DAYS`). `0` is Forever.

export const RETENTION_FOREVER = 0;

export const MESSAGE_RETENTION_DAYS = [RETENTION_FOREVER, 365, 90, 30] as const;

export type RetentionChoice = "forever" | "years" | "days";

/** How a choice is labelled: Forever, N years, or N days. */
export function retentionChoice(days: number): { kind: RetentionChoice; count: number } {
  if (days === RETENTION_FOREVER) {
    return { kind: "forever", count: 0 };
  }
  if (days % 365 === 0) {
    return { kind: "years", count: days / 365 };
  }
  return { kind: "days", count: days };
}
