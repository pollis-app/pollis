// The share the picker is showing (#2100), held here because a pushed page takes string params
// only. Keyed by the intake's share id. Import-free.

import type { ShareDraft } from "./shareRules";

const drafts = new Map<string, ShareDraft>();

export function holdShare(draft: ShareDraft): void {
  drafts.set(draft.id, draft);
}

export function heldShare(id: string | undefined): ShareDraft | null {
  return (id && drafts.get(id)) || null;
}

export function releaseShare(id: string): void {
  drafts.delete(id);
}

export function releaseAllShares(): void {
  drafts.clear();
}

/** What the intake does with the share native still offers (#2379). */
export type IntakeStep = "keep" | "open" | "drop";

/**
 * `keep`: this run of the app already holds it (the picker, or the PIN gate in front of it).
 * `drop`: the picker showed it in an earlier run, which ended without a send or a cancel (the app
 * was swiped away or closed), so it was abandoned and must not come back. `open`: it never reached
 * the picker, because it is new or the app was killed before the PIN let it through.
 */
export function intakeStep(id: string, lastShownId: string | null): IntakeStep {
  if (drafts.has(id)) {
    return "keep";
  }
  if (lastShownId === id) {
    return "drop";
  }
  return "open";
}
