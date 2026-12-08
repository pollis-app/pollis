// Claiming forwarded Discord messages (#2465). Desktop calls the same bridge commands
// (frontend/src/hooks/queries/useDiscordClaims.ts); mobile's sign-in comes back through the app
// link `pollis://discord-claim` (app/discord-claim.tsx) instead of a loopback listener.

import { Linking } from "react-native";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { pendingClaimStore } from "../../stores/pendingClaimStore";

/** One unrevoked claim of a Discord account in a group (`pollis_core::commands::discord_claim`). */
export interface DiscordClaim {
  claimId: string;
  discordUserId: string;
  userId: string;
  claimedAt: number;
  accepted: boolean;
}

interface DiscordClaimStart {
  nonce: string;
  url: string;
}

/** A channel ingest re-reads every group's claims (`useIngestConversation`). */
export const discordClaimQueryKeys = {
  all: ["discordClaims"] as const,
  group: (groupId: string | null) => ["discordClaims", groupId] as const,
};

/** The claims standing in a group: accepted ones re-attribute its forwarded Discord messages. */
export function useDiscordClaims(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: discordClaimQueryKeys.group(groupId),
    queryFn: async () => await invoke<DiscordClaim[]>("discord_claims", { groupId }),
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/**
 * Start a claim: the core keeps the secret half, the relay's Discord sign-in opens in the
 * browser, and the app link brings the answer back to `app/discord-claim.tsx`. Resolves once
 * the browser is open; the claim is pending in `pendingClaimStore` until the link arrives.
 */
export function useBeginDiscordClaim(groupId: string | null) {
  return useMutation({
    // The browser opening is the feedback; a tick says the tap took.
    meta: { haptic: { success: "toggle" } },
    mutationFn: async (conversationId: string) => {
      if (!groupId) {
        throw new Error("no group");
      }
      const start = await invoke<DiscordClaimStart>("discord_claim_begin", { groupId, conversationId });
      pendingClaimStore.start({ groupId, conversationId, nonce: start.nonce });
      try {
        await Linking.openURL(start.url);
      } catch (e) {
        pendingClaimStore.clear();
        void invoke("discord_claim_cancel", { nonce: start.nonce }).catch(() => undefined);
        throw e;
      }
      return start.nonce;
    },
  });
}

/** Finish a claim from the app link's `attestation` or `error`. */
export function useCompleteDiscordClaim() {
  const queryClient = useQueryClient();
  return useMutation({
    // The claim landing is an outcome worth feeling, and so is its refusal.
    meta: { haptic: { success: "success", error: "error" } },
    mutationFn: async (input: { attestation?: string | null; error?: string | null }) =>
      await invoke<DiscordClaim>("discord_claim_complete", {
        attestation: input.attestation ?? null,
        error: input.error ?? null,
      }),
    onSettled: () => {
      pendingClaimStore.clear();
      void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.all });
    },
  });
}

/** Forget a claim waiting on the browser. */
export async function cancelDiscordClaim(): Promise<void> {
  const nonce = pendingClaimStore.pending?.nonce;
  pendingClaimStore.clear();
  if (nonce) {
    await invoke("discord_claim_cancel", { nonce }).catch(() => undefined);
  }
}

/** Unclaim one's own claim, or (an admin) revoke someone else's. */
export function useWithdrawDiscordClaim(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Unclaim and revoke take a claim away.
    meta: { haptic: { success: "destructive" } },
    mutationFn: async (input: { conversationId: string; claimId: string }) =>
      await invoke("discord_claim_withdraw", { groupId, ...input }),
    onSettled: () => {
      void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.group(groupId) });
    },
  });
}
