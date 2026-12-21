// Secret channels (#2555): a channel only its own members see or read. Its roster, adding people
// and leaving; creating one is `useCreateChannel` with `visibility: "secret"`.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import type { SecretChannelMember, SecretChannelMembers } from "../../types";
import { groupQueryKeys } from "./useUserGroups";

export const secretChannelQueryKeys = {
  // Desktop's key too; a realtime `membership_changed` invalidates the whole prefix.
  all: ["secret-channel-members"] as const,
  members: (channelId: string | null) => ["secret-channel-members", channelId] as const,
};

const NOBODY: SecretChannelMembers = { members: [], role_ids: [] };

/** Who is in a secret channel and the roles it is given to (#2581). Members only. */
function useSecretChannelAccess<T>(channelId: string | null, select: (d: SecretChannelMembers) => T) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: secretChannelQueryKeys.members(channelId),
    queryFn: async (): Promise<SecretChannelMembers> => {
      if (!channelId || !currentUser) {
        return NOBODY;
      }
      return await invoke<SecretChannelMembers>("list_secret_channel_members", {
        channelId,
        requesterId: currentUser.id,
      });
    },
    select,
    enabled: !!channelId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

const pickMembers = (d: SecretChannelMembers): SecretChannelMember[] => d.members;
const pickRoles = (d: SecretChannelMembers): string[] => d.role_ids;

/** Who is in a secret channel. Members only: anyone else is refused by the DS. */
export function useSecretChannelMembers(channelId: string | null) {
  return useSecretChannelAccess(channelId, pickMembers);
}

/** #2581: the roles a secret channel is given to (`admin` or ids of the group's roles). */
export function useSecretChannelRoles(channelId: string | null) {
  return useSecretChannelAccess(channelId, pickRoles);
}

/**
 * #2581: give a secret channel to exactly these roles (an admin who is in it). Everyone holding
 * one is in the channel; someone who loses every one of them leaves, unless added directly.
 */
export function useSetSecretChannelRoles(channelId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (roleIds: string[]) => {
      if (!currentUser || !channelId) {
        throw new Error("No active channel");
      }
      await invoke("set_secret_channel_roles", { channelId, roleIds, requesterId: currentUser.id });
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: secretChannelQueryKeys.members(channelId) });
    },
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
