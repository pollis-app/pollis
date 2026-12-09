// Safety-number hooks for the DM's "You & <name>" screen (#1563); never the own user's number.

import { useEffect, useMemo } from "react";
import { AppState, type AppStateStatus } from "react-native";
import { useMutation, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query";
import { useSegments } from "expo-router";
import { flagsPredateNotice } from "../../lib/peerShield";
import { invoke } from "../../lib/native";
import { queryClient as sharedQueryClient } from "../../lib/queryClient";
import { isInSignedInApp } from "../../lib/enrollmentPrompt";
import { createCoalescedSync, resumedToForeground } from "../../lib/unread";
import { appStore } from "../../stores/appStore";
import { useObserver } from "mobx-react-lite";
import type { AuditVerdict } from "../../lib/accountKeyAuditStatus";
import type { CheckReason } from "../../lib/checkReason";

export interface SafetyNumberInfo {
  safety_number: string;
  status: "unverified" | "verified" | "changed";
  peer_identity_version: number;
  qr_payload: string;
}

export interface PeerVerification {
  peer_user_id: string;
  verified: boolean;
  key_changed: boolean;
}

export const safetyQueryKeys = {
  number: (myId: string | null, peerId: string | null) =>
    ["safety", "number", myId, peerId] as const,
  list: (myId: string | null) => ["safety", "list", myId] as const,
};

export function useSafetyNumber(peerUserId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: safetyQueryKeys.number(currentUser?.id ?? null, peerUserId),
    queryFn: async (): Promise<SafetyNumberInfo | null> => {
      if (!currentUser || !peerUserId) {
        return null;
      }
      return await invoke<SafetyNumberInfo>("get_safety_number", {
        myUserId: currentUser.id,
        peerUserId,
      });
    },
    enabled: !!(currentUser && peerUserId),
    staleTime: 1000 * 60,
  });
}

export function useSetContactVerified() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  return useMutation({
    // Tactile feedback (#1286): lib/queryClient.ts plays it.
    meta: { haptic: {
      success: (vars: { verified: boolean }) => (vars.verified ? "success" : "toggle"),
    } },
    mutationFn: async (vars: { peerUserId: string; verified: boolean }) => {
      await invoke("set_contact_verified", {
        peerUserId: vars.peerUserId,
        verified: vars.verified,
      });
      return vars;
    },
    onSuccess: (vars) => {
      queryClient.invalidateQueries({
        queryKey: safetyQueryKeys.number(currentUser?.id ?? null, vars.peerUserId),
      });
      queryClient.invalidateQueries({
        queryKey: safetyQueryKeys.list(currentUser?.id ?? null),
      });
    },
  });
}

/** One recorded change of a peer's pinned key (#1605); mirrors `KeyChangeNotice` in safety.rs. */
export interface KeyChangeNotice {
  id: number;
  peer_user_id: string;
  /** UTC ISO 8601 with milliseconds: where the line sits in the timeline. */
  detected_at: string;
}

export const keyChangeNoticeKeys = {
  all: ["safety", "key-change-notices"] as const,
  forPeers: (peerUserIds: string[]) =>
    ["safety", "key-change-notices", [...peerUserIds].sort().join(",")] as const,
};

/** A DM's safety-number change notices, whichever path recorded them (app, iOS extension, Android FCM). Local only. */
export function useKeyChangeNotices(peerUserIds: string[]) {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: keyChangeNoticeKeys.forPeers(peerUserIds),
    queryFn: async (): Promise<KeyChangeNotice[]> => {
      return await invoke<KeyChangeNotice[]>("list_key_change_notices", {
        peerUserIds,
      });
    },
    enabled: !!currentUser && peerUserIds.length > 0,
    staleTime: 1000 * 30,
  });
}

/** Mirrors `PeerAuditReport` in `pollis-core/src/commands/transparency.rs` (#330). */
export interface PeerAuditReport {
  status: AuditVerdict;
  /** One line, shown as the reason on `alarm` (English). */
  detail: string;
  /** The same as a code the app words (#2340); absent from older cores. */
  reason?: CheckReason | null;
  peer_user_id: string;
  pinned_identity_version: number | null;
  key_rotated: boolean;
}

/** Audit a peer's published account key against the public log (#2114; desktop's `usePeerAuditAccountKey`). Advisory. */
export function usePeerAuditAccountKey(peerUserId: string | null) {
  return useQuery({
    queryKey: ["safety", "peer-audit", peerUserId] as const,
    queryFn: async (): Promise<PeerAuditReport> => {
      return await invoke<PeerAuditReport>("audit_peer_account_key", {
        peerUserId,
      });
    },
    enabled: !!peerUserId,
    staleTime: 1000 * 60 * 5,
    refetchOnWindowFocus: false,
  });
}

