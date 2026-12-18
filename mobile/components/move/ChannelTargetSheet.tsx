import { ScrollView } from "react-native";
import { useTranslation } from "react-i18next";
import { SheetOverlay } from "../chat/SheetOverlay";
import { Group, SectionTitle } from "../ui";
import { RadioRow } from "../RadioRow";
import { space } from "../../theme/tokens";
import type { ChannelChoice, PreviewChannel } from "../../lib/discordMove";

/**
 * Where one Discord channel goes (#1180), a vertical radio list: a new channel under its slug (a
 * secret one for a channel private on Discord, which is never merged, #2555),
 * merged into one of this group's channels, or not brought in. A pick closes the sheet.
 */
export function ChannelTargetSheet({
  channel,
  choice,
  pollisChannels,
  onPick,
  onClose,
}: {
  channel: PreviewChannel;
  choice: ChannelChoice;
  pollisChannels: readonly { id: string; name: string }[];
  onPick: (c: ChannelChoice) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("import");
  const pick = (c: ChannelChoice) => {
    onPick(c);
    onClose();
  };
  return (
    <SheetOverlay
      title={t("move.review.targetFor", { name: channel.name })}
      onClose={onClose}
      testID="sheet-move-target"
    >
      {/* A server with many channels here scrolls inside the sheet. */}
      <ScrollView accessibilityRole="radiogroup" style={{ flexShrink: 1 }} contentContainerStyle={{ gap: space.md }}>
        <Group surface="high">
          <RadioRow
            testID="radio-move-target-create"
            label={
              channel.private
                ? t("move.review.targetNewSecret", { slug: channel.slug })
                : t("move.review.targetNew", { slug: channel.slug })
            }
            sub={channel.private ? t("move.review.private") : undefined}
            selected={choice.action === "create"}
            onPress={() => pick({ action: "create" })}
          />
        </Group>
        {/* Private on Discord: a new secret channel or nothing, never merged (#2555). */}
        {pollisChannels.length > 0 && !channel.private ? (
          <>
            <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.sm, paddingBottom: 0 }}>
              {t("mobile:move.review.mergeHeading")}
            </SectionTitle>
            <Group surface="high">
              {pollisChannels.map((c) => (
                <RadioRow
                  key={c.id}
                  testID={`radio-move-target-merge-${c.id}`}
                  label={t("move.review.targetExisting", { name: c.name })}
                  selected={choice.action === "merge" && choice.pollis_channel_id === c.id}
                  onPress={() => pick({ action: "merge", pollis_channel_id: c.id })}
                />
              ))}
            </Group>
          </>
        ) : null}
        <Group surface="high">
          <RadioRow
            testID="radio-move-target-skip"
            label={t("move.review.skipped")}
            selected={choice.action === "skip"}
            onPress={() => pick({ action: "skip" })}
          />
        </Group>
      </ScrollView>
    </SheetOverlay>
  );
}
