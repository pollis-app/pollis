// Group tags (#294): a group's named subsets of members (`@moderators`), managed by its admins.
// The DS wakes the group's rooms with `tags_changed` (useLiveKitRealtime.ts), which invalidates
// `tagQueryKeys.group`, so another admin's change lands here without a refetch timer.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import type { GroupTag } from "../../types";

/** Under `groups`, so a group-wide invalidation covers them. */
export const tagQueryKeys = {
  all: ["groups", "tags"] as const,
  group: (groupId: string) => ["groups", "tags", groupId] as const,
};

/** Every tag of `groupId`, oldest first. Empty outside a group or for a non-member. */
export function useGroupTags(groupId: string | null | undefined) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: tagQueryKeys.group(groupId ?? ""),
    queryFn: async (): Promise<GroupTag[]> => {
      if (!groupId) {
        return [];
      }
      return (await invoke<GroupTag[]>("list_group_tags", { groupId })) ?? [];
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** Create a tag (admins); the core gives back the name it normalized to. */
export function useCreateGroupTag() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; name: string; mentionable: boolean; memberIds: string[] }) =>
      await invoke<GroupTag>("create_group_tag", v),
    onSuccess: (_tag, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: tagQueryKeys.group(groupId) });
    },
  });
}

/** Rename a tag, or change who may mention it (admins). */
export function useUpdateGroupTag() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; tagId: string; name?: string; mentionable?: boolean }) => {
      await invoke("update_group_tag", v);
    },
    // Same frame: the page shows the choice at once, and goes back if the write fails.
    onMutate: ({ groupId, tagId, mentionable }) => {
      const key = tagQueryKeys.group(groupId);
      const previous = queryClient.getQueryData<GroupTag[]>(key);
      if (previous && mentionable !== undefined) {
        queryClient.setQueryData<GroupTag[]>(
          key,
          previous.map((t) => (t.id === tagId ? { ...t, mentionable } : t)),
        );
      }
      return { previous };
    },
    onError: (_e, { groupId }, ctx) => {
      if (ctx?.previous) {
        queryClient.setQueryData(tagQueryKeys.group(groupId), ctx.previous);
      }
    },
    onSettled: (_d, _e, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: tagQueryKeys.group(groupId) });
    },
  });
}

/** Delete a tag (admins). Its members stay in the group. */
export function useDeleteGroupTag() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; tagId: string }) => {
      await invoke("delete_group_tag", v);
    },
    onSuccess: (_d, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: tagQueryKeys.group(groupId) });
    },
  });
}

/** Add and remove members of a tag (admins). */
export function useSetGroupTagMembers() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { groupId: string; tagId: string; add: string[]; remove: string[] }) => {
      await invoke("set_group_tag_members", v);
    },
    onSuccess: (_d, { groupId }) => {
      queryClient.invalidateQueries({ queryKey: tagQueryKeys.group(groupId) });
    },
  });
}
