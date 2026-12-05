/* The one status line a DM call stage shows. Pure so it is unit-tested. */

export type CallStageStatus = "connecting" | "ringing" | null;

export interface CallStageInput {
  callMode: boolean;
  voiceKind: string;
  spotlight: boolean;
  hasRemoteParticipant: boolean;
}

/**
 * "Connecting…" while this device joins the call's room, "Ringing…" once it is in and alone, and
 * nothing otherwise. Leaving or idle shows nothing, so a hang-up never leaves "Ringing…" up beside
 * another call message while the room tears down.
 */
export function callStageStatus(input: CallStageInput): CallStageStatus {
  const { callMode, voiceKind, spotlight, hasRemoteParticipant } = input;
  if (!callMode || spotlight || hasRemoteParticipant) {
    return null;
  }
  if (voiceKind === "joining") {
    return "connecting";
  }
  if (voiceKind === "joined") {
    return "ringing";
  }
  return null;
}
