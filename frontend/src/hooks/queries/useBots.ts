import { useMutation, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { invoke } from "../../bridge";
import type { BotDetail, BotHost, BotSummary, CreateBotInput, PairingAppView } from "../../types";
import { groupQueryKeys, useUserGroupsWithChannels } from "./useGroups";
import type { GroupCommand } from "../../utils/slashCommands";

/** Bots (#1182). A bot is a group member too, so a change also refreshes the member list. */
export const botQueryKeys = {
  all: ["bots"] as const,
  group: (groupId: string) => ["bots", "group", groupId] as const,
  bot: (botUserId: string) => ["bots", "bot", botUserId] as const,
  commands: (groupId: string | null) => ["bots", "commands", groupId] as const,
};

function invalidateBots(queryClient: QueryClient, groupId: string | undefined) {
  queryClient.invalidateQueries({ queryKey: botQueryKeys.all });
  if (groupId) {
    queryClient.invalidateQueries({ queryKey: groupQueryKeys.members(groupId) });
  }
}

/** The group's bots. Off for non-admins: only admins manage them. */
export function useGroupBots(groupId: string, enabled: boolean) {
  return useQuery({
    queryKey: botQueryKeys.group(groupId),
    queryFn: async () => (await invoke<BotSummary[]>("list_group_bots", { groupId })) ?? [],
    enabled,
    staleTime: 1000 * 30,
  });
}

/** The slash commands of the group's approved Apps (#2018), for every member's composer. */
export function useGroupCommands(groupId: string | null) {
  return useQuery({
    queryKey: botQueryKeys.commands(groupId),
    queryFn: async () => (await invoke<GroupCommand[]>("list_group_commands", { groupId })) ?? [],
    enabled: !!groupId,
    staleTime: 1000 * 60,
  });
}

/** One bot with its hosts. */
export function useBot(botUserId: string, enabled: boolean) {
  return useQuery({
    queryKey: botQueryKeys.bot(botUserId),
    queryFn: () => invoke<BotDetail>("get_bot", { botUserId }),
    enabled,
    staleTime: 1000 * 30,
  });
}

/** The App a pairing code's host runs (#2383), before anything is created. */
export function usePreviewBotPairing() {
  return useMutation({
    mutationFn: (vars: { groupId: string; code: string }) => invoke<PairingAppView>("preview_bot_pairing", vars),
  });
}

/** Create a bot from the pairing code its first host printed, approving its App in the same step. */
export function useCreateBot() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: CreateBotInput) => invoke<BotSummary>("create_bot", { input }),
    onSuccess: (_bot, input) => invalidateBots(queryClient, input.groupId),
  });
}

/** Approve another host for a bot, by the code that host printed. */
export function useAddBotHost() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (vars: { botUserId: string; code: string; groupId: string }) =>
      invoke<BotHost>("add_bot_host", { botUserId: vars.botUserId, code: vars.code }),
    onSuccess: (_host, vars) => invalidateBots(queryClient, vars.groupId),
  });
}

/** Revoke one host (the bot's device); its other hosts keep running. */
export function useRevokeBotHost() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (vars: { botUserId: string; deviceId: string; groupId: string }) =>
      invoke<void>("revoke_bot_host", { botUserId: vars.botUserId, deviceId: vars.deviceId }),
    onSuccess: (_r, vars) => invalidateBots(queryClient, vars.groupId),
  });
}

/** Delete a bot: its account, its hosts and its membership. */
export function useDeleteBot() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (vars: { botUserId: string; groupId: string }) =>
      invoke<void>("delete_bot", { botUserId: vars.botUserId }),
    onSuccess: (_r, vars) => {
      queryClient.removeQueries({ queryKey: botQueryKeys.bot(vars.botUserId) });
      invalidateBots(queryClient, vars.groupId);
    },
  });
}

/** The group a Bots page is about, and whether the signed-in user may manage its bots. */
export function useBotGroup(groupId: string) {
  const { data: groupsWithChannels, isLoading } = useUserGroupsWithChannels();
  const group = groupsWithChannels?.find((g) => g.id === groupId);
  return { group, isAdmin: group?.current_user_role === "admin", isLoading };
}
