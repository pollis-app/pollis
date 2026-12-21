// Conversation info (#826): member roster + shared media for a channel or DM.

import { joinList } from "../../i18n/list";
import { useMemo, useState } from "react";
import { View, Pressable, useWindowDimensions } from "react-native";
import { Text } from "../../components/Text";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useTranslation } from "react-i18next";
import {
  Screen,
  Header,
  Body,
  SectionTitle,
  ListRow,
  Group,
  EmptyState,
} from "../../components/ui";
import { UserAvatar } from "../../components/UserAvatar";
import { ExportArchive } from "../../components/ExportArchive";
import { SafetyNumberRows } from "../../components/direct/SafetyNumberRows";
import { fonts, semantic, space, type as ty, typeSize } from "../../theme/tokens";
import {
  useDMChannel,
  useGroupMembers,
  useMessages,
  flattenPages,
  sortMembersByRole,
  usePeerVerificationMap,
  useUserGroupsWithChannels,
  useSecretChannelMembers,
  useSecretChannelRoles,
  useSetSecretChannelRoles,
  useLeaveSecretChannel,
  useGroupRoles,
  type ConversationKind,
} from "../../hooks/queries";
import { PeerShield, peerShieldLabel } from "../../components/PeerShield";
import { MediaImage } from "../../components/Media";
import { useOpenMediaViewer } from "../../hooks/useOpenMediaViewer";
import { appStore } from "../../stores/appStore";
import { observer } from "mobx-react-lite";
import { useThemeRerender } from "../../components/theme";
import { Icon } from "../../components/icons";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { haptic } from "../../lib/haptics";
import { isSecretChannel, leavingDeletes } from "../../lib/secretChannels";
import { roleHandles } from "../../lib/roles";
import { Chip } from "../../components/ui";

// Each tile decrypts its own bytes, so the grid is capped.
const MEDIA_LIMIT = 30;

