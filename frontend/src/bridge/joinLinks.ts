/** Join, invite and Discord result links the desktop app was opened with (#2401, #2545), over `src-tauri/src/join_links.rs`. */

import { invoke, subscribe } from "./invoke";
import { hasTauri } from "./runtime";

/** What a join link names, before joining (`parse_join_link`). */
interface JoinLinkInfo {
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

/** Subscribe to "a join link arrived". */
export function onJoinLinkReceived(cb: () => void): () => void {
  if (!hasTauri()) {
    return () => {};
  }
  return subscribe("join-link:received", () => cb());
}

/** The token of the `pollis://invite/<token>` link waiting in the shell, once; `null` when none is. */
export async function takeInviteLink(): Promise<string | null> {
  if (!hasTauri()) {
    return null;
  }
  return (await invoke<string | null>("take_invite_link")) ?? null;
}

/** Subscribe to "an invite link arrived". */
export function onInviteLinkReceived(cb: () => void): () => void {
  if (!hasTauri()) {
    return () => {};
  }
  return subscribe("invite-link:received", () => cb());
}

/** The Discord result link (`pollis://discord-move?…`, `pollis://discord-claim?n=…`) waiting in the shell, once (#2545); `null` when none is. */
export async function takeDiscordLink(): Promise<string | null> {
  if (!hasTauri()) {
    return null;
  }
  return (await invoke<string | null>("take_discord_link")) ?? null;
}

/** Subscribe to "a Discord result link arrived". */
export function onDiscordLinkReceived(cb: () => void): () => void {
  if (!hasTauri()) {
    return () => {};
  }
  return subscribe("discord-link:received", () => cb());
}
