// Group roles (#294): a group's named sets of members (`@moderators`), managed by its admins, and
// the built-in Admin role (its members are the group's admins).
// The DS wakes the group's rooms with `roles_changed` (useLiveKitRealtime.ts), which invalidates
// `roleQueryKeys.group`, so another admin's change lands here without a refetch timer.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import type { GroupRole } from "../../types";
import { ADMIN_ROLE_ID } from "../../utils/roles";
import { groupQueryKeys } from "./useGroups";

/** Under `groups`, so a group-wide invalidation covers them. */
export const roleQueryKeys = {
  all: ["groups", "roles"] as const,
  group: (groupId: string) => ["groups", "roles", groupId] as const,
};

/** Every role of `groupId`: the built-in Admin role, then the group's own, oldest first. Empty
 * outside a group or for a non-member. */
export function useGroupRoles(groupId: string | null | undefined) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: roleQueryKeys.group(groupId ?? ""),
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

/** Create a role (admins); the core gives back the name it normalized to. */
export function useCreateGroupRole() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; name: string; mentionable: boolean; memberIds: string[] }) =>
      await invoke<GroupRole>("create_group_role", v),
    onSuccess: (_tag, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: roleQueryKeys.group(groupId) });
    },
  });
}

/** Rename a role, or change who may mention it (admins). */
export function useUpdateGroupRole() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; roleId: string; name?: string; mentionable?: boolean }) => {
      await invoke("update_group_role", v);
    },
    // Same frame: the page shows the choice at once, and goes back if the write fails.
    onMutate: ({ groupId, roleId, mentionable }) => {
      const key = roleQueryKeys.group(groupId);
      const previous = queryClient.getQueryData<GroupRole[]>(key);
      if (previous && mentionable !== undefined) {
        queryClient.setQueryData<GroupRole[]>(
          key,
          previous.map((t) => (t.id === roleId ? { ...t, mentionable } : t)),
        );
      }
      return { previous };
    },
    onError: (_e, { groupId }, ctx) => {
      if (ctx?.previous) {
        queryClient.setQueryData(roleQueryKeys.group(groupId), ctx.previous);
      }
    },
    onSettled: (_d, _e, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: roleQueryKeys.group(groupId) });
    },
  });
}

/** Delete a role (admins). Its members stay in the group. */
export function useDeleteGroupRole() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; roleId: string }) => {
      await invoke("delete_group_role", v);
    },
    onSuccess: (_d, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: roleQueryKeys.group(groupId) });
    },
  });
}

/** Add and remove members of a role (admins). For the Admin role it is the members' role change,
 * so the member list is read again too. */
export function useSetGroupRoleMembers() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; roleId: string; add: string[]; remove: string[] }) => {
      await invoke("set_group_role_members", v);
    },
    onSettled: (_d, _e, { groupId, roleId }) => {
      queryClient.invalidateQueries({ queryKey: roleQueryKeys.group(groupId) });
      if (roleId === ADMIN_ROLE_ID) {
        queryClient.invalidateQueries({ queryKey: groupQueryKeys.members(groupId) });
      }
    },
  });
}
