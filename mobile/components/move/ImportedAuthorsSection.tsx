import { useMemo, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Chip, Group, ListRow, SectionTitle } from "../ui";
import { UserAvatar } from "../UserAvatar";
import { ErrorText } from "../groups/FormBits";
import { AssignAuthorSheet } from "./AssignAuthorSheet";
import { space } from "../../theme/tokens";
import { joinList } from "../../i18n/list";
import { useImportedAuthors } from "../../hooks/queries/useDiscordMove";
import { unclaimedAuthors, type ImportedAuthor } from "../../lib/discordMove";

/**
 * The member list's Discord authors (#1180): "From Discord, not claimed", and for admins the ones
 * an admin assigned, each with Assign / Change, which opens the member picker sheet.
 */
export function ImportedAuthorsSection({
  groupId,
  isAdmin,
  members,
}: {
  groupId: string;
  isAdmin: boolean;
  members: readonly { userId: string; name: string }[];
}) {
  const { t } = useTranslation("import");
  const authors = useImportedAuthors(groupId);
  const [picking, setPicking] = useState<ImportedAuthor | null>(null);
  const unclaimed = useMemo(() => unclaimedAuthors(authors.data), [authors.data]);
  const assigned = useMemo(
    () => (authors.data ?? []).filter((a) => a.claimed_by !== null && a.assigned_by_admin),
    [authors.data],
  );
  const nameOf = (a: ImportedAuthor) => (a.deleted ? t("move.authors.deleted") : a.display_name);
  const memberName = (id: string | null) => members.find((m) => m.userId === id)?.name ?? "";

  if (authors.isError) {
    return <ErrorText testID="text-move-authors-failed">{t("move.authors.loadFailed")}</ErrorText>;
  }

  const row = (a: ImportedAuthor, kind: "unclaimed" | "assigned") => {
    const name = nameOf(a);
    const count = t("move.authors.messages", { count: a.message_count });
    const sub = kind === "assigned" ? joinList(t("move.authors.assignedTo", { name: memberName(a.claimed_by) }), count) : count;
    const label = kind === "assigned" ? t("mobile:move.authors.change") : t("move.authors.assign");
    return (
      <ListRow
        key={`${a.source}:${a.external_id}`}
        testID={`row-move-author-${a.external_id}`}
        minHeight={64}
        glyph={<UserAvatar userId={null} label={name} on="raised" />}
        name={name}
        sub={sub}
        accessibilityLabel={joinList(name, sub)}
        end={
          isAdmin ? (
            <Chip
              variant="outline"
              testID={`btn-move-assign-${a.external_id}`}
              accessibilityLabel={t("move.authors.assignLabel", { name })}
              onPress={() => setPicking(a)}
            >
              {label}
            </Chip>
          ) : undefined
        }
      />
    );
  };

  return (
    <>
      {unclaimed.length > 0 ? (
        <View testID="section-move-unclaimed">
          <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md }}>{t("move.authors.heading")}</SectionTitle>
          <Group>{unclaimed.map((a) => row(a, "unclaimed"))}</Group>
        </View>
      ) : null}
      {isAdmin && assigned.length > 0 ? (
        <View testID="section-move-assigned">
          <SectionTitle style={{ paddingHorizontal: 0, paddingTop: space.md }}>
            {t("move.authors.assignedHeading")}
          </SectionTitle>
          <Group>{assigned.map((a) => row(a, "assigned"))}</Group>
        </View>
      ) : null}
      {picking ? (
        <AssignAuthorSheet
          groupId={groupId}
          author={picking}
          authorName={nameOf(picking)}
          members={members}
          onClose={() => setPicking(null)}
        />
      ) : null}
    </>
  );
}
