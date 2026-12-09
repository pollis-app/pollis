// Join links reaching the app (#2401). The OS hands the app `pollis://join/<host>#<secret>`
// (the root layout passes every opened URL here); the core checks it (`parse_join_link`) and a
// good one waits in `joinLinkStore`. Anything else is ignored here.

import { joinLinkStore, type JoinLinkInfo } from "../stores/joinLinkStore.ts";

const APP_LINK_PREFIX = "pollis://join/";

/** True for something shaped like a join app link; the core decides whether it is one. */
export function isJoinAppLink(url: string | null | undefined): url is string {
  return !!url && url.trim().slice(0, APP_LINK_PREFIX.length).toLowerCase() === APP_LINK_PREFIX;
}

/**
 * Keep `url` as the pending join link if the core accepts it. `parse` is the bridge's
 * `parse_join_link`. Resolves to true when one was kept.
 */
export async function receiveJoinLink(
  url: string | null | undefined,
  parse: (link: string) => Promise<JoinLinkInfo>,
): Promise<boolean> {
  if (!isJoinAppLink(url)) {
    return false;
  }
  const link = url.trim();
  try {
    joinLinkStore.receive({ link, info: await parse(link) });
    return true;
  } catch (e) {
    console.warn("[join-link] ignored an app link that is not a join link:", e);
    return false;
  }
}
