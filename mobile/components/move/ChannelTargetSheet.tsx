import { ScrollView, View } from "react-native";
import { useTranslation } from "react-i18next";
import { SheetOverlay } from "../chat/SheetOverlay";
import { Group, SectionTitle } from "../ui";
import { RadioRow } from "../RadioRow";
import { space } from "../../theme/tokens";
import type { ChannelChoice, PreviewChannel } from "../../lib/discordMove";

/**
 * Where one Discord channel goes (#1180), a vertical radio list: a new channel under its slug,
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
      title={t("mobile:move.review.targetTitle", { name: channel.name })}
      onClose={onClose}
      testID="sheet-move-target"
    >
      {/* A server with many channels here scrolls inside the sheet. */}
      <ScrollView style={{ flexShrink: 1 }} contentContainerStyle={{ gap: space.md }}>
      <View accessibilityRole="radiogroup" style={{ gap: space.md }}>
        <Group surface="high">
          <RadioRow
            testID="radio-move-target-create"
            label={t("move.review.targetNew", { slug: channel.slug })}
            selected={choice.action === "create"}
            onPress={() => pick({ action: "create" })}
          />
        </Group>
        {pollisChannels.length > 0 ? (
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
            label={t("mobile:move.review.targetSkip")}
            selected={choice.action === "skip"}
            onPress={() => pick({ action: "skip" })}
          />
        </Group>
      </View>
      </ScrollView>
    </SheetOverlay>
  );
}
