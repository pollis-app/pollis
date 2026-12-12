// pollis://discord-move?group=<id>&result=ok|error=<code> (#1180): Pollis's Discord relay sends the
// browser here after Discord's "Add to server" screen. On iOS the sign-in sheet hands the link
// straight to `useBeginDiscordMove` and this route never opens; on Android (and on a cold start)
// the router brings it here. Either way the return is finished once (`completeMoveReturn`). On
// success this screen gets out of the way: the move page underneath already shows the review.

import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { useLocalSearchParams, useRouter } from "expo-router";
import { observer } from "mobx-react-lite";
import { useQueryClient } from "@tanstack/react-query";
import { Screen, Header, Body, Button } from "../components/ui";
import { ErrorText } from "../components/groups/FormBits";
import { Text } from "../components/Text";
import { semantic, type as ty, space } from "../theme/tokens";
import { completeMoveReturn, discordMoveQueryKeys, moveReturnGroup, moveReturnKey } from "../hooks/queries/useDiscordMove";
import { finishStarted } from "../lib/authSheet";
import { flatParams } from "../lib/discordMove";
import { useThemeRerender } from "../components/theme";

function DiscordMoveReturn() {
  useThemeRerender();
  const { t } = useTranslation("import");
  const router = useRouter();
  const queryClient = useQueryClient();
  const raw = useLocalSearchParams();
  const [failure, setFailure] = useState<string | null>(null);
  const started = useRef(false);
  const params = flatParams(raw);
  const groupId = moveReturnGroup(params);

  const leave = () => {
    if (router.canGoBack()) {
      router.back();
    } else if (groupId) {
      router.replace({ pathname: "/group/discord-move", params: { groupId } });
    } else {
      router.replace("/");
    }
  };

  useEffect(() => {
    if (started.current) {
      return;
    }
    started.current = true;
    if (!groupId) {
      setFailure(t("move.linking.failed"));
      return;
    }
    // Android delivers the link here as well as to the sign-in sheet, whose page already shows
    // the outcome: then this screen only gets out of the way, whatever the outcome.
    const elsewhere = finishStarted(moveReturnKey(groupId, params));
    completeMoveReturn(groupId, params)
      .then(() => {
        void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
        leave();
      })
      .catch((e: unknown) => {
        void queryClient.invalidateQueries({ queryKey: discordMoveQueryKeys.status(groupId) });
        if (elsewhere) {
          leave();
          return;
        }
        setFailure((e as Error | null)?.message || t("move.linking.failed"));
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <Screen testID="screen-discord-move-return">
      <Header title={t("move.discord.windowTitle")} onBack={failure ? leave : undefined} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        {failure ? (
          <View style={{ gap: space.lg }} testID="discord-move-return-failed">
            <Text style={ty.heading}>{t("move.linking.failed")}</Text>
            <ErrorText testID="text-discord-move-return-error">{failure}</ErrorText>
            <Button full variant="primary" testID="btn-discord-move-return-back" onPress={leave}>
              {t("move.discord.back")}
            </Button>
          </View>
        ) : (
          <View style={{ flexDirection: "row", alignItems: "center", gap: space.md }} testID="discord-move-return-finishing">
            <ActivityIndicator color={semantic.accent} />
            <Text style={[ty.heading, { flex: 1 }]}>{t("move.linking.completing")}</Text>
          </View>
        )}
      </Body>
    </Screen>
  );
}

export default observer(DiscordMoveReturn);
