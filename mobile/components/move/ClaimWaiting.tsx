import { useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { useObserver } from "mobx-react-lite";
import * as Clipboard from "expo-clipboard";
import { Button } from "../ui";
import { Icon } from "../icons";
import { Hint, ErrorText } from "../groups/FormBits";
import { space } from "../../theme/tokens";
import { pendingClaimStore } from "../../stores/pendingClaimStore";
import { cancelDiscordClaim, pickUpDiscordClaim } from "../../hooks/queries/useDiscordClaims";

/**
 * A Connect Discord claim waiting on Discord's page (#2545), wherever it was started: the line
 * saying so, Copy link (the page works in any browser; only this device collects the answer),
 * Check again (the answer is otherwise collected on the next return to the app) and Cancel.
 */
export function ClaimWaiting({ testID = "claim-waiting", cancelTestID }: { testID?: string; cancelTestID?: string }) {
  const { t } = useTranslation("import");
  const url = useObserver(() => pendingClaimStore.pending?.url ?? null);
  const [copied, setCopied] = useState<"copied" | "failed" | null>(null);
  const [checking, setChecking] = useState(false);

  const copy = async () => {
    setCopied(null);
    if (!url) {
      return;
    }
    try {
      setCopied((await Clipboard.setStringAsync(url)) ? "copied" : "failed");
    } catch {
      setCopied("failed");
    }
  };

  return (
    <View style={{ gap: space.md }} testID={testID}>
      <Hint>{t("chat:discordClaim.waiting")}</Hint>
      <Button
        full
        variant="secondary"
        testID={`${testID}-copy`}
        icon={<Icon.copy size={20} />}
        disabled={!url}
        onPress={() => void copy()}
      >
        {t("move.link.copy")}
      </Button>
      {copied === "copied" ? (
        <View testID={`${testID}-copied`}>
          <Hint>{t("move.link.copied")}</Hint>
        </View>
      ) : null}
      {copied === "failed" ? <ErrorText>{t("move.link.copyFailed")}</ErrorText> : null}
      <Button
        full
        variant="secondary"
        testID={`${testID}-check`}
        loading={checking}
        onPress={() => {
          setChecking(true);
          void pickUpDiscordClaim().finally(() => setChecking(false));
        }}
      >
        {t("mobile:move.claimCheckAgain")}
      </Button>
      <Button full variant="subtle" testID={cancelTestID ?? `${testID}-cancel`} onPress={() => void cancelDiscordClaim()}>
        {t("common:actions.cancel")}
      </Button>
    </View>
  );
}