function ConversationInfo() {
  useThemeRerender();
  const router = useNav();
  const { t } = useTranslation("mobile");
  const params = useRouteParams<{
    id?: string;
    kind?: string;
    groupId?: string;
    name?: string;
  }>();
  const conversationId = params.id ?? null;
  const kind: ConversationKind | null =
    params.kind === "channel" || params.kind === "dm" ? params.kind : null;
  // Fall back to the selected group (the chat screen keeps it selected).
  const groupId =
    kind === "channel"
      ? (params.groupId ?? appStore.selectedGroupId)
      : null;
  const currentUser = appStore.currentUser;
  const { width } = useWindowDimensions();
  const openMedia = useOpenMediaViewer(conversationId, kind);

  const { data: groups = [] } = useUserGroupsWithChannels();
  const channel =
    kind === "channel"
      ? groups.find((g) => g.id === groupId)?.channels.find((c) => c.id === conversationId) ?? null
      : null;
  // A secret channel (#2555): only its own members, never the group's roster.
  const secret = isSecretChannel(channel);
  const secretMembers = useSecretChannelMembers(secret ? conversationId : null);
  const { data: groupMembers = [] } = useGroupMembers(secret ? null : groupId);
  const dmChannel = useDMChannel(kind === "dm" ? conversationId : null);
  const verificationByPeer = usePeerVerificationMap();
  const leave = useLeaveSecretChannel(secret ? conversationId : null, groupId ?? null);
  const [confirmLeave, setConfirmLeave] = useState(false);
  const lastOne = leavingDeletes(secretMembers.data ?? [], currentUser?.id);
  // #2581: the roles it is given to, and who is in it through one.
  const { data: linked = [] } = useSecretChannelRoles(secret ? conversationId : null);
  const { data: tags = [] } = useGroupRoles(secret ? groupId : null);
  const setRoles = useSetSecretChannelRoles(secret ? conversationId : null);
  const [confirmRoleRemove, setConfirmRoleRemove] = useState<string | null>(null);
  const isAdmin = groups.find((g) => g.id === groupId)?.current_user_role === "admin";
  const linkedRoles = tags.filter((tag) => linked.includes(tag.id));
  const myRoles = (secretMembers.data ?? []).find((m) => m.user_id === currentUser?.id)?.role_ids ?? [];
  const through = (ids: string[]) => joinList(...roleHandles(tags, ids));
  // Two taps, as a role page's Remove: the first arms it.
  const onRemoveRole = (roleId: string) => {
    if (confirmRoleRemove !== roleId) {
      haptic("confirmArm");
      setConfirmRoleRemove(roleId);
      return;
    }
    setRoles.mutate(linked.filter((r) => r !== roleId), { onSettled: () => setConfirmRoleRemove(null) });
  };

  const onLeave = () => {
    if (!confirmLeave) {
      haptic("confirmArm");
      setConfirmLeave(true);
      return;
    }
    leave.mutate(undefined, {
      // Gone from the list: back to the group, never to a channel this account cannot read.
      onSuccess: () => router.exitConversation(),
    });
  };

  // Role then alphabetical (no presence source on mobile).
  const roster = useMemo(() => {
    if (secret) {
      return [...(secretMembers.data ?? [])]
        .sort((a, b) =>
          (a.display_name || a.username || a.user_id).localeCompare(b.display_name || b.username || b.user_id),
        )
        .map((m) => ({
          userId: m.user_id,
          handle: m.username ?? m.user_id.slice(0, 8),
          avatarKey: m.avatar_url ?? null,
          role: null as string | null,
          roleIds: m.role_ids,
        }));
    }
    if (kind === "channel") {
      return sortMembersByRole(groupMembers).map((m) => ({
        userId: m.user_id,
        handle: m.username ?? m.user_id.slice(0, 8),
        avatarKey: m.avatar_url,
        role: m.role,
        roleIds: [] as string[],
      }));
    }
    const members = dmChannel.data?.members ?? [];
    return [...members]
      .sort((a, b) =>
        (a.username ?? a.user_id).localeCompare(b.username ?? b.user_id),
      )
      .map((m) => ({
        userId: m.user_id,
        handle: m.username ?? m.user_id.slice(0, 8),
        avatarKey: m.avatar_url ?? null,
        role: null as string | null,
        roleIds: [] as string[],
      }));
  }, [kind, secret, secretMembers.data, groupMembers, dmChannel.data]);

  const { data: messagesData } = useMessages(conversationId, kind);
  const attachments = useMemo(() => {
    const messages = flattenPages(messagesData);
    const seen = new Set<string>();
    const out: NonNullable<(typeof messages)[number]["attachments"]> = [];
    for (let i = 0; i < messages.length && out.length < MEDIA_LIMIT; i++) {
      const message = messages[i];
      if (message.deleted_at) {
        continue;
      }
      for (const attachment of message.attachments ?? []) {
        if (out.length >= MEDIA_LIMIT || seen.has(attachment.id)) {
          continue;
        }
        if (!attachment.content_type.startsWith("image/")) {
          continue;
        }
        seen.add(attachment.id);
        out.push(attachment);
      }
    }
    return out;
  }, [messagesData]);

  const title = params.name ?? t("conversationInfo.fallbackTitle");
  const tile = Math.floor((width - 16 * 2 - 6 * 2) / 3);

  return (
    <Screen testID="screen-conversation-info" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack}
        title={title}
        subtitle={
          roster.length > 0
            ? t("group.detail.memberCount", { count: roster.length })
            : undefined
        }
        backTo={params.name ?? undefined}
      />
      <Body>
        <SectionTitle>{t("channels:group.members")}</SectionTitle>
        {roster.length === 0 ? (
          <Text
            style={[
              ty.secondary,
              { color: semantic.muted, paddingHorizontal: 20, paddingVertical: 8 },
            ]}
          >
            {t("common:states.loading")}
          </Text>
        ) : (
          <Group style={{ marginHorizontal: 16 }}>
            {roster.map((m) => {
              const isMe = m.userId === currentUser?.id;
              const memberName = isMe
                ? t("conversationInfo.memberSelf", { handle: m.handle })
                : `@${m.handle}`;
              const roleLabel =
                m.role === "owner"
                  ? t("conversationInfo.roleOwner")
                  : m.role === "admin"
                    ? t("conversationInfo.roleAdmin")
                    : m.roleIds.length > 0
                      ? t("channels:secret.members.throughRole", { roles: through(m.roleIds) })
                      : undefined;
              // Key changed / verified (#2481), as desktop's member lists; never on yourself.
              const verification = isMe ? undefined : verificationByPeer.get(m.userId);
              return (
                <ListRow
                  key={m.userId}
                  testID={`row-member-${m.userId}`}
                  minHeight={56}
                  glyph={
                    <UserAvatar
                      userId={m.userId}
                      avatarKey={m.avatarKey}
                      label={m.handle}
                      size="sm"
                      variant={isMe ? "self" : "default"}
                      on="raised"
                    />
                  }
                  // Truncated in the middle so "· you" never wraps alone.
                  name={
                    <Text
                      numberOfLines={1}
                      ellipsizeMode="middle"
                      style={{
                        fontFamily: fonts.medium,
                        fontSize: typeSize.rowTitle,
                        color: semantic.text,
                      }}
                    >
                      {memberName}
                    </Text>
                  }
                  sub={roleLabel}
                  end={<PeerShield flags={verification} testIDPrefix="icon-member" id={m.userId} />}
                  accessibilityLabel={
                    joinList(memberName, peerShieldLabel(verification, t), roleLabel)
                  }
                  chevron={!isMe}
                  onPress={
                    isMe
                      ? undefined
                      : () =>
                          router.push({
                            pathname: "/user/[id]",
                            params: { id: m.userId },
                          })
                  }
                />
              );
            })}
          </Group>
        )}

        {secret ? (
          <View style={{ marginHorizontal: 16, paddingTop: space.md, gap: space.md }}>
            <Hint>{t("secretChannel.members.who")}</Hint>
            <Group>
              <ListRow
                testID="btn-secret-add-people"
                glyph={<Icon.userPlus size={20} color={semantic.text} />}
                name={isAdmin ? t("channels:secret.members.addPeopleOrRoles") : t("secretChannel.members.add")}
                chevron
                onPress={() =>
                  conversationId
                    ? router.push({
                        pathname: "/conversation/add-members",
                        params: { id: conversationId, ...(groupId ? { groupId } : {}), name: title },
                      })
                    : undefined
                }
              />
            </Group>
          </View>
        ) : null}

        {/* #2581: the roles it is given to; an admin takes one off with two taps. */}
        {secret && (isAdmin || linkedRoles.length > 0) ? (
          <>
            <SectionTitle>{t("channels:secret.roles.heading")}</SectionTitle>
            <View style={{ marginHorizontal: 16, gap: space.md }}>
              <Hint>{t("channels:secret.roles.lead")}</Hint>
              {linkedRoles.length === 0 ? (
                <EmptyState testID="secret-roles-empty">{t("channels:secret.roles.empty")}</EmptyState>
              ) : (
                <Group testID="list-secret-roles">
                  {linkedRoles.map((tag) => {
                    const armed = confirmRoleRemove === tag.id;
                    return (
                      <View key={tag.id}>
                        <ListRow
                          testID={`row-secret-role-${tag.name}`}
                          glyph={<Icon.users size={20} color={semantic.dim} />}
                          name={`@${tag.name}`}
                          sub={t("channels:roles.people", { count: tag.member_ids.length })}
                        />
                        {isAdmin ? (
                          <View
                            style={{
                              flexDirection: "row",
                              gap: space.sm,
                              paddingStart: 58,
                              paddingEnd: space.xl,
                              paddingBottom: space.sm,
                            }}
                          >
                            <Chip
                              variant="danger"
                              selected={armed}
                              testID={`btn-remove-secret-role-${tag.name}`}
                              disabled={setRoles.isPending && !armed}
                              accessibilityLabel={
                                armed
                                  ? t("group.settings.tapAgainToConfirm")
                                  : t("channels:secret.roles.removeLabel", { role: tag.name })
                              }
                              onPress={() => onRemoveRole(tag.id)}
                            >
                              {setRoles.isPending && armed
                                ? "…"
                                : armed
                                  ? t("group.common.confirm")
                                  : t("group.common.remove")}
                            </Chip>
                          </View>
                        ) : null}
                      </View>
                    );
                  })}
                </Group>
              )}
              {setRoles.isError ? (
                <ErrorText testID="text-secret-role-remove-error">
                  {(setRoles.error as Error).message || t("channels:secret.roles.removeFailed")}
                </ErrorText>
              ) : null}
            </View>
          </>
        ) : null}

        {kind === "dm" ? (
          <SafetyNumberRows
            peers={(dmChannel.data?.members ?? []).filter(
              (m) => m.user_id !== currentUser?.id,
            )}
          />
        ) : null}

        <SectionTitle>{t("nav:media.heading")}</SectionTitle>
        {attachments.length === 0 ? (
          <EmptyState testID="info-media-empty">{t("nav:media.empty")}</EmptyState>
        ) : (
          <View
            style={{
              flexDirection: "row",
              flexWrap: "wrap",
              gap: 6,
              paddingHorizontal: 16,
              paddingVertical: 4,
            }}
          >
            {attachments.map((a) => (
              <Pressable
                key={a.id}
                testID={`btn-media-tile-${a.id}`}
                accessibilityRole="button"
                accessibilityLabel={t("chat:attachment.viewLabel", { filename: a.filename })}
                onPress={() => openMedia(a)}
              >
                <MediaImage attachment={a} style={{ width: tile, height: tile }} />
              </Pressable>
            ))}
          </View>
        )}

        <View style={{ paddingTop: space.xxxl }}>
          <ExportArchive conversationId={conversationId} />
        </View>

        {/* #2581: someone a role keeps in it leaves only by losing the role; say so instead. */}
        {secret && myRoles.length > 0 ? (
          <View testID="text-leave-through-role" style={{ marginHorizontal: 16, paddingTop: space.xxxl }}>
            <Hint>
              {t("channels:secret.leave.throughRole", { roles: through(myRoles) })}
            </Hint>
          </View>
        ) : null}

        {/* Leaving: destructive, apart, two taps; the last member out deletes it (#2555). */}
        {secret && myRoles.length === 0 ? (
          <View style={{ marginHorizontal: 16, paddingTop: space.xxxl, gap: space.sm }}>
            <Group>
              <ListRow
                testID="btn-leave-secret-channel"
                glyph={<Icon.logOut size={20} color={semantic.danger} />}
                name={
                  leave.isPending
                    ? t("secretChannel.leave.leaving")
                    : confirmLeave
                      ? t("secretChannel.leave.confirm")
                      : t("secretChannel.leave.action")
                }
                nameStyle={{ color: semantic.danger }}
                sub={
                  confirmLeave ? (
                    <Text testID={lastOne ? "text-leave-deletes" : "text-leave-hint"} style={ty.secondary}>
                      {lastOne ? t("secretChannel.leave.lastHint") : t("secretChannel.leave.hint")}
                    </Text>
                  ) : undefined
                }
                accessibilityLabel={
                  confirmLeave
                    ? joinList(
                        t("secretChannel.leave.confirm"),
                        lastOne ? t("secretChannel.leave.lastHint") : t("secretChannel.leave.hint"),
                      )
                    : undefined
                }
                disabled={leave.isPending || secretMembers.isLoading}
                onPress={onLeave}
              />
            </Group>
            {leave.isError ? (
              <ErrorText testID="text-leave-secret-error">
                {(leave.error as Error).message || t("secretChannel.leave.failed")}
              </ErrorText>
            ) : null}
          </View>
        ) : null}
      </Body>
    </Screen>
  );
}

export default observer(ConversationInfo);
