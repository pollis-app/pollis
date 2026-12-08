import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { invoke, shellOpen } from "../../bridge";
import type { DiscordClaim, DiscordClaimStart } from "../../types/discordClaim";

/**
 * Claims of forwarded Discord messages (#2465). A claim record arrives like a message, so every
 * channel ingest re-reads them (`useLiveKitRealtime`'s `invalidateDiscordClaims`).
 */
export const discordClaimQueryKeys = {
  all: ["discordClaims"] as const,
  group: (groupId: string | null) => ["discordClaims", groupId] as const,
};

/** The claims standing in a group: accepted ones re-attribute its forwarded Discord messages. */
export function useDiscordClaims(groupId: string | null) {
  return useQuery({
    queryKey: discordClaimQueryKeys.group(groupId),
    queryFn: () => invoke<DiscordClaim[]>("discord_claims", { groupId }),
    enabled: !!groupId,
    staleTime: 1000 * 30,
  });
}

/**
 * Claim the caller's Discord messages: start the claim, open the relay's Discord sign-in in the
 * browser, then wait for the browser to come back to the loopback listener. Pending for as long
 * as the user is on Discord's page; `cancelDiscordClaim` ends the wait.
 */
export function useClaimDiscordMessages(groupId: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (input: { conversationId: string; onStarted?: (nonce: string) => void }) => {
      const start = await invoke<DiscordClaimStart>("discord_claim_begin", {
        groupId,
        conversationId: input.conversationId,
      });
      input.onStarted?.(start.nonce);
      await shellOpen(start.url);
      return invoke<DiscordClaim>("discord_claim_wait", { nonce: start.nonce });
    },
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.group(groupId) });
    },
  });
}

/** Forget a claim waiting on the browser; its `discord_claim_wait` then fails as cancelled. */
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
      void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.group(groupId) });
    },
  });
}
