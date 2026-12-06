import { useEffect } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../../bridge";
import type {
  DiscordBridgeApplyInput,
  DiscordBridgeApplyResult,
  DiscordBridgePreview,
  DiscordBridgeStatus,
  DiscordLinkSession,
} from "../../types";
import { isMessageWake } from "../../utils/discordBridge";
import { groupQueryKeys } from "./useGroups";

/**
 * Discord forwarding setup (#1180). Under `bots`, so `bots_changed` (a bridge bot installed or
 * removed) re-reads the status with every other bot query.
 */
const discordBridgeQueryKeys = {
  all: ["bots", "discord"] as const,
  status: (groupId: string) => ["bots", "discord", "status", groupId] as const,
  preview: (groupId: string) => ["bots", "discord", "preview", groupId] as const,
  available: ["bots", "discord", "available"] as const,
};

/**
 * Whether Discord forwarding can be offered: the relay answers its health check. Until it does
 * (not deployed, or its Discord application not configured), the entry point stays hidden.
 * Read once per ten minutes at most; a failure reads as "not available", never an error.
 */
export function useDiscordBridgeAvailable(enabled: boolean) {
  return useQuery({
    queryKey: discordBridgeQueryKeys.available,
    queryFn: () => invoke<boolean>("discord_bridge_available"),
    enabled,
    staleTime: 1000 * 60 * 10,
    retry: false,
  });
}

/** The group's bridge bot and this device's link. Admins only. */
export function useDiscordBridgeStatus(groupId: string, enabled: boolean) {
  return useQuery({
    queryKey: discordBridgeQueryKeys.status(groupId),
    queryFn: () => invoke<DiscordBridgeStatus>("discord_bridge_status", { groupId }),
    enabled,
    staleTime: 1000 * 10,
  });
}

/**
 * Re-read the status while the bridge bot has yet to answer the setup command: when a message
 * may have landed in that channel (the chat's own ingest invalidations) and when the window
 * regains focus. Event-driven; no timer.
 */
export function useDiscordBridgeWake(groupId: string, session: DiscordLinkSession | null | undefined) {
  const queryClient = useQueryClient();
  const channelId = session?.channelId ?? null;
  const waiting = session?.state === "waiting_for_bot";
  useEffect(() => {
    if (!waiting || !channelId) {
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
    window.addEventListener("focus", refetch);
    return () => {
      unsubscribe();
      window.removeEventListener("focus", refetch);
    };
  }, [queryClient, groupId, channelId, waiting]);
}

/** The relay's view of the linked server: its channels and the current choices. */
export function useDiscordBridgePreview(groupId: string, enabled: boolean) {
  return useQuery({
    queryKey: discordBridgeQueryKeys.preview(groupId),
    queryFn: () => invoke<DiscordBridgePreview>("discord_bridge_preview", { groupId }),
    enabled,
    staleTime: 1000 * 10,
    // A refusal (relay down, link expired) is shown with its own way on; don't ask twice.
    retry: false,
  });
}

/** Send the setup command to the bridge bot in `channelId`. */
export function useBeginDiscordBridge(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (channelId: string) => invoke<DiscordLinkSession>("discord_bridge_begin", { groupId, channelId }),
    onSuccess: (session) => {
      queryClient.setQueryData<DiscordBridgeStatus>(discordBridgeQueryKeys.status(groupId), (old) =>
        old ? { ...old, session } : old,
      );
      queryClient.invalidateQueries({ queryKey: discordBridgeQueryKeys.status(groupId) });
    },
  });
}

/** Save the channel and history choices; missing categories and channels are created. */
export function useApplyDiscordBridge(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: DiscordBridgeApplyInput) =>
      invoke<DiscordBridgeApplyResult>("discord_bridge_apply", { groupId, input }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: discordBridgeQueryKeys.all });
      // New categories and channels show in the sidebar.
      queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
    },
  });
}

/** After the link is gone: drop its preview and re-read the status. */
function forgetLink(queryClient: ReturnType<typeof useQueryClient>, groupId: string): void {
  queryClient.removeQueries({ queryKey: discordBridgeQueryKeys.preview(groupId) });
  void queryClient.invalidateQueries({ queryKey: discordBridgeQueryKeys.status(groupId) });
}

/** Stop forwarding: the bot leaves the Discord server. */
export function useUnlinkDiscordBridge(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => invoke<null>("discord_bridge_unlink", { groupId }),
    onSuccess: () => forgetLink(queryClient, groupId),
  });
}

/** Forget this device's unfinished link and start again. */
export function useResetDiscordBridge(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => invoke<null>("discord_bridge_reset", { groupId }),
    onSuccess: () => forgetLink(queryClient, groupId),
  });
}
