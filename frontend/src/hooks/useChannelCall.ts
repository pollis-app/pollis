import { appStore } from "../stores/appStore";
import { voiceChannelId } from "../types/voice-state";
import { userIdFromVoiceIdentity } from "../voice/identity";
import { useVoiceRoomCounts } from "./queries/useVoiceParticipants";

/** The channel a call control belongs to (#2557). */
export interface ChannelCallProps {
  groupId: string;
  channelId: string;
  channelName: string;
}

/**
 * Is a call running in this channel, and is this device in it? Read inside an `observer()`:
 * the local session's roster wins for the call this device is in.
 */
export function useChannelCall(channelId: string): { inThisCall: boolean; count: number } {
  const inThisCall = voiceChannelId(appStore.voiceState) === channelId && appStore.voiceState.kind !== "idle";
  const { data: counts = {} } = useVoiceRoomCounts([channelId]);
  const count = inThisCall
    ? new Set(appStore.voiceParticipants.map((p) => userIdFromVoiceIdentity(p.identity))).size
    : counts[channelId] ?? 0;
  return { inThisCall, count };
}
