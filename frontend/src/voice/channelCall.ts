import { voiceSession } from "./VoiceSessionManager";

/**
 * Join a group channel's call (#2557): a deliberate action, never a side effect of opening the
 * channel. The room is the channel id and its keys come from the group's MLS state; joining tells
 * nobody, and leaves no line in the channel's history. One call per device, so a call this device
 * is already in is left for this one.
 */
export function joinChannelCall(groupId: string, channelId: string): void {
  voiceSession.setIntent({ channelId, groupId });
}
