import React from "react";
import { useTranslation } from "react-i18next";
import { ShieldAlert, ShieldCheck } from "lucide-react";
import type { PeerVerificationState } from "../../hooks/queries/useUserProfile";

interface PeerShieldProps {
  /** The peer's flags from `usePeerVerificationMap`; absent draws nothing. */
  state: PeerVerificationState | undefined;
  /** Test ids are `<prefix>-changed-<id>` and `<prefix>-verified-<id>`. */
  testIdPrefix: string;
  id: string;
  size?: number;
  /** Class for the glyph itself, e.g. the sidebar's rem-sized icons. */
  iconClassName?: string;
}

/**
 * The shield beside a peer in the DM lists and member lists (#874, #2481): an alert while their
 * key changed, a check while they are verified, nothing otherwise. Key changed overrides verified.
 * Mobile's `PeerShield` draws the same two states from the same query.
 */
export const PeerShield: React.FC<PeerShieldProps> = ({
  state,
  testIdPrefix,
  id,
  size = 14,
  iconClassName,
}) => {
  const { t } = useTranslation("dms");
  if (state?.key_changed) {
    return (
      <span
        data-testid={`${testIdPrefix}-changed-${id}`}
        title={t("list.keyChanged")}
        aria-label={t("list.keyChanged")}
        role="img"
        className="inline-flex shrink-0 text-warning"
      >
        <ShieldAlert size={size} className={iconClassName} aria-hidden="true" />
      </span>
    );
  }
  if (state?.verified) {
    return (
      <span
        data-testid={`${testIdPrefix}-verified-${id}`}
        title={t("list.verified")}
        aria-label={t("list.verified")}
        role="img"
        className="inline-flex shrink-0 text-accent"
      >
        <ShieldCheck size={size} className={iconClassName} aria-hidden="true" />
      </span>
    );
  }
  return null;
};
