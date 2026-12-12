import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, Group, ListRow } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { MoveProgressCard } from "../../components/move/MoveProgressCard";
import { MoveFinishedCard } from "../../components/move/MoveFinishedCard";
import { FileSourceSheet } from "../../components/move/FileSourceSheet";
import { semantic, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useDiscordMoveStatus, useMoveSources } from "../../hooks/queries/useDiscordMove";
import { SOURCE_NAMES, orderedSources, type MoveSource } from "../../lib/discordMove";
import { useThemeRerender } from "../../components/theme";

/**
 * Group settings → Bring in history (#1180): the Discord move's card while one runs, and the
 * sources. Discord opens its move page; Slack, Telegram and Matrix say what they need.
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
  const [fileSource, setFileSource] = useState<Exclude<MoveSource["id"], "discord"> | null>(null);
  const state = status.data?.state ?? "none";
  const server = status.data?.server_name ?? "Discord";
  const running = state === "copying" || state === "live";

  const sourceSub = (s: MoveSource): string => {
    if (s.kind === "file") {
      return t("mobile:move.file.detail");
    }
    if (state === "finished") {
      return t("move.source.discordMoved", { server });
    }
    if (running) {
      return t("move.source.discordRunning", { server });
    }
    return t("move.source.discordDetail");
  };

  const list = orderedSources(sources.data);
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
        ) : list.length === 0 ? (
          <View testID="text-move-no-sources">
            <Hint>{t("mobile:move.noSources")}</Hint>
          </View>
        ) : (
          <Group title={t("move.sourcesTitle")} style={{ paddingTop: space.md }}>
            {list.map((s) => (
              <ListRow
                key={s.id}
                testID={`row-move-source-${s.id}`}
                glyph={
                  s.kind === "live" ? (
                    <Icon.server size={20} color={semantic.dim} />
                  ) : (
                    <Icon.file size={20} color={semantic.dim} />
                  )
                }
                name={SOURCE_NAMES[s.id]}
                sub={sourceSub(s)}
                chevron
                onPress={() => {
                  if (s.id === "discord") {
                    if (gid) {
                      router.push({ pathname: "/group/discord-move", params: { groupId: gid } });
                    }
                  } else {
                    setFileSource(s.id);
                  }
                }}
              />
            ))}
          </Group>
        )}
      </Body>
      {fileSource ? <FileSourceSheet source={fileSource} onClose={() => setFileSource(null)} /> : null}
    </Screen>
  );
}

export default observer(BringInHistory);
