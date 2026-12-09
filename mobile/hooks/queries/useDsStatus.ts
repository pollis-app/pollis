// Offline reading (#2469), mirroring desktop's hooks/queries/useDsStatus.ts.

import { useEffect } from "react";
import { useQuery, useQueryClient, type QueryClient, type QueryKey } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";

/** Mirror of `pollis_core::commands::offline::DsStatus`. */
export type DsStatus = { offline: boolean };

export const dsStatusQueryKey = ["ds-status"] as const;

/**
 * Whether the last conversation-list or message read could not reach the Delivery Service, so
 * what is on screen came from this device's store. Re-read after each of those reads settles
 * ({@link noteDsRead}); never on a timer.
 */
export function useDsOffline(): boolean {
  const currentUser = useObserver(() => appStore.currentUser);
  const { data } = useQuery({
    queryKey: dsStatusQueryKey,
    queryFn: () => invoke<DsStatus>("ds_status"),
    enabled: !!currentUser,
    staleTime: Infinity,
  });
  return data?.offline ?? false;
}

/** A list or ingest read settled: the core knows again whether the DS answered. */
export function noteDsRead(queryClient: QueryClient): void {
  void queryClient.invalidateQueries({ queryKey: dsStatusQueryKey });
}

/**
 * Try the DS again after an offline read: on resume, a realtime reconnect, or a tap on the
 * notice. Re-reads the conversation lists; one that reaches the DS clears the offline state, and
 * the open conversation then ingests (`ChatView`). Literal keys: this file sits under the query
 * modules that import it.
 */
export async function retryDs(queryClient: QueryClient): Promise<void> {
  await Promise.all([
    queryClient.invalidateQueries({ queryKey: ["groups"] }),
    queryClient.invalidateQueries({ queryKey: ["dm"] }),
  ]);
  noteDsRead(queryClient);
}

/** {@link retryDs}, only while the last read was offline: for events that fire often. */
export function retryDsIfOffline(queryClient: QueryClient): void {
  if (queryClient.getQueryData<DsStatus>(dsStatusQueryKey)?.offline) {
    void retryDs(queryClient);
  }
}

/** The conversation-list reads, which the core serves from its saved copy when offline. */
const isListRead = (key: QueryKey): boolean =>
  (key[0] === "groups" && (key[1] === "with-channels" || key[1] === "user")) ||
  (key[0] === "dm" && key[1] === "channels");

/**
 * Re-read the offline state each time a conversation-list read settles (#2469). A cache
 * subscription, not the queryFns: a queryFn only fetches and returns. Mount once, app-wide.
 */
export function useDsStatusFollowsLists(): void {
  const queryClient = useQueryClient();
  useEffect(
    () =>
      queryClient.getQueryCache().subscribe((event) => {
        if (event.type !== "updated") {
          return;
        }
        if (event.action.type !== "success" && event.action.type !== "error") {
          return;
        }
        if (isListRead(event.query.queryKey)) {
          noteDsRead(queryClient);
        }
      }),
    [queryClient],
  );
}
