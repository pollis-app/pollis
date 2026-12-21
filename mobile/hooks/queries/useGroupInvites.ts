import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { useObserver } from "mobx-react-lite";
import { groupQueryKeys, type GroupWithChannels } from "./useUserGroups";
import type { Group } from "../../types";
import {
  applyAcceptedInvite,
  rollbackAcceptedInvite,
  withoutInvite,
  type AcceptSnapshot,
  type InviteLike,
} from "./inviteAcceptOptimistic";

export interface PendingInvite {
  id: string;
  group_id: string;
  group_name: string;
  inviter_id: string;
  inviter_username?: string;
  created_at: string;
}

export interface GroupMember {
  user_id: string;
  username?: string;
  /** null = no picture; absent = not known (the create-group seed). */
  avatar_url?: string | null;
  role: string;
  joined_at: string;
  /** #2085: the member's display name, with the roster row (core's `display_name`). */
  display_name?: string | null;
  /** A bot (#1182): drives the Bot badge. Absent from an old core, which means human. */
  is_bot?: boolean;
}

/** A pending invite as the member page's "Invited" section lists it (#1506). */
export interface GroupInvite {
  id: string;
  invitee_id: string;
  invitee_username: string | null;
  /** #2085: the invitee's display name, with the row. */
  invitee_preferred_name?: string | null;
  inviter_id: string;
  inviter_username: string | null;
  created_at: string;
}

export const groupInviteQueryKeys = {
  pending: (userId: string | null) => ["group-invites", "pending", userId] as const,
  members: (groupId: string | null) => ["groups", groupId, "members"] as const,
  groupInvites: (groupId: string | null) => ["group-invites", "group", groupId] as const,
};

const ROLE_RANK: Record<string, number> = { owner: 0, admin: 1 };

/** Role first, then alphabetical (mobile has no presence source for desktop's online-first). */
export function sortMembersByRole(members: GroupMember[]): GroupMember[] {
  return [...members].sort((a, b) => {
    const ar = ROLE_RANK[a.role] ?? 2;
    const br = ROLE_RANK[b.role] ?? 2;
    if (ar !== br) {
      return ar - br;
    }
    const an = a.username ?? a.user_id;
    const bn = b.username ?? b.user_id;
    return an.localeCompare(bn);
  });
}

export function usePendingGroupInvites() {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: groupInviteQueryKeys.pending(currentUser?.id ?? null),
    queryFn: async (): Promise<PendingInvite[]> => {
      if (!currentUser) {
        return [];
      }
      return await invoke<PendingInvite[]>("get_pending_invites", {
        userId: currentUser.id,
      });
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60,
  });
}

/** Accept an invite (#1560), optimistic; stays pending until the refetches have landed. */
export function useAcceptGroupInvite() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  const userId = currentUser?.id ?? null;
  const invitesKey = groupInviteQueryKeys.pending(userId);
  const groupsKey = groupQueryKeys.userGroups(userId);
  const withChannelsKey = groupQueryKeys.userGroupsWithChannels(userId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (inviteId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("accept_group_invite", { inviteId, userId: currentUser.id });
      // Pull the MLS welcome before settling, so the new group's channels decrypt at once.
      try {
        await invoke("poll_mls_welcomes", { userId: currentUser.id });
      } catch (e) {
        console.warn("[mls] poll_mls_welcomes after accept failed:", e);
      }
    },
    onMutate: async (inviteId: string): Promise<AcceptSnapshot> => {
      await Promise.all([
        queryClient.cancelQueries({ queryKey: invitesKey }),
        queryClient.cancelQueries({ queryKey: groupsKey }),
        queryClient.cancelQueries({ queryKey: withChannelsKey }),
      ]);
      const now = Date.now();
      const group = (invite: InviteLike): Group => ({
        id: invite.group_id,
        slug: "",
        name: invite.group_name,
        created_by: "",
        created_at: now,
        updated_at: now,
      });
      return applyAcceptedInvite(queryClient, {
        invitesKey,
        inviteId,
        groupLists: [
          { key: groupsKey, row: group },
          {
            key: withChannelsKey,
            row: (invite): GroupWithChannels => ({
              ...group(invite),
              channels: [],
              current_user_role: "member",
            }),
          },
        ],
      });
    },
    onError: (_err, _inviteId, snapshot) => {
      rollbackAcceptedInvite(queryClient, snapshot);
    },
    // Returned, so the mutation stays pending until the real rows are in.
    onSettled: (_data, _err, _inviteId, snapshot) =>
      Promise.all([
        queryClient.invalidateQueries({ queryKey: invitesKey }),
        queryClient.invalidateQueries({ queryKey: groupsKey }),
        queryClient.invalidateQueries({ queryKey: withChannelsKey }),
        snapshot?.groupId
          ? queryClient.invalidateQueries({ queryKey: [...groupQueryKeys.all, snapshot.groupId] })
          : undefined,
      ]),
  });
}

