import { voiceSession } from "./VoiceSessionManager";
import { appStore } from "../stores/appStore";
import { channelRoomId } from "../utils/secretChannels";
import type { Channel } from "../types";

/**
 * Join a group channel's call (#2557): a deliberate action, never a side effect of opening the
 * channel. The room is the channel id and its keys come from the channel's MLS group; joining tells
 * nobody, and leaves no line in the channel's history. One call per device, so a call this device
 * is already in is left for this one.
 *
 * A secret channel (#2555) is its own MLS group with its own room, so the intent's group (the MLS
 * hint and where call presence is announced) is the channel itself, never the group's room.
 */
export function joinChannelCall(groupId: string, channel: string | Pick<Channel, "id" | "visibility">): void {
  const known =
    typeof channel === "string" ? appStore.channels[groupId]?.find((c) => c.id === channel) : channel;
  const channelId = typeof channel === "string" ? channel : channel.id;
  voiceSession.setIntent({ channelId, groupId: channelRoomId(groupId, known) });
}
