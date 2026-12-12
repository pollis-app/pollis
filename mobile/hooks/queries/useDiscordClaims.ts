// Claiming Discord messages (#2465), and Connect Discord in a moved group (#1180), which also
// proves Discord server membership to join and gives Discord admins the Pollis admin role.
// Desktop calls the same bridge commands (frontend/src/hooks/queries/useDiscordClaims.ts). Mobile
// opens Discord's sign-in in the system sign-in sheet (lib/authSheet.ts); its answer comes back to
// the app link `pollis://discord-claim`, straight from the sheet on iOS and through the router on
// Android (app/discord-claim.tsx). Both roads finish through `completeClaimReturn`, once.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { pendingClaimStore } from "../../stores/pendingClaimStore";
import { finishOnce, openAuthSheet } from "../../lib/authSheet";
import { appLinkParams, flatParams, returnKey } from "../../lib/discordMove";
import { groupQueryKeys } from "./useUserGroups";
import { discordMoveQueryKeys } from "./useDiscordMove";

/** One unrevoked claim of a Discord account in a group (`pollis_core::commands::discord_claim`). */
export interface DiscordClaim {
  claimId: string;
  discordUserId: string;
  userId: string;
  claimedAt: number;
  accepted: boolean;
}

/** What finishing a claim answers: the claim, its group, and whether it joined or made an admin. */
export interface DiscordClaimResult extends DiscordClaim {
  groupId?: string;
  joined?: boolean;
  admin?: boolean;
}

export const CLAIM_RETURN_URL = "pollis://discord-claim";

interface DiscordClaimStart {
  nonce: string;
  url: string;
}

/** A channel ingest re-reads every group's claims (`useIngestConversation`). */
export const discordClaimQueryKeys = {
  all: ["discordClaims"] as const,
  group: (groupId: string | null) => ["discordClaims", groupId] as const,
};

/** The claims standing in a group: accepted ones re-attribute its Discord messages. */
export function useDiscordClaims(groupId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: discordClaimQueryKeys.group(groupId),
    queryFn: async () => await invoke<DiscordClaim[]>("discord_claims", { groupId }),
    enabled: !!groupId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** The once-only key of one return from Discord's sign-in. */
export function claimReturnKey(params: Readonly<Record<string, string | string[] | undefined>>): string {
  return `discord-claim:${returnKey(flatParams(params))}`;
}

/** Finish one return from Discord's sign-in, whichever road it came by. */
export function completeClaimReturn(
  params: Readonly<Record<string, string | string[] | undefined>>,
): Promise<DiscordClaimResult> {
  const flat = flatParams(params);
  return finishOnce(claimReturnKey(params), async () => {
    try {
      return await invoke<DiscordClaimResult>("discord_claim_complete", {
        attestation: flat.attestation ?? null,
        error: flat.error ?? null,
      });
    } finally {
      pendingClaimStore.clear();
    }
  });
}

function afterClaim(queryClient: ReturnType<typeof useQueryClient>): void {
  void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.all });
  // A claim re-attributes imported messages, may join a group, and may make an admin.
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.all });
  void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
  void queryClient.invalidateQueries({ queryKey: ["messages"] });
}

export type ClaimOutcome = { kind: "claimed"; claim: DiscordClaimResult } | { kind: "closed" };

/**
 * Connect Discord: the core keeps the claim's secret half and the relay's Discord sign-in opens in
 * the sign-in sheet. A member passes no channel (the core picks the group's first) or the one the
 * claim was started from; someone not in the group yet passes the invite token they opened, and
 * finishing the claim joins them.
 */
export function useBeginDiscordClaim(groupId: string | null) {
  const queryClient = useQueryClient();
  return useMutation({
    // Connected: an outcome worth feeling, and so is a refusal.
    meta: { haptic: { success: "success", error: "error" } },
    mutationFn: async (
      input: { conversationId?: string | null; inviteToken?: string | null } = {},
    ): Promise<ClaimOutcome> => {
      if (!groupId) {
        throw new Error("no group");
      }
      const args: Record<string, unknown> = { groupId };
      if (input.conversationId) {
        args.conversationId = input.conversationId;
      }
      if (input.inviteToken) {
        args.inviteToken = input.inviteToken;
      }
      const start = await invoke<DiscordClaimStart>("discord_claim_begin", args);
      pendingClaimStore.start({ groupId, conversationId: input.conversationId ?? "", nonce: start.nonce });
      let outcome;
      try {
        outcome = await openAuthSheet(start.url, CLAIM_RETURN_URL);
      } catch (e) {
        pendingClaimStore.clear();
        void invoke("discord_claim_cancel", { nonce: start.nonce }).catch(() => undefined);
        throw e;
      }
      if (outcome.kind === "returned") {
        const params = appLinkParams(outcome.url, CLAIM_RETURN_URL);
        if (params) {
          return { kind: "claimed", claim: await completeClaimReturn(params) };
        }
      }
      // Closed. On Android the app link may still be on its way through the router; otherwise the
      // person shut the sheet, and the claim stays pending until they cancel or start again.
      return { kind: "closed" };
    },
    onSettled: () => afterClaim(queryClient),
  });
}

/** Finish a claim from the app link's `attestation` or `error` (the router's copy of the return). */
export function useCompleteDiscordClaim() {
  const queryClient = useQueryClient();
  return useMutation({
    // The claim landing is an outcome worth feeling, and so is its refusal.
    meta: { haptic: { success: "success", error: "error" } },
    mutationFn: async (params: Record<string, string | string[] | undefined>) => await completeClaimReturn(params),
    onSettled: () => afterClaim(queryClient),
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
      void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.authors(groupId) });
      void queryClient.invalidateQueries({ queryKey: ["messages"] });
    },
  });
}
