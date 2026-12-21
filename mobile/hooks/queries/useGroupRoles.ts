// Group roles (#294): the group's roles and an admin's changes to them. Desktop's twin uses the same
// commands. The DS sends the group's rooms `roles_changed` after every change; useInboxRealtime
// invalidates `roleQueryKeys.group`.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { ADMIN_ROLE_ID, type GroupRole } from "../../lib/roles";
import { groupInviteQueryKeys } from "./useGroupInvites";

/** Under `groups`, so a group-wide invalidation covers them. */
export const roleQueryKeys = {
  all: ["groups", "roles"] as const,
  group: (groupId: string | null) => ["groups", "roles", groupId] as const,
};

/** Every role of `groupId`, oldest first. Empty outside a group. */
export function useGroupRoles(groupId: string | null | undefined) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: roleQueryKeys.group(groupId ?? null),
    queryFn: async (): Promise<GroupRole[]> => {
      if (!groupId) {
        return [];
      }
      return (await invoke<GroupRole[]>("list_group_roles", { groupId })) ?? [];
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

function useInvalidateRoles(groupId: string | null) {
  const queryClient = useQueryClient();
  return () => void queryClient.invalidateQueries({ queryKey: roleQueryKeys.group(groupId) });
}

/** After a change of the Admin role's people (the members' role change): the roles and the member list. */
function useInvalidateRolesAndMembers(groupId: string | null) {
  const queryClient = useQueryClient();
  return (roleId: string) => {
    void queryClient.invalidateQueries({ queryKey: roleQueryKeys.group(groupId) });
    if (roleId === ADMIN_ROLE_ID) {
      void queryClient.invalidateQueries({ queryKey: groupInviteQueryKeys.members(groupId) });
    }
  };
}

/** Make a role (admins). Answers the role as created, its name normalized ("Raid Team" → "raid-team"). */
export function useCreateGroupRole(groupId: string | null) {
  const invalidate = useInvalidateRoles(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (v: { name: string; mentionable: boolean; memberIds: string[] }): Promise<GroupRole> => {
      if (!groupId) {
        throw new Error("No active group");
      }
      return await invoke<GroupRole>("create_group_role", { groupId, ...v });
    },
    onSuccess: invalidate,
  });
}

/** Save a role's name and who may mention it (admins): the role page's Save. */
export function useSaveGroupRole(groupId: string | null) {
  const invalidate = useInvalidateRoles(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (v: { roleId: string; name?: string; mentionable?: boolean }) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("update_group_role", { groupId, roleId: v.roleId, name: v.name, mentionable: v.mentionable });
    },
    onSettled: invalidate,
  });
}

/** Add people to a role (admins): the role page's Add people. */
export function useAddToGroupRole(groupId: string | null) {
  const invalidate = useInvalidateRolesAndMembers(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (v: { roleId: string; userIds: string[] }) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("set_group_role_members", { groupId, roleId: v.roleId, add: v.userIds, remove: [] });
    },
    onSettled: (_d, _e, v) => invalidate(v.roleId),
  });
}

/** Take one person out of a role (admins); they stay in the group. */
export function useRemoveFromGroupRole(groupId: string | null) {
  const invalidate = useInvalidateRolesAndMembers(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (v: { roleId: string; userId: string }) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("set_group_role_members", { groupId, roleId: v.roleId, add: [], remove: [v.userId] });
    },
    onSettled: (_d, _e, v) => invalidate(v.roleId),
  });
}

/** Delete a role (admins); its members stay in the group. */
export function useDeleteGroupRole(groupId: string | null) {
  const invalidate = useInvalidateRoles(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (roleId: string) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("delete_group_role", { groupId, roleId });
    },
    onSuccess: invalidate,
  });
}
