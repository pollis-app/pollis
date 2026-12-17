import { useState } from "react";
import { ActivityIndicator, Pressable, View } from "react-native";
import { Text } from "../../components/Text";
import { useRouter } from "expo-router";
import { useTranslation } from "react-i18next";
import {
  Screen,
  Header,
  Body,
  Field,
  Button,
  BottomAction,
  Toggle,
  Card,
} from "../../components/ui";
import { LabeledField, Hint, ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { semantic, type as ty, fonts, layout, space } from "../../theme/tokens";
import { joinList } from "../../i18n/list";
import { useCreateGroup } from "../../hooks/queries";
import { useBeginDiscordMoveNewGroup } from "../../hooks/queries/useDiscordMove";
import { appStore } from "../../stores/appStore";
import { writeLastGroupId } from "../../components/groups/lastGroup";
import { observer } from "mobx-react-lite";
import { useThemeRerender } from "../../components/theme";

function NewGroup() {
  useThemeRerender();
  const { t } = useTranslation("channels");
  const router = useRouter();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [createTextChannel, setCreateTextChannel] = useState(false);
  const createGroup = useCreateGroup();
  const setSelectedGroupId = appStore.setSelectedGroupId;
  const moveNewGroup = useBeginDiscordMoveNewGroup();
  const busy = createGroup.isPending || moveNewGroup.isPending;

  // "Moving a group from another app? See how" (#1180, #2545) asks for no name: the group takes
  // the Discord server's name once it is linked (renamable later). The core creates it, Discord's
  // page opens, and the form becomes the new group's move page; back is the Groups tab.
  const onMove = () => {
    if (busy) {
      return;
    }
    moveNewGroup.mutate(t("import:move.newGroupProvisionalName"), {
      onSuccess: (groupId) => {
        setSelectedGroupId(groupId);
        if (appStore.currentUser) {
          writeLastGroupId(appStore.currentUser.id, groupId);
        }
        router.replace({ pathname: "/group/discord-move", params: { groupId } });
      },
    });
  };

  const onSubmit = () => {
    const trimmedName = name.trim();
    if (!trimmedName) {
      return;
    }
    createGroup.mutate(
      {
        name: trimmedName,
        description: description.trim() || undefined,
        createDefaultTextChannel: createTextChannel,
      },
      {
        onSuccess: (group) => {
          setSelectedGroupId(group.id);
          if (appStore.currentUser) {
            writeLastGroupId(appStore.currentUser.id, group.id);
          }
          // Land on the Groups tab with the new group selected, not a standalone page.
          router.dismissTo("/(tabs)/groups");
        },
      },
    );
  };

  return (
    <Screen testID="screen-group-new">
      <Header title={t("mobile:group.new.title")} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.xxl }}>
        <LabeledField label={t("mobile:group.new.nameLabel")}>
          <Field
            testID="input-group-name"
            accessibilityLabel={t("mobile:group.new.nameLabel")}
            autoCapitalize="words"
            value={name}
            onChangeText={setName}
            placeholder={t("createGroup.namePlaceholder")}
            icon={<Icon.users size={18} color={semantic.muted} />}
          />
        </LabeledField>
        <LabeledField label={t("mobile:group.new.descriptionLabel")}>
          <Field
            testID="input-group-description"
            accessibilityLabel={t("mobile:group.common.descriptionLabel")}
            autoCapitalize="sentences"
            value={description}
            onChangeText={setDescription}
            placeholder={t("mobile:group.new.descriptionPlaceholder")}
          />
        </LabeledField>
        {/* Opt-in, like desktop. No voice option on mobile. */}
        <Card>
          <Pressable
            accessibilityRole="switch"
            accessibilityState={{ checked: createTextChannel }}
            accessibilityLabel={t("createGroup.textChannelLabel")}
            accessibilityHint={t("createGroup.textChannelDescription")}
            onPress={() => setCreateTextChannel((v) => !v)}
            style={{ flexDirection: "row", alignItems: "center", gap: space.xl }}
          >
            <View style={{ flex: 1, gap: 4 }}>
              <Text style={[ty.body, { color: semantic.text }]}>
                {t("createGroup.textChannelLabel")}
              </Text>
              <Text style={ty.secondary}>{t("createGroup.textChannelDescription")}</Text>
            </View>
            <Toggle
              testID="toggle-general-channel"
              on={createTextChannel}
              onPress={() => setCreateTextChannel((v) => !v)}
              accessibilityLabel={t("createGroup.textChannelLabel")}
            />
          </Pressable>
        </Card>
        <Hint>{t("mobile:group.new.blurb")}</Hint>
        {/* Low-key, like a footnote: a move from another app starts from the new group. */}
        <Pressable
          testID="btn-new-group-move"
          accessibilityRole="link"
          accessibilityLabel={joinList(t("import:move.newGroup.question"), t("import:move.newGroup.seeHow"))}
          accessibilityState={{ disabled: busy, busy: moveNewGroup.isPending }}
          disabled={busy}
          onPress={onMove}
          style={{ minHeight: layout.touchMin, flexDirection: "row", alignItems: "center", gap: space.sm }}
        >
          <Text style={[ty.secondary, { flexShrink: 1 }]}>
            {t("import:move.newGroup.question")}{" "}
            <Text style={[ty.secondary, { color: semantic.accent, fontFamily: fonts.medium }]}>
              {t("import:move.newGroup.seeHow")}
            </Text>
          </Text>
          {moveNewGroup.isPending ? (
            <ActivityIndicator testID="btn-new-group-move-busy" size="small" color={semantic.accent} />
          ) : null}
        </Pressable>
        {moveNewGroup.isError ? (
          <ErrorText testID="text-new-group-move-failed">
            {(moveNewGroup.error as Error).message || t("import:move.discord.beginFailed")}
          </ErrorText>
        ) : null}
        {createGroup.isError ? (
          <ErrorText>
            {(createGroup.error as Error).message || t("createGroup.createFailed")}
          </ErrorText>
        ) : null}
      </Body>
      <BottomAction>
        <Button
          full
          testID="btn-submit-group"
          variant="primary"
          onPress={() => onSubmit()}
          disabled={!name.trim() || busy}
        >
          {createGroup.isPending
            ? t("createGroup.submitting")
            : t("mobile:group.new.submit")}
        </Button>
      </BottomAction>
    </Screen>
  );
}

export default observer(NewGroup);
