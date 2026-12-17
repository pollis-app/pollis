// Claiming Discord messages (#2465), and Connect Discord in a moved group (#1180), which also
// proves Discord server membership to join and gives Discord admins the Pollis admin role.
// Desktop calls the same bridge commands (frontend/src/hooks/queries/useDiscordClaims.ts). Discord's
// sign-in opens where the phone opens links (#2545: the Discord app or the browser, never a sign-in
// sheet), with Copy link beside it. The relay holds the answer for this device, which collects it
// with `discord_claim_pickup` on every return to the foreground and when the relay's page sends
// it back to `pollis://discord-claim?n=<nonce>` (app/discord-claim.tsx). No timer.

import { AppState, Linking } from "react-native";
import { KeyboardController } from "react-native-keyboard-controller";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { pendingClaimStore } from "../../stores/pendingClaimStore";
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

// The claim this device is waiting on, and the mutation awaiting its answer.
let waiter: { nonce: string; resolve: (o: ClaimOutcome) => void; reject: (e: unknown) => void } | null = null;
let pickingUp = false;

/**
 * Ask the relay, through the core, whether the waiting claim's answer is in: on every return to
 * the foreground, the app link, and Check again. Null keeps waiting; a claim or a refusal ends it.
 * A nonce other than the waiting one (an old link) is ignored.
 */
export async function pickUpDiscordClaim(nonce?: string | null): Promise<void> {
  const w = waiter;
  if (!w || (nonce && nonce !== w.nonce) || pickingUp) {
    return;
  }
  pickingUp = true;
  try {
    const claim = await invoke<DiscordClaimResult | null>("discord_claim_pickup", { nonce: w.nonce });
    if (claim && waiter === w) {
      waiter = null;
      pendingClaimStore.clear();
      w.resolve({ kind: "claimed", claim });
    }
  } catch (e) {
    if (waiter === w) {
      waiter = null;
      pendingClaimStore.clear();
      w.reject(e);
    }
  } finally {
    pickingUp = false;
  }
}

AppState.addEventListener("change", (state) => {
  if (state === "active" && waiter) {
    void pickUpDiscordClaim();
  }
});

export function afterClaim(queryClient: ReturnType<typeof useQueryClient>): void {
  void queryClient.invalidateQueries({ queryKey: discordClaimQueryKeys.all });
  // A claim re-attributes imported messages, may join a group, and may make an admin.
  void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.all });
  void queryClient.invalidateQueries({ queryKey: groupQueryKeys.all });
  void queryClient.invalidateQueries({ queryKey: ["messages"] });
}

export type ClaimOutcome = { kind: "claimed"; claim: DiscordClaimResult } | { kind: "closed" };

/**
 * Connect Discord: the core keeps the claim's secret half and the relay's Discord sign-in opens in
 * the Discord app or the browser. The mutation stays pending, the claim waiting
 * (`pendingClaimStore`), until the answer is picked up (`claimed`), the person cancels (`closed`)
 * or the relay refuses (an error). A member passes no channel (the core picks the group's first)
 * or the one the claim was started from; someone not in the group yet passes the invite token
 * they opened, and finishing the claim joins them.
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
      // One claim waits at a time: a new one replaces the last.
      await cancelDiscordClaim();
      const start = await invoke<DiscordClaimStart>("discord_claim_begin", args);
      const answer = new Promise<ClaimOutcome>((resolve, reject) => {
        waiter = { nonce: start.nonce, resolve, reject };
      });
      pendingClaimStore.start({
        groupId,
        conversationId: input.conversationId ?? "",
        nonce: start.nonce,
        url: start.url,
      });
      void KeyboardController.dismiss();
      // Nothing could open it: Copy link is beside the waiting line.
      await Linking.openURL(start.url).catch(() => undefined);
      return await answer;
    },
    onSettled: () => afterClaim(queryClient),
  });
}

/** Stop waiting on a claim: the relay forgets it, and the waiting mutation ends `closed`. */
export async function cancelDiscordClaim(): Promise<void> {
  const nonce = pendingClaimStore.pending?.nonce ?? waiter?.nonce ?? null;
  const w = waiter;
  waiter = null;
  pendingClaimStore.clear();
  w?.resolve({ kind: "closed" });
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
