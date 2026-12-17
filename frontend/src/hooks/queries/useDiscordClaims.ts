import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { reaction } from "mobx";
import { invoke, shellOpen } from "../../bridge";
import { discordLinkStore } from "../../stores/discordLinkStore";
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
  /** The claim started: its nonce (to cancel it) and Discord's sign-in page (to copy). */
  onStarted?: (nonce: string, url: string) => void;
}

/** A claim waiting on Discord's page: how to settle its `useClaimDiscordMessages` call. */
interface ClaimWaiter {
  resolve: (claim: DiscordClaim) => void;
  reject: (err: unknown) => void;
  checking: boolean;
}

/** Claims started on this device and not yet settled, by nonce. */
const claimWaiters = new Map<string, ClaimWaiter>();

/**
 * Ask the core whether Discord's sign-in for `nonce` came through (#2545): a claim settles the
 * wait, `null` keeps it, an error (cancelled, expired, taken…) ends it. One check at a time.
 */
export function pickupDiscordClaim(nonce: string, force = false): void {
  const waiter = claimWaiters.get(nonce);
  if (!waiter || (waiter.checking && !force)) {
    return;
  }
  waiter.checking = true;
  invoke<DiscordClaim | null>("discord_claim_pickup", { nonce }).then(
    (claim) => {
      waiter.checking = false;
      if (claim) {
        claimWaiters.delete(nonce);
        waiter.resolve(claim);
      }
    },
    (err) => {
      claimWaiters.delete(nonce);
      waiter.reject(err);
    },
  );
}

function pickupAll(): void {
  for (const nonce of claimWaiters.keys()) {
    pickupDiscordClaim(nonce);
  }
}

/**
 * Connect Discord: start the claim, open Discord's sign-in in the system browser (#2545), then
 * wait for the result. The core is asked for it (`discord_claim_pickup`) whenever the window
 * regains focus, and when the relay's "Open Pollis" link (`pollis://discord-claim?n=…`) arrives;
 * no timer. Pending while the person is on Discord's page; `cancelDiscordClaim` ends the wait as
 * cancelled (`cancel`). `linkUrl` is Discord's page, for Copy link, while it is pending.
 */
export function useClaimDiscordMessages(groupId: string) {
  const queryClient = useQueryClient();
  const [started, setStarted] = useState<{ nonce: string; url: string } | null>(null);
  const mutation = useMutation({
    mutationFn: async (input: ClaimInput) => {
      setStarted(null);
      const start = await invoke<DiscordClaimStart>("discord_claim_begin", {
        groupId,
        ...(input.conversationId ? { conversationId: input.conversationId } : {}),
        ...(input.inviteToken ? { inviteToken: input.inviteToken } : {}),
      });
      input.onStarted?.(start.nonce, start.url);
      setStarted({ nonce: start.nonce, url: start.url });
      const result = new Promise<DiscordClaim>((resolve, reject) => {
        claimWaiters.set(start.nonce, { resolve, reject, checking: false });
      });
      window.addEventListener("focus", pickupAll);
      // If the browser doesn't open, the page offers the link to copy; the wait goes on either way.
      void shellOpen(start.url).catch(() => {});
      try {
        return await result;
      } finally {
        claimWaiters.delete(start.nonce);
        if (claimWaiters.size === 0) {
          window.removeEventListener("focus", pickupAll);
        }
        setStarted(null);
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
  const cancel = () => {
    if (started) {
      void cancelDiscordClaim(started.nonce);
    }
  };
  const checkAgain = () => {
    if (started) {
      pickupDiscordClaim(started.nonce);
    }
  };
  return { ...mutation, linkUrl: started?.url ?? null, cancel, checkAgain };
}

/**
 * Catch the relay result page's "Open Pollis" link for a claim (`pollis://discord-claim?n=…`):
 * mounted once, in the app shell.
 */
export function useDiscordClaimReturns() {
  useEffect(
    () =>
      reaction(
        () => discordLinkStore.pending,
        () => {
          const params = discordLinkStore.take("discord-claim");
          if (params?.n) {
            pickupDiscordClaim(params.n);
          }
        },
        { fireImmediately: true },
      ),
    [],
  );
}

/** Forget a claim waiting on Discord's page; the wait then ends as cancelled. */
export async function cancelDiscordClaim(nonce: string): Promise<void> {
  try {
    await invoke<void>("discord_claim_cancel", { nonce });
  } finally {
    // The core now answers the pickup with the cancellation, which ends the wait.
    pickupDiscordClaim(nonce, true);
  }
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
