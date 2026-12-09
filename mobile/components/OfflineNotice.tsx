import { useState } from "react";
import { View } from "react-native";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Text } from "./Text";
import { Button } from "./ui";
import { Icon } from "./icons";
import { semantic, type as ty, space } from "../theme/tokens";
import { retryDs, useDsOffline } from "../hooks/queries/useDsStatus";
import { useThemeRerender } from "./theme";

/**
 * The offline line (#2469): the Delivery Service could not be reached, so the conversation list
 * and history on screen are what this device holds. Renders nothing while online. "Try again"
 * re-reads the lists and stays busy until that lands; resume and a realtime reconnect retry too,
 * never a timer.
 */
function OfflineNoticeView({ testID = "offline-notice" }: { testID?: string }) {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const queryClient = useQueryClient();
  const offline = useDsOffline();
  const [retrying, setRetrying] = useState(false);
  if (!offline) {
    return null;
  }
  const retry = () => {
    setRetrying(true);
    void retryDs(queryClient).finally(() => {
      setRetrying(false);
    });
  };
  return (
    <View
      testID={testID}
      style={{
        flexDirection: "row",
        alignItems: "center",
        gap: space.sm,
        paddingStart: space.xxl,
        paddingEnd: space.sm,
        paddingVertical: space.xs,
        backgroundColor: semantic.panel,
      }}
    >
      <Icon.cloudOff size={16} color={semantic.warning} />
      <Text testID={`${testID}-text`} style={[ty.secondary, { color: semantic.dim, flex: 1 }]}>
        {t("offline.notice")}
      </Text>
      <Button
        testID={`${testID}-retry`}
        variant="subtle"
        loading={retrying}
        accessibilityLabel={retrying ? t("offline.retrying") : t("offline.retry")}
        onPress={retry}
      >
        {t("offline.retry")}
      </Button>
    </View>
  );
}

export const OfflineNotice = observer(OfflineNoticeView);
