import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, ListRow, Group, Button, BottomAction, EmptyState } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { semantic, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useGroupTags } from "../../hooks/queries";
import { useThemeRerender } from "../../components/theme";

/** Group settings → Tags (#294): the group's tags, and "New tag". Admins only, as the Bots page. */
function GroupTags() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId } = useRouteParams<{ groupId?: string }>();
  const id = groupId ?? null;
  const { group, iAmAdmin } = useGroupAccess(id);
  const { data: tags = [], isLoading, isError } = useGroupTags(iAmAdmin ? id : null);

  return (
    <Screen testID="screen-group-tags" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("tags.title")} subtitle={group?.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        <Hint>{t("tags.intro")}</Hint>
        {!iAmAdmin ? (
          <Hint>{t("tags.adminsOnly")}</Hint>
        ) : isLoading ? (
          <Hint>{t("common:states.loading")}</Hint>
        ) : isError ? (
          <ErrorText testID="text-tags-load-failed">{t("tags.loadFailed")}</ErrorText>
        ) : tags.length === 0 ? (
          <EmptyState testID="tags-empty">{t("tags.empty")}</EmptyState>
        ) : (
          <Group testID="list-tags">
            {tags.map((tag) => {
              const count = t("group.detail.memberCount", { count: tag.member_ids.length });
              return (
                <ListRow
                  key={tag.id}
                  testID={`row-tag-${tag.name}`}
                  glyph={<Icon.users size={20} color={semantic.dim} />}
                  name={`@${tag.name}`}
                  sub={tag.discord_role_id ? `${count} · ${t("tags.fromDiscord")}` : count}
                  chevron
                  onPress={() =>
                    id ? router.push({ pathname: "/group/tag", params: { groupId: id, tagId: tag.id } }) : undefined
                  }
                />
              );
            })}
          </Group>
        )}
      </Body>
      {iAmAdmin ? (
        <BottomAction>
          <Button
            full
            variant="primary"
            testID="btn-new-tag"
            icon={<Icon.plus size={16} />}
            disabled={!id}
            onPress={() => (id ? router.push({ pathname: "/group/tag", params: { groupId: id } }) : undefined)}
          >
            {t("tags.add")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(GroupTags);
