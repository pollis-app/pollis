import React from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/Button";
import { CopyButton } from "../ui/CopyButton";

interface DiscordWaitingActionsProps {
  /** Discord's page, as the system browser was asked to open it; Copy link is left out without it. */
  url: string | null;
  /** Ask again whether Discord's page came through (the window's focus does it too). */
  onCheckAgain: () => void;
  checking?: boolean;
  size?: "sm" | "md";
  /** Prefix of the buttons' test ids: `<prefix>-check-again`, `<prefix>-copy-link`. */
  testIdPrefix: string;
}

/**
 * The quiet actions while a Discord page is open in the system browser (#2545): Check again, and
 * Copy link for when the browser didn't open or the person would rather use another one. They sit
 * in the waiting step's actions row, after its own action and before Cancel.
 */
export const DiscordWaitingActions: React.FC<DiscordWaitingActionsProps> = ({
  url,
  onCheckAgain,
  checking = false,
  size = "md",
  testIdPrefix,
}) => {
  const { t } = useTranslation("import");
  return (
    <>
      <Button variant="ghost" size={size} disabled={checking} data-testid={`${testIdPrefix}-check-again`} onClick={onCheckAgain}>
        {t("move.link.checkAgain")}
      </Button>
      {url && (
        <CopyButton
          value={url}
          variant="ghost"
          size={size}
          data-testid={`${testIdPrefix}-copy-link`}
          labels={{ copy: t("move.link.copy"), copied: t("move.link.copied"), failed: t("move.link.copyFailed") }}
        />
      )}
    </>
  );
};
