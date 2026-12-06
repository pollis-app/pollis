// Discord forwarding setup (#1180): the bridge status, the relay's preview and the five actions.
// Desktop calls the same bridge commands (frontend/src/hooks/queries/useDiscordBridge.ts).

import { useEffect } from "react";
import { AppState } from "react-native";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { groupQueryKeys } from "./useUserGroups";
import {
  isMessageWake,
  type DiscordBridgeApplyInput,
  type DiscordBridgeApplyResult,
  type DiscordBridgePreview,
  type DiscordBridgeStatus,
  type DiscordLinkSession,
} from "../../lib/discordBridge";

/** Under the bots key, so `bots_changed` (a bridge bot added or removed) re-reads the status. */
export const discordBridgeQueryKeys = {
  all: ["groups", "bots", "discord"] as const,
  status: (groupId: string | null) => ["groups", "bots", "discord", "status", groupId] as const,
  preview: (groupId: string | null) => ["groups", "bots", "discord", "preview", groupId] as const,
  available: ["groups", "bots", "discord", "available"] as const,
};

/**
 * Whether Discord forwarding can be offered: the relay answers its health check. Until it does
 * (not deployed, or its Discord application not configured), the settings row stays hidden.
 * Read once per ten minutes at most; a failure reads as "not available", never an error.
 */
export function useDiscordBridgeAvailable(enabled: boolean) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: discordBridgeQueryKeys.available,
    queryFn: async () => await invoke<boolean>("discord_bridge_available"),
    enabled: enabled && !!currentUser,
    staleTime: 1000 * 60 * 10,
    retry: false,
  });
}

/** The group's bridge bot and this device's link. Admins only. */
export function useDiscordBridgeStatus(groupId: string | null, enabled: boolean) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: discordBridgeQueryKeys.status(groupId),
    queryFn: async (): Promise<DiscordBridgeStatus | null> => {
      if (!groupId) {
        return null;
      }
      return await invoke<DiscordBridgeStatus>("discord_bridge_status", { groupId });
    },
    enabled: enabled && !!groupId && !!currentUser,
    staleTime: 1000 * 10,
  });
}

/**
 * Re-read the status while the bridge bot has yet to answer the setup command: when a message
 * may have landed in that channel (the ingest's own invalidations) and when the app comes back
 * to the foreground (from Discord's page in the browser). Event-driven; no timer.
 */
export function useDiscordBridgeWake(groupId: string | null, session: DiscordLinkSession | null | undefined) {
  const queryClient = useQueryClient();
  const channelId = session?.channelId ?? null;
  const waiting = session?.state === "waiting_for_bot";
  useEffect(() => {
    if (!groupId || !waiting || !channelId) {
      return;
    }
    const refetch = () => {
      void queryClient.invalidateQueries({ queryKey: discordBridgeQueryKeys.status(groupId) });
    };
    const unsubscribe = queryClient.getQueryCache().subscribe((event) => {
      if (event.type === "updated" && event.action.type === "invalidate" && isMessageWake(event.query.queryKey, channelId)) {
        refetch();
      }
    });
    const appState = AppState.addEventListener("change", (state) => {
      if (state === "active") {
        refetch();
      }
    });
    return () => {
      unsubscribe();
      appState.remove();
    };
  }, [queryClient, groupId, channelId, waiting]);
}

/** The relay's view of the linked server: its channels and the current choices. */
export function useDiscordBridgePreview(groupId: string | null, enabled: boolean) {
  return useQuery({
    queryKey: discordBridgeQueryKeys.preview(groupId),
    queryFn: async (): Promise<DiscordBridgePreview | null> => {
      if (!groupId) {
        return null;
      }
      return await invoke<DiscordBridgePreview>("discord_bridge_preview", { groupId });
    },
    enabled: enabled && !!groupId,
    staleTime: 1000 * 10,
    // A refusal (relay down, link expired) is shown with its own way on; don't ask twice.
    retry: false,
  });
}

/** Send the setup command to the bridge bot in `channelId`. */
export function useBeginDiscordBridge(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "toggle" } },
    mutationFn: async (channelId: string): Promise<DiscordLinkSession> =>
      await invoke<DiscordLinkSession>("discord_bridge_begin", { groupId, channelId }),
    onSuccess: (session) => {
      queryClient.setQueryData<DiscordBridgeStatus | null>(discordBridgeQueryKeys.status(groupId), (old) =>
        old ? { ...old, session } : old,
      );
      void queryClient.invalidateQueries({ queryKey: discordBridgeQueryKeys.status(groupId) });
    },
  });
}

/** Save the channel and history choices; missing categories and channels are created. */
export function useApplyDiscordBridge(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (input: DiscordBridgeApplyInput): Promise<DiscordBridgeApplyResult> =>
      await invoke<DiscordBridgeApplyResult>("discord_bridge_apply", { groupId, input }),
    onSuccess: () => {
      // New categories and channels show in the group; the bridge keys are under `groups` too.
      void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
    },
  });
}

/** After the link is gone: drop its preview and re-read the status. */
function forgetLink(queryClient: ReturnType<typeof useQueryClient>, groupId: string | null): void {
  queryClient.removeQueries({ queryKey: discordBridgeQueryKeys.preview(groupId) });
  void queryClient.invalidateQueries({ queryKey: discordBridgeQueryKeys.status(groupId) });
}

/** Stop forwarding: the bot leaves the Discord server. */
export function useUnlinkDiscordBridge(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async () => await invoke<null>("discord_bridge_unlink", { groupId }),
    onSuccess: () => forgetLink(queryClient, groupId),
  });
}

/** Forget this device's unfinished link and start again. */
export function useResetDiscordBridge(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "toggle" } },
    mutationFn: async () => await invoke<null>("discord_bridge_reset", { groupId }),
    onSuccess: () => forgetLink(queryClient, groupId),
  });
}
