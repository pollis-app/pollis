// Secret channels (#2555): a channel only its own members see or read. Its roster, adding people
// and leaving; creating one is `useCreateChannel` with `visibility: "secret"`.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import type { SecretChannelMember } from "../../types";
import { groupQueryKeys } from "./useUserGroups";

export const secretChannelQueryKeys = {
  // Desktop's key too; a realtime `membership_changed` invalidates the whole prefix.
  all: ["secret-channel-members"] as const,
  members: (channelId: string | null) => ["secret-channel-members", channelId] as const,
};

/** Who is in a secret channel. Members only: anyone else is refused by the DS. */
export function useSecretChannelMembers(channelId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: secretChannelQueryKeys.members(channelId),
    queryFn: async (): Promise<SecretChannelMember[]> => {
      if (!channelId || !currentUser) {
        return [];
      }
      return await invoke<SecretChannelMember[]>("list_secret_channel_members", {
        channelId,
        requesterId: currentUser.id,
      });
    },
    enabled: !!channelId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** Add group members to a secret channel; any member may add any other member of the group. */
export function useAddSecretChannelMembers(channelId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (userIds: string[]) => {
      if (!currentUser || !channelId) {
        throw new Error("No active channel");
      }
      await invoke("add_secret_channel_members", {
        channelId,
        userIds,
        requesterId: currentUser.id,
      });
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: secretChannelQueryKeys.members(channelId) });
    },
  });
}

/** Leave a secret channel; the last member out deletes it, history and all. */
export function useLeaveSecretChannel(channelId: string | null, groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async () => {
      if (!currentUser || !channelId) {
        throw new Error("No active channel");
      }
      await invoke("leave_secret_channel", { channelId, userId: currentUser.id });
    },
    onSuccess: () => {
      queryClient.removeQueries({ queryKey: secretChannelQueryKeys.members(channelId) });
      void queryClient.invalidateQueries({ queryKey: groupQueryKeys.channels(groupId) });
      void queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
      });
    },
  });
}
