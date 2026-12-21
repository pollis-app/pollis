// Realtime data-channel wire format, the message-relevant subset of desktop's `RealtimeEvent`.

import { HISTORY_TRANSFER_EVENT_KINDS, type HistoryTransferEventKind } from "../historyTransferPrompt.ts";

export type RealtimeEvent =
  | {
      type: "new_message";
      channel_id: string | null;
      conversation_id: string | null;
      sender_id: string;
      sender_username: string | null;
    }
  | {
      type: "edited_message";
      channel_id: string | null;
      conversation_id: string | null;
      message_id: string;
      sender_id: string;
    }
  | {
      type: "deleted_message";
      channel_id: string | null;
      conversation_id: string | null;
      message_id: string;
      deleted_by: string;
    }
  | {
      type: "dm_created";
      conversation_id: string;
    }
  | {
      type: "membership_changed";
      conversation_id?: string | null;
      // A group's room names the group: one of its secret channels may have taken us in (#2581).
      group_id?: string | null;
      kind?: "invite" | "approval" | null;
    }
  | {
      type: "all_mention";
      group_id: string;
      channel_id: string;
      sender_id: string;
      sender_username: string | null;
    }
  | {
      // Published ONLY to the members the message names (#843).
      type: "user_mention";
      group_id: string;
      channel_id: string;
      sender_id: string;
      sender_username: string | null;
    }
  | {
      type: "member_role_changed";
      group_id: string;
    }
  | {
      // A refetch hint (§5.3): no ids (#1506).
      type: "roster_changed";
      conversation_id: string;
      epoch_before: number;
      epoch_after: number;
    }
  | {
      // Carries nothing (#836): the handler re-checks registration itself.
      type: "device_revoked";
    }
  | {
      // DS-only (#1360); ids are advisory. `link_id` marks a QR link request, which needs no typed code.
      type: "enrollment_requested";
      request_id: string;
      new_device_id: string;
      link_id?: string | null;
    }
  | {
      // DS-only (#1431); mutes are re-read over the signed channel.
      type: "channel_mutes_changed";
    }
  | {
      // DS-only (#2003): an alias in `group_id` changed, or (no group) one of our own.
      type: "group_aliases_changed";
      group_id?: string;
    }
  | {
      // DS-only (#1182): the bots of `group_id` changed (a host was added); admins re-read.
      type: "bots_changed";
      group_id: string;
    }
  | {
      // DS-only (#294): the roles of `group_id` or their members changed; re-read them.
      type: "roles_changed";
      group_id: string;
    }
  | {
      // DS-only (#1180): the Discord move of `group_id` changed (progress or state); re-read it.
      type: "discord_move_status";
      group_id: string;
    }
  | {
      // DS-only (#1628): another of this account's devices pushed read cursors; converge.
      type: "read_cursors_changed";
    }
  | {
      // DS-only (#2482): another of this account's devices pushed verification decisions; converge.
      type: "verifications_changed";
    }
  | {
      // DS-only (#2084): `user_id`'s public profile changed; re-read it and what names them.
      type: "profile_changed";
      user_id: string;
    }
  | {
      // #1635, unreliable and re-sent while typing. The wire body is identity-free (#836): the
      // client stamps `user_id`/`username` from the PUBLISHING participant, never from the body.
      type: "typing";
      channel_id: string | null;
      conversation_id: string | null;
      is_typing: boolean;
      user_id: string;
      username: string | null;
    }
  | {
      // DS-only (#1735), content-free: re-read pending requests / transfers on receipt.
      type: "history_transfer";
      transfer_id: string;
      event: HistoryTransferEventKind;
    }
  | {
      // LOCAL, never on the wire: the room reconnected and wake-ups were lost.
      type: "realtime_reconnected";
      room: string;
    };

const KNOWN_TYPES = new Set<RealtimeEvent["type"]>([
  "new_message",
  "edited_message",
  "deleted_message",
  "dm_created",
  "membership_changed",
  "all_mention",
  "user_mention",
  "member_role_changed",
  "roster_changed",
  "device_revoked",
  "enrollment_requested",
  "channel_mutes_changed",
  "group_aliases_changed",
  "bots_changed",
  "roles_changed",
  "discord_move_status",
  "read_cursors_changed",
  "verifications_changed",
  "profile_changed",
  "typing",
  "history_transfer",
]);

const HISTORY_TRANSFER_EVENTS = new Set<HistoryTransferEventKind>(HISTORY_TRANSFER_EVENT_KINDS);

// The DS may spell the id either way; anything else about the packet must be exact.
function decodeHistoryTransfer(raw: Record<string, unknown>): RealtimeEvent | null {
  const id = raw.transfer_id ?? raw.transferId;
  const event = raw.event;
  if (typeof id !== "string" || id.length === 0) {
    return null;
  }
  if (typeof event !== "string" || !HISTORY_TRANSFER_EVENTS.has(event as HistoryTransferEventKind)) {
    return null;
  }
  return { type: "history_transfer", transfer_id: id, event: event as HistoryTransferEventKind };
}

/** Decode a data-channel payload; `null` for anything malformed or unknown. */
export function decodeRealtimeEvent(
  payload: Uint8Array | string,
): RealtimeEvent | null {
  let text: string;
  if (typeof payload === "string") {
    text = payload;
  } else {
    try {
      text = new TextDecoder().decode(payload);
    } catch {
      return null;
    }
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }

  if (typeof parsed !== "object" || parsed === null) {
    return null;
  }
  const type = (parsed as { type?: unknown }).type;
  if (typeof type !== "string" || !KNOWN_TYPES.has(type as RealtimeEvent["type"])) {
    return null;
  }
  if (type === "history_transfer") {
    return decodeHistoryTransfer(parsed as Record<string, unknown>);
  }
  if (type === "roles_changed") {
    const groupId = (parsed as { group_id?: unknown }).group_id;
    return typeof groupId === "string" && groupId.length > 0 ? { type, group_id: groupId } : null;
  }
  if (type === "profile_changed") {
    const userId = (parsed as { user_id?: unknown }).user_id;
    return typeof userId === "string" && userId.length > 0 ? { type, user_id: userId } : null;
  }
  return parsed as RealtimeEvent;
}

/** `enrollment_requested` with a participant is a spoof (DS sends arrive with none); `typing` without one is unattributable. */
export function isTrustedOrigin(event: RealtimeEvent, fromParticipant: boolean): boolean {
  if (event.type === "typing") {
    return fromParticipant;
  }
  if (
    event.type === "enrollment_requested" ||
    event.type === "channel_mutes_changed" ||
    event.type === "group_aliases_changed" ||
    event.type === "bots_changed" ||
    event.type === "roles_changed" ||
    event.type === "discord_move_status" ||
    event.type === "read_cursors_changed" ||
    event.type === "verifications_changed" ||
    event.type === "profile_changed" ||
    event.type === "history_transfer"
  ) {
    return !fromParticipant;
  }
  return true;
}
