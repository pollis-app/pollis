import { useEffect } from "react";
import { useIsMutating, useMutation, useMutationState, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { reaction } from "mobx";
import { invoke, shellOpen } from "../../bridge";
import { discordLinkStore } from "../../stores/discordLinkStore";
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

/**
 * The group's move, readable by any member. Kept current by the realtime stream's
 * `discord_move_status` event (`useLiveKitRealtime`), never by a timer.
 */
export function useDiscordMoveStatus(groupId: string | null, enabled = true) {
  return useQuery({
    queryKey: discordMoveQueryKeys.status(groupId ?? ""),
    queryFn: () => invoke<MoveStatus>("discord_move_status", { groupId }),
    enabled: !!groupId && enabled,
    staleTime: 1000 * 30,
  });
}

/** The realtime stream says a group's move changed: re-read its status and its authors. */
export function invalidateMoveStatus(queryClient: QueryClient, groupId: string): void {
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.importedAuthors(groupId) });
  // A move waiting on Discord that this device is watching: the wake may be the approval (#2545).
  const cached = queryClient.getQueryData<MoveStatus>(discordMoveQueryKeys.status(groupId));
  if (cached?.state === "linking" && isWatching(queryClient, groupId)) {
    checkMoveLink(queryClient, groupId);
  }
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

/** Where this session's newest "Add to server" page for a group is kept, for Copy link. */
const authorizeUrlKey = (groupId: string) => ["discordMove", "authorizeUrl", groupId] as const;

/** Groups whose Bring in history page is open on the waiting step. */
const watchedMoves = new Set<string>();

/** This device is waiting on Discord for the group: it opened Discord's page, or the page is open. */
function isWatching(queryClient: QueryClient, groupId: string): boolean {
  return watchedMoves.has(groupId) || !!queryClient.getQueryData<string>(authorizeUrlKey(groupId));
}

/**
 * Open Discord's "Add to server" page in the system browser (#2545), never an app-owned window.
 * If the browser can't be opened, the page's Copy link still has it.
 */
function openAuthorizePage(queryClient: QueryClient, groupId: string, url: string): void {
  queryClient.setQueryData(authorizeUrlKey(groupId), url);
  void shellOpen(url).catch(() => {});
}

/** The newest "Add to server" page this session opened for the group, or null. */
export function useMoveAuthorizeUrl(groupId: string): string | null {
  const queryClient = useQueryClient();
  const { data } = useQuery({
    queryKey: authorizeUrlKey(groupId),
    queryFn: () => queryClient.getQueryData<string>(authorizeUrlKey(groupId)) ?? null,
    enabled: false,
    staleTime: Infinity,
  });
  return data ?? null;
}

/** Start: the core returns Discord's "Add to server" page, which opens in the system browser. */
export function useBeginDiscordMove(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async () => {
      const { authorize_url } = await invoke<{ authorize_url: string }>("discord_move_begin", { groupId });
      openAuthorizePage(queryClient, groupId, authorize_url);
      return authorize_url;
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
    },
  });
}

/**
 * New group's "See how" (#2545): the core creates a group with no channels, named
 * `provisionalName` until the server is linked (the DS then renames it after the server), and
 * starts its move. Discord's page opens in the system browser.
 */
export function useBeginNewGroupMove() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (provisionalName: string) => {
      const out = await invoke<{ group_id: string; authorize_url: string }>("discord_move_begin_new_group", { provisionalName });
      openAuthorizePage(queryClient, out.group_id, out.authorize_url);
      return out;
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
    },
  });
}

/** The mutation key of one group's `discord_move_complete`, so its page can show it running or failed. */
const completeMoveKey = (groupId: string) => ["discordMove", "complete", groupId] as const;

/**
 * Ask the core whether Discord's approval came through (#2545): it answers with the status
 * (`linking`: keep waiting; `review`: go on) or the refusal as an error. `params` are an app
 * link's query when one arrived (`pollis://discord-move?…`), else empty. One at a time per group.
 */
export function checkMoveLink(queryClient: QueryClient, groupId: string, params: Record<string, string> = {}): void {
  if (queryClient.isMutating({ mutationKey: completeMoveKey(groupId) }) > 0) {
    return;
  }
  const mutation = queryClient.getMutationCache().build<MoveStatus, unknown, Record<string, string>, unknown>(queryClient, {
    mutationKey: completeMoveKey(groupId),
    mutationFn: (p) => invoke<MoveStatus>("discord_move_complete", { groupId, params: p }),
    onSuccess: (status) => {
      if (status && status.state !== "linking") {
        queryClient.removeQueries({ queryKey: authorizeUrlKey(groupId) });
        queryClient.removeQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
      }
      settleStatus(queryClient, groupId, status);
    },
  });
  void mutation.execute(params).catch(() => {
    // Shown by the group's Bring in history page (`useMoveCompletion`).
  });
}

/**
 * The waiting step's own triggers (#2545), while the page shows it: once on arrival and whenever
 * the window regains focus (the admin coming back from the browser). No timer.
 */
export function useWatchMoveLink(groupId: string, waiting: boolean) {
  const queryClient = useQueryClient();
  useEffect(() => {
    if (!waiting) {
      return;
    }
    watchedMoves.add(groupId);
    checkMoveLink(queryClient, groupId);
    const onFocus = () => checkMoveLink(queryClient, groupId);
    window.addEventListener("focus", onFocus);
    return () => {
      watchedMoves.delete(groupId);
      window.removeEventListener("focus", onFocus);
    };
  }, [queryClient, groupId, waiting]);
}

/**
 * Catch the relay result page's "Open Pollis" link (`pollis://discord-move?…`), wherever the admin
 * is in the app when it comes: mounted once, in the app shell. A convenience; the status event and
 * the window's focus do the same.
 */
export function useDiscordMoveReturns() {
  const queryClient = useQueryClient();
  useEffect(
    () =>
      reaction(
        () => discordLinkStore.pending,
        () => {
          const params = discordLinkStore.take("discord-move");
          if (!params) {
            return;
          }
          if (params.group) {
            checkMoveLink(queryClient, params.group, params);
            return;
          }
          for (const groupId of watchedMoves) {
            checkMoveLink(queryClient, groupId, params);
          }
        },
        { fireImmediately: true },
      ),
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

/** Delete copied history: everything brought in from Discord; the bot leaves the server. */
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
