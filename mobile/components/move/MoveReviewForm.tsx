import { useMemo, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Button, Card, Group, ListRow, SectionTitle, Toggle } from "../ui";
import { Icon } from "../icons";
import { Hint, ErrorText } from "../groups/FormBits";
import { ChannelTargetSheet } from "./ChannelTargetSheet";
import { semantic, type as ty, space } from "../../theme/tokens";
import { joinList } from "../../i18n/list";
import {
  groupByCategory,
  includedCount,
  initialChoices,
  mappingFromChoices,
  reconcileChoices,
  type ChannelChoice,
  type MappingEntry,
  type MovePreview,
  type PreviewChannel,
} from "../../lib/discordMove";

/**
 * The review step (#1180): every Discord channel, by category, with where it goes. Matches by
 * slug merge, the rest are created, private channels start off; a row's switch turns it on or
 * off and a tap on the row opens the target sheet to change any match. The retention warning
 * sits on top when the group's retention would remove imported history.
 */
export function MoveReviewForm({
  preview,
  pollisChannels,
  isPending,
  error,
  onStart,
}: {
  preview: MovePreview;
  pollisChannels: readonly { id: string; name: string }[];
  isPending: boolean;
  error: string | null;
  onStart: (mapping: MappingEntry[]) => void;
}) {
  const { t } = useTranslation("import");
  const ids = useMemo(() => new Set(pollisChannels.map((c) => c.id)), [pollisChannels]);
  const [choices, setChoices] = useState<Record<string, ChannelChoice>>(() =>
    reconcileChoices(initialChoices(preview), ids),
  );
  const [editing, setEditing] = useState<PreviewChannel | null>(null);
  const count = includedCount(choices);
  const nameOf = (id: string) => pollisChannels.find((c) => c.id === id)?.name ?? "";

  const targetLabel = (c: PreviewChannel, choice: ChannelChoice): string => {
    switch (choice.action) {
      case "merge":
        return t("move.review.targetExisting", { name: nameOf(choice.pollis_channel_id) });
      case "create":
        return t("move.review.targetNew", { slug: c.slug });
      default:
        return t("mobile:move.review.targetSkip");
    }
  };
  const set = (id: string, c: ChannelChoice) => setChoices((prev) => ({ ...prev, [id]: c }));
  const toggle = (c: PreviewChannel) => {
    const now = choices[c.discord_id] ?? { action: "skip" as const };
    if (now.action !== "skip") {
      set(c.discord_id, { action: "skip" });
    } else {
      // Turned on: the relay's match if it had one, else a new channel.
      set(c.discord_id, c.proposed.action === "skip" ? { action: "create" } : c.proposed);
    }
  };

  return (
    <View style={{ gap: space.lg }} testID="move-review">
      <View style={{ gap: space.sm }}>
        <Text style={ty.heading}>{t("move.review.title")}</Text>
        <Hint>{t("move.review.from", { server: preview.server.name })}</Hint>
        <Hint>{t("move.review.lead")}</Hint>
      </View>
      {preview.retention_warning !== null ? (
        <Card testID="move-retention-warning" style={{ flexDirection: "row", gap: space.md }}>
          <Icon.alert size={20} color={semantic.warning} />
          <Text style={[ty.secondary, { flex: 1, color: semantic.text }]}>{t("move.review.retention")}</Text>
        </Card>
      ) : null}

      {groupByCategory(preview.channels).map((g) => (
        <View key={g.category ?? ""} style={{ gap: space.sm }}>
          <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md, paddingBottom: 0 }}>
            {g.category ?? t("move.review.noCategory")}
          </SectionTitle>
          <Group>
            {g.channels.map((c) => {
              const choice = choices[c.discord_id] ?? { action: "skip" as const };
              const on = choice.action !== "skip";
              const target = targetLabel(c, choice);
              const name = t("move.review.include", { name: c.name });
              const sub = c.private ? joinList(target, t("move.review.private")) : target;
              return (
                <ListRow
                  key={c.discord_id}
                  testID={`row-move-channel-${c.discord_id}`}
                  glyph={<Icon.hash size={18} color={on ? semantic.dim : semantic.muted} />}
                  name={name}
                  sub={sub}
                  nameStyle={on ? undefined : { color: semantic.dim }}
                  accessibilityLabel={joinList(name, sub)}
                  accessibilityHint={t("mobile:move.review.targetA11y", { name: c.name })}
                  disabled={isPending}
                  onPress={() => setEditing(c)}
                  end={
                    <Toggle
                      testID={`toggle-move-channel-${c.discord_id}`}
                      on={on}
                      disabled={isPending}
                      accessibilityLabel={name}
                      onPress={() => toggle(c)}
                    />
                  }
                />
              );
            })}
          </Group>
        </View>
      ))}

      <Hint>
        {count > 0 ? t("move.review.count", { count }) : t("move.review.nothingSelected")}
      </Hint>
      {error ? <ErrorText testID="text-move-start-failed">{error}</ErrorText> : null}
      <Button
        full
        variant="primary"
        testID="btn-move-start"
        loading={isPending}
        disabled={count === 0 || isPending}
        onPress={() => onStart(mappingFromChoices(preview, choices))}
      >
        {isPending ? t("move.review.submitting") : t("move.review.submit")}
      </Button>

      {editing ? (
        <ChannelTargetSheet
          channel={editing}
          choice={choices[editing.discord_id] ?? { action: "skip" }}
          pollisChannels={pollisChannels}
          onPick={(c) => set(editing.discord_id, c)}
          onClose={() => setEditing(null)}
        />
      ) : null}
    </View>
  );
}
