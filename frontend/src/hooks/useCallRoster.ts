import { appStore } from "../stores/appStore";
import { useVoiceParticipants } from "./queries/useVoiceParticipants";
import { useGroupAliases } from "./queries/useGroupAliases";
import { aliasAvatar, aliasName } from "../utils/groupAlias";
import { isMuted, isSpeaking } from "../voice/participantAudio";
import { userIdFromVoiceIdentity } from "../voice/identity";
import { voiceChannelId } from "../types/voice-state";

/** One person in a channel's call, named as the channel's group shows them (#2003). */
export interface CallRosterRow {
  userId: string;
  name: string;
  avatarKey: string | null;
  speaking: boolean;
  muted: boolean;
  sharing: boolean;
}

/**
 * Who is in a channel's call, one row per user (a user on two devices is one row). The local
 * session's live state wins over the fetched roster for the call this device is in; `enabled`
 * false (the room count says the call is empty) costs no fetch. Read inside an `observer()`.
 */
export function useCallRoster(channelId: string, groupId: string, enabled: boolean): CallRosterRow[] {
  const { voiceState, voiceParticipants } = appStore;
  const inThisRoom = voiceChannelId(voiceState) === channelId && voiceState.kind !== "idle";
  const { data: roster = [] } = useVoiceParticipants(enabled && !inThisRoom ? channelId : null);
  const aliases = useGroupAliases(groupId);

  const rows = new Map<string, CallRosterRow>();
  if (inThisRoom) {
    for (const p of voiceParticipants) {
      const userId = userIdFromVoiceIdentity(p.identity);
      const prev = rows.get(userId);
      rows.set(userId, {
        userId,
        name: aliasName(aliases, userId, p.name),
        avatarKey: aliasAvatar(aliases, userId, p.avatarKey) ?? null,
        speaking: (prev?.speaking ?? false) || isSpeaking(p.audio),
        muted: prev ? prev.muted && isMuted(p.audio) : isMuted(p.audio),
        sharing: (prev?.sharing ?? false) || p.video.kind === "screenshare",
      });
    }
  } else {
    for (const p of roster) {
      const userId = userIdFromVoiceIdentity(p.identity);
      if (!rows.has(userId)) {
        rows.set(userId, {
          userId,
          name: aliasName(aliases, userId, p.name),
          avatarKey: aliasAvatar(aliases, userId, p.avatar_url) ?? null,
          speaking: false,
          muted: false,
          sharing: false,
        });
      }
    }
  }
  return Array.from(rows.values());
}
