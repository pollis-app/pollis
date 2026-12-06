import React from "react";
import { useTranslation } from "react-i18next";
import { NameTag } from "./NameTag";

interface BotBadgeProps {
  /** The bot's group; names who manages it in the tooltip. Omitted, the tooltip says "Bot". */
  groupName?: string;
  "data-testid"?: string;
}

/**
 * The Bot badge (#1182): marks a bot account beside its name in the member list, on its
 * messages and in mentions. A quiet `NameTag`; Terminal reads `[bot]`. Its tooltip says who
 * manages the bot ("Managed by the admins of Acme"); the bot's profile says it in words too, so
 * nothing hides behind a hover.
 */
export const BotBadge: React.FC<BotBadgeProps> = ({ groupName, "data-testid": testId = "bot-badge" }) => {
  const { t } = useTranslation("channels");
  const managedBy = groupName ? t("bots.badge.managedBy", { group: groupName }) : undefined;
  return (
    <NameTag
      data-testid={testId}
      title={managedBy ?? t("bots.badge.label")}
      label={t("bots.badge.label")}
      terminalLabel={t("bots.badge.labelTerminal")}
    />
  );
};
