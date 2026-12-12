import { useEffect } from "react";
import { useIsMutating, useMutation, useMutationState, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { appLinkParams, invoke, listen, onAuthWindowReturned, openAuthWindow } from "../../bridge";
import type {
  ImportedAuthor,
  MoveMappingEntry,
  MovePreview,
  MoveSource,
  MoveStatus,
} from "../../types/discordMove";
import { groupQueryKeys } from "./useGroups";
import { messageQueryKeys } from "./useMessages";

/**
 * Moving a group off Discord (#1180; contract in docs/discord-move.md). The imported authors sit
 * under `discordClaims`, so every channel ingest (claim and assignment records arrive like
 * messages) re-reads them with the claims.
 */
export const discordMoveQueryKeys = {
  sources: ["discordMove", "sources"] as const,
  allStatuses: ["discordMove", "status"] as const,
  status: (groupId: string) => ["discordMove", "status", groupId] as const,
  preview: (groupId: string) => ["discordMove", "preview", groupId] as const,
  importedAuthors: (groupId: string | null) => ["discordClaims", "imported", groupId] as const,
};

/** The sources Bring in history lists. Discord is left out while its relay is not offered. */
export function useMoveSources(enabled = true) {
  return useQuery({
    queryKey: discordMoveQueryKeys.sources,
    queryFn: () => invoke<MoveSource[]>("move_sources"),
    enabled,
    staleTime: 1000 * 60 * 10,
    retry: false,
  });
}

/** A moved group: its Discord move has started copying and was not undone. */
export function isMoved(status: MoveStatus | null | undefined): boolean {
  return !!status && (status.state === "copying" || status.state === "live" || status.state === "finished");
}

// One `discord-move-status` listener however many components read a status.
let statusReaders = 0;
let stopListening: (() => void) | null = null;

function listenForStatus(queryClient: QueryClient): () => void {
  statusReaders += 1;
  if (statusReaders === 1) {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void listen<{ group_id?: unknown; status?: MoveStatus }>("discord-move-status", (payload) => {
      const groupId = typeof payload?.group_id === "string" ? payload.group_id : null;
      if (!groupId) {
        void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.allStatuses });
        return;
      }
      if (payload.status && typeof payload.status.state === "string") {
        queryClient.setQueryData(discordMoveQueryKeys.status(groupId), payload.status);
      } else {
        void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
      }
    }).then((u) => {
      if (cancelled) {
        u();
      } else {
        unlisten = u;
      }
    });
    stopListening = () => {
      cancelled = true;
      unlisten?.();
    };
  }
  return () => {
    statusReaders -= 1;
    if (statusReaders === 0) {
      stopListening?.();
      stopListening = null;
    }
  };
}

/**
 * The group's move, readable by any member. Kept current by the core's `discord-move-status`
 * event, never by a timer.
 */
export function useDiscordMoveStatus(groupId: string | null, enabled = true) {
  const queryClient = useQueryClient();
  const on = !!groupId && enabled;
  useEffect(() => {
    if (!on) {
      return;
    }
    return listenForStatus(queryClient);
  }, [queryClient, on]);
  return useQuery({
    queryKey: discordMoveQueryKeys.status(groupId ?? ""),
    queryFn: () => invoke<MoveStatus>("discord_move_status", { groupId }),
    enabled: on,
    staleTime: 1000 * 30,
  });
}

/** The relay's channel matches, once the bot is on the server. Admins, state `review`. */
export function useDiscordMovePreview(groupId: string, enabled: boolean) {
  return useQuery({
    queryKey: discordMoveQueryKeys.preview(groupId),
    queryFn: () => invoke<MovePreview>("discord_move_preview", { groupId }),
    enabled,
    staleTime: 1000 * 30,
    retry: false,
  });
}

/** A command that answers with the new status: show it at once. */
function settleStatus(queryClient: QueryClient, groupId: string, status: MoveStatus | null | undefined) {
  if (status && typeof status.state === "string") {
    queryClient.setQueryData(discordMoveQueryKeys.status(groupId), status);
  }
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
}

/** Start: the core returns Discord's "Add to server" page, which opens in the app's sign-in window. */
export function useBeginDiscordMove(groupId: string, windowTitle: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async () => {
      const { authorize_url } = await invoke<{ authorize_url: string }>("discord_move_begin", { groupId });
      await openAuthWindow(authorize_url, windowTitle);
      return authorize_url;
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
    },
  });
}

