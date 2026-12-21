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
  useCreateGroupTag,
  useDeleteGroupTag,
  useGroupTags,
  useRemoveFromGroupTag,
  useSaveGroupTag,
} from "../../hooks/queries";
import { useGroupAliases } from "../../hooks/queries/useGroupAliases";
import { aliasAvatar } from "../../lib/groupAlias";
import { personName } from "../../lib/personName";
import { activeLocale } from "../../i18n";
import { togglePick } from "../../lib/tags";
import { appStore } from "../../stores/appStore";
import { haptic } from "../../lib/haptics";
import { useThemeRerender } from "../../components/theme";

/**
 * One tag (#294), or a new one without `tagId`. Laid out as Group settings: its name and who may
 * mention it, saved with Save; its people, each removed with two taps, and Add people (the
 * secret channel's add page); Delete, two taps. A new tag picks its first people in place, as a
 * new secret channel does. Finishing a new tag pops back to the Tags page (#2129). Admins only.
 */
function GroupTagPage() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId, tagId } = useRouteParams<{ groupId?: string; tagId?: string }>();
  const id = groupId ?? null;
  const { group, members, iAmAdmin } = useGroupAccess(id);
  const { data: tags, isLoading } = useGroupTags(id);
  const aliases = useGroupAliases(id);
  const tag = tagId ? tags?.find((x) => x.id === tagId) : undefined;
  const creating = !tagId;
  const me = appStore.currentUser?.id;

  const create = useCreateGroupTag(id);
  const save = useSaveGroupTag(id);
  const removeMember = useRemoveFromGroupTag(id);
  const remove = useDeleteGroupTag(id);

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

  // The tag's people, as the Members page names them: alias, else display name, else handle.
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
      tagId: tag.id,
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
    removeMember.mutate({ tagId: tag.id, userId }, { onSettled: () => setConfirmRemove(null) });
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
    <Screen testID={creating ? "screen-new-tag" : "screen-group-tag"} aboveTabBar={router.inPane}>
      <Header
        onBack={router.onBack}
        title={creating ? t("tags.newTitle") : tag ? `@${tag.name}` : t("tags.title")}
        subtitle={group?.name}
      />
      <Body contentContainerStyle={{ paddingHorizontal: space.xxl }}>
        {!iAmAdmin ? (
          <View style={{ paddingTop: space.xxl }}>
            <Hint>{t("tags.adminsOnly")}</Hint>
          </View>
        ) : gone ? (
          <View style={{ paddingTop: space.xxl }}>
            <Hint>{t("tags.gone")}</Hint>
          </View>
        ) : (
          <>
            <View style={{ gap: space.xxl, paddingTop: space.xxl }}>
              <LabeledField label={t("tags.nameLabel")} hint={t("tags.nameHint")}>
                <Field
                  value={name}
                  onChangeText={(v) => {
                    clearError();
                    setName(v.toLowerCase());
                  }}
                  autoCapitalize="none"
                  autoCorrect={false}
                  autoFocus={creating}
                  placeholder={t("tags.namePlaceholder")}
                  icon={<Icon.at size={16} color={semantic.muted} />}
                  testID="input-tag-name"
                  accessibilityLabel={t("tags.nameLabel")}
                />
              </LabeledField>
              <LabeledField label={t("tags.whoLabel")}>
                <View accessibilityRole="radiogroup" accessibilityLabel={t("tags.whoLabel")}>
                  <Group>
                    <RadioRow
                      testID="radio-tag-anyone"
                      label={t("tags.whoAnyone")}
                      selected={mentionable}
                      disabled={busy}
                      onPress={() => {
                        clearError();
                        setMentionable(true);
                      }}
                    />
                    <RadioRow
                      testID="radio-tag-admins"
                      label={t("tags.whoAdmins")}
                      sub={t("tags.whoAdminsSub")}
                      selected={!mentionable}
                      disabled={busy}
                      onPress={() => {
                        clearError();
                        setMentionable(false);
                      }}
                    />
                  </Group>
                </View>
              </LabeledField>
              {failed.isError ? (
                <ErrorText testID="text-tag-save-error">
                  {(failed.error as Error).message || t(creating ? "tags.createFailed" : "tags.saveFailed")}
                </ErrorText>
              ) : null}
            </View>

            {creating ? (
              <>
                <SectionTitle style={{ paddingHorizontal: 0 }}>{t("tags.membersLabel")}</SectionTitle>
                <View style={{ gap: space.lg }}>
                  <Hint>{t("channels:tags.create.membersHint")}</Hint>
                  <MemberPicker
                    roster={members}
                    me={me}
                    includeMe
                    selected={picked}
                    onToggle={toggle}
                    disabled={busy}
                    emptyText={t("tags.membersNone")}
                  />
                </View>
              </>
            ) : null}

            {tag ? (
              <>
                <SectionTitle style={{ paddingHorizontal: 0 }}>{t("tags.membersLabel")}</SectionTitle>
                <View style={{ gap: space.lg }}>
                  {tag.discord_role_id ? <Hint>{t("channels:tags.tag.fromDiscordLead")}</Hint> : null}
                  {people.length === 0 ? (
                    <EmptyState testID="tag-members-empty">{t("channels:tags.tag.membersEmpty")}</EmptyState>
                  ) : (
                    <Group testID="list-tag-members">
                      {people.map(({ m, label }) => {
                        const isMe = m.user_id === me;
                        const armed = confirmRemove === m.user_id;
                        const shown = isMe ? `${label.name} ${t("channels:members.self")}` : label.name;
                        return (
                          <View key={m.user_id}>
                            <ListRow
                              testID={`row-tag-member-${m.user_id}`}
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
                                testID={`btn-remove-tag-member-${m.user_id}`}
                                disabled={removeMember.isPending && !armed}
                                accessibilityLabel={
                                  armed
                                    ? t("group.settings.tapAgainToConfirm")
                                    : t("channels:tags.tag.removeLabel", { name: label.name, tag: tag.name })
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
                          </View>
                        );
                      })}
                    </Group>
                  )}
                  {removeMember.isError ? (
                    <ErrorText testID="text-tag-remove-error">
                      {(removeMember.error as Error).message || t("channels:tags.tag.removeFailed")}
                    </ErrorText>
                  ) : null}
                  <Group>
                    <ListRow
                      testID="btn-tag-add-people"
                      glyph={<Icon.userPlus size={20} color={semantic.text} />}
                      name={t("channels:tags.tag.addPeople")}
                      chevron
                      onPress={() =>
                        id ? router.push({ pathname: "/group/tag-add", params: { groupId: id, tagId: tag.id } }) : undefined
                      }
                    />
                  </Group>
                </View>

                {/* Delete: destructive, apart, two taps. */}
                <View style={{ paddingTop: space.xxxl * 2, paddingBottom: space.xxl, gap: space.sm }}>
                  <Group>
                    <ListRow
                      testID="btn-delete-tag"
                      glyph={<Icon.trash size={20} color={semantic.danger} />}
                      name={
                        remove.isPending
                          ? t("tags.deleting")
                          : confirmDelete
                            ? t("tags.deleteConfirm", { name: tag.name })
                            : t("tags.delete")
                      }
                      nameStyle={{ color: semantic.danger }}
                      sub={t("tags.deleteHint")}
                      disabled={busy}
                      onPress={onDelete}
                    />
                  </Group>
                  {remove.isError ? (
                    <ErrorText>{(remove.error as Error).message || t("tags.deleteFailed")}</ErrorText>
                  ) : null}
                </View>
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
            testID={creating ? "btn-create-tag" : "btn-save-tag"}
            loading={create.isPending || save.isPending}
            disabled={!dirty || busy}
            onPress={onSubmit}
          >
            {creating
              ? create.isPending
                ? t("tags.creating")
                : t("tags.create")
              : save.isPending
                ? t("tags.saving")
                : t("tags.save")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(GroupTagPage);
