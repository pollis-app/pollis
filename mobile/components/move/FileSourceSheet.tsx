import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { SheetOverlay } from "../chat/SheetOverlay";
import { type as ty } from "../../theme/tokens";
import { SOURCE_NAMES, type MoveSource } from "../../lib/discordMove";

/**
 * Slack, Telegram and Matrix (#1180): their history comes from an export file, read by the
 * on-device importer, which only desktop has. The sheet says what is needed, in plain words.
 */
export function FileSourceSheet({ source, onClose }: { source: Exclude<MoveSource["id"], "discord">; onClose: () => void }) {
  const { t } = useTranslation("mobile");
  const name = SOURCE_NAMES[source];
  return (
    <SheetOverlay title={t("move.file.title", { source: name })} onClose={onClose} testID={`sheet-move-file-${source}`}>
      <Text style={ty.body}>{t("move.file.lead", { source: name })}</Text>
      <Text style={ty.secondary}>{t(`move.file.how.${source}`)}</Text>
    </SheetOverlay>
  );
}
