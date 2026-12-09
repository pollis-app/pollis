// The "Verify this build" verdict (#2480): desktop's
// frontend/src/components/Security/BuildVerifyLine.tsx. Advisory, never blocking; the reason and
// the independent-verification guide show on `mismatch` and `unavailable`.

import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Txt, Button } from "../ui";
import { Icon } from "../icons";
import { semantic, space } from "../../theme/tokens";
import { openInBrowser } from "../../lib/openLink";
import type { BuildVerifyStatus } from "../../hooks/queries/useTransparency";

// The in-app check proves inclusion + hash match, not reproducibility; that's for rebuilders.
export const VERIFY_DOCS_URL = "https://pollis.com/artifacts.html";

const LABEL_KEYS: Record<BuildVerifyStatus, string> = {
  verified: "security.buildStatusVerified",
  pending: "security.buildStatusPending",
  mismatch: "security.buildStatusMismatch",
  unavailable: "security.buildStatusUnavailable",
};

// Only `mismatch` is warning-toned; getters, so a theme change re-reads them.
function look(status: BuildVerifyStatus): { glyph: typeof Icon.shield; color: string } {
  switch (status) {
    case "verified":
      return { glyph: Icon.shieldCheck, color: semantic.accent };
    case "pending":
      return { glyph: Icon.clock, color: semantic.muted };
    case "mismatch":
      return { glyph: Icon.shieldAlert, color: semantic.warning };
    case "unavailable":
      return { glyph: Icon.shieldQuestion, color: semantic.muted };
  }
}

export function BuildVerifyLine({
  status,
  detail,
  testID = "own-build-verify",
}: {
  status: BuildVerifyStatus;
  /** Shown as the reason on `mismatch` and `unavailable`. */
  detail: string;
  testID?: string;
}) {
  const { t } = useTranslation("settings");
  const { glyph: Glyph, color } = look(status);
  const showReason = status === "mismatch" || status === "unavailable";

  return (
    <View testID={testID} style={{ gap: space.xs }}>
      <View style={{ flexDirection: "row", alignItems: "center", gap: space.xs }}>
        <Glyph size={16} color={color} />
        <Txt testID={`${testID}-${status}`} variant="secondary" style={{ color, flexShrink: 1 }}>
          {t(LABEL_KEYS[status])}
        </Txt>
      </View>
      {showReason && detail ? (
        <Txt testID={`${testID}-reason`} variant="secondary">
          {detail}
        </Txt>
      ) : null}
      {showReason ? (
        <View style={{ alignItems: "flex-start" }}>
          <Button
            variant="subtle"
            testID={`${testID}-learn-more`}
            onPress={() => openInBrowser(VERIFY_DOCS_URL)}
          >
            {t("security.buildVerifyGuideLink")}
          </Button>
        </View>
      ) : null}
    </View>
  );
}