export function useDeclineGroupInvite() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (inviteId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("decline_group_invite", { inviteId, userId: currentUser.id });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupInviteQueryKeys.pending(currentUser?.id ?? null),
      });
    },
  });
}

export function useSendGroupInvite(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (inviteeIdentifier: string) => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      await invoke("send_group_invite", {
        groupId,
        inviterId: currentUser.id,
        inviteeIdentifier,
      });
    },
    // Members lists pending invites; a list read before the send would hide this one for 30 s.
    onSuccess: () => queryClient.invalidateQueries({ queryKey: groupInviteQueryKeys.groupInvites(groupId) }),
  });
}

export function useGroupMembers(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: groupInviteQueryKeys.members(groupId),
    queryFn: async (): Promise<GroupMember[]> => {
      if (!groupId || !currentUser) {
        return [];
      }
      return await invoke<GroupMember[]>("get_group_members", {
        groupId,
        requesterId: currentUser.id,
      });
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 60,
  });
}

/** The group's pending invites: who was invited, by whom, and when (#1506). */
export function useGroupInvites(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: groupInviteQueryKeys.groupInvites(groupId),
    queryFn: async (): Promise<GroupInvite[]> => {
      if (!groupId || !currentUser) {
        return [];
      }
      return await invoke<GroupInvite[]>("list_group_invites", {
        groupId,
        userId: currentUser.id,
      });
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** Withdraw a pending invite; the core commits the invitee's devices out of the MLS tree. */
export function useRevokeGroupInvite(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (inviteId: string) => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      await invoke("revoke_group_invite", {
        inviteId,
        groupId,
        userId: currentUser.id,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupInviteQueryKeys.groupInvites(groupId),
      });
    },
  });
}

export function useUpdateGroup(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (vars: {
      name?: string;
      description?: string;
      iconUrl?: string;
    }) => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      await invoke("update_group", {
        groupId,
        requesterId: currentUser.id,
        name: vars.name ?? null,
        description: vars.description ?? null,
        iconUrl: vars.iconUrl ?? null,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroups(currentUser?.id ?? null),
      });
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
      });
    },
  });
}

export function useDeleteGroup() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (groupId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("delete_group", {
        groupId,
        requesterId: currentUser.id,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroups(currentUser?.id ?? null),
      });
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
      });
    },
  });
}

export function useUpdateChannel(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (vars: {
      channelId: string;
      name?: string;
      description?: string;
    }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("update_channel", {
        channelId: vars.channelId,
        requesterId: currentUser.id,
        name: vars.name ?? null,
        description: vars.description ?? null,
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

export function useDeleteChannel(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (channelId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("delete_channel", {
        channelId,
        requesterId: currentUser.id,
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

export function useRemoveMember(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (userId: string) => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      await invoke("remove_member_from_group", {
        groupId,
        userId,
        requesterId: currentUser.id,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupInviteQueryKeys.members(groupId),
      });
      // The admins are the built-in Admin role's members (#294).
      queryClient.invalidateQueries({ queryKey: ["groups", "roles", groupId] });
    },
  });
}

export function useSetMemberRole(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "toggle" } },
    mutationFn: async (vars: { userId: string; role: "admin" | "member" }) => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      await invoke("set_member_role", {
        groupId,
        userId: vars.userId,
        role: vars.role,
        requesterId: currentUser.id,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupInviteQueryKeys.members(groupId),
      });
      // The admins are the built-in Admin role's members (#294).
      queryClient.invalidateQueries({ queryKey: ["groups", "roles", groupId] });
    },
  });
}

