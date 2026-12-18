import React, { useEffect } from "react";
import { useNavigate, useParams } from "@tanstack/react-router";
import { MessageSquare } from "lucide-react";
import { observer } from "mobx-react-lite";
import { useTranslation } from "react-i18next";
import { appStore } from "../stores/appStore";
import { useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { VoiceStage } from "../components/Voice/stage/VoiceStage";
import { useVoiceParticipants } from "../hooks/queries/useVoiceParticipants";
import { IconButton } from "../components/ui/IconButton";
import type { VoiceParticipant } from "../types";
import { warmVoiceChannel } from "../utils/voiceWarmup";
import { joinChannelCall } from "../voice/channelCall";
import { voiceSession } from "../voice";

/**
 * A channel's call (#2557): every channel holds text and, on desktop, can host a call. This is
 * the call's stage; the channel's messages are one click away, and the channel's admin actions
 * live with its messages. Arriving here never joins: Join is the deliberate action.
 */
export const VoiceChannelPage: React.FC = observer(() => {
  const { t } = useTranslation("voice");
  const navigate = useNavigate();
  const { groupId, channelId } = useParams({ from: "/groups/$groupId/voice/$channelId" });
  const { voiceState } = appStore;
  const activeVoiceChannelId = voiceState.kind === "idle" ? null : voiceState.channelId;

  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const group = groupsWithChannels?.find((g) => g.id === groupId);
  const channel = group?.channels.find((c) => c.id === channelId);
  const channelName = channel?.name ?? "general";

  const isInCall = activeVoiceChannelId === channelId;
  const { data: observerParticipants = [] } = useVoiceParticipants(isInCall ? null : channelId);

  // #176: arriving at the stage is intent to join; pre-warm the connection.
  useEffect(() => {
    if (!isInCall) {
      warmVoiceChannel(channelId);
    }
  }, [channelId, isInCall]);

  const openMessages = () =>
    navigate({ to: "/groups/$groupId/channels/$channelId", params: { groupId, channelId } });

  const headerActions = (
    <IconButton
      data-testid="voice-stage-messages"
      activateOn="press"
      onClick={openMessages}
      aria-label={t("channelCall.messages")}
      title={t("channelCall.messages")}
      className="flex-shrink-0"
    >
      <MessageSquare size={14} aria-hidden="true" />
    </IconButton>
  );

  return (
    <VoiceStage
      channelName={channelName}
      isInCall={isInCall}
      observerParticipants={observerParticipants.map((p): VoiceParticipant => ({
        identity: p.identity,
        name: p.name,
        avatarKey: p.avatar_url ?? null,
        audio: { kind: 'idle' },
        video: { kind: 'none' },
        isLocal: false,
      }))}
      onJoin={() => joinChannelCall(groupId, channelId)}
      onLeave={() => voiceSession.leave()}
      onBack={openMessages}
      onOpenSettings={() => navigate({ to: "/voice-settings" })}
      headerActions={headerActions}
    />
  );
});
