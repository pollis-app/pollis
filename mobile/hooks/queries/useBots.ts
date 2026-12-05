// Bots (#1182): a group's bots and their hosts. Desktop calls the same six bridge commands
// (lane contract); the core refuses a non-admin, so these hooks only mirror what it allows.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import type { BotDetail, BotHost, BotSummary, CreateBotInput, PairingAppView } from "../../lib/bots";
import type { GroupCommand } from "../../lib/slashCommands";
import { groupInviteQueryKeys } from "./useGroupInvites";
import { securityEventQueryKeys } from "./useSecurityEvents";

/** Under `groups`, so a group-wide invalidation (deleting the group) covers them. */
export const botQueryKeys = {
  all: ["groups", "bots"] as const,
  group: (groupId: string | null) => ["groups", "bots", "group", groupId] as const,
  bot: (botUserId: string | null) => ["groups", "bots", "bot", botUserId] as const,
  commands: (groupId: string | null) => ["groups", "bots", "commands", groupId] as const,
};

/** The group's bots. Empty outside a group. */
export function useGroupBots(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: botQueryKeys.group(groupId),
    queryFn: async (): Promise<BotSummary[]> => {
      if (!groupId) {
        return [];
      }
      return (await invoke<BotSummary[]>("list_group_bots", { groupId })) ?? [];
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** The slash commands of the group's approved Apps (#2018), for every member's composer. Empty outside a group. */
export function useGroupCommands(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: botQueryKeys.commands(groupId),
    queryFn: async (): Promise<GroupCommand[]> => {
      if (!groupId) {
        return [];
      }
      return (await invoke<GroupCommand[]>("list_group_commands", { groupId })) ?? [];
    },
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 60,
  });
}

/** Deliver a `request: true` command to its bot, sealed; it is never posted in the channel (#2018). */
export function useSendCommandRequest() {
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it; the same feel as a message send.
    meta: { haptic: { mutate: "send" } },
    mutationFn: async (vars: { groupId: string; channelId: string; command: GroupCommand; args: string }) => {
      await invoke("send_command_request", {
        groupId: vars.groupId,
        channelId: vars.channelId,
        botUserId: vars.command.botUserId,
        command: vars.command.command,
        args: vars.args,
      });
    },
  });
}

/** One bot with its hosts and its group's bot cap. */
export function useBot(botUserId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: botQueryKeys.bot(botUserId),
    queryFn: async (): Promise<BotDetail | null> => {
      if (!botUserId) {
        return null;
      }
      return await invoke<BotDetail>("get_bot", { botUserId });
    },
    enabled: !!botUserId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** Everything a bot change can move: the list, the bot, the roster it sits in, the audit list. */
function invalidateBots(queryClient: ReturnType<typeof useQueryClient>, groupId: string | null) {
  queryClient.invalidateQueries({ queryKey: botQueryKeys.all });
  queryClient.invalidateQueries({ queryKey: groupInviteQueryKeys.members(groupId) });
  queryClient.invalidateQueries({ queryKey: securityEventQueryKeys.all });
}

/**
 * The App a new bot's host filed with its pairing request (#2383), read by the code the admin TYPED
 * (#1096), before anything is created. A mutation: it runs once per Continue, never on a timer.
 */
export function usePreviewBotPairing(groupId: string | null) {
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it; the code was right, the App shows.
    meta: { haptic: { success: "toggle" } },
    mutationFn: async (code: string): Promise<PairingAppView> => {
      if (!groupId) {
        throw new Error("No group");
      }
      return await invoke<PairingAppView>("preview_bot_pairing", { groupId, code });
    },
  });
}

/**
 * Create a bot from the pairing code its first host printed, approving the App that host filed with
 * the grants the admin left on (#2383: the one approval). The admin TYPED `code` (#1096).
 */
export function useCreateBot(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (input: Omit<CreateBotInput, "groupId">): Promise<BotSummary> => {
      if (!groupId) {
        throw new Error("No group");
      }
      return await invoke<BotSummary>("create_bot", { input: { ...input, groupId } });
    },
    onSuccess: () => invalidateBots(queryClient, groupId),
  });
}

/** Approve a new host for an existing bot, by the code that host printed. */
export function useAddBotHost(botUserId: string | null, groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "success" } },
    mutationFn: async (code: string): Promise<BotHost> => {
      if (!botUserId) {
        throw new Error("No bot");
      }
      return await invoke<BotHost>("add_bot_host", { botUserId, code });
    },
    onSuccess: () => invalidateBots(queryClient, groupId),
  });
}

/** Revoke one host (an ordinary device revoke on the bot's user). */
export function useRevokeBotHost(botUserId: string | null, groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (deviceId: string) => {
      if (!botUserId) {
        throw new Error("No bot");
      }
      await invoke("revoke_bot_host", { botUserId, deviceId });
    },
    onSuccess: () => invalidateBots(queryClient, groupId),
  });
}

/** Delete the bot: its account, its hosts and its membership. */
export function useDeleteBot(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (botUserId: string) => {
      await invoke("delete_bot", { botUserId });
    },
    onSuccess: (_data, botUserId) => {
      queryClient.removeQueries({ queryKey: botQueryKeys.bot(botUserId) });
      invalidateBots(queryClient, groupId);
    },
  });
}
