// Moving a group from another app (#1180): Bring in history's sources, the Discord move's status,
// review and actions, and the imported authors. Desktop calls the same core commands
// (docs/discord-move.md); Discord's screen opens where the phone opens links, and the move's status
// says when it is done (`useMoveLinkWatch`); a `pollis://discord-move` link also lands
// (app/discord-move.tsx).

import { useEffect, useState } from "react";
import { AppState, Linking } from "react-native";
import { KeyboardController } from "react-native-keyboard-controller";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { groupQueryKeys } from "./useUserGroups";
import { finishOnce } from "../../lib/finishOnce";
import {
  discordMoveQueryKeys,
  refreshMoveQueries,
  returnKey,
  type ImportedAuthor,
  type MappingEntry,
  type MoveSource,
  type MovePreview,
  type MoveStatus,
} from "../../lib/discordMove";

export { discordMoveQueryKeys };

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

// The group this device last opened Discord's screen for: the app link names its group, and a
// link that does not (an older relay, or a test stub) is taken to be about that one.
let lastBegunGroup: string | null = null;

/** The group a `pollis://discord-move` link is about. */
export function moveReturnGroup(params: Readonly<Record<string, string>>): string | null {
  return params.group || lastBegunGroup;
}

/**
 * Discord's "Add to server" page opens where the phone opens links (#2545): `Linking.openURL`, so
 * the Discord app takes it if it can (Android), else the default browser; never a sign-in sheet
 * or an in-app browser. The page's address is kept per group for Copy link.
 */
async function openDiscord(groupId: string, url: string): Promise<void> {
  authorizeUrls.set(groupId, url);
  lastBegunGroup = groupId;
  void KeyboardController.dismiss();
  try {
    await Linking.openURL(url);
  } catch {
    // Nothing could open it: Copy link is beside the button.
  }
}

/** The last "Add to server" address this device opened for the group, for Copy link. */
export function authorizeUrlFor(groupId: string | null): string | null {
  return groupId ? (authorizeUrls.get(groupId) ?? null) : null;
}

const authorizeUrls = new Map<string, string>();

/**
 * Begin: a fresh "Add to server" address from the relay, opened unless `open` is false (Copy link
 * on a page that has none yet). The move then waits in `linking`; `useMoveLinkWatch` sees it end.
 */
export function useBeginDiscordMove(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Discord's screen opening is the feedback; a tick says the tap took.
    meta: { haptic: { success: "toggle", error: "error" } },
    mutationFn: async ({ open = true }: { open?: boolean } = {}): Promise<string> => {
      if (!groupId) {
        throw new Error("no group");
      }
      const { authorize_url } = await invoke<{ authorize_url: string }>("discord_move_begin", { groupId });
      if (open) {
        await openDiscord(groupId, authorize_url);
      } else {
        authorizeUrls.set(groupId, authorize_url);
        lastBegunGroup = groupId;
      }
      return authorize_url;
    },
    onSettled: () => refreshMoveQueries(queryClient, groupId),
  });
}

/**
 * New group → "Moving a group from another app? See how" (#2545): the core creates a group under
 * a provisional name and begins its move; the DS renames it to the Discord server's name once the
 * server is linked. Discord's page opens as for Begin; resolves with the new group's id.
 */
export function useBeginDiscordMoveNewGroup() {
  const queryClient = useQueryClient();
  return useMutation({
    // As Begin: Discord's page opening is the feedback; a tick says the tap took.
    meta: { haptic: { success: "toggle", error: "error" } },
    mutationFn: async (provisionalName: string): Promise<string> => {
      const { group_id, authorize_url } = await invoke<{ group_id: string; authorize_url: string }>(
        "discord_move_begin_new_group",
        { provisionalName },
      );
      await openDiscord(group_id, authorize_url);
      return group_id;
    },
    onSuccess: (groupId) => {
      void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
      refreshMoveQueries(queryClient, groupId);
    },
  });
}

/**
 * While a move waits on Discord (#2545): every time its status is read (the DS's
 * `discord_move_status` nudge, which it sends on success and on failure, and every return to the
 * foreground, both of which re-read it), ask the core whether the link is done. `linking` keeps
 * waiting; anything else re-reads the move; a refusal (`link_error`) is the error shown. A
 * `pollis://discord-move` link, if the relay's page sends one, is finished by its route. No timer.
 */
export function useMoveLinkWatch(groupId: string | null, status: { data: MoveStatus | null | undefined; dataUpdatedAt: number }) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string | null>(null);
  const waiting = !!groupId && status.data?.state === "linking";
  useEffect(() => {
    if (!waiting || !groupId) {
      return;
    }
    let live = true;
    invoke<MoveStatus>("discord_move_complete", { groupId, params: {} })
      .then((next) => {
        if (!live) {
          return;
        }
        setError(null);
        if (next && next.state !== "linking") {
          refreshMoveQueries(queryClient, groupId);
          void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
        }
      })
      .catch((e: unknown) => {
        if (live) {
          setError((e as Error | null)?.message || "");
        }
      });
    return () => {
      live = false;
    };
  }, [waiting, groupId, status.dataUpdatedAt, queryClient]);
  return { error: waiting ? error : null, clear: () => setError(null) };
}

/** Start copying with the reviewed matches; new channels are created. */
export function useConfigureDiscordMove(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Copying starts: an outcome worth feeling.
    meta: { haptic: { success: "success", error: "error" } },
    mutationFn: async (mapping: MappingEntry[]) => await invoke("discord_move_configure", { groupId, mapping }),
    onSuccess: () => {
      refreshMoveQueries(queryClient, groupId);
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
    onSettled: () => refreshMoveQueries(queryClient, groupId),
  });
}

/** Ask the bot to post a reminder with the invite on Discord. */
export function useRemindDiscordMove(groupId: string | null) {
  return useMoveAction(groupId, "discord_move_remind", "toggle");
}

/** Delete copied history: everything brought in from Discord (Undo). */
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
