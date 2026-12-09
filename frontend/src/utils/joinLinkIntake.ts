import type { ReceivedJoinLink } from "../bridge/joinLinks.ts";
import { joinLinkStore } from "../stores/joinLinkStore.ts";

/**
 * Move join links from the shell into `joinLinkStore` (#2401): the one the app was launched with,
 * then each one opened while it runs. `take` and `onReceived` are the bridge's `takeJoinLink` and
 * `onJoinLinkReceived`. Returns the unsubscribe.
 */
export function installJoinLinkIntake(
  take: () => Promise<ReceivedJoinLink | null>,
  onReceived: (cb: () => void) => () => void,
): () => void {
  const pull = () => {
    void take()
      .then((link) => {
        if (link) {
          joinLinkStore.receive(link);
        }
      })
      .catch((e) => console.warn("[join-link] take failed:", e));
  };
  const unsubscribe = onReceived(pull);
  pull();
  return unsubscribe;
}
