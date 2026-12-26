import { useEffect, useMemo, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, SectionTitle, ListRow, Group, Field, Button, BottomAction, Chip, EmptyState } from "../../components/ui";
import { RadioRow } from "../../components/RadioRow";
import { LabeledField, Hint, ErrorText } from "../../components/groups/FormBits";
import { MemberPicker } from "../../components/groups/MemberPicker";
import { UserAvatar } from "../../components/UserAvatar";
import { Icon } from "../../components/icons";
import { semantic, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import {
  useCreateGroupRole,
  useDeleteGroupRole,
  useGroupRoles,
  useRemoveFromGroupRole,
  useSaveGroupRole,
} from "../../hooks/queries";
import { useGroupAliases } from "../../hooks/queries/useGroupAliases";
import { aliasAvatar } from "../../lib/groupAlias";
import { personName } from "../../lib/personName";
import { activeLocale } from "../../i18n";
import { togglePick } from "../../lib/roles";
import { appStore } from "../../stores/appStore";
import { haptic } from "../../lib/haptics";
import { useThemeRerender } from "../../components/theme";

/**
 * One role (#294), or a new one without `roleId`. Laid out as Group settings: its name and who may
 * mention it, saved with Save; its people, each removed with two taps, and Add people (the
 * secret channel's add page); Delete, two taps. A new role picks its first people in place, as a
 * new secret channel does. Finishing a new role pops back to the Roles page (#2129). Every member
 * reads a role here, its people and who may mention it (#2580); only admins change anything or
 * make a new one.
 */
function GroupRolePage() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId, roleId } = useRouteParams<{ groupId?: string; roleId?: string }>();
  const id = groupId ?? null;
  const { group, members, iAmAdmin } = useGroupAccess(id);
  const { data: tags, isLoading } = useGroupRoles(id);
  const aliases = useGroupAliases(id);
  const tag = roleId ? tags?.find((x) => x.id === roleId) : undefined;
  const creating = !roleId;
  const me = appStore.currentUser?.id;

  const create = useCreateGroupRole(id);
  const save = useSaveGroupRole(id);
  const removeMember = useRemoveFromGroupRole(id);
  const remove = useDeleteGroupRole(id);

  const [name, setName] = useState("");
  const [mentionable, setMentionable] = useState(true);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [seeded, setSeeded] = useState(creating);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  useEffect(() => {
    if (tag && !seeded) {
      setName(tag.name);
      setMentionable(tag.mentionable);
      setSeeded(true);
    }
  }, [tag, seeded]);

  // The role's people, as the Members page names them: alias, else display name, else handle.
  const people = useMemo(() => {
    const ids = new Set(tag?.member_ids ?? []);
    return members
      .filter((m) => ids.has(m.user_id))
      .map((m) => {
        const alias = aliases.get(m.user_id)?.display_name;
        const label = alias
          ? { name: alias, isHandle: false }
          : personName({ username: m.username, preferred_name: m.display_name }, m.user_id.slice(0, 8));
        return { m, label };
      })
      .sort((a, b) => a.label.name.localeCompare(b.label.name, activeLocale()));
  }, [tag?.member_ids, members, aliases]);

  const trimmed = name.trim();
  const nameChanged = !!tag && trimmed !== tag.name;
  const whoChanged = !!tag && mentionable !== tag.mentionable;
  const dirty = creating ? trimmed.length > 0 : (nameChanged && trimmed.length > 0) || whoChanged;
  const busy = create.isPending || save.isPending || remove.isPending;
  const failed = creating ? create : save;

  const clearError = () => {
    if (failed.isError) {
      failed.reset();
    }
  };
  const toggle = (userId: string) => {
    clearError();
    setPicked((prev) => togglePick(prev, userId));
  };

  const onSubmit = () => {
    if (!dirty || busy) {
      return;
    }
    if (creating) {
      create.mutate({ name: trimmed, mentionable, memberIds: [...picked] }, { onSuccess: () => router.back() });
      return;
    }
    if (!tag) {
      return;
    }
    save.mutate({
      roleId: tag.id,
      name: nameChanged ? trimmed : undefined,
      mentionable: whoChanged ? mentionable : undefined,
    });
  };

  const onRemove = (userId: string) => {
    if (!tag) {
      return;
    }
    if (confirmRemove !== userId) {
      haptic("confirmArm");
      setConfirmRemove(userId);
      return;
    }
    removeMember.mutate({ roleId: tag.id, userId }, { onSettled: () => setConfirmRemove(null) });
  };

  const onDelete = () => {
    if (!tag) {
      return;
    }
    if (!confirmDelete) {
      haptic("confirmArm");
      setConfirmDelete(true);
      return;
    }
    remove.mutate(tag.id, { onSuccess: () => router.back() });
  };

  const gone = !creating && !isLoading && !tag;

  return (
    <Screen testID={creating ? "screen-new-role" : "screen-group-role"} aboveTabBar={router.inPane}>
      <Header
        onBack={router.onBack}
        title={creating ? t("roles.newTitle") : tag ? `@${tag.name}` : t("roles.title")}
        subtitle={group?.name}
      />
      <Body contentContainerStyle={{ paddingHorizontal: space.xxl }}>
        {!iAmAdmin && creating ? (
          <View style={{ paddingTop: space.xxl }}>
            <Hint>{t("roles.adminsOnly")}</Hint>
          </View>
        ) : gone ? (
          <View style={{ paddingTop: space.xxl }}>
            <Hint>{t("roles.gone")}</Hint>
          </View>
        ) : (
          <>
            <View style={{ gap: space.xxl, paddingTop: space.xxl }}>
              {tag?.builtin ? (
                <Hint>{t("channels:roles.role.adminLead")}</Hint>
              ) : !iAmAdmin ? null : (
              <LabeledField label={t("roles.nameLabel")} hint={t("roles.nameHint")}>
                <Field
                  value={name}
                  onChangeText={(v) => {
                    clearError();
                    setName(v.toLowerCase());
                  }}
                  autoCapitalize="none"
                  autoCorrect={false}
                  autoFocus={creating}
                  placeholder={t("roles.namePlaceholder")}
                  icon={<Icon.at size={16} color={semantic.muted} />}
                  testID="input-role-name"
                  accessibilityLabel={t("roles.nameLabel")}
                />
              </LabeledField>
              )}
              <LabeledField label={t("roles.whoLabel")}>
                {!iAmAdmin && tag ? (
                  <Group testID="role-mention-value">
                    <ListRow
                      name={tag.mentionable ? t("roles.whoAnyone") : t("roles.whoAdmins")}
                      sub={tag.mentionable ? undefined : t("roles.whoAdminsSub")}
                    />
                  </Group>
                ) : (
                <View accessibilityRole="radiogroup" accessibilityLabel={t("roles.whoLabel")}>
                  <Group>
                    <RadioRow
                      testID="radio-role-anyone"
                      label={t("roles.whoAnyone")}
                      selected={mentionable}
                      disabled={busy}
                      onPress={() => {
                        clearError();
                        setMentionable(true);
                      }}
                    />
                    <RadioRow
                      testID="radio-role-admins"
                      label={t("roles.whoAdmins")}
                      sub={t("roles.whoAdminsSub")}
                      selected={!mentionable}
                      disabled={busy}
                      onPress={() => {
                        clearError();
                        setMentionable(false);
                      }}
                    />
                  </Group>
                </View>
                )}
              </LabeledField>
              {failed.isError ? (
                <ErrorText testID="text-role-save-error">
                  {(failed.error as Error).message || t(creating ? "tags.createFailed" : "tags.saveFailed")}
                </ErrorText>
              ) : null}
            </View>

            {creating ? (
              <>
                <SectionTitle style={{ paddingHorizontal: 0 }}>{t("roles.membersLabel")}</SectionTitle>
                <View style={{ gap: space.lg }}>
                  <Hint>{t("channels:roles.create.membersHint")}</Hint>
                  <MemberPicker
                    roster={members}
                    me={me}
                    includeMe
                    selected={picked}
                    onToggle={toggle}
                    disabled={busy}
                    emptyText={t("roles.membersNone")}
                  />
                </View>
              </>
            ) : null}

            {tag ? (
              <>
                <SectionTitle style={{ paddingHorizontal: 0 }}>{t("roles.membersLabel")}</SectionTitle>
                <View style={{ gap: space.lg }}>
                  {tag.discord_role_id ? <Hint>{t("channels:roles.role.fromDiscordLead")}</Hint> : null}
                  {people.length === 0 ? (
                    <EmptyState testID="role-members-empty">{t("channels:roles.role.membersEmpty")}</EmptyState>
                  ) : (
                    <Group testID="list-role-members">
                      {people.map(({ m, label }) => {
                        const isMe = m.user_id === me;
                        const armed = confirmRemove === m.user_id;
                        // The Admin role: Remove only where the Members page offers a role change
                        // (never you, never the owner).
                        const removable = iAmAdmin && (!tag.builtin || (!isMe && m.role !== "owner"));
                        const shown = isMe ? `${label.name} ${t("channels:members.self")}` : label.name;
                        return (
                          <View key={m.user_id}>
                            <ListRow
                              testID={`row-role-member-${m.user_id}`}
                              minHeight={64}
                              glyph={
                                <UserAvatar
                                  userId={m.user_id}
                                  avatarKey={m.avatar_url}
                                  aliasKey={aliasAvatar(aliases, m.user_id, null)}
                                  label={m.username || m.user_id}
                                  variant={isMe ? "self" : "default"}
                                  on="raised"
                                />
                              }
                              name={shown}
                              nameIsHandle={label.isHandle}
                            />
                            {/* Under the person, as on the Members page, so the row stays one control. */}
                            {removable ? (
                            <View
                              style={{
                                flexDirection: "row",
                                flexWrap: "wrap",
                                gap: space.sm,
                                paddingStart: 70,
                                paddingEnd: space.xl,
                                paddingBottom: space.sm,
                              }}
                            >
                              <Chip
                                variant="danger"
                                selected={armed}
                                testID={`btn-remove-role-member-${m.user_id}`}
                                disabled={removeMember.isPending && !armed}
                                accessibilityLabel={
                                  armed
                                    ? t("group.settings.tapAgainToConfirm")
                                    : t("channels:roles.role.removeLabel", { name: label.name, role: tag.name })
                                }
                                onPress={() => onRemove(m.user_id)}
                              >
                                {removeMember.isPending && armed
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
                  {removeMember.isError ? (
                    <ErrorText testID="text-role-remove-error">
                      {(removeMember.error as Error).message || t("channels:roles.role.removeFailed")}
                    </ErrorText>
                  ) : null}
                  {iAmAdmin ? (
                  <Group>
                    <ListRow
                      testID="btn-role-add-people"
                      glyph={<Icon.userPlus size={20} color={semantic.text} />}
                      name={t("channels:roles.role.addPeople")}
                      chevron
                      onPress={() =>
                        id ? router.push({ pathname: "/group/role-add", params: { groupId: id, roleId: tag.id } }) : undefined
                      }
                    />
                  </Group>
                  ) : null}
                </View>

                {/* Delete: destructive, apart, two taps. Admins only, never the built-in Admin role. */}
                {tag.builtin || !iAmAdmin ? null : (
                <View style={{ paddingTop: space.xxxl * 2, paddingBottom: space.xxl, gap: space.sm }}>
                  <Group>
                    <ListRow
                      testID="btn-delete-role"
                      glyph={<Icon.trash size={20} color={semantic.danger} />}
                      name={
                        remove.isPending
                          ? t("roles.deleting")
                          : confirmDelete
                            ? t("roles.deleteConfirm", { name: tag.name })
                            : t("roles.delete")
                      }
                      nameStyle={{ color: semantic.danger }}
                      sub={t("roles.deleteHint")}
                      disabled={busy}
                      onPress={onDelete}
                    />
                  </Group>
                  {remove.isError ? (
                    <ErrorText>{(remove.error as Error).message || t("roles.deleteFailed")}</ErrorText>
                  ) : null}
                </View>
                )}
              </>
            ) : null}
          </>
        )}
      </Body>
      {iAmAdmin && !gone ? (
        <BottomAction>
          <Button
            full
            variant="primary"
            testID={creating ? "btn-create-role" : "btn-save-role"}
            loading={create.isPending || save.isPending}
            disabled={!dirty || busy}
            onPress={onSubmit}
          >
            {creating
              ? create.isPending
                ? t("roles.creating")
                : t("roles.create")
              : save.isPending
                ? t("roles.saving")
                : t("roles.save")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(GroupRolePage);