/** The mutation key of one group's `discord_move_complete`, so its page can show it running or failed. */
export const completeMoveKey = (groupId: string) => ["discordMove", "complete", groupId] as const;

/** Hand Discord's return (`pollis://discord-move?group=…&result=ok|error=…`) to the core. */
function completeMove(queryClient: QueryClient, groupId: string, params: Record<string, string>) {
  const mutation = queryClient.getMutationCache().build<MoveStatus, unknown, Record<string, string>, unknown>(queryClient, {
    mutationKey: completeMoveKey(groupId),
    mutationFn: (p) => invoke<MoveStatus>("discord_move_complete", { groupId, params: p }),
    onSuccess: (status) => settleStatus(queryClient, groupId, status),
    onSettled: () => {
      queryClient.removeQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
    },
  });
  void mutation.execute(params).catch(() => {
    // Shown by the group's Bring in history page (`useMoveCompletion`).
  });
}

/**
 * Catch Discord's return from the sign-in window, wherever the admin is in the app when it comes:
 * mounted once, in the app shell.
 */
export function useDiscordMoveReturns() {
  const queryClient = useQueryClient();
  useEffect(
    () =>
      onAuthWindowReturned((url) => {
        const params = appLinkParams(url, "discord-move");
        if (params && params.group) {
          completeMove(queryClient, params.group, params);
        }
      }),
    [queryClient],
  );
}

/** Whether Discord's return is being handed to the core, and the newest failure doing so. */
export function useMoveCompletion(groupId: string) {
  const running = useIsMutating({ mutationKey: completeMoveKey(groupId) }) > 0;
  const outcomes = useMutationState({
    filters: { mutationKey: completeMoveKey(groupId) },
    select: (m) => (m.state.status === "error" ? m.state.error : null),
  });
  const queryClient = useQueryClient();
  const last = outcomes.length > 0 ? outcomes[outcomes.length - 1] : null;
  return {
    running,
    error: running ? null : last,
    /** Forget past failures (a new attempt starts). */
    reset: () => {
      const cache = queryClient.getMutationCache();
      for (const m of cache.findAll({ mutationKey: completeMoveKey(groupId) })) {
        cache.remove(m);
      }
    },
  };
}

/** Save the channel matches: channels are created and the copy starts. */
export function useConfigureDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (mapping: MoveMappingEntry[]) =>
      invoke<MoveStatus>("discord_move_configure", { groupId, mapping }),
    onSuccess: (status) => {
      settleStatus(queryClient, groupId, status);
      // New channels and categories show in the sidebar.
      void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
    },
  });
}

/** The bot posts a reminder, with the invite, on Discord. */
export function useRemindDiscordMove(groupId: string) {
  return useMutation({
    mutationFn: () => invoke<null>("discord_move_remind", { groupId }),
  });
}

/** Remove everything brought in from Discord; the bot leaves the server. */
export function useUndoDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => invoke<MoveStatus>("discord_move_undo", { groupId }),
    onSuccess: (status) => {
      settleStatus(queryClient, groupId, status);
      queryClient.removeQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
      void queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.importedAuthors(groupId) });
    },
  });
}

/** Finish the move: forwarding stops, the bot leaves, and (by choice) the Discord channels lock. */
export function useFinishDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (lockChannels: boolean) =>
      invoke<MoveStatus>("discord_move_finish", { groupId, lockChannels }),
    onSuccess: (status) => settleStatus(queryClient, groupId, status),
  });
}

/** Everyone whose messages were brought in, claimed or not, most messages first. */
export function useImportedAuthors(groupId: string | null, enabled = true) {
  return useQuery({
    queryKey: discordMoveQueryKeys.importedAuthors(groupId),
    queryFn: () => invoke<ImportedAuthor[]>("imported_authors", { groupId }),
    enabled: !!groupId && enabled,
    staleTime: 1000 * 30,
  });
}

/** An admin gives an imported author's messages to a member (`userId: null` clears it); the whole group sees it. */
export function useAssignImportedAuthor(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { source: string; externalId: string; userId: string | null }) =>
      invoke<null>("assign_imported_author", { groupId, ...input }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.importedAuthors(groupId) });
      void queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
    },
  });
}
