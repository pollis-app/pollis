import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Card } from "../ui";
import { semantic, type as ty } from "../../theme/tokens";

/**
 * The note on every App approval (#2389), the same copy as desktop: Apps are third-party, Pollis
 * doesn't review them, and whoever runs a host controls the bot, so add only Apps from people you
 * trust. A quiet card on the raised surface: no edge, no warning colour.
 */
export function AppTrustNote({ testID }: { testID: string }) {
  const { t } = useTranslation("channels");
  return (
    <Card testID={testID}>
      <Text style={[ty.secondary, { color: semantic.dim }]}>{t("bots.app.trustNote")}</Text>
    </Card>
  );
}
