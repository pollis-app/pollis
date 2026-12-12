// Moving a group from another app (#1180): Bring in history's sources, the Discord move's status,
// review and actions, and the imported authors. Desktop calls the same core commands
// (docs/discord-move.md); Discord's screen opens in the system sign-in sheet (lib/authSheet.ts)
// and its answer comes back through `pollis://discord-move` (app/discord-move.tsx).

import { useEffect } from "react";
import { AppState } from "react-native";
import { useMutation, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { groupQueryKeys } from "./useUserGroups";
import { finishOnce, openAuthSheet } from "../../lib/authSheet";
import {
  MOVE_RETURN_URL,
  moveReturnParams,
  returnKey,
  type ImportedAuthor,
  type MappingEntry,
  type MoveSource,
  type MovePreview,
  type MoveStatus,
} from "../../lib/discordMove";

export const discordMoveQueryKeys = {
  all: ["discordMove"] as const,
  sources: ["discordMove", "sources"] as const,
  status: (groupId: string | null) => ["discordMove", "status", groupId] as const,
  preview: (groupId: string | null) => ["discordMove", "preview", groupId] as const,
  authors: (groupId: string | null) => ["discordMove", "authors", groupId] as const,
};

/** The sources Bring in history lists. A failure reads as none: the section then says so. */
export function useMoveSources(enabled: boolean) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: discordMoveQueryKeys.sources,
    queryFn: async () => (await invoke<MoveSource[]>("move_sources")) ?? [],
    enabled: enabled && !!currentUser,
    staleTime: 1000 * 60 * 10,
    retry: false,
  });
}

/**
 * The group's Discord move. Any member may read it (the join prompt, Connected accounts); only
 * admins act on it. Re-read on the `discord_move_status` inbox event (useInboxRealtime) and on
 * every return to the foreground: event-driven, never a timer.
 */
export function useDiscordMoveStatus(groupId: string | null, enabled = true) {
  const currentUser = useObserver(() => appStore.currentUser);
  const queryClient = useQueryClient();
  useEffect(() => {
    if (!groupId || !enabled) {
      return;
    }
    const sub = AppState.addEventListener("change", (state) => {
      if (state === "active") {
        void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
      }
    });
    return () => sub.remove();
  }, [queryClient, groupId, enabled]);
  return useQuery({
    queryKey: discordMoveQueryKeys.status(groupId),
    queryFn: async (): Promise<MoveStatus | null> =>
      groupId ? await invoke<MoveStatus>("discord_move_status", { groupId }) : null,
    enabled: enabled && !!groupId && !!currentUser,
    staleTime: 1000 * 10,
  });
}

/** The relay's channel matches, read once the server is linked. */
export function useDiscordMovePreview(groupId: string | null, enabled: boolean) {
  return useQuery({
    queryKey: discordMoveQueryKeys.preview(groupId),
    queryFn: async (): Promise<MovePreview | null> =>
      groupId ? await invoke<MovePreview>("discord_move_preview", { groupId }) : null,
    enabled: enabled && !!groupId,
    staleTime: 1000 * 30,
    retry: false,
  });
}

function refreshMove(queryClient: QueryClient, groupId: string | null): void {
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.preview(groupId) });
}

/** The once-only key of one return from Discord's "Add to server" screen. */
export function moveReturnKey(groupId: string, params: Record<string, string>): string {
  return `discord-move:${groupId}:${returnKey(params)}`;
}

/** Finish one return from Discord, whichever road it came by (the sheet, or the router). */
export function completeMoveReturn(groupId: string, params: Record<string, string>): Promise<unknown> {
  return finishOnce(moveReturnKey(groupId, params), async () =>
    await invoke<MoveStatus>("discord_move_complete", { groupId, params }),
  );
}

export type BeginOutcome = "linked" | "closed";

// The group this device last opened Discord's screen for: the app link names its group, and a
// link that does not (an older relay, or a test stub) is taken to be about that one.
let lastBegunGroup: string | null = null;

