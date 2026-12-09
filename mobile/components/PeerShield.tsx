// The shield beside a peer in the DM list and member lists (#2481): desktop's
// frontend/src/components/ui/PeerShield.tsx, from the same `list_peer_verifications` flags.

import { View } from "react-native";
import type { TFunction } from "i18next";
import { Icon } from "./icons";
import { semantic } from "../theme/tokens";
import {
  peerShieldKind,
  type PeerShieldKind,
  type PeerVerificationFlags,
} from "../lib/peerShield";

/** What the shield says, for the row's own spoken label (the glyph itself is hidden from readers). */
export function peerShieldLabel(
  flags: PeerVerificationFlags | undefined,
  t: TFunction,
): string | null {
  const kind = peerShieldKind(flags);
  if (kind === "changed") {
    return t("dms:list.keyChanged");
  }
  if (kind === "verified") {
    return t("dms:list.verified");
  }
  return null;
}

/**
 * Warning-toned alert while the peer's key changed, the accent check while they are verified,
 * nothing otherwise. Test ids are `<prefix>-key-changed-<id>` and `<prefix>-verified-<id>`.
 */
export function PeerShield({
  flags,
  testIDPrefix,
  id,
  size = 16,
}: {
  flags: PeerVerificationFlags | undefined;
  testIDPrefix: string;
  id: string;
  size?: number;
}) {
  const kind: PeerShieldKind | null = peerShieldKind(flags);
  if (!kind) {
    return null;
  }
  const changed = kind === "changed";
  return (
    <View
      testID={`${testIDPrefix}-${changed ? "key-changed" : "verified"}-${id}`}
      importantForAccessibility="no-hide-descendants"
      accessibilityElementsHidden
      style={{ flexShrink: 0, alignSelf: "center" }}
    >
      {changed ? (
        <Icon.shieldAlert size={size} color={semantic.warning} />
      ) : (
        <Icon.shieldCheck size={size} color={semantic.accent} />
      )}
    </View>
  );
}
