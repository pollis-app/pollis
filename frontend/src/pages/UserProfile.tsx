import React from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams } from "@tanstack/react-router";
import { ArrowLeft, MessageCircle, Ban, Flag, Bot } from "lucide-react";
import { PageShell } from "../components/Layout/PageShell";
import { PresenceAvatar } from "../components/ui/PresenceAvatar";
import { TerminalMenu, type TerminalMenuItem } from "../components/ui/TerminalMenu";
import { useOtherUserProfile } from "../hooks/queries/useUserProfile";
import { AccountKeyAuditLine } from "../components/Security/AccountKeyAuditLine";
import { accountKeyDisplayStatus } from "../components/Security/accountKeyAuditStatus";
import { useBlockUser, usePeerAuditAccountKey } from "../hooks/queries";
import { useCreateOrGetDMConversation } from "../hooks/queries/useMessages";
import { appStore } from "../stores/appStore";
import { observer } from "mobx-react-lite";
import { useGroupAliases } from "../hooks/queries/useGroupAliases";
import { useGroupMembers, useUserGroupsWithChannels } from "../hooks/queries/useGroups";
import { BotBadge } from "../components/ui/BotBadge";
import { isBotUser } from "../utils/bots";
import { AppMark } from "../components/Bots/AppMark";
import { useGroupApps } from "../hooks/queries/useBotApps";
import { checkReasonText } from "../utils/checkReason";
import { MemberRolesSection } from "../components/Roles/MemberRolesSection";
import { memberName } from "../utils/secretChannels";

