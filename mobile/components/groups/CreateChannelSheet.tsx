import { useState } from "react";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { SheetOverlay, afterSheetClose } from "../chat/SheetOverlay";
import { Button, Field } from "../ui";
import { Icon } from "../icons";
import { ErrorText } from "./FormBits";
import { semantic, type as ty } from "../../theme/tokens";
import { useCreateChannel } from "../../hooks/queries";
import type { Channel, ChannelCategory } from "../../types";

// Name a new text channel (admins only). No voice on mobile.
export function CreateChannelSheet({
  groupId,
  category = null,
  onClose,
  onCreated,
}: {
  groupId: string;
  // From a category's "+" (#2031): the channel lands at the bottom of it.
  category?: ChannelCategory | null;
  onClose: () => void;
  onCreated: (channel: Channel) => void;
}) {
  const { t } = useTranslation("mobile");
  const [name, setName] = useState("");
  const createChannel = useCreateChannel(groupId);
  const trimmed = name.trim();

  // A taken name (#2525) is refused by pollis-core, the same check on every client;
  // its message shows under the field until the name changes.
  const onChangeName = (value: string) => {
    setName(value);
    if (createChannel.isError) {
      createChannel.reset();
    }
  };

  const onSubmit = () => {
    if (!trimmed || createChannel.isPending) {
      return;
    }
    createChannel.mutate(
      { name: trimmed, categoryId: category?.id ?? null },
      {
        onSuccess: (channel) => {
          onClose();
          afterSheetClose(() => onCreated(channel));
        },
      },
    );
  };

  return (
    <SheetOverlay title={t("group.newChannel.title")} onClose={onClose} testID="sheet-create-channel">
      {category ? (
        <Text testID="text-create-channel-category" style={ty.secondary}>
          {t("channels:categories.createIn", { name: category.name })}
        </Text>
      ) : null}
      <Text style={ty.section}>{t("group.newChannel.nameLabel")}</Text>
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
        icon={<Icon.hash size={16} color={semantic.muted} />}
      />
      {createChannel.isError ? (
        <ErrorText testID="text-create-channel-error">
          {(createChannel.error as Error).message || t("channels:createChannel.createFailed")}
        </ErrorText>
      ) : null}
      <Button
        full
        variant="primary"
        testID="btn-create-channel-submit"
        surface="raised"
        onPress={onSubmit}
        disabled={!trimmed || createChannel.isPending}
      >
        {createChannel.isPending
          ? t("channels:createChannel.submitting")
          : t("group.newChannel.submit")}
      </Button>
    </SheetOverlay>
  );
}
