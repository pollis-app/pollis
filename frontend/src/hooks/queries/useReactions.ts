import { useQuery, useMutation, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useCallback, useEffect } from "react";
import { invoke } from "../../bridge";
import type { Reaction } from "../../types";
import { appStore } from "../../stores/appStore";
import { prefetchReactions, reactionQueryKeys, reactionQueryOptions } from "./reactionPrefetch";

/** One message's pills; normally seeded by the page's batch read (#2115). */
export function useReactions(messageId: string) {
  return useQuery(reactionQueryOptions(messageId, invoke));
}

/** Seeds reactions for every listed message with one batched read per change (#2115). */
export function usePrefetchReactions(messageIds: readonly string[]) {
  const queryClient = useQueryClient();
  const idsKey = messageIds.join("|");
  useEffect(() => {
    if (messageIds.length === 0) {
      return;
    }
    void prefetchReactions(queryClient, messageIds, invoke);
    // idsKey stands for messageIds: a new array with the same ids is no change.
  }, [queryClient, idsKey]);
}

interface ReactionVars {
  messageId: string;
  userId: string;
  emoji: string;
}

/** The list with `userId` added to `emoji`; pure. A Discord count (#1180) stays in the pill's. */
function withReaction(reactions: Reaction[], userId: string, emoji: string): Reaction[] {
  const existing = reactions.find((r) => r.emoji === emoji);
  if (!existing) {
    return [...reactions, { emoji, user_ids: [userId], count: 1 }];
  }
  if (existing.user_ids.includes(userId)) {
    return reactions;
  }
  return reactions.map((r) =>
    r.emoji === emoji
      ? { ...r, user_ids: [...r.user_ids, userId], count: r.user_ids.length + 1 + (r.imported ?? 0) }
      : r,
  );
}

/** The list with `userId` removed from `emoji`; empty pills drop out, Discord counts stay. */
function withoutReaction(reactions: Reaction[], userId: string, emoji: string): Reaction[] {
  return reactions
    .map((r) => {
      if (r.emoji !== emoji) {
        return r;
      }
      const user_ids = r.user_ids.filter((id) => id !== userId);
      return { ...r, user_ids, count: user_ids.length + (r.imported ?? 0) };
    })
    .filter((r) => r.count > 0);
}

/** Optimistic reaction write; rolls back on error and refetches on settle. */
function useOptimisticReactionMutation(
  command: "add_reaction" | "remove_reaction",
  apply: (reactions: Reaction[], userId: string, emoji: string) => Reaction[],
) {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: async ({ messageId, userId, emoji }: ReactionVars) => {
      await invoke(command, { messageId, userId, emoji });
    },
    onMutate: async ({ messageId, userId, emoji }) => {
      const key = reactionQueryKeys.message(messageId);
      // Stop an in-flight refetch from overwriting the optimistic list.
      await queryClient.cancelQueries({ queryKey: key });
      const previous = queryClient.getQueryData<Reaction[]>(key);
      queryClient.setQueryData<Reaction[]>(key, (current = []) =>
        apply(current, userId, emoji),
      );
      return { previous };
    },
    onError: (_err, variables, context) => {
      if (context?.previous !== undefined) {
        queryClient.setQueryData(reactionQueryKeys.message(variables.messageId), context.previous);
      }
    },
    onSettled: (_data, _err, variables) => {
      queryClient.invalidateQueries({
        queryKey: reactionQueryKeys.message(variables.messageId),
      });
    },
  });
}

function useAddReaction() {
  return useOptimisticReactionMutation("add_reaction", withReaction);
}

function useRemoveReaction() {
  return useOptimisticReactionMutation("remove_reaction", withoutReaction);
}

/** Toggle our reaction, decided from the cache at click time so double clicks undo. */
export function useToggleReaction(messageId: string) {
  const queryClient = useQueryClient();
  const { mutate: add } = useAddReaction();
  const { mutate: remove } = useRemoveReaction();

  return useCallback(
    (emoji: string) => {
      const currentUser = appStore.currentUser;
      if (!currentUser) {
        return;
      }
      const reactions = readReactions(queryClient, messageId);
      const existing = reactions.find((r) => r.emoji === emoji);
      const alreadyReacted = existing?.user_ids.includes(currentUser.id) ?? false;
      if (alreadyReacted) {
        remove({ messageId, userId: currentUser.id, emoji });
      } else {
        add({ messageId, userId: currentUser.id, emoji });
      }
    },
    [messageId, queryClient, add, remove],
  );
}

function readReactions(queryClient: QueryClient, messageId: string): Reaction[] {
  return queryClient.getQueryData<Reaction[]>(reactionQueryKeys.message(messageId)) ?? [];
}
