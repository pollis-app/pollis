import { joinList } from "../../i18n/list";
import { useEffect, useState } from "react";
import { isSecretChannel } from "../../lib/secretChannels";
import { View } from "react-native";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useTranslation } from "react-i18next";
import {
  Screen,
  Header,
  Body,
  SectionTitle,
  ListRow,
  Group,
  Field,
  Button,
  BottomAction,
  Chip,
  EmptyState,
} from "../../components/ui";
import { LabeledField, Hint, ErrorText } from "../../components/groups/FormBits";
import { RolesRow } from "../../components/groups/RolesRow";
import { ReadOnlyField } from "../../components/self/SettingsField";
import { identityFieldMode } from "../../lib/identityFields";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { Icon } from "../../components/icons";
import { semantic, space } from "../../theme/tokens";
import {
  useGroupChannels,
  useUpdateGroup,
  useDeleteGroup,
  useDeleteChannel,
  useLeaveGroup,
} from "../../hooks/queries";
import { useDiscordMoveStatus } from "../../hooks/queries/useDiscordMove";
import { isMovedGroup } from "../../lib/discordMove";
import { observer } from "mobx-react-lite";
import { haptic } from "../../lib/haptics";
import { useThemeRerender } from "../../components/theme";

function GroupSettings() {
  useThemeRerender();
  const { t } = useTranslation("channels");
  const router = useNav();
  const { groupId } = useRouteParams<{ groupId?: string }>();
  const id = groupId ?? null;

  const { group, iAmAdmin } = useGroupAccess(id);
  // Claiming Discord messages (#2465) is offered in a group that moved from Discord (#1180).
  const { data: moveStatus } = useDiscordMoveStatus(id, !!group);
  const moved = isMovedGroup(moveStatus);
  const { data: channels = [] } = useGroupChannels(id);
  const updateGroup = useUpdateGroup(id);
  const deleteGroup = useDeleteGroup();
  const deleteChannel = useDeleteChannel(id);
  const leaveGroup = useLeaveGroup();

  // Non-admins see text, not inputs (#1281).
  const nameMode = identityFieldMode(iAmAdmin, group?.name);
  const descriptionMode = identityFieldMode(iAmAdmin, group?.description);

  const [name, setName] = useState(group?.name ?? "");
  const [description, setDescription] = useState(group?.description ?? "");
  const [seeded, setSeeded] = useState(false);
  const [confirmDeleteGroup, setConfirmDeleteGroup] = useState(false);
  const [confirmDeleteChannel, setConfirmDeleteChannel] = useState<string | null>(null);
  const [confirmLeave, setConfirmLeave] = useState(false);
  // #2555: an admin's view of the secret channels they are not in (only ids under `count`).
  const hidden = group?.hidden_secret_channels ?? [];
  const armedHidden = hidden.some((h) => h.id === confirmDeleteChannel);

  useEffect(() => {
    if (group && !seeded) {
      setName(group.name);
      setDescription(group.description ?? "");
      setSeeded(true);
    }
  }, [group, seeded]);

  const dirty =
    group != null &&
    (name !== group.name || description !== (group.description ?? ""));

  const onSave = () => {
    if (!name.trim()) {
      return;
    }
    updateGroup.mutate({
      name: name.trim(),
      description: description.trim() || undefined,
    });
  };

  const onDeleteGroup = () => {
    if (!confirmDeleteGroup) {
      haptic("confirmArm");
      setConfirmDeleteGroup(true);
      return;
    }
    if (!id) {
      return;
    }
    deleteGroup.mutate(id, {
      onSuccess: () => router.exitToTab("groups"),
    });
  };

  const onLeaveGroup = () => {
    if (!confirmLeave) {
      haptic("confirmArm");
      setConfirmLeave(true);
      return;
    }
    if (!id) {
      return;
    }
    leaveGroup.mutate(id, {
      onSuccess: () => router.exitToTab("groups"),
    });
  };

  const groupName = group?.name ?? t("mobile:group.common.fallbackName");

  const onDeleteChannel = (channelId: string) => {
    if (confirmDeleteChannel !== channelId) {
      haptic("confirmArm");
      setConfirmDeleteChannel(channelId);
      return;
    }
    deleteChannel.mutate(channelId, {
      onSettled: () => setConfirmDeleteChannel(null),
    });
  };

  return (
    <Screen testID="screen-group-settings" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack}
        title={t("mobile:group.settings.title")}
        subtitle={group?.name}
      />
      <Body contentContainerStyle={{ paddingHorizontal: space.xxl }}>
        {!iAmAdmin ? (
          <View style={{ paddingTop: space.xxl }}>
            <Hint>{t("mobile:group.settings.notAdmin")}</Hint>
          </View>
        ) : null}

        {/* A clear gap, so the heading does not read as a second label. */}
        <SectionTitle style={{ paddingHorizontal: 0, paddingBottom: space.xxl }}>
          {t("mobile:group.settings.identitySection")}
        </SectionTitle>
        <View style={{ gap: space.xxl }}>
          {nameMode === "edit" ? (
            <LabeledField label={t("mobile:group.settings.nameLabel")}>
              <Field
                value={name}
                onChangeText={setName}
                autoCapitalize="words"
                testID="input-group-name"
                accessibilityLabel={t("mobile:group.settings.nameLabel")}
              />
            </LabeledField>
          ) : null}
          {nameMode === "read" ? (
            <LabeledField label={t("mobile:group.settings.nameLabel")}>
              <ReadOnlyField
                value={group?.name ?? ""}
                testID="value-group-name"
                accessibilityLabel={t("mobile:group.settings.nameLabel")}
              />
            </LabeledField>
          ) : null}
          {descriptionMode === "edit" ? (
            <LabeledField label={t("renameGroup.descriptionLabel")}>
              <Field
                value={description}
                onChangeText={setDescription}
                autoCapitalize="sentences"
                placeholder={t("mobile:group.new.descriptionPlaceholder")}
                testID="input-group-description"
                accessibilityLabel={t("mobile:group.common.descriptionLabel")}
              />
            </LabeledField>
          ) : null}
          {descriptionMode === "read" ? (
            <LabeledField label={t("renameGroup.descriptionLabel")}>
              <ReadOnlyField
                multiline
                value={group?.description ?? ""}
                testID="value-group-description"
                accessibilityLabel={t("mobile:group.common.descriptionLabel")}
              />
            </LabeledField>
          ) : null}
          {updateGroup.isError ? (
            <ErrorText>
              {(updateGroup.error as Error).message || t("renameGroup.renameFailed")}
            </ErrorText>
          ) : null}
        </View>

        <SectionTitle style={{ paddingHorizontal: 0 }}>
          {t("mobile:group.settings.channelsSection")}
        </SectionTitle>
        {channels.length === 0 ? (
          <EmptyState testID="group-settings-no-channels">
            {t("mobile:group.common.noChannels")}
          </EmptyState>
        ) : (
          <Group>
            {channels.map((c) => {
              const armed = confirmDeleteChannel === c.id;
              return (
                <ListRow
                  key={c.id}
                  testID={`row-channel-${c.id}`}
                  glyph={
                    isSecretChannel(c) ? (
                      <Icon.lock size={16} color={semantic.dim} />
                    ) : (
                      <Icon.hash size={16} color={semantic.dim} />
                    )
                  }
                  name={c.name}
                  accessibilityLabel={isSecretChannel(c) ? joinList(c.name, t("mobile:secretChannel.a11y"), c.description) : undefined}
                  sub={c.description || undefined}
                  end={
                    iAmAdmin && channels.length > 1 ? (
                      <Chip
                        variant="danger"
                        selected={armed}
                        testID={`btn-delete-channel-${c.id}`}
                        accessibilityLabel={
                          armed
                            ? t("mobile:group.settings.tapAgainToConfirm")
                            : t("mobile:group.settings.deleteChannel", { name: c.name })
                        }
                        leading={<Icon.trash size={14} />}
                        onPress={() => onDeleteChannel(c.id)}
                      >
                        {deleteChannel.isPending && armed
                          ? "…"
                          : armed
                            ? t("mobile:group.common.confirm")
                            : t("common:actions.delete")}
                      </Chip>
                    ) : null
                  }
                />
              );
            })}
          </Group>
        )}

        {/* #2555: secret channels an admin is not in — a count, and Delete; no names or members. */}
        {iAmAdmin && hidden.length > 0 ? (
          <>
            <SectionTitle style={{ paddingHorizontal: 0 }}>{t("mobile:secretChannel.admin.heading")}</SectionTitle>
            <View style={{ gap: space.md }}>
              <View testID="text-hidden-secret-count">
                <Hint>{t("mobile:secretChannel.admin.count", { count: hidden.length })}</Hint>
              </View>
              <Group testID="list-hidden-secret-channels">
                {hidden.map((h) => {
                  const armed = confirmDeleteChannel === h.id;
                  const label = h.name || t("mobile:secretChannel.admin.unnamed");
                  return (
                    <ListRow
                      key={h.id}
                      testID={`row-hidden-secret-${h.id}`}
                      glyph={<Icon.lock size={16} color={semantic.dim} />}
                      name={label}
                      sub={
                        h.member_count != null
                          ? t("mobile:group.detail.memberCount", { count: h.member_count })
                          : undefined
                      }
                      end={
                        <Chip
                          variant="danger"
                          selected={armed}
                          testID={`btn-delete-hidden-secret-${h.id}`}
                          accessibilityLabel={
                            armed
                              ? t("mobile:group.settings.tapAgainToConfirm")
                              : t("mobile:group.settings.deleteChannel", { name: label })
                          }
                          leading={<Icon.trash size={14} />}
                          disabled={deleteChannel.isPending && !armed}
                          onPress={() => onDeleteChannel(h.id)}
                        >
                          {deleteChannel.isPending && armed
                            ? "…"
                            : armed
                              ? t("mobile:group.common.confirm")
                              : t("common:actions.delete")}
                        </Chip>
                      }
                    />
                  );
                })}
              </Group>
              {armedHidden ? <Hint>{t("mobile:secretChannel.admin.deleteHint")}</Hint> : null}
              {deleteChannel.isError ? (
                <ErrorText testID="text-delete-channel-error">
                  {(deleteChannel.error as Error).message || t("mobile:secretChannel.admin.deleteFailed")}
                </ErrorText>
              ) : null}
            </View>
          </>
        ) : null}

        <SectionTitle style={{ paddingHorizontal: 0 }}>{t("mobile:group.common.emoji")}</SectionTitle>
        <Group>
          <ListRow
            testID="row-group-emoji"
            glyph={<Icon.smile size={20} color={semantic.dim} />}
            name={t("channels:group.customEmoji")}
            sub={t("mobile:group.settings.customEmojiSub")}
            chevron
            onPress={() =>
              id
                ? router.push({
                    pathname: "/group/emoji",
                    params: { groupId: id },
                  })
                : undefined
            }
          />
        </Group>

        {/* Any member may claim their Discord messages (#2465) in a moved group. */}
        {moved ? (
          <Group>
            <ListRow
              testID="row-group-discord-claims"
              glyph={<Icon.userCheck size={20} color={semantic.dim} />}
              name={t("chat:discordClaim.menuRow")}
              chevron
              onPress={() =>
                id
                  ? router.push({
                      pathname: "/group/discord-claims",
                      params: { groupId: id },
                    })
                  : undefined
              }
            />
          </Group>
        ) : null}

        {/* Roles (#294): every member sees them and who has each (#2580); only admins change them. */}
        <SectionTitle style={{ paddingHorizontal: 0 }}>{t("mobile:roles.title")}</SectionTitle>
        <RolesRow groupId={id} />

        {iAmAdmin ? (
          <>
            {/* Bring in history (#1180): a Discord move; file imports are desktop-only (#2545). */}
            <SectionTitle style={{ paddingHorizontal: 0 }}>{t("import:move.menuRow")}</SectionTitle>
            <Group>
              <ListRow
                testID="row-group-history"
                glyph={<Icon.history size={20} color={semantic.dim} />}
                name={t("import:move.menuRow")}
                sub={t("mobile:move.historyRowSub")}
                chevron
                onPress={() =>
                  id
                    ? router.push({
                        pathname: "/group/history",
                        params: { groupId: id },
                      })
                    : undefined
                }
              />
            </Group>
            <SectionTitle style={{ paddingHorizontal: 0 }}>{t("mobile:bots.title")}</SectionTitle>
            <Group>
              <ListRow
                testID="row-group-bots"
                glyph={<Icon.bot size={20} color={semantic.dim} />}
                name={t("mobile:bots.title")}
                sub={t("mobile:bots.settingsRowSub")}
                chevron
                onPress={() =>
                  id
                    ? router.push({
                        pathname: "/group/bots",
                        params: { groupId: id },
                      })
                    : undefined
                }
              />
            </Group>
          </>
        ) : null}

        {/* Leave / delete: destructive, apart, two taps each. */}
        <View style={{ paddingTop: space.xxxl * 2, paddingBottom: space.xxl, gap: space.sm }}>
          <Group>
            <ListRow
              testID="btn-settings-leave-group"
              glyph={<Icon.logOut size={20} color={semantic.danger} />}
              name={
                leaveGroup.isPending
                  ? t("mobile:group.panel.leaving")
                  : confirmLeave
                    ? t("mobile:group.panel.leaveConfirm", { name: groupName })
                    : t("channels:group.leave")
              }
              nameStyle={{ color: semantic.danger }}
              sub={t("mobile:group.panel.leaveHint")}
              disabled={leaveGroup.isPending || !id}
              onPress={onLeaveGroup}
            />
            {iAmAdmin ? (
              <ListRow
                testID="btn-delete-group"
                glyph={<Icon.trash size={20} color={semantic.danger} />}
                name={
                  deleteGroup.isPending
                    ? t("mobile:group.settings.deleting")
                    : confirmDeleteGroup
                      ? t("mobile:group.settings.tapAgainToConfirm")
                      : t("mobile:group.settings.deleteGroup")
                }
                nameStyle={{ color: semantic.danger }}
                disabled={deleteGroup.isPending}
                onPress={onDeleteGroup}
              />
            ) : null}
          </Group>
          {leaveGroup.isError ? (
            <ErrorText>
              {(leaveGroup.error as Error).message || t("leaveGroup.leaveFailed")}
            </ErrorText>
          ) : null}
          {deleteGroup.isError ? (
            <ErrorText>
              {(deleteGroup.error as Error).message ||
                t("mobile:group.settings.deleteFailed")}
            </ErrorText>
          ) : null}
        </View>
      </Body>
      {iAmAdmin ? (
        <BottomAction>
          <Button
            full
            testID="btn-save"
            variant="primary"
            onPress={onSave}
            disabled={!dirty || !name.trim() || updateGroup.isPending}
          >
            {updateGroup.isPending ? t("renameGroup.submitting") : t("renameGroup.submit")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(GroupSettings);
