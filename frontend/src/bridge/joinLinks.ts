/** Join links the desktop app was opened with (#2401), over `src-tauri/src/join_links.rs`. */

import { invoke, listen } from "./invoke";
import { hasTauri } from "./runtime";

/** What a join link names, before joining (`parse_join_link`). */
export interface JoinLinkInfo {
  /** The server's address, `https://host[:port]`. */
  url: string;
  /** The link carries a sign-up pass (an invite). */
  invite: boolean;
  /** The link pins the server's certificate. */
  cert_pinned: boolean;
}

/** A join link the app was opened with. */
export interface ReceivedJoinLink {
  link: string;
  info: JoinLinkInfo;
}

/** The join link waiting in the shell, once; `null` when none is. */
export async function takeJoinLink(): Promise<ReceivedJoinLink | null> {
  if (!hasTauri()) {
    return null;
  }
  return (await invoke<ReceivedJoinLink | null>("take_join_link")) ?? null;
}

/** Subscribe to "a join link arrived"; guards an unsubscribe racing `listen()`. */
export function onJoinLinkReceived(cb: () => void): () => void {
  if (!hasTauri()) {
    return () => {};
  }
  let unlisten: (() => void) | null = null;
  let cancelled = false;
  void listen("join-link:received", () => cb()).then((u) => {
    if (cancelled) {
      u();
    } else {
      unlisten = u;
    }
  });
  return () => {
    cancelled = true;
    if (unlisten) {
      unlisten();
    }
  };
}