export const UserProfilePage: React.FC = observer(() => {
  const { t } = useTranslation("dms");
  const navigate = useNavigate();
  // `/user/$userId`, or `/groups/$groupId/members/$userId` for the group's view of them (#2003).
  const { userId, groupId } = useParams({ strict: false }) as { userId: string; groupId?: string };
  const alias = useGroupAliases(groupId ?? null).get(userId);
  const currentUser = appStore.currentUser;

  const { data: profile, isLoading } = useOtherUserProfile(userId);
  const peerAudit = usePeerAuditAccountKey(userId);
  const blockMutation = useBlockUser();
  const dmMutation = useCreateOrGetDMConversation();

  const isSelf = currentUser?.id === userId;

  // A bot (#1182): no DMs, and in its group the admins may manage it from here.
  const { data: groupMembers = [] } = useGroupMembers(groupId ?? null);
  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const group = groupId ? groupsWithChannels?.find((g) => g.id === groupId) : undefined;
  const member = groupMembers.find((m) => m.user_id === userId);
  const isBot = isBotUser(member) || isBotUser(profile);
  const mayManageBot = isBot && !!groupId && group?.current_user_role === "admin";
  // #2005: the bot's approved App, for its "Development build" and egress marks.
  const { data: groupApps = [] } = useGroupApps(isBot ? groupId : null);
  const botApp = groupApps.find((a) => a.botUserId === userId);

  const handleBlock = async () => {
    try {
      await blockMutation.mutateAsync(userId);
      navigate({ to: "/dms" });
    } catch (err) {
      console.error("Failed to block user:", err);
    }
  };

  const handleDM = async () => {
    if (!profile?.username) {
      return;
    }
    try {
      const channel = await dmMutation.mutateAsync(profile.username);
      navigate({ to: "/dms/$conversationId", params: { conversationId: channel.id } });
    } catch (err) {
      console.error("Failed to start DM:", err);
    }
  };

  const shownName = alias?.display_name || profile?.preferred_name;
  const headlineName =
    shownName
    || (profile?.username ? `@${profile.username}` : t("profile.fallbackName"));
  const title =
    shownName
    || (profile?.username ? `@${profile.username}` : t("profile.fallbackTitle"));
  const back = () =>
    groupId
      ? navigate({ to: "/groups/$groupId/members", params: { groupId } })
      : navigate({ to: "/dms" });

  const backItem: TerminalMenuItem = {
    id: "back",
    label: t("common:actions.goBack"),
    icon: <ArrowLeft size={14} className="rtl-mirror" />,
    action: back,
    type: "system",
    testId: "user-profile-back",
    activateOn: "press",
  };

  const items: TerminalMenuItem[] = !profile || isSelf
    ? [
        backItem,
      ]
    : [
        ...(mayManageBot && groupId
          ? [
              {
                id: "manage-bot",
                label: t("channels:bots.manage"),
                icon: <Bot size={14} />,
                action: () =>
                  navigate({ to: "/groups/$groupId/bots/$botId", params: { groupId, botId: userId } }),
                testId: "user-profile-manage-bot",
              },
            ]
          : []),
        ...(isBot
          ? []
          : [
              {
                id: "send-message",
                label: t("profile.sendMessage"),
                icon: <MessageCircle size={14} />,
                action: handleDM,
                disabled: dmMutation.isPending,
                testId: "user-profile-dm",
              },
            ]),
        {
          id: "block",
          label: t("profile.block"),
          icon: <Ban size={14} />,
          action: handleBlock,
          disabled: blockMutation.isPending,
          type: "system",
          testId: "user-profile-block",
        },
        {
          id: "report",
          label: t("profile.report"),
          icon: <Flag size={14} />,
          action: () => navigate({ to: "/report/$userId", params: { userId } }),
          type: "system",
          testId: "user-profile-report",
        },
        { id: "__sep__", label: "", type: "separator" },
        backItem,
      ];

  return (
    <PageShell title={title} scrollable>
      <div data-testid="user-profile-page" className="flex justify-center px-6 py-10">
        <div className="w-full max-w-md flex flex-col gap-6">
          {isLoading ? (
            <span className="text-secondary font-mono self-center text-muted">
              {t("common:states.loading")}
            </span>
          ) : !profile ? (
            <span className="text-secondary font-mono self-center text-muted">
              {t("profile.notFound")}
            </span>
          ) : (
            <>
              {/* Header: name on the left, avatar inline on the right.
                  preferred_name takes the headline when set; @username is
                  always shown (as headline if no preferred_name, otherwise
                  as the secondary handle). */}
              <div className="flex items-center justify-between gap-4">
                <div className="flex flex-col min-w-0">
                  <div
                    data-testid="user-profile-headline"
                    className="font-mono text-display truncate text-accent"
                  >
                    {headlineName}
                  </div>
                  {isBot && (
                    <div className="flex items-center gap-2 pt-1">
                      <BotBadge groupName={group?.name} data-testid="user-profile-bot-badge" />
                      {botApp?.development && (
                        <AppMark
                          label={t("channels:bots.app.marks.development")}
                          data-testid="user-profile-bot-dev-mark"
                        />
                      )}
                      {group && (
                        <span data-testid="user-profile-bot-managed-by" className="text-secondary text-muted">
                          {t("channels:bots.badge.managedBy", { group: group.name })}
                        </span>
                      )}
                    </div>
                  )}
                  {botApp?.cannotSendOutside && (
                    <div className="flex pt-1">
                      <AppMark
                        label={t("channels:bots.app.marks.noEgress")}
                        data-testid="user-profile-bot-no-egress-mark"
                      />
                    </div>
                  )}
                  {shownName && profile.username && (
                    <div
                      data-testid="user-profile-username"
                      className="font-mono text-secondary truncate text-muted"
                    >
                      <bdi>@{profile.username}</bdi>
                    </div>
                  )}
                </div>
                <PresenceAvatar
                  userId={profile.id}
                  avatarKey={alias?.avatar_url || profile.avatar_url}
                  size={72}
                  alt={t("profile.avatarAlt", { name: headlineName })}
                  testId="user-profile-avatar"
                  variant="profile"
                />
              </div>

              {/* Account-key transparency: advisory audit of this peer's
                  published identity key against the public log (#330). Always
                  one line for a peer, "Checking key…" until the audit lands, so
                  the menu below never moves (#2114). */}
              {!isSelf && (
                <AccountKeyAuditLine
                  status={accountKeyDisplayStatus(peerAudit)}
                  detail={checkReasonText(peerAudit.data?.reason, peerAudit.data?.detail ?? "")}
                  testId="peer-account-key-audit"
                />
              )}

              <div data-testid="user-profile-menu" className="border-t border-line">
                <TerminalMenu items={items} onEsc={back} />
              </div>

              {/* The roles they hold in this group (#2580); an admin changes them here. Under the menu, so the
                  person's name and the actions stay at the top. Never a bot's. */}
              {groupId && member && !isBot && (
                <MemberRolesSection
                  groupId={groupId}
                  userId={userId}
                  name={memberName(member)}
                  isAdmin={group?.current_user_role === "admin"}
                  isSelf={isSelf}
                />
              )}
            </>
          )}
        </div>
      </div>
    </PageShell>
  );
});
