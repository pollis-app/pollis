import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Card } from "../ui";
import { semantic, type as ty, space } from "../../theme/tokens";
import { activeLocale } from "../../i18n";
import type { MoveStatus } from "../../lib/discordMove";

/** A finished move (#1180): where it came from, that everything stays, the lock, and who moved. */
export function MoveFinishedCard({ status }: { status: MoveStatus }) {
  const { t } = useTranslation("import");
  const n = (v: number) => v.toLocaleString(activeLocale());
  return (
    <Card style={{ gap: space.md }} testID="move-finished">
      <Text style={ty.heading}>{t("move.finished.title", { server: status.server_name ?? "Discord" })}</Text>
      <Text style={ty.secondary}>{t("move.finished.lead")}</Text>
      {status.lock_channels ? <Text style={ty.secondary}>{t("move.finished.locked")}</Text> : null}
      <View>
        <Text style={[ty.secondary, { color: semantic.text }]}>
          {t("move.finished.people", { moved: n(status.people.moved), total: n(status.people.total) })}
        </Text>
      </View>
    </Card>
  );
}
