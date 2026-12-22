// Secret channels (#2555): a channel's own member list, adding people to it and leaving it.
// Realtime `membership_changed` on the channel's room invalidates `secret-channel-members`
// (useLiveKitRealtime.ts), so another member's add or leave lands here without a refetch timer.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import type { SecretChannelMember, SecretChannelMembers } from "../../types";
import { groupQueryKeys } from "./useGroups";

const secretChannelQueryKeys = {
  members: (channelId: string) => ["secret-channel-members", channelId] as const,
};

const NOBODY: SecretChannelMembers = { members: [], role_ids: [] };

/** Who is in a secret channel and the roles it is given to (#2581); only its members may ask. */
function useSecretChannelAccess<T>(channelId: string | null, select: (d: SecretChannelMembers) => T) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: secretChannelQueryKeys.members(channelId ?? ""),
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

/** Who is in a secret channel; only its members may ask. */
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
export function useSetSecretChannelRoles() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // `removing`: the role a Remove tap takes off, for its row's busy state.
    mutationFn: async ({ channelId, roleIds }: { channelId: string; roleIds: string[]; removing?: string }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("set_secret_channel_roles", { channelId, roleIds, requesterId: currentUser.id });
    },
    onSuccess: (_data, { channelId }) => {
      queryClient.invalidateQueries({ queryKey: secretChannelQueryKeys.members(channelId) });
    },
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
