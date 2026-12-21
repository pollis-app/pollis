// Moving a group off Discord (#1180): Bring in history, the move's progress, and the imported
// authors a member list shows. Mirrors pollis-core's `move_sources`, `discord_move_*`,
// `imported_authors` and `assign_imported_author` (docs/discord-move.md is the contract).

import type { OriginAvatar } from "../utils/messageOrigin";

/** A place history can be brought in from. `live`: Pollis runs it (Discord); `file`: an export read on this device. */
export interface MoveSource {
  id: "discord" | "slack" | "telegram" | "matrix";
  kind: "live" | "file";
}

/** What becomes of one Discord channel. */
type MoveChannelProposal =
  | { action: "merge"; pollis_channel_id: string }
  | { action: "create" }
  | { action: "skip" };

type MoveChannelAction = MoveChannelProposal["action"];

export interface MovePreviewChannel {
  discord_id: string;
  name: string;
  /** `pollis_api::channel_slug` of the name: what it matched an existing channel on. */
  slug: string;
  category: string | null;
  /** Hidden from some people on Discord; every member of the Pollis group would see it. */
  private: boolean;
  proposed: MoveChannelProposal;
}

export interface MovePreview {
  server: { id: string; name: string };
  /** Set when the group's retention would remove some imported history. */
  retention_warning: string | null;
  channels: MovePreviewChannel[];
}

/** One row of `discord_move_configure`'s mapping. */
export interface MoveMappingEntry {
  discord_id: string;
  action: MoveChannelAction;
  pollis_channel_id?: string;
}

type MoveState = "none" | "linking" | "review" | "copying" | "live" | "finished";

interface MoveCount {
  done: number;
  /** Null while it is not known yet. */
  total: number | null;
}

export interface MoveStatus {
  state: MoveState;
  server_name: string | null;
  server_id: string | null;
  channels: { done: number; total: number };
  messages: MoveCount;
  files: MoveCount;
  eta_seconds: number | null;
  people: { moved: number; total: number };
  /** The bot pinned the group's invite in Discord. */
  invite_pinned: boolean;
  /** The choice made at Finish move; null before it. */
  lock_channels: boolean | null;
  /**
   * Why Discord's approval didn't go through, while `linking` (#2545); null when it hasn't failed.
   * `discord_move_complete` answers it with the matching error. Absent from an older DS.
   */
  link_error?: "access_denied" | "not_allowed" | "server_taken" | "expired" | "busy" | "failed" | null;
}

/** Someone whose messages were brought in, as the member list shows them. */
export interface ImportedAuthor {
  source: MoveSource["id"];
  external_id: string;
  display_name: string;
  message_count: number;
  /** The member holding their messages, by claim or assignment. */
  claimed_by: string | null;
  assigned_by_admin: boolean;
  /** The account was deleted at the source ("Deleted User"). */
  deleted: boolean;
  /** Their picture in the Discord server, stored in Pollis (#1180). Absent: none. */
  avatar?: OriginAvatar | null;
}
