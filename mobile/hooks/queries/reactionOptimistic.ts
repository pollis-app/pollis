// The reaction map, transformed the way the backend is about to (pure).

import type { Reaction } from "./useReactions";

export interface ToggleIntent {
  messageId: string;
  emoji: string;
  userId: string;
  mode: "add" | "remove";
}

/** Mirrors what the query will report (sorted pills, `[]` when none); an already-true toggle returns the same map. */
export function applyReactionToggle(
  previous: ReadonlyMap<string, Reaction[]>,
  { messageId, emoji, userId, mode }: ToggleIntent,
): Map<string, Reaction[]> {
  const current = previous.get(messageId) ?? [];
  const existing = current.find((r) => r.emoji === emoji);
  const reacted = existing?.user_ids.includes(userId) ?? false;

  // Same map, so React Query sees no change.
  if (mode === "add" ? reacted : !reacted) {
    return previous as Map<string, Reaction[]>;
  }

  const others = current.filter((r) => r.emoji !== emoji);
  const userIds =
    mode === "add"
      ? [...(existing?.user_ids ?? []), userId]
      : (existing?.user_ids ?? []).filter((u) => u !== userId);

  // A Discord count (#1180) stays in the pill whatever Pollis members do.
  const imported = existing?.imported ?? 0;
  const next = new Map(previous);
  if (userIds.length + imported === 0 && others.length === 0) {
    // Still loaded, with no pills: an absent entry would be read again (#2115).
    next.set(messageId, []);
    return next;
  }

  const pills =
    userIds.length + imported > 0
      ? [...others, { emoji, user_ids: userIds, count: userIds.length + imported, ...(imported > 0 ? { imported } : {}) }]
      : others;
  next.set(
    messageId,
    pills.sort((a, b) => a.emoji.localeCompare(b.emoji)),
  );
  return next;
}
