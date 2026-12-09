import { useEffect } from "react";
import { useQuery, useQueryClient, type QueryClient, type QueryKey } from "@tanstack/react-query";
import { useObserver } from "mobx-react-lite";
import { invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import { groupQueryKeys } from "./useGroups";
import { lastMessageQueryKeys, messageQueryKeys, resetIngestDebounce } from "./useMessages";

/** Mirror of `pollis_core::commands::offline::DsStatus` (#2469). */
export type DsStatus = { offline: boolean };

export const dsStatusQueryKey = ["ds-status"] as const;

/**
 * Whether the last conversation-list or message read could not reach the Delivery Service, so
 * what is on screen came from this device's store (#2469). Re-read after each of those reads
 * settles ({@link noteDsRead}); never on a timer.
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
 * Try the DS again after an offline read (#2469): the network came back, the window regained
 * focus, realtime reconnected, or the user asked. Re-reads the conversation lists and lets the
 * open conversation ingest at once; whichever reaches the DS clears the offline state.
 */
export async function retryDs(queryClient: QueryClient): Promise<void> {
  resetIngestDebounce();
  await Promise.all([
    queryClient.invalidateQueries({ queryKey: groupQueryKeys.all }),
    queryClient.invalidateQueries({ queryKey: ["dm-conversations"] }),
    queryClient.invalidateQueries({ queryKey: messageQueryKeys.all }),
    queryClient.invalidateQueries({ queryKey: lastMessageQueryKeys.all }),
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
  key[0] === "dm-conversations";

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
