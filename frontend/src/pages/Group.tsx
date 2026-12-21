import React, { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { useGroupAliases } from "../hooks/queries/useGroupAliases";
import { isMoved, useDiscordMoveStatus } from "../hooks/queries/useDiscordMove";
import { BellOff, Bot, EyeOff, Hash, History, Lock, Plus, Tag, Users, UserPlus, UserCheck, Inbox, LogOut, Pencil, Smile } from "lucide-react";
import { TerminalMenu, type TerminalMenuItem } from "../components/ui/TerminalMenu";
import { BackMenu } from "../components/ui/BackMenu";
import { appStore } from "../stores/appStore";
import { observer } from "mobx-react-lite";
import { useUserGroupsWithChannels, useGroupJoinRequests, useMutedChannels } from "../hooks/queries/useGroups";
import { LastMessagePreview } from "../components/Message/LastMessagePreview";
import { useLastMessages } from "../hooks/queries/useMessages";
import { useVoiceRoomCounts } from "../hooks/queries/useVoiceParticipants";
import { isSecretChannel } from "../utils/secretChannels";

export const GroupPage: React.FC = observer(() => {
  const { t } = useTranslation("channels");
  const navigate = useNavigate();
  const { groupId } = useParams({ from: "/groups/$groupId" });
  const aliases = useGroupAliases(groupId);
  const { setSelectedGroupId, setSelectedChannelId, markRead, unreadCounts } = appStore;

  const { data: groupsWithChannels, isLoading } = useUserGroupsWithChannels();
  const group = groupsWithChannels?.find((g) => g.id === groupId);
  const isAdmin = group?.current_user_role === 'admin';
  // A group moved from Discord (#1180): any member may claim their messages there (#2465).
  const { data: moveStatus } = useDiscordMoveStatus(group ? groupId : null);
  const moved = isMoved(moveStatus);
  const { data: mutedChannels } = useMutedChannels();

  // One channel kind (#2557): every channel has messages, and any may have a call running.
  const channelIds = useMemo(() => (group?.channels ?? []).map((ch) => ch.id), [group]);
  const { data: callCounts = {} } = useVoiceRoomCounts(channelIds);
  const { data: joinRequests = [] } = useGroupJoinRequests(isAdmin ? groupId : null);

  // One batched preview fetch (#874); above the early returns since it's a hook.
  const { data: lastMessages = {}, isLoading: previewsLoading } =
    useLastMessages(channelIds);

  if (isLoading) {
    return (
      <TerminalMenu
        items={[{ id: "__loading__", label: t("common:states.loading"), disabled: true }]}
      />
    );
  }

  if (!group) {
    return (
      <BackMenu
        items={[{ id: "__not-found__", label: t("group.notFound"), disabled: true }]}
        onBack={() => navigate({ to: "/groups" })}
      />
    );
  }

  const channels = group.channels ?? [];
  const hiddenSecret = isAdmin ? group.hidden_secret_channels.length : 0;

  const channelItems: TerminalMenuItem[] = channels.map((ch) => ({
    id: ch.id,
    label: ch.name,
    // A secret channel (#2555) wears a lock in place of the hash, as in Slack.
    icon: isSecretChannel(ch) ? (
      <Lock size={14} aria-label={t("secret.lockLabel")} data-testid={`channel-option-secret-${ch.id}`} />
    ) : (
      <Hash size={14} />
    ),
    // A running call shows in place of the preview; opening the channel still joins nothing.
    description:
      (callCounts[ch.id] ?? 0) > 0 ? (
        <span className="text-accent" data-testid={`channel-option-call-${ch.id}`}>
          {t("group.inCall", { count: callCounts[ch.id] })}
        </span>
      ) : (
        <LastMessagePreview message={lastMessages[ch.id]} isLoading={previewsLoading} aliases={aliases} />
      ),
    action: () => {
      setSelectedChannelId(ch.id);
      markRead(ch.id);
      navigate({ to: "/groups/$groupId/channels/$channelId", params: { groupId, channelId: ch.id } });
    },
    badge: unreadCounts[ch.id] ?? 0,
    testId: `channel-option-${ch.id}`,
    // Opening a channel joins nothing, so it opens on press (#1529).
    activateOn: "press" as const,
    // Muted (#1431): dimmed plus a bell-off mark, not colour alone.
    ...(mutedChannels?.has(ch.id)
      ? {
        type: "system" as const,
        trailingIndicator: (
          <span title={t("channel.mutedHint")} aria-label={t("channel.mutedHint")} className="text-muted">
            <BellOff size={12} />
          </span>
        ),
      }
      : {}),
  }));

  const items: TerminalMenuItem[] = [
    ...channelItems,
    { id: "__sep__", label: "", type: "separator" as const },
    {
      id: "members",
      label: t("group.members"),
      icon: <Users size={14} />,
      action: () => navigate({ to: "/groups/$groupId/members", params: { groupId } }),
      type: "system" as const,
      testId: "menu-item-members",
      activateOn: "press" as const,
    },
    // Members, invite, new channel, join requests, emoji, then the group's own
    // settings: the order mobile's group menu and Group settings use (#2086).
    ...(isAdmin ? [
      {
        id: "invite-member",
        label: t("group.inviteMember"),
        icon: <UserPlus size={14} />,
        action: () => navigate({ to: "/groups/$groupId/invite", params: { groupId } }),
        type: "system" as const,
        testId: "menu-item-invite-member",
        activateOn: "press" as const,
      },
      {
        id: "join-requests",
        label: t("group.joinRequests"),
        icon: <Inbox size={14} />,
        action: () => navigate({ to: "/groups/$groupId/join-requests", params: { groupId } }),
        badge: joinRequests.length > 0 ? joinRequests.length : undefined,
        type: "system" as const,
        testId: "menu-item-join-requests",
        activateOn: "press" as const,
      },
    ] : []),
    // Anyone in the group may make a secret channel (#2555); only an admin a public one.
    {
      id: "create-channel",
      label: t("group.newChannel"),
      icon: <Plus size={14} />,
      action: () => {
        setSelectedGroupId(group.id);
        // The group's own "+": the uncategorised block (#2031).
        appStore.setNewChannelCategoryId(null);
        navigate({ to: "/groups/$groupId/channels/new", params: { groupId } });
      },
      type: "system" as const,
      testId: "menu-item-create-channel",
      activateOn: "press" as const,
    },
    // Any member may claim their Discord messages (#2465) in a group that moved from Discord (#1180).
    ...(moved ? [{
      id: "discord-claims",
      label: t("chat:discordClaim.menuRow"),
      icon: <UserCheck size={14} />,
      action: () => navigate({ to: "/groups/$groupId/discord-claims", params: { groupId }, search: {} }),
      type: "system" as const,
      testId: "menu-item-discord-claims",
      activateOn: "press" as const,
    }] : []),
    // Any member may add emoji (#848), so outside the admin block.
    {
      id: "group-emoji",
      label: t("group.customEmoji"),
      icon: <Smile size={14} />,
      action: () => navigate({ to: "/groups/$groupId/emoji", params: { groupId } }),
      type: "system" as const,
      testId: "menu-item-group-emoji",
      activateOn: "press" as const,
    },
    ...(isAdmin ? [
      {
        id: "rename-group",
        label: t("group.rename"),
        icon: <Pencil size={14} />,
        action: () => navigate({ to: "/groups/$groupId/rename", params: { groupId } }),
        type: "system" as const,
        testId: "menu-item-rename-group",
        activateOn: "press" as const,
      },
      // Roles (#294): the built-in Admin role, and groups of members admins name, for mentions and secret channels.
      {
        id: "roles",
        label: t("group.roles"),
        icon: <Tag size={14} />,
        action: () => navigate({ to: "/groups/$groupId/roles", params: { groupId } }),
        type: "system" as const,
        testId: "menu-item-roles",
        activateOn: "press" as const,
      },
      // Bots (#1182): admins create and manage them.
      {
        id: "bots",
        label: t("group.bots"),
        icon: <Bot size={14} />,
        action: () => navigate({ to: "/groups/$groupId/bots", params: { groupId } }),
        type: "system" as const,
        testId: "menu-item-bots",
        activateOn: "press" as const,
      },
      // Moving a group (#1180): Discord, Slack, Telegram and Matrix history, beside Bots.
      {
        id: "bring-in-history",
        label: t("import:move.menuRow"),
        icon: <History size={14} />,
        action: () => navigate({ to: "/groups/$groupId/history", params: { groupId } }),
        type: "system" as const,
        testId: "menu-item-bring-in-history",
        activateOn: "press" as const,
      },
    ] : []),
    // Secret channels an admin is not in (#2555): only how many, and a way to delete one.
    ...(hiddenSecret > 0 ? [{
      id: "secret-channels",
      label: t("secret.admin.menuRow"),
      icon: <EyeOff size={14} />,
      description: t("secret.admin.count", { count: hiddenSecret }),
      action: () => navigate({ to: "/groups/$groupId/secret-channels", params: { groupId } }),
      type: "system" as const,
      testId: "menu-item-secret-channels",
      activateOn: "press" as const,
    }] : []),
    {
      id: "leave-group",
      label: t("group.leave"),
      icon: <LogOut size={14} />,
      action: () => navigate({ to: "/groups/$groupId/leave", params: { groupId } }),
      type: "system" as const,
      testId: "menu-item-leave-group",
    },
  ];

  return <BackMenu items={items} onBack={() => navigate({ to: "/groups" })} />;
});
