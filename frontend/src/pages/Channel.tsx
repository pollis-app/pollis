import React, { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { Bell, BellOff, Lock, Pencil, Pin, Trash2, Users } from "lucide-react";
import { MainContent } from "../components/Layout/MainContent";
import { useRightPanel } from "../components/Layout/RightPanel/useRightPanel";
import { useMutedChannels, useSetChannelMuted, useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { appStore } from "../stores/appStore";
import { observer } from "mobx-react-lite";
import { useMarkConversationRead } from "../hooks/queries/useUnread";
import { ExportArchiveButton } from "../components/Security/ExportArchiveButton";
import { IconButton } from "../components/ui/IconButton";
import { ConversationHeader } from "../components/Layout/ConversationHeader";
import { MoveJoinPrompt } from "../components/Move/MoveJoinPrompt";
import { ChannelCallBar } from "../components/Voice/ChannelCallBar";
import { StartChannelCallButton } from "../components/Voice/StartChannelCallButton";
import { isSecretChannel } from "../utils/secretChannels";

export const ChannelPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { groupId, channelId } = useParams({ from: "/groups/$groupId/channels/$channelId" });
  const setSelectedChannelId = appStore.setSelectedChannelId;
  const setSelectedGroupId = appStore.setSelectedGroupId;
  const { mutate: markConversationRead } = useMarkConversationRead(appStore.currentUser?.id ?? null);
  const pendingDeleteChannelId = appStore.pendingDeleteChannelId;
  const setPendingDeleteChannelId = appStore.setPendingDeleteChannelId;
  const { togglePins } = useRightPanel();

  useEffect(() => {
    // The group drives the typing room id, and setting it nulls channelId, so set it first.
    if (appStore.selectedGroupId !== groupId) {
      setSelectedGroupId(groupId);
    }
    setSelectedChannelId(channelId);
    // Clear on any nav path, with a durable cursor (#844).
    markConversationRead(channelId);
    return () => { setSelectedChannelId(null); };
  }, [groupId, channelId, setSelectedGroupId, setSelectedChannelId, markConversationRead]);

  useEffect(() => {
    return () => { setPendingDeleteChannelId(null); };
  }, [channelId, setPendingDeleteChannelId]);

  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const group = groupsWithChannels?.find((g) => g.id === groupId);
  const channel = group?.channels.find((c) => c.id === channelId);
  const isAdmin = group?.current_user_role === "admin";
  const { data: mutedChannels } = useMutedChannels();
  const setChannelMuted = useSetChannelMuted();
  const isMuted = mutedChannels?.has(channelId) ?? false;
  const muteLabel = isMuted ? t("channel.unmuteLabel") : t("channel.muteLabel");

  const title = channel ? channel.name : t("channel.fallbackTitle");
  const secret = !!channel && isSecretChannel(channel);

  return (
    <div className="flex flex-col h-full">
      <ConversationHeader
        title={
          secret ? (
            <span className="inline-flex items-center gap-1.5 max-w-full">
              <Lock size={12} className="shrink-0" aria-label={t("secret.lockLabel")} data-testid="channel-header-secret" />
              <span className="truncate">{title}</span>
            </span>
          ) : (
            title
          )
        }
      >
        {/* Any channel can host a call (#2557); starting one is a deliberate click. */}
        <StartChannelCallButton groupId={groupId} channelId={channelId} channelName={title} />
        <ExportArchiveButton
          key={channelId}
          conversationId={channelId}
          fileStem={`pollis-${channel?.name ?? channelId}`}
          variant="icon"
          testId="channel-export-trigger"
        />
        {/* Per-channel mute (#1431): silences this channel's pushes and
            notifications on every device of the account, except a direct
            @mention. Optimistic, and disabled while the write is in flight. */}
        <IconButton
          data-testid="channel-mute-toggle"
          data-muted={isMuted ? "true" : "false"}
          onClick={() => setChannelMuted.mutate({ channelId, muted: !isMuted })}
          disabled={setChannelMuted.isPending}
          aria-pressed={isMuted}
          aria-label={muteLabel}
          title={`${muteLabel}. ${t("channel.muteDescription")}`}
          className="flex-shrink-0"
        >
          {isMuted ? <BellOff size={14} aria-hidden="true" /> : <Bell size={14} aria-hidden="true" />}
        </IconButton>
        {/* A secret channel's own people (#2555): who is in it, add someone, leave. */}
        {secret && (
          <IconButton
            data-testid="secret-channel-members-trigger"
            activateOn="press"
            onClick={() => navigate({ to: "/groups/$groupId/channels/$channelId/members", params: { groupId, channelId } })}
            aria-label={t("secret.members.trigger")}
            title={t("secret.members.trigger")}
            className="flex-shrink-0"
          >
            <Users size={14} aria-hidden="true" />
          </IconButton>
        )}
        <IconButton
          data-testid="channel-pins-trigger"
          activateOn="press"
          onClick={togglePins}
          aria-label={t("channel.pinsLabel")}
          title={t("channel.pinsLabel")}
          className="flex-shrink-0"
        >
          <Pin size={14} aria-hidden="true" />
        </IconButton>
        {isAdmin && channel && pendingDeleteChannelId !== channelId && (
          <>
            <IconButton
              data-testid="rename-channel-trigger"
              activateOn="press"
              onClick={() => navigate({ to: "/groups/$groupId/channels/$channelId/rename", params: { groupId, channelId } })}
              aria-label={t("channel.renameLabel")}
              className="flex-shrink-0"
            >
              <Pencil size={14} aria-hidden="true" />
            </IconButton>
            <IconButton
              destructive
              data-testid="delete-channel-trigger"
              onClick={() => setPendingDeleteChannelId(channelId)}
              aria-label={t("channel.deleteLabel")}
              className="flex-shrink-0"
            >
              <Trash2 size={14} aria-hidden="true" />
            </IconButton>
          </>
        )}
      </ConversationHeader>
      {/* The channel's call, while one runs: who is in it, and Join or Return / Leave. */}
      <ChannelCallBar groupId={groupId} channelId={channelId} channelName={title} />
      {/* A group that moved from Discord (#1180): claim your old messages. */}
      <MoveJoinPrompt key={groupId} groupId={groupId} channelId={channelId} />
      <div className="flex-1 overflow-hidden flex flex-col min-h-0">
        <MainContent />
      </div>
    </div>
  );
});
