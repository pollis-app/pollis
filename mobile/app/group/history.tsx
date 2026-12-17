import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, Group, ListRow } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { MoveProgressCard } from "../../components/move/MoveProgressCard";
import { MoveFinishedCard } from "../../components/move/MoveFinishedCard";
import { semantic, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useDiscordMoveStatus, useMoveSources } from "../../hooks/queries/useDiscordMove";
import { discordSource } from "../../lib/discordMove";
import { useThemeRerender } from "../../components/theme";

/**
 * Group settings → Bring in history (#1180): the Discord move's card while one runs, and Discord's
 * own section, which opens its move page. Slack, Telegram and Matrix import an export file with
 * the on-device importer, which only desktop has, so this app does not offer them (#2545).
 */
function BringInHistory() {
  useThemeRerender();
  const { t } = useTranslation("import");
  const router = useNav();
  const { groupId } = useRouteParams<{ groupId?: string }>();
  const gid = groupId ?? null;
  const { group, iAmAdmin } = useGroupAccess(gid);
  const sources = useMoveSources(iAmAdmin);
  const status = useDiscordMoveStatus(gid);
  const state = status.data?.state ?? "none";
  const server = status.data?.server_name ?? "Discord";
  const running = state === "copying" || state === "live";

  const discordSub = (): string => {
    if (state === "finished") {
      return t("move.finished.title", { server });
    }
    if (running) {
      return t("move.progress.liveTitle", { server });
    }
    return t("move.source.discordDetail");
  };

  const discord = discordSource(sources.data);
  return (
    <Screen testID="screen-group-history" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("move.menuRow")} subtitle={group?.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        <Hint>{t("move.lead")}</Hint>
        {running && status.data && gid ? <MoveProgressCard groupId={gid} status={status.data} isAdmin={iAmAdmin} /> : null}
        {state === "finished" && status.data ? <MoveFinishedCard status={status.data} /> : null}
        {!iAmAdmin ? (
          <Hint>{t("move.adminOnly")}</Hint>
        ) : sources.isLoading ? (
          <ActivityIndicator color={semantic.accent} />
        ) : sources.isError ? (
          <ErrorText testID="text-move-sources-failed">{t("move.loadFailed")}</ErrorText>
        ) : !discord ? (
          <View testID="text-move-no-sources">
            <Hint>{t("mobile:move.noSources")}</Hint>
          </View>
        ) : (
          <Group title={t("move.source.discordTitle")} style={{ paddingTop: space.md }}>
            <ListRow
              testID="row-move-source-discord"
              glyph={<Icon.server size={20} color={semantic.dim} />}
              name={t("move.source.discordRow")}
              sub={discordSub()}
              chevron
              onPress={() => {
                if (gid) {
                  router.push({ pathname: "/group/discord-move", params: { groupId: gid } });
                }
              }}
            />
          </Group>
        )}
      </Body>
    </Screen>
  );
}

export default observer(BringInHistory);