export interface JoinRequest {
  id: string;
  group_id: string;
  requester_id: string;
  requester_username?: string;
  status: "pending" | "approved" | "rejected";
  created_at: string;
}

export const joinRequestQueryKeys = {
  byGroup: (groupId: string | null) => ["join-requests", "group", groupId] as const,
  mine: (groupId: string | null, userId: string | null) =>
    ["join-requests", "mine", groupId, userId] as const,
};

export function useGroupJoinRequests(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: joinRequestQueryKeys.byGroup(groupId),
    queryFn: async (): Promise<JoinRequest[]> => {
      if (!currentUser || !groupId) {
        return [];
      }
      return await invoke<JoinRequest[]>("get_group_join_requests", {
        groupId,
        requesterId: currentUser.id,
      });
    },
    enabled: !!(currentUser && groupId),
    staleTime: 1000 * 30,
  });
}

/** Pending join requests per administered group (desktop's `useAllPendingJoinRequests`). */
export function useAdminPendingJoinRequestCounts(adminGroupIds: string[]): Map<string, number> {
  const currentUser = useObserver(() => appStore.currentUser);
  const results = useQueries({
    queries: adminGroupIds.map((groupId) => ({
      queryKey: joinRequestQueryKeys.byGroup(groupId),
      queryFn: async (): Promise<JoinRequest[]> =>
        await invoke<JoinRequest[]>("get_group_join_requests", {
          groupId,
          requesterId: currentUser!.id,
        }),
      enabled: !!currentUser,
      staleTime: 1000 * 30,
    })),
  });
  const counts = new Map<string, number>();
  adminGroupIds.forEach((id, i) => {
    const n = results[i]?.data?.length ?? 0;
    if (n > 0) {
      counts.set(id, n);
    }
  });
  return counts;
}

export function useMyJoinRequest(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: joinRequestQueryKeys.mine(groupId, currentUser?.id ?? null),
    queryFn: async (): Promise<JoinRequest | null> => {
      if (!currentUser || !groupId) {
        return null;
      }
      return await invoke<JoinRequest | null>("get_my_join_request", {
        groupId,
        requesterId: currentUser.id,
      });
    },
    enabled: !!(currentUser && groupId),
    staleTime: 1000 * 30,
  });
}

export function useRequestGroupAccess() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (groupId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("request_group_access", {
        groupId,
        requesterId: currentUser.id,
      });
      return groupId;
    },
    onSuccess: (groupId) => {
      queryClient.invalidateQueries({
        queryKey: joinRequestQueryKeys.mine(groupId, currentUser?.id ?? null),
      });
    },
  });
}

export function useApproveJoinRequest(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (requestId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("approve_join_request", {
        requestId,
        approverId: currentUser.id,
      });
    },
    // The decided row leaves the list in the render that ends the busy state (#1937); the
    // refetch then confirms it.
    onSuccess: (_data, requestId) => {
      dropDecidedRequest(queryClient, groupId, requestId);
      void queryClient.invalidateQueries({
        queryKey: groupInviteQueryKeys.members(groupId),
      });
    },
  });
}

export function useRejectJoinRequest(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (requestId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("reject_join_request", {
        requestId,
        approverId: currentUser.id,
      });
    },
    // As for approve (#1937).
    onSuccess: (_data, requestId) => {
      dropDecidedRequest(queryClient, groupId, requestId);
    },
  });
}

