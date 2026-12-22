import { useState } from "react";
import { ScrollView, View } from "react-native";
import { KeyboardController } from "react-native-keyboard-controller";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { SheetOverlay, afterSheetClose } from "../chat/SheetOverlay";
import { Button, Field, Group } from "../ui";
import { RadioRow } from "../RadioRow";
import { Icon } from "../icons";
import { ErrorText, Hint } from "./FormBits";
import { MemberPicker } from "./MemberPicker";
import { semantic, type as ty, space } from "../../theme/tokens";
import { useCreateChannel, useGroupMembers, useGroupRoles } from "../../hooks/queries";
import { togglePick } from "../../lib/roles";
import { appStore } from "../../stores/appStore";
import type { Channel, ChannelCategory } from "../../types";

type Visibility = "public" | "secret";

// Name a new channel. No voice on mobile. Public or secret, fixed at creation (#2555): admins
// choose; anyone else in the group sees Public disabled and makes a secret one, with the people
// they pick. Copy shared with desktop's CreateChannel page (`channels:secret.create.*`).
export function CreateChannelSheet({
  groupId,
  groupName,
  isAdmin,
  category = null,
  onClose,
  onCreated,
}: {
  groupId: string;
  groupName: string;
  // Public channels stay an admin's to make; a member's sheet makes a secret one.
  isAdmin: boolean;
  // From a category's "+" (#2031): the channel lands at the bottom of it.
  category?: ChannelCategory | null;
  onClose: () => void;
  onCreated: (channel: Channel) => void;
}) {
  const { t } = useTranslation("mobile");
  const [name, setName] = useState("");
  const [visibility, setVisibility] = useState<Visibility>(isAdmin ? "public" : "secret");
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  // #2581: the roles it is given to (admins only).
  const [roleIds, setRoleIds] = useState<ReadonlySet<string>>(new Set());
  const createChannel = useCreateChannel(groupId);
  const { data: roster = [] } = useGroupMembers(groupId);
  const { data: tags = [] } = useGroupRoles(isAdmin ? groupId : null);
  const me = appStore.currentUser?.id;
  const trimmed = name.trim();
  const secret = visibility === "secret";
  const busy = createChannel.isPending;

  // A taken name (#2525) or someone who needs to update first (#2555) is refused by pollis-core,
  // the same check on every client; its message shows until the input changes.
  const clearError = () => {
    if (createChannel.isError) {
      createChannel.reset();
    }
  };
  const onChangeName = (value: string) => {
    setName(value);
    clearError();
  };
  // Picking who can see it puts the keyboard away, so the people picker under it is in view.
  const choose = (next: Visibility) => {
    clearError();
    void KeyboardController.dismiss();
    setVisibility(next);
  };
  const toggle = (userId: string) => {
    clearError();
    setPicked((prev) => togglePick(prev, userId));
  };

  // An admin may give it to roles (#2581): their people are in it now and whenever given one later.
  const toggleRole = (roleId: string) => {
    clearError();
    setRoleIds((prev) => togglePick(prev, roleId));
  };

  const onSubmit = () => {
    if (!trimmed || busy) {
      return;
    }
    createChannel.mutate(
      {
        name: trimmed,
        categoryId: category?.id ?? null,
        visibility,
        memberIds: secret ? [...picked] : [],
        roleIds: secret ? [...roleIds] : [],
      },
      {
        onSuccess: (channel) => {
          onClose();
          afterSheetClose(() => onCreated(channel));
        },
      },
    );
  };

  const publicSub = t("channels:secret.create.publicDetail", { group: groupName });
  const secretSub = t("channels:secret.create.secretDetail");

  return (
    <SheetOverlay title={t("group.newChannel.title")} onClose={onClose} testID="sheet-create-channel">
      <ScrollView
        style={{ flexShrink: 1 }}
        contentContainerStyle={{ gap: space.lg }}
        keyboardShouldPersistTaps="handled"
      >
        {category ? (
          <Text testID="text-create-channel-category" style={ty.secondary}>
            {t("channels:categories.createIn", { name: category.name })}
          </Text>
        ) : null}
        <View style={{ gap: space.sm }}>
          <Text style={ty.section}>{t("group.newChannel.nameLabel")}</Text>
          {/* Stays editable while creating: a non-editable field drops focus, so a refused name could not be corrected without tapping it again. The submit button holds the busy state. */}
          <Field
            testID="input-channel-name"
            surface="raised"
            accessibilityLabel={t("group.newChannel.nameLabel")}
            value={name}
            onChangeText={onChangeName}
            onSubmitEditing={onSubmit}
            returnKeyType="done"
            autoFocus
            placeholder={t("channels:createChannel.namePlaceholder")}
            icon={
              secret ? (
                <Icon.lock size={16} color={semantic.muted} />
              ) : (
                <Icon.hash size={16} color={semantic.muted} />
              )
            }
          />
        </View>

        <View style={{ gap: space.sm }}>
          <Text style={ty.section}>{t("channels:secret.create.visibilityLabel")}</Text>
          {/* Desktop's policy: every member sees both; Public is an admin's, so a member's is off and says why. */}
          <View accessibilityRole="radiogroup" accessibilityLabel={t("channels:secret.create.visibilityLabel")}>
            <Group surface="high">
              <RadioRow
                testID="radio-channel-public"
                label={t("channels:secret.create.public")}
                sub={isAdmin ? publicSub : t("channels:secret.create.publicAdminsOnly")}
                selected={!secret}
                disabled={busy || !isAdmin}
                onPress={() => choose("public")}
              />
              <RadioRow
                testID="radio-channel-secret"
                label={t("channels:secret.create.secret")}
                sub={secretSub}
                selected={secret}
                disabled={busy}
                onPress={() => choose("secret")}
              />
            </Group>
          </View>
          <Hint>{t("channels:secret.create.fixed")}</Hint>
        </View>

        {secret ? (
          <View style={{ gap: space.sm }}>
            <Text style={ty.section}>{t("channels:secret.create.membersLabel")}</Text>
            {/* One heading, one line on roles (#2580); desktop says the same. */}
            <Hint>{t(isAdmin ? "channels:secret.create.membersHintRoles" : "channels:secret.create.membersHint")}</Hint>
            <MemberPicker
              roster={roster}
              me={me}
              selected={picked}
              onToggle={toggle}
              roles={isAdmin ? { tags, selected: roleIds, onToggle: toggleRole } : undefined}
              disabled={busy}
              surface="high"
              emptyText={t("channels:secret.create.membersNone")}
            />
          </View>
        ) : null}

        {createChannel.isError ? (
          <ErrorText testID="text-create-channel-error">
            {(createChannel.error as Error).message || t("channels:createChannel.createFailed")}
          </ErrorText>
        ) : null}
      </ScrollView>
      <Button
        full
        variant="primary"
        testID="btn-create-channel-submit"
        surface="raised"
        loading={busy}
        onPress={onSubmit}
        disabled={!trimmed || busy}
      >
        {busy ? t("channels:createChannel.submitting") : t("group.newChannel.submit")}
      </Button>
    </SheetOverlay>
  );
}
