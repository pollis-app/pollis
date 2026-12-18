// Secret channels (#2555): a channel's own member list, adding people to it and leaving it.
// Realtime `membership_changed` on the channel's room invalidates `secret-channel-members`
// (useLiveKitRealtime.ts), so another member's add or leave lands here without a refetch timer.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import type { SecretChannelMember } from "../../types";
import { groupQueryKeys } from "./useGroups";

const secretChannelQueryKeys = {
  members: (channelId: string) => ["secret-channel-members", channelId] as const,
};

/** Who is in a secret channel; only its members may ask. */
export function useSecretChannelMembers(channelId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: secretChannelQueryKeys.members(channelId ?? ""),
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

/** Add members of the group to a secret channel (any member of the channel may). */
export function useAddSecretChannelMembers() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    mutationFn: async ({ channelId, userIds }: { channelId: string; userIds: string[] }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("add_secret_channel_members", { channelId, userIds, requesterId: currentUser.id });
    },
    onSuccess: (_data, { channelId }) => {
      queryClient.invalidateQueries({ queryKey: secretChannelQueryKeys.members(channelId) });
    },
  });
}

/** Leave a secret channel; the last member out deletes it. */
export function useLeaveSecretChannel() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    mutationFn: async ({ channelId }: { groupId: string; channelId: string }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("leave_secret_channel", { channelId, userId: currentUser.id });
    },
    onSuccess: (_data, { groupId, channelId }) => {
      queryClient.removeQueries({ queryKey: secretChannelQueryKeys.members(channelId) });
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.channels(groupId) });
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null) });
    },
  });
}
