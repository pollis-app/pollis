// Group/channel listing hooks, mirroring desktop's useGroups.ts read paths.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { useObserver } from "mobx-react-lite";
import type { Channel, ChannelCategory, Group, HiddenSecretChannel } from "../../types";
import { groupInviteQueryKeys, type GroupMember } from "./useGroupInvites";

export interface GroupWithChannels extends Group {
  /** Every channel, in display order (#2031). One channel kind (#2557): each holds text; mobile has no call UI. */
  channels: Channel[];
  /** In display order (#2031). */
  categories?: ChannelCategory[];
  /** The viewer's role in this group ("admin" | "member"). */
  current_user_role?: string;
  /** The group's creator; never tagged "new" (#1506). */
  owner_id?: string;
  /**
   * #2555: for an admin, the group's secret channels they are not in, as each one's policy
   * allows (under `count` only ids). Empty or absent for everyone else.
   */
  hidden_secret_channels?: HiddenSecretChannel[];
}

export const groupQueryKeys = {
  all: ["groups"] as const,
  userGroups: (userId: string | null) => ["groups", "user", userId] as const,
  userGroupsWithChannels: (userId: string | null) =>
    ["groups", "with-channels", userId] as const,
  channels: (groupId: string | null) => ["groups", groupId, "channels"] as const,
  mutedChannels: (userId: string | null) => ["groups", "muted-channels", userId] as const,
};

/** The channels this account muted (#1431), stored on the DS, which skips them in the push fan-out. */
export function useMutedChannels() {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: groupQueryKeys.mutedChannels(currentUser?.id ?? null),
    queryFn: async (): Promise<Set<string>> => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      const ids = await invoke<string[]>("list_muted_channels", { userId: currentUser.id });
      return new Set(ids);
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60,
  });
}

/** Mute or unmute one channel (#1431), optimistically. */
export function useSetChannelMuted() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  const key = groupQueryKeys.mutedChannels(currentUser?.id ?? null);

  return useMutation({
    // Tactile feedback (#1286): the ToggleRow ticks on flip; only a failure plays here.
    meta: { haptic: {} },
    mutationFn: async (vars: { channelId: string; muted: boolean }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("set_channel_muted", {
        userId: currentUser.id,
        channelId: vars.channelId,
        muted: vars.muted,
      });
    },
    onMutate: async (vars) => {
      await queryClient.cancelQueries({ queryKey: key });
      const previous = queryClient.getQueryData<Set<string>>(key);
      const next = new Set(previous ?? []);
      if (vars.muted) {
        next.add(vars.channelId);
      } else {
        next.delete(vars.channelId);
      }
      queryClient.setQueryData(key, next);
      return { previous };
    },
    onError: (_err, _vars, context) => {
      queryClient.setQueryData(key, context?.previous);
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: key });
    },
  });
}

export function useUserGroups() {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: groupQueryKeys.userGroups(currentUser?.id ?? null),
    queryFn: async (): Promise<Group[]> => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      return await invoke<Group[]>("list_user_groups", {
        userId: currentUser.id,
      });
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60,
  });
}

export function useUserGroupsWithChannels() {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
    queryFn: async (): Promise<GroupWithChannels[]> => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      // Offline, the core answers with the last listing it saved (#2469).
      const groups = await invoke<GroupWithChannels[]>(
        "list_user_groups_with_channels",
        { userId: currentUser.id },
      );
      // One channel kind (#2557): a former voice channel is an ordinary channel here too.
      return groups.map((g) => ({ ...g, categories: g.categories ?? [] }));
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60,
  });
}

export function useCreateGroup() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (vars: {
      name: string;
      description?: string;
      createDefaultTextChannel?: boolean;
    }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      return await invoke<Group>("create_group", {
        name: vars.name,
        description: vars.description ?? null,
        ownerId: currentUser.id,
        createDefaultTextChannel: vars.createDefaultTextChannel ?? false,
      });
    },
    onSuccess: (group) => {
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroups(currentUser?.id ?? null),
      });
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
      });
      // Seed the roster with the creator, so the landing panel shows "1 member".
      // The seed has no avatar key (undefined = unknown), so read the real roster
      // straight after: nothing else refreshes it for a minute once the inbox
      // nudge is lost, and the creator's rows would keep the letter avatar.
      if (currentUser) {
        const creator: GroupMember = {
          user_id: currentUser.id,
          username: currentUser.username,
          role: "admin",
          joined_at: new Date().toISOString(),
        };
        queryClient.setQueryData<GroupMember[]>(
          groupInviteQueryKeys.members(group.id),
          (cached) => (cached && cached.length > 0 ? cached : [creator]),
        );
        queryClient.invalidateQueries({
          queryKey: groupInviteQueryKeys.members(group.id),
        });
      }
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.channels(group.id),
      });
    },
  });
}

export function useCreateChannel(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (vars: {
      name: string;
      description?: string;
      categoryId?: string | null;
      // #2555: fixed at creation; a secret channel starts with its creator and `memberIds`.
      visibility?: "public" | "secret";
      memberIds?: string[];
      // #2581: the roles it is given to (an admin's), whose people are in it now and later.
      roleIds?: string[];
    }) => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      const secret = vars.visibility === "secret";
      // A category's "+" (#2031) puts it at the bottom of that category.
      return await invoke<Channel>("create_channel", {
        groupId,
        name: vars.name,
        description: vars.description ?? null,
        creatorId: currentUser.id,
        categoryId: vars.categoryId ?? null,
        visibility: secret ? "secret" : "public",
        memberIds: secret ? vars.memberIds ?? [] : [],
        roleIds: secret ? vars.roleIds ?? [] : [],
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.channels(groupId),
      });
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
      });
    },
  });
}

export function useGroupChannels(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: groupQueryKeys.channels(groupId),
    queryFn: async (): Promise<Channel[]> => {
      if (!groupId || !currentUser) {
        throw new Error("No group ID provided");
      }
      return await invoke<Channel[]>("list_group_channels", {
        groupId,
        requesterId: currentUser.id,
      });
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 60,
  });
}
