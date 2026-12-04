// How long messages stay on this device (#2292): device-local, stored in this device's
// pollis-core DB only. Never synced to other devices or sent to the DS.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { RETENTION_FOREVER } from "../../lib/messageRetention";

export const messageRetentionQueryKeys = {
  user: (userId: string | null) => ["messageRetention", userId] as const,
};

/**
 * The retention window in days (`0` = Forever). A change deletes what falls outside it and gives
 * the space back before `set_message_retention` returns (#2176), which can take a moment, so the
 * caller shows `saving` as busy and takes no other pick until it settles.
 */
export function useMessageRetention() {
  const userId = useObserver(() => appStore.currentUser?.id ?? null);
  const queryClient = useQueryClient();
  const key = messageRetentionQueryKeys.user(userId);

  const query = useQuery({
    queryKey: key,
    queryFn: async (): Promise<number> =>
      (await invoke<number | null>("get_message_retention")) ?? RETENTION_FOREVER,
    enabled: !!userId,
  });

  const set = useMutation({
    // The row's own press is the feedback; a failed change still plays `error`.
    meta: { haptic: {} },
    mutationFn: async (days: number) => {
      await invoke("set_message_retention", { days });
      return days;
    },
    onSuccess: (days) => {
      queryClient.setQueryData(key, days);
    },
  });

  return {
    days: query.data ?? RETENTION_FOREVER,
    saving: set.isPending ? set.variables : undefined,
    set,
  };
}
