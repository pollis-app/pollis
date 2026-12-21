import { useTranslation } from "react-i18next";
import { Group, ListRow } from "../ui";
import { Icon } from "../icons";
import { semantic } from "../../theme/tokens";
import { useNav } from "../pane/paneContext";

/** The row into a group's Tags page (#294), on Group settings (admins): the one place tags are managed. */
export function TagsRow({ groupId }: { groupId: string | null }) {
  const { t } = useTranslation("mobile");
  const router = useNav();
  return (
    <Group>
      <ListRow
        testID="row-group-tags"
        glyph={<Icon.users size={20} color={semantic.dim} />}
        name={t("tags.title")}
        sub={t("tags.settingsRowSub")}
        chevron
        onPress={() => (groupId ? router.push({ pathname: "/group/tags", params: { groupId } }) : undefined)}
      />
    </Group>
  );
}
