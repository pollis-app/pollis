import { useEffect, useMemo, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, SectionTitle, ListRow, Group, Field, Button, BottomAction } from "../../components/ui";
import { RadioRow } from "../../components/RadioRow";
import { LabeledField, Hint, ErrorText } from "../../components/groups/FormBits";
import { MemberPicker } from "../../components/groups/MemberPicker";
import { Icon } from "../../components/icons";
import { semantic, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useCreateGroupTag, useDeleteGroupTag, useGroupTags, useSaveGroupTag } from "../../hooks/queries";
import { memberChanges, togglePick } from "../../lib/tags";
import { appStore } from "../../stores/appStore";
import { haptic } from "../../lib/haptics";
import { useThemeRerender } from "../../components/theme";

/**
 * One tag (#294), or a new one without `tagId`: its name, who may mention it (a radio list), and
 * its people (the secret channel's picker, you included). Save or Create sends it; Delete is two
 * taps, as on Group settings. Finishing pops back to the Tags page (#2129). Admins only.
 */
function GroupTagPage() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId, tagId } = useRouteParams<{ groupId?: string; tagId?: string }>();
  const id = groupId ?? null;
  const { group, members, iAmAdmin } = useGroupAccess(id);
  const { data: tags, isLoading } = useGroupTags(id);
  const tag = tagId ? tags?.find((x) => x.id === tagId) : undefined;
  const creating = !tagId;

  const create = useCreateGroupTag(id);
  const save = useSaveGroupTag(id);
  const remove = useDeleteGroupTag(id);

  const [name, setName] = useState("");
  const [mentionable, setMentionable] = useState(true);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [seeded, setSeeded] = useState(creating);
  const [confirmDelete, setConfirmDelete] = useState(false);

  useEffect(() => {
    if (tag && !seeded) {
      setName(tag.name);
      setMentionable(tag.mentionable);
      setPicked(new Set(tag.member_ids));
      setSeeded(true);
    }
  }, [tag, seeded]);

  const changes = useMemo(() => memberChanges(tag?.member_ids ?? [], picked), [tag, picked]);
  const trimmed = name.trim();
  const nameChanged = !!tag && trimmed !== tag.name;
  const whoChanged = !!tag && mentionable !== tag.mentionable;
  const dirty = creating
    ? trimmed.length > 0
    : nameChanged || whoChanged || changes.add.length > 0 || changes.remove.length > 0;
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
    save.mutate(
      {
        tagId: tag.id,
        name: nameChanged ? trimmed : undefined,
        mentionable: whoChanged ? mentionable : undefined,
        ...changes,
      },
      { onSuccess: () => router.back() },
    );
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
            </View>

            <SectionTitle style={{ paddingHorizontal: 0 }}>{t("tags.membersLabel")}</SectionTitle>
            <MemberPicker
              roster={members}
              me={appStore.currentUser?.id}
              includeMe
              selected={picked}
              onToggle={toggle}
              disabled={busy}
              emptyText={t("tags.membersNone")}
            />
            {failed.isError ? (
              <View style={{ paddingTop: space.md }}>
                <ErrorText testID="text-tag-save-error">
                  {(failed.error as Error).message || t(creating ? "tags.createFailed" : "tags.saveFailed")}
                </ErrorText>
              </View>
            ) : null}

            {tag ? (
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
