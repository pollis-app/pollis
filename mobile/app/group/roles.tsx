import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, ListRow, Group, Button, BottomAction } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { semantic, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useGroupRoles } from "../../hooks/queries";
import { useThemeRerender } from "../../components/theme";

/** Group settings → Roles (#294): the group's roles, for every member to read and open (#2580); admins also get "New role". */
function GroupRoles() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId } = useRouteParams<{ groupId?: string }>();
  const id = groupId ?? null;
  const { group, iAmAdmin } = useGroupAccess(id);
  const { data: tags = [], isLoading, isError } = useGroupRoles(id);

  return (
    <Screen testID="screen-group-roles" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("roles.title")} subtitle={group?.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        <Hint>{t("roles.intro")}</Hint>
        {isLoading ? (
          <Hint>{t("common:states.loading")}</Hint>
        ) : isError ? (
          <ErrorText testID="text-roles-load-failed">{t("roles.loadFailed")}</ErrorText>
        ) : (
          <Group testID="list-roles">
            {tags.map((tag) => {
              const sub = [
                t("channels:roles.people", { count: tag.member_ids.length }),
                tag.builtin ? t("channels:roles.builtIn") : null,
                tag.discord_role_id ? t("roles.fromDiscord") : null,
              ]
                .filter(Boolean)
                .join(" · ");
              return (
                <ListRow
                  key={tag.id}
                  testID={`row-role-${tag.name}`}
                  glyph={<Icon.users size={20} color={semantic.dim} />}
                  name={`@${tag.name}`}
                  sub={sub}
                  chevron
                  onPress={() =>
                    id ? router.push({ pathname: "/group/role", params: { groupId: id, roleId: tag.id } }) : undefined
                  }
                />
              );
            })}
          </Group>
        )}
        {!iAmAdmin && !isLoading && !isError ? <Hint>{t("roles.adminsOnly")}</Hint> : null}
      </Body>
      {iAmAdmin ? (
        <BottomAction>
          <Button
            full
            variant="primary"
            testID="btn-new-role"
            icon={<Icon.plus size={16} />}
            disabled={!id}
            onPress={() => (id ? router.push({ pathname: "/group/role", params: { groupId: id } }) : undefined)}
          >
            {t("roles.add")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(GroupRoles);