/** Take a decided request out of the cached list at once, then refetch to confirm (#1937). */
function dropDecidedRequest(
  queryClient: ReturnType<typeof useQueryClient>,
  groupId: string | null,
  requestId: string,
) {
  const key = joinRequestQueryKeys.byGroup(groupId);
  queryClient.setQueryData<JoinRequest[]>(key, (list) =>
    list ? withoutInvite(list, requestId) : list,
  );
  void queryClient.invalidateQueries({ queryKey: key });
}

export function useGroupBySlug(slug: string | null) {
  return useQuery({
    queryKey: ["group", "slug", slug] as const,
    queryFn: async () => {
      if (!slug) {
        return null;
      }
      // Mirrors the Rust `GroupPreview` (#917): deliberately minimal.
      return await invoke<{
        id: string;
        name: string;
        description?: string;
      } | null>("search_group_by_slug", { slug });
    },
    enabled: !!slug && slug.length >= 2,
    staleTime: 1000 * 60,
  });
}

// #847 shareable invite links.

// `token`/`url` arrive exactly once: the server stores only `sha256(secret)`.
export interface CreatedInviteLink {
  id: string;
  token: string;
  url: string;
  expires_at?: string | null;
  max_uses?: number | null;
}

// Deliberately has no token field: the server has none to give back.
export interface InviteLinkSummary {
  id: string;
  created_at: string;
  creator_username?: string | null;
  expires_at?: string | null;
  max_uses?: number | null;
  uses: number;
  revoked_at?: string | null;
  is_live: boolean;
}

export interface RedeemedInvite {
  group_id: string;
  group_name?: string | null;
}

/** Mirrors `InvitePreview` (#1972): the group a link names, before joining. */
export interface InvitePreview {
  group_name?: string | null;
  /** A moved group's Discord invite (#1180): it admits only through Connect Discord. */
  discord?: { group_id: string; server_name: string } | null;
}

export const inviteLinkQueryKeys = {
  byGroup: (groupId: string | null) =>
    ["group-invite-links", groupId] as const,
};

export function useGroupInviteLinks(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: inviteLinkQueryKeys.byGroup(groupId),
    queryFn: async (): Promise<InviteLinkSummary[]> => {
      if (!currentUser || !groupId) {
        return [];
      }
      return await invoke<InviteLinkSummary[]>("list_group_invite_links", {
        groupId,
        userId: currentUser.id,
      });
    },
    enabled: !!(currentUser && groupId),
  });
}

export function useCreateGroupInviteLink(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (vars: {
      expiresInHours: number | null;
      maxUses: number | null;
    }): Promise<CreatedInviteLink> => {
      if (!currentUser || !groupId) {
        throw new Error("No active group");
      }
      return await invoke<CreatedInviteLink>("create_group_invite_link", {
        groupId,
        creatorId: currentUser.id,
        expiresInHours: vars.expiresInHours,
        maxUses: vars.maxUses,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: inviteLinkQueryKeys.byGroup(groupId),
      });
    },
  });
}

export function useRevokeGroupInviteLink(groupId: string | null) {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (linkId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("revoke_group_invite_link", {
        linkId,
        userId: currentUser.id,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: inviteLinkQueryKeys.byGroup(groupId),
      });
    },
  });
}

export function useRedeemGroupInviteLink() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (token: string): Promise<RedeemedInvite> => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      return await invoke<RedeemedInvite>("redeem_group_invite_link", {
        token,
        userId: currentUser.id,
      });
    },
    onSuccess: () => {
      // The redeemer can now see a new group: invalidate broadly, like desktop.
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
    },
  });
}

export function useLeaveGroup() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (groupId: string) => {
      if (!currentUser) {
        throw new Error("No current user");
      }
      await invoke("leave_group", { groupId, userId: currentUser.id });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroups(currentUser?.id ?? null),
      });
      queryClient.invalidateQueries({
        queryKey: groupQueryKeys.userGroupsWithChannels(currentUser?.id ?? null),
      });
    },
  });
}
