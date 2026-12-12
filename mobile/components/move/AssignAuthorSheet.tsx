import { ScrollView, View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { SheetOverlay } from "../chat/SheetOverlay";
import { Group } from "../ui";
import { RadioRow } from "../RadioRow";
import { Hint, ErrorText } from "../groups/FormBits";
import { type as ty, space } from "../../theme/tokens";
import { useAssignImportedAuthor } from "../../hooks/queries/useDiscordMove";
import type { ImportedAuthor } from "../../lib/discordMove";

/**
 * An admin gives a Discord author's messages to a member (#1180): a vertical radio list of the
 * group's people; a pick assigns at once (the row spins until it lands), and an assigned author
 * also offers Unassign. Everyone in the group sees the assignment.
 */
export function AssignAuthorSheet({
  groupId,
  author,
  authorName,
  members,
  onClose,
}: {
  groupId: string;
  author: ImportedAuthor;
  authorName: string;
  members: readonly { userId: string; name: string }[];
  onClose: () => void;
}) {
  const { t } = useTranslation("import");
  const assign = useAssignImportedAuthor(groupId);
  const busyId = assign.isPending ? (assign.variables?.userId ?? "") : null;
  const pick = (userId: string | null) => {
    if (assign.isPending) {
      return;
    }
    assign.mutate(
      { source: author.source, externalId: author.external_id, userId },
      { onSuccess: onClose },
    );
  };
  return (
    <SheetOverlay title={t("move.authors.assignLabel", { name: authorName })} onClose={onClose} testID="sheet-move-assign">
      <Text style={ty.secondary}>{t("move.authors.assignLead", { name: authorName })}</Text>
      {members.length === 0 ? (
        <Hint>{t("move.authors.noMembers")}</Hint>
      ) : (
        <ScrollView style={{ flexShrink: 1 }} contentContainerStyle={{ gap: space.md }}>
          <View accessibilityRole="radiogroup">
            <Group surface="high">
              {members.map((m) => (
                <RadioRow
                  key={m.userId}
                  testID={`radio-move-assign-${m.userId}`}
                  label={m.name}
                  selected={author.claimed_by === m.userId}
                  busy={busyId === m.userId}
                  disabled={assign.isPending}
                  onPress={() => pick(m.userId)}
                />
              ))}
            </Group>
          </View>
          {author.assigned_by_admin && author.claimed_by ? (
            <Group surface="high">
              <RadioRow
                testID="radio-move-unassign"
                label={busyId === "" ? t("move.authors.unassigning") : t("move.authors.unassign")}
                selected={false}
                busy={busyId === ""}
                disabled={assign.isPending}
                onPress={() => pick(null)}
              />
            </Group>
          ) : null}
        </ScrollView>
      )}
      {assign.isError ? (
        <ErrorText testID="text-move-assign-failed">
          {(assign.error as Error | null)?.message || t("move.authors.assignFailed")}
        </ErrorText>
      ) : null}
    </SheetOverlay>
  );
}
