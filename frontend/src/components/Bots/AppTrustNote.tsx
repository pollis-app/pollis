import React from "react";
import { useTranslation } from "react-i18next";

/**
 * The note on every App approval (#2389): Apps are third-party, Pollis doesn't review them, and
 * whoever runs a host controls the bot, so add only Apps from people you trust. A quiet filled
 * block on the theme's raised surface: no edge, no warning colour.
 */
export const AppTrustNote: React.FC<{ testId: string }> = ({ testId }) => {
  const { t } = useTranslation("channels");
  return (
    <p data-testid={testId} className="rounded-panel bg-surface-raised px-4 py-3 text-secondary leading-relaxed text-dim">
      {t("bots.app.trustNote")}
    </p>
  );
};
