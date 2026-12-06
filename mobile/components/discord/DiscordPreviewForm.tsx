import { useState } from "react";
import { useTranslation } from "react-i18next";
import { View } from "react-native";
import { ActionRow, Button, Field, Group, SectionTitle, Toggle } from "../ui";
import { RadioRow } from "../RadioRow";
import { Hint, ErrorText } from "../groups/FormBits";
import { Text } from "../Text";
import { joinList } from "../../i18n/list";
import { semantic, type as ty, space } from "../../theme/tokens";
import {
  backfillToForm,
  canApply,
  formToBackfill,
  groupByCategory,
  initialSelection,
  toggleSelection,
  type BackfillChoice,
  type BackfillForm,
  type DiscordBridgeApplyInput,
  type DiscordBridgePreview,
} from "../../lib/discordBridge";

const HISTORY: BackfillChoice[] = ["all", "since", "none"];

/**
 * The Discord server's channels and the history choice (#1180), desktop's `DiscordPreviewForm`
 * in native rows: a switch per channel under its Discord category (marked when it will be a new
 * Pollis channel or is private on Discord), the history as a radio list, the visibility notice,
 * then "Start forwarding".
 */
export function DiscordPreviewForm({
  preview,
  editing,
  isPending,
  error,
  onApply,
  onCancel,
}: {
  preview: DiscordBridgePreview;
  editing: boolean;
  isPending: boolean;
  error: string | null;
  onApply: (input: DiscordBridgeApplyInput) => void;
  onCancel?: () => void;
}) {
  const { t } = useTranslation("channels");
  const [selection, setSelection] = useState<string[]>(() => initialSelection(preview.channels));
  const [history, setHistory] = useState<BackfillForm>(() => backfillToForm(preview.backfill));
  const groups = groupByCategory(preview.channels);
  const ready = canApply(selection, history);

  const historyLabel = (choice: BackfillChoice) => {
    if (choice === "since") {
      return t("discord.preview.historySince");
    }
    if (choice === "none") {
      return t("discord.preview.historyNone");
    }
    return t("discord.preview.historyAll");
  };

  const submit = () => {
    const backfill = formToBackfill(history);
    if (!ready || !backfill || isPending) {
      return;
    }
    onApply({ channels: selection, backfill });
  };

  return (
    <View style={{ gap: space.lg }} testID="discord-preview-form">
      <Text testID="text-discord-guild" style={ty.heading}>{preview.guild?.name ?? ""}</Text>
      <Hint>{t("discord.preview.channelsLead")}</Hint>

      {preview.channels.length === 0 ? (
        <Hint>{t("discord.preview.noChannels")}</Hint>
      ) : (
        groups.map((group) => (
          <View key={group.category ?? ""} style={{ gap: space.sm }}>
            <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md }}>
              {group.category ?? t("discord.preview.noCategory")}
            </SectionTitle>
            <Group>
              {group.channels.map((channel) => {
                const on = selection.includes(channel.discordChannelId);
                const name = t("discord.channelName", { name: channel.name });
                return (
                  <ActionRow
                    key={channel.discordChannelId}
                    testID={`row-discord-channel-${channel.discordChannelId}`}
                    name={name}
                    sub={
                      joinList(
                        channel.pollisChannelId === null && t("discord.preview.newChannel"),
                        channel.privateOnDiscord && t("discord.preview.privateWarning"),
                      ) || undefined
                    }
                    action={
                      <Toggle
                        on={on}
                        disabled={isPending}
                        testID={`toggle-discord-channel-${channel.discordChannelId}`}
                        accessibilityLabel={name}
                        onPress={() =>
                          setSelection((sel) => toggleSelection(preview.channels, sel, channel.discordChannelId, !on))
                        }
                      />
                    }
                  />
                );
              })}
            </Group>
          </View>
        ))
      )}

      <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md }}>
        {t("discord.preview.historyLabel")}
      </SectionTitle>
      <View accessibilityRole="radiogroup">
        <Group>
          {HISTORY.map((choice) => (
            <RadioRow
              key={choice}
              testID={`radio-discord-history-${choice}`}
              label={historyLabel(choice)}
              selected={history.choice === choice}
              disabled={isPending}
              onPress={() => setHistory((h) => ({ ...h, choice }))}
            />
          ))}
        </Group>
      </View>
      {history.choice === "since" ? (
        <View style={{ gap: space.sm }}>
          <Text style={ty.section}>{t("discord.preview.dateLabel")}</Text>
          <Field
            testID="field-discord-history-date"
            accessibilityLabel={t("discord.preview.dateLabel")}
            value={history.date}
            onChangeText={(date) => setHistory((h) => ({ ...h, date }))}
            placeholder="YYYY-MM-DD"
            keyboardType="numbers-and-punctuation"
            editable={!isPending}
          />
        </View>
      ) : null}

      <Text testID="text-discord-visibility" style={[ty.body, { color: semantic.dim }]}>
        {t("discord.preview.visibility")}
      </Text>
      <Hint>{t("discord.preview.speed")}</Hint>

      {error ? <ErrorText testID="text-discord-apply-failed">{error}</ErrorText> : null}

      <Button
        full
        variant="primary"
        testID="btn-discord-apply"
        disabled={!ready || isPending}
        loading={isPending}
        onPress={submit}
      >
        {isPending
          ? editing
            ? t("discord.preview.saving")
            : t("discord.preview.submitting")
          : editing
            ? t("discord.preview.saveChanges")
            : t("discord.preview.submit")}
      </Button>
      {onCancel ? (
        <Button full variant="subtle" testID="btn-discord-change-cancel" disabled={isPending} onPress={onCancel}>
          {t("common:actions.cancel")}
        </Button>
      ) : null}
    </View>
  );
}
