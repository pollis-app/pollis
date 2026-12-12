import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { closeAuthWindow, invoke, onAuthWindowClosed, openAuthWindow } from "../../bridge";
import type { DiscordClaim, DiscordClaimStart } from "../../types/discordClaim";
import { groupQueryKeys } from "./useGroups";
import { messageQueryKeys } from "./useMessages";

/**
 * Claims of imported and forwarded Discord messages (#2465, #1180). A claim record arrives like a
 * message, so every channel ingest re-reads them (`useLiveKitRealtime`'s claim invalidation).
 */
export const discordClaimQueryKeys = {
  all: ["discordClaims"] as const,
  group: (groupId: string | null) => ["discordClaims", groupId] as const,
};

/** The claims standing in a group: accepted ones re-attribute its Discord messages. */
export function useDiscordClaims(groupId: string | null) {
  return useQuery({
    queryKey: discordClaimQueryKeys.group(groupId),
    queryFn: () => invoke<DiscordClaim[]>("discord_claims", { groupId }),
    enabled: !!groupId,
    staleTime: 1000 * 30,
  });
}

/** What a claim is started from: a group the caller is in, or (not a member yet) the invite they opened. */
export interface ClaimInput {
  /** The channel the claim record is posted through; the core picks one when left out. */
  conversationId?: string;
  /** A Discord-gated invite link's token: finishing the claim joins the group. */
  inviteToken?: string;
  onStarted?: (nonce: string) => void;
}

/**
 * Connect Discord: start the claim, open Discord's sign-in in the app's own window, then wait for
 * it to come back to the loopback listener. Pending while the person is on Discord's page; closing
 * that window (or `cancelDiscordClaim`) ends the wait as cancelled.
 */
export function useClaimDiscordMessages(groupId: string, windowTitle: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (input: ClaimInput) => {
      const start = await invoke<DiscordClaimStart>("discord_claim_begin", {
        groupId,
        ...(input.conversationId ? { conversationId: input.conversationId } : {}),
        ...(input.inviteToken ? { inviteToken: input.inviteToken } : {}),
      });
      input.onStarted?.(start.nonce);
      let settled = false;
      const stop = onAuthWindowClosed(() => {
        if (!settled) {
          void cancelDiscordClaim(start.nonce);
        }
      });
      try {
        await openAuthWindow(start.url, windowTitle);
        return await invoke<DiscordClaim>("discord_claim_wait", { nonce: start.nonce });
      } finally {
        settled = true;
        stop();
        void closeAuthWindow();
      }
    },
    onSettled: (claim) => {
      void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.all });
      // Their messages are drawn as theirs now; a join adds the group.
      void queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
      if (claim?.joined || claim?.admin) {
        void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
      }
    },
  });
}

/** Forget a claim waiting on Discord's page; its `discord_claim_wait` then fails as cancelled. */
export function cancelDiscordClaim(nonce: string): Promise<void> {
  return invoke<void>("discord_claim_cancel", { nonce });
}

/** Unclaim one's own claim, or (an admin) revoke someone else's. */
export function useWithdrawDiscordClaim(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (input: { conversationId: string; claimId: string }) =>
      invoke<null>("discord_claim_withdraw", { groupId, ...input }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.all });
      void queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
    },
  });
}
