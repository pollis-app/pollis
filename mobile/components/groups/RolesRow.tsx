import { useTranslation } from "react-i18next";
import { Group, ListRow } from "../ui";
import { Icon } from "../icons";
import { semantic } from "../../theme/tokens";
import { useNav } from "../pane/paneContext";

/** The row into a group's Roles page (#294), on Group settings: every member reads the roles there (#2580); admins manage them. */
export function RolesRow({ groupId }: { groupId: string | null }) {
  const { t } = useTranslation("mobile");
  const router = useNav();
  return (
    <Group>
      <ListRow
        testID="row-group-roles"
        glyph={<Icon.users size={20} color={semantic.dim} />}
        name={t("roles.title")}
        sub={t("roles.settingsRowSub")}
        chevron
        onPress={() => (groupId ? router.push({ pathname: "/group/roles", params: { groupId } }) : undefined)}
      />
    </Group>
  );
}