/** The group a `pollis://discord-move` link is about. */
export function moveReturnGroup(params: Readonly<Record<string, string>>): string | null {
  return params.group || lastBegunGroup;
}

/**
 * Begin: the relay's "Add to server" page opens in the sign-in sheet; its answer is finished here
 * (iOS) or by the app link's route (Android), and the status then reads `review`.
 */
export function useBeginDiscordMove(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Discord's screen opening is the feedback; a tick says the tap took.
    meta: { haptic: { success: "toggle", error: "error" } },
    mutationFn: async (): Promise<BeginOutcome> => {
      if (!groupId) {
        throw new Error("no group");
      }
      const { authorize_url } = await invoke<{ authorize_url: string }>("discord_move_begin", { groupId });
      lastBegunGroup = groupId;
      const outcome = await openAuthSheet(authorize_url, MOVE_RETURN_URL);
      if (outcome.kind === "returned") {
        const params = moveReturnParams(outcome.url);
        if (params && moveReturnGroup(params) === groupId) {
          await completeMoveReturn(groupId, params);
          return "linked";
        }
      }
      return "closed";
    },
    onSettled: () => refreshMove(queryClient, groupId),
  });
}

/** Start copying with the reviewed matches; new channels are created. */
export function useConfigureDiscordMove(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Copying starts: an outcome worth feeling.
    meta: { haptic: { success: "success", error: "error" } },
    mutationFn: async (mapping: MappingEntry[]) => await invoke("discord_move_configure", { groupId, mapping }),
    onSuccess: () => {
      refreshMove(queryClient, groupId);
      void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
    },
  });
}

function useMoveAction(groupId: string | null, cmd: string, haptic: "toggle" | "destructive" | "success") {
  const queryClient = useQueryClient();
  return useMutation({
    // Each action names its own feel.
    meta: { haptic: { success: haptic, error: "error" } },
    mutationFn: async (args?: Record<string, unknown>) => await invoke(cmd, { groupId, ...(args ?? {}) }),
    onSettled: () => refreshMove(queryClient, groupId),
  });
}

/** Ask the bot to post a reminder with the invite on Discord. */
export function useRemindDiscordMove(groupId: string | null) {
  return useMoveAction(groupId, "discord_move_remind", "toggle");
}

/** Remove everything brought in from Discord (Undo). */
export function useUndoDiscordMove(groupId: string | null) {
  const queryClient = useQueryClient();
  const m = useMoveAction(groupId, "discord_move_undo", "destructive");
  return {
    ...m,
    mutate: (onDone?: () => void) =>
      m.mutate(undefined, {
        onSuccess: () => {
          // The imported messages are gone from every channel.
          void queryClient.invalidateQueries({ queryKey: ["messages"] });
          void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.authors(groupId) });
          onDone?.();
        },
      }),
  };
}

/** Finish the move: forwarding stops, the bot leaves, and (by default) the Discord channels lock. */
export function useFinishDiscordMove(groupId: string | null) {
  const m = useMoveAction(groupId, "discord_move_finish", "success");
  return {
    ...m,
    mutate: (lockChannels: boolean, onDone?: () => void) =>
      m.mutate({ lockChannels }, { onSuccess: () => onDone?.() }),
  };
}

/** The authors of the group's imported messages, with who holds each. */
export function useImportedAuthors(groupId: string | null, enabled = true) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: discordMoveQueryKeys.authors(groupId),
    queryFn: async (): Promise<ImportedAuthor[]> =>
      groupId ? ((await invoke<ImportedAuthor[]>("imported_authors", { groupId })) ?? []) : [],
    enabled: enabled && !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** An admin gives an imported author's messages to a member (or takes them back), visibly to the whole group. */
export function useAssignImportedAuthor(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // The assignment landing, or its refusal.
    meta: { haptic: { success: "success", error: "error" } },
    // `userId: null` clears an assignment.
    mutationFn: async (input: { source: string; externalId: string; userId: string | null }) =>
      await invoke("assign_imported_author", { groupId, ...input }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.authors(groupId) });
      void queryClient.invalidateQueries({ queryKey: ["messages"] });
    },
  });
}
