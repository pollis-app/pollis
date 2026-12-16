// #2531: "Reactions to my messages", an account setting in the synced preferences blob (shared
// with desktop; the Delivery Service reads it to decide whom a reaction pushes). The write merges
// like every preferences write, so desktop keys survive it.

import { useCallback } from "react";
import { usePreferences } from "./usePreferences";
import {
  REACTION_NOTIFICATIONS_KEY,
  coerceReactionNotifications,
  type ReactionNotifications,
} from "../../lib/reactionNotifications";

export function useReactionNotifications() {
  const { data, save } = usePreferences();
  const pending =
    save.isPending && save.variables
      ? (save.variables as Record<string, unknown>)[REACTION_NOTIFICATIONS_KEY]
      : undefined;
  // Shown at once while the write lands; a failed write falls back to the stored value.
  const value = coerceReactionNotifications(pending ?? data?.[REACTION_NOTIFICATIONS_KEY]);
  const set = useCallback(
    (next: ReactionNotifications) => {
      if (data === undefined) {
        return;
      }
      save.mutate({ [REACTION_NOTIFICATIONS_KEY]: next });
    },
    [save, data],
  );
  // The write merges over the cached blob, so nothing is written before that blob has loaded:
  // a merge over nothing would drop every other preference.
  return { value, set, saving: save.isPending, loaded: data !== undefined };
}