/**
 * `usePeerVerifications` indexed by peer id, for the shields in the DM list and member lists
 * (#2481; desktop's `usePeerVerificationMap`). Desktop re-reads the flags on the core's
 * `KeyChanged` event, which has no sink on mobile; here a key-change notice recorded after the
 * flags were read (any re-pin writes one, and every ingest refreshes the notices) does the same.
 */
export function usePeerVerificationMap(): Map<string, PeerVerification> {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);
  const { data: entries, dataUpdatedAt } = usePeerVerifications();
  const peerIds = useMemo(() => (entries ?? []).map((e) => e.peer_user_id), [entries]);
  const { data: notices } = useKeyChangeNotices(peerIds);
  const newestDetectedAt = useMemo(() => {
    let newest: string | null = null;
    for (const n of notices ?? []) {
      if (newest === null || Date.parse(n.detected_at) > Date.parse(newest)) {
        newest = n.detected_at;
      }
    }
    return newest;
  }, [notices]);
  useEffect(() => {
    if (flagsPredateNotice(flagsReadStartedAt, newestDetectedAt)) {
      queryClient.invalidateQueries({ queryKey: safetyQueryKeys.list(currentUser?.id ?? null) });
    }
  }, [dataUpdatedAt, newestDetectedAt, queryClient, currentUser?.id]);
  return useMemo(() => {
    const map = new Map<string, PeerVerification>();
    for (const entry of entries ?? []) {
      map.set(entry.peer_user_id, entry);
    }
    return map;
  }, [entries]);
}

/** Mirrors `SelfAuditReport` in `pollis-core/src/commands/transparency.rs` (#330); the fields the app reads. */
export interface SelfAuditReport {
  status: AuditVerdict;
  /** One line, shown as the reason on `alarm` (English). */
  detail: string;
  /** The same as a code the app words (#2340). */
  reason?: CheckReason | null;
  my_identity_version: number;
  my_account_id_pub: string;
}

/** Audit this account's own published key against the public log (#2476; desktop's `useSelfAuditAccountKey`). Advisory. */
export function useSelfAuditAccountKey() {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: ["safety", "self-audit", currentUser?.id ?? null] as const,
    queryFn: async (): Promise<SelfAuditReport | null> => {
      if (!currentUser) {
        return null;
      }
      return await invoke<SelfAuditReport>("self_audit_account_key", {
        myUserId: currentUser.id,
      });
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60 * 5,
    refetchOnWindowFocus: false,
  });
}

export function usePeerVerifications() {
  const currentUser = useObserver(() => appStore.currentUser);
  return useQuery({
    queryKey: safetyQueryKeys.list(currentUser?.id ?? null),
    queryFn: async (): Promise<PeerVerification[]> => {
      if (!currentUser) {
        return [];
      }
      // When the read STARTED: a re-pin while it is in flight must still count as after it.
      const startedAt = Date.now();
      const entries = await invoke<PeerVerification[]>("list_peer_verifications");
      flagsReadStartedAt = startedAt;
      return entries;
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60,
  });
}

// Start of the last `list_peer_verifications` read that landed; see `usePeerVerificationMap`.
let flagsReadStartedAt = 0;

const verificationSyncs = new Map<string, () => Promise<string[]>>();

/**
 * Converge safety-number verifications with the account's other devices (#2482): pull, merge,
 * push only if ahead. When a contact's shield changed here, every safety number and shield
 * re-reads. Resolves to the contacts whose verified flag changed.
 */
export function refreshVerifications(
  userId: string,
  qc: QueryClient = sharedQueryClient,
): Promise<string[]> {
  let run = verificationSyncs.get(userId);
  if (!run) {
    run = createCoalescedSync({
      refresh: () => invoke<string[]>("refresh_verifications", { userId }),
      onChanged: () => {
        void qc.invalidateQueries({ queryKey: ["safety", "number"] });
        void qc.invalidateQueries({ queryKey: ["safety", "list"] });
      },
      warn: (e) => console.warn("[safety] verification sync skipped:", e),
    });
    verificationSyncs.set(userId, run);
  }
  return run();
}

/** Learn verifications made on the account's other devices: on landing past the PIN and on every return to the foreground. */
export function useVerificationSync() {
  const signedInId = useObserver(() => appStore.currentUser?.id ?? null);
  const isLocked = useObserver(() => appStore.isLocked);
  const segments = useSegments();
  // Only past the PIN: the local DB is closed before it.
  const userId = signedInId && isInSignedInApp(segments, isLocked) ? signedInId : null;
  const qc = useQueryClient();

  useEffect(() => {
    if (!userId) {
      return;
    }
    void refreshVerifications(userId, qc);
    let previous: AppStateStatus = AppState.currentState;
    const sub = AppState.addEventListener("change", (next) => {
      const resumed = resumedToForeground(previous, next);
      previous = next;
      if (resumed) {
        void refreshVerifications(userId, qc);
      }
    });
    return () => {
      sub.remove();
    };
  }, [userId, qc]);
}
