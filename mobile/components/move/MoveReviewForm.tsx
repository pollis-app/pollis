import { useMemo, useState } from "react";
import { Pressable, View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Button, Card, Group, Toggle } from "../ui";
import { Icon } from "../icons";
import { Hint, ErrorText } from "../groups/FormBits";
import { ChannelTargetSheet } from "./ChannelTargetSheet";
import { r, semantic, type as ty, space } from "../../theme/tokens";
import { joinList } from "../../i18n/list";
import {
  groupByCategory,
  includedCount,
  initialChoices,
  mappingFromChoices,
  reconcileChoices,
  allowedChoice,
  type ChannelChoice,
  type MappingEntry,
  type MovePreview,
  type PreviewChannel,
} from "../../lib/discordMove";

// The switch's width (ui.tsx Toggle) plus the row's gap: the column heads line up with the names.
const SWITCH_COLUMN = 44 + space.md;

/**
 * One channel of the review (#2545): two paired columns, the Discord channel with its switch,
 * then where it goes, a filled select that opens the target sheet. A private channel says so
 * under both columns.
 */
function ChannelRow({
  channel,
  on,
  target,
  disabled,
  onToggle,
  onEdit,
}: {
  channel: PreviewChannel;
  on: boolean;
  target: string;
  disabled: boolean;
  onToggle: () => void;
  onEdit: () => void;
}) {
  const { t } = useTranslation("import");
  const name = t("move.review.include", { name: channel.name });
  return (
    <View
      testID={`row-move-channel-${channel.discord_id}`}
      style={{ paddingVertical: space.sm, paddingStart: space.xl, paddingEnd: space.sm, gap: space.xs }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", gap: space.md, minHeight: 44 }}>
        <Toggle
          testID={`toggle-move-channel-${channel.discord_id}`}
          on={on}
          disabled={disabled}
          accessibilityLabel={name}
          onPress={onToggle}
        />
        <Text
          numberOfLines={1}
          style={[ty.body, { flex: 1, minWidth: 0, color: on ? semantic.text : semantic.dim }]}
        >
          {name}
        </Text>
        <Pressable
          testID={`btn-move-target-${channel.discord_id}`}
          accessibilityRole="button"
          accessibilityLabel={joinList(t("move.review.targetFor", { name: channel.name }), target)}
          accessibilityHint={t("mobile:move.review.targetA11y", { name: channel.name })}
          disabled={disabled}
          onPress={onEdit}
          style={({ pressed }) => ({
            flex: 1,
            minWidth: 0,
            minHeight: 44,
            flexDirection: "row",
            alignItems: "center",
            gap: space.xs,
            paddingHorizontal: space.md,
            borderRadius: r.box,
            backgroundColor: pressed && !disabled ? semantic.accentSoft : semantic.high,
          })}
        >
          <Text
            numberOfLines={1}
            style={[ty.secondary, { flex: 1, minWidth: 0, color: on ? semantic.text : semantic.dim }]}
          >
            {target}
          </Text>
          <Icon.chevronDown size={16} color={semantic.muted} />
        </Pressable>
      </View>
      {channel.private ? (
        <Text style={[ty.meta, { paddingStart: SWITCH_COLUMN }]}>{t("move.review.private")}</Text>
      ) : null}
    </View>
  );
}

/**
 * The review step (#1180): every Discord channel, by category, with where it goes. Matches by
 * slug merge, the rest are created (a channel private on Discord as a secret channel, #2555); a row's switch turns it on or
 * off and its select opens the target sheet to change any match. The count of channels sits under
 * the server's name (#2545); the retention warning follows when the group's retention would
 * remove imported history.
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
        // Private on Discord: a new secret channel (#2555).
        return c.private
          ? t("move.review.targetNewSecret", { slug: c.slug })
          : t("move.review.targetNew", { slug: c.slug });
      default:
        return t("move.review.skipped");
    }
  };
  const set = (c: PreviewChannel, choice: ChannelChoice) =>
    setChoices((prev) => ({ ...prev, [c.discord_id]: allowedChoice(c, choice) }));
  const toggle = (c: PreviewChannel) => {
    const now = choices[c.discord_id] ?? { action: "skip" as const };
    if (now.action !== "skip") {
      set(c, { action: "skip" });
    } else {
      // Turned on: the relay's match if it had one, else a new channel (a private one: secret).
      set(c, c.proposed.action === "skip" ? { action: "create" } : c.proposed);
    }
  };

  return (
    <View style={{ gap: space.lg }} testID="move-review">
      <View style={{ gap: space.sm }}>
        <Text style={ty.heading}>{t("move.review.title")}</Text>
        <Hint>{t("move.review.from", { server: preview.server.name })}</Hint>
        <View testID="text-move-count">
          <Text style={[ty.body, { color: semantic.text }]}>
            {count > 0 ? t("move.review.count", { count }) : t("move.review.nothingSelected")}
          </Text>
        </View>
        <Hint>{t("move.review.lead")}</Hint>
      </View>
      {preview.retention_warning !== null ? (
        <Card testID="move-retention-warning" style={{ flexDirection: "row", gap: space.md }}>
          <Icon.alert size={20} color={semantic.warning} />
          <Text style={[ty.secondary, { flex: 1, color: semantic.text }]}>{t("move.review.retention")}</Text>
        </Card>
      ) : null}

      {/* The two columns' heads, once: the Discord channel, and where it goes. */}
      <View
        importantForAccessibility="no-hide-descendants"
        accessibilityElementsHidden
        style={{ flexDirection: "row", gap: space.md, paddingStart: space.xl + SWITCH_COLUMN, paddingEnd: space.sm }}
      >
        <Text style={[ty.section, { flex: 1 }]}>{t("move.review.columnChannel")}</Text>
        <Text style={[ty.section, { flex: 1 }]}>{t("move.review.target")}</Text>
      </View>

      {groupByCategory(preview.channels).map((g) => (
        <Group key={g.category ?? ""} title={g.category ?? t("move.review.noCategory")}>
          {g.channels.map((c) => {
            const choice = choices[c.discord_id] ?? { action: "skip" as const };
            return (
              <ChannelRow
                key={c.discord_id}
                channel={c}
                on={choice.action !== "skip"}
                target={targetLabel(c, choice)}
                disabled={isPending}
                onToggle={() => toggle(c)}
                onEdit={() => setEditing(c)}
              />
            );
          })}
        </Group>
      ))}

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
          onPick={(c) => set(editing, c)}
          onClose={() => setEditing(null)}
        />
      ) : null}
    </View>
  );
}
