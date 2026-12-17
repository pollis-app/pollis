import type { ReceivedJoinLink } from "../bridge/joinLinks.ts";
import { joinLinkStore } from "../stores/joinLinkStore.ts";
import { inviteLinkStore } from "../stores/inviteLinkStore.ts";
import { discordLinkStore } from "../stores/discordLinkStore.ts";

/** Pull links of one kind from the shell: the one the app was launched with, then each later one. */
function installIntake<T>(
  take: () => Promise<T | null>,
  onReceived: (cb: () => void) => () => void,
  keep: (link: T) => void,
  label: string,
): () => void {
  const pull = () => {
    void take()
      .then((link) => {
        if (link) {
          keep(link);
        }
      })
      .catch((e) => console.warn(`[${label}] take failed:`, e));
  };
  const unsubscribe = onReceived(pull);
  pull();
  return unsubscribe;
}

/**
 * Move join links from the shell into `joinLinkStore` (#2401): the one the app was launched with,
 * then each one opened while it runs. `take` and `onReceived` are the bridge's `takeJoinLink` and
 * `onJoinLinkReceived`. Returns the unsubscribe.
 */
export function installJoinLinkIntake(
  take: () => Promise<ReceivedJoinLink | null>,
  onReceived: (cb: () => void) => () => void,
): () => void {
  return installIntake(take, onReceived, (link) => joinLinkStore.receive(link), "join-link");
}

/**
 * Move invite-link tokens from the shell into `inviteLinkStore`, the same way. Returns the
 * unsubscribe.
 */
export function installInviteLinkIntake(
  take: () => Promise<string | null>,
  onReceived: (cb: () => void) => () => void,
): () => void {
  return installIntake(take, onReceived, (token) => inviteLinkStore.receive(token), "invite-link");
}

/**
 * Move Discord result links (#2545) from the shell into `discordLinkStore`, the same way. Returns
 * the unsubscribe.
 */
export function installDiscordLinkIntake(
  take: () => Promise<string | null>,
  onReceived: (cb: () => void) => () => void,
): () => void {
  return installIntake(take, onReceived, (url) => discordLinkStore.receive(url), "discord-link");
}
