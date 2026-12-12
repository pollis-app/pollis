import { useEffect } from "react";
import { useMutation, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { invoke, listen, openAuthWindow } from "../../bridge";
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
 * Moving a group off Discord (#1180). The imported authors sit under `discordClaims`, so every
 * channel ingest (claim and assignment records arrive like messages) re-reads them with the claims.
 */
export const discordMoveQueryKeys = {
  sources: ["discordMove", "sources"] as const,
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

/** A moved group: its Discord move has started and not been undone. */
export function isMoved(status: MoveStatus | null | undefined): boolean {
  return !!status && (status.state === "copying" || status.state === "live" || status.state === "finished");
}

/**
 * The group's move, readable by any member. Kept current by the `discord-move-status` event (the
 * core's, whenever it changes), never by a timer.
 */
export function useDiscordMoveStatus(groupId: string | null, enabled = true) {
  const queryClient = useQueryClient();
  useEffect(() => {
    if (!groupId || !enabled) {
      return;
    }
    return subscribeMoveStatus(queryClient);
  }, [queryClient, groupId, enabled]);
  return useQuery({
    queryKey: discordMoveQueryKeys.status(groupId ?? ""),
    queryFn: () => invoke<MoveStatus>("discord_move_status", { groupId }),
    enabled: !!groupId && enabled,
    staleTime: 1000 * 30,
  });
}

// One listener however many pages read a status.
let statusListeners = 0;
let statusUnlisten: (() => void) | null = null;

function subscribeMoveStatus(queryClient: QueryClient): () => void {
  statusListeners += 1;
  if (statusListeners === 1) {
    let cancelled = false;
    void listen<{ group_id?: string } & Partial<MoveStatus>>("discord-move-status", (payload) => {
      const groupId = payload && typeof payload.group_id === "string" ? payload.group_id : null;
      if (groupId && typeof payload.state === "string") {
        const { group_id: _ignored, ...status } = payload;
        queryClient.setQueryData(discordMoveQueryKeys.status(groupId), status as MoveStatus);
      } else if (groupId) {
        void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
      } else {
        void queryClient.invalidateQueries({ queryKey: ["discordMove", "status"] });
      }
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
      } else {
        statusUnlisten = unlisten;
      }
    });
    const stop = () => {
      cancelled = true;
    };
    statusUnlisten = stop;
  }
  return () => {
    statusListeners -= 1;
    if (statusListeners === 0) {
      statusUnlisten?.();
      statusUnlisten = null;
    }
  };
}

/** The relay's channel matches, once the bot is on the server. Admins only. */
export function useDiscordMovePreview(groupId: string, enabled: boolean) {
  return useQuery({
    queryKey: discordMoveQueryKeys.preview(groupId),
    queryFn: () => invoke<MovePreview>("discord_move_preview", { groupId }),
    enabled,
    staleTime: 1000 * 30,
    retry: false,
  });
}

function refreshStatus(queryClient: QueryClient, groupId: string) {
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
    onSettled: () => refreshStatus(queryClient, groupId),
  });
}

/** Discord's page came back (`pollis://discord-move?…`): hand its parameters to the core. */
export function useCompleteDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (params: Record<string, string>) => invoke<null>("discord_move_complete", { groupId, params }),
    onSettled: () => {
      queryClient.removeQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
      refreshStatus(queryClient, groupId);
    },
  });
}

/** Save the channel matches: channels are created and the copy starts. */
export function useConfigureDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (mapping: MoveMappingEntry[]) => invoke<null>("discord_move_configure", { groupId, mapping }),
    onSuccess: () => {
      refreshStatus(queryClient, groupId);
      // New channels show in the sidebar.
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
    mutationFn: () => invoke<null>("discord_move_undo", { groupId }),
    onSettled: () => {
      queryClient.removeQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
      refreshStatus(queryClient, groupId);
      void queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.importedAuthors(groupId) });
    },
  });
}

/** Finish the move: forwarding stops, the bot leaves, and (by choice) the Discord channels lock. */
export function useFinishDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (lockChannels: boolean) => invoke<null>("discord_move_finish", { groupId, lockChannels }),
    onSettled: () => refreshStatus(queryClient, groupId),
  });
}

/** Everyone whose messages were brought in, claimed or not. */
export function useImportedAuthors(groupId: string | null, enabled = true) {
  return useQuery({
    queryKey: discordMoveQueryKeys.importedAuthors(groupId),
    queryFn: () => invoke<ImportedAuthor[]>("imported_authors", { groupId }),
    enabled: !!groupId && enabled,
    staleTime: 1000 * 30,
  });
}

/** An admin gives an imported author's messages to a member; the whole group sees who did. */
export function useAssignImportedAuthor(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { source: string; externalId: string; userId: string }) =>
      invoke<null>("assign_imported_author", { groupId, ...input }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.importedAuthors(groupId) });
      void queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
      refreshStatus(queryClient, groupId);
    },
  });
}
