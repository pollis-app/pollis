// Group tags (#294): the group's tags and an admin's changes to them. Desktop's twin uses the same
// commands. The DS sends the group's rooms `tags_changed` after every change; useInboxRealtime
// invalidates `tagQueryKeys.group`.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import type { GroupTag } from "../../lib/tags";

/** Under `groups`, so a group-wide invalidation covers them. */
export const tagQueryKeys = {
  all: ["groups", "tags"] as const,
  group: (groupId: string | null) => ["groups", "tags", groupId] as const,
};

/** Every tag of `groupId`, oldest first. Empty outside a group. */
export function useGroupTags(groupId: string | null | undefined) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: tagQueryKeys.group(groupId ?? null),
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

function useInvalidateTags(groupId: string | null) {
  const queryClient = useQueryClient();
  return () => void queryClient.invalidateQueries({ queryKey: tagQueryKeys.group(groupId) });
}

/** Make a tag (admins). Answers the tag as created, its name normalized ("Raid Team" → "raid-team"). */
export function useCreateGroupTag(groupId: string | null) {
  const invalidate = useInvalidateTags(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (v: { name: string; mentionable: boolean; memberIds: string[] }): Promise<GroupTag> => {
      if (!groupId) {
        throw new Error("No active group");
      }
      return await invoke<GroupTag>("create_group_tag", { groupId, ...v });
    },
    onSuccess: invalidate,
  });
}

/** Save a tag's name and who may mention it (admins): the tag page's Save. */
export function useSaveGroupTag(groupId: string | null) {
  const invalidate = useInvalidateTags(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (v: { tagId: string; name?: string; mentionable?: boolean }) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("update_group_tag", { groupId, tagId: v.tagId, name: v.name, mentionable: v.mentionable });
    },
    onSettled: invalidate,
  });
}

/** Add people to a tag (admins): the tag page's Add people. */
export function useAddToGroupTag(groupId: string | null) {
  const invalidate = useInvalidateTags(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (v: { tagId: string; userIds: string[] }) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("set_group_tag_members", { groupId, tagId: v.tagId, add: v.userIds, remove: [] });
    },
    onSettled: invalidate,
  });
}

/** Take one person out of a tag (admins); they stay in the group. */
export function useRemoveFromGroupTag(groupId: string | null) {
  const invalidate = useInvalidateTags(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (v: { tagId: string; userId: string }) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("set_group_tag_members", { groupId, tagId: v.tagId, add: [], remove: [v.userId] });
    },
    onSettled: invalidate,
  });
}

/** Delete a tag (admins); its members stay in the group. */
export function useDeleteGroupTag(groupId: string | null) {
  const invalidate = useInvalidateTags(groupId);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (tagId: string) => {
      if (!groupId) {
        throw new Error("No active group");
      }
      await invoke("delete_group_tag", { groupId, tagId });
    },
    onSuccess: invalidate,
  });
}
