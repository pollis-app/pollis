// Which shield a peer wears in the DM list and member lists (#2481); desktop's `PeerShield` draws the same rule.

export interface PeerVerificationFlags {
  verified: boolean;
  key_changed: boolean;
}

export type PeerShieldKind = "changed" | "verified";

/** Key changed overrides verified; neither draws nothing. */
export function peerShieldKind(flags: PeerVerificationFlags | undefined): PeerShieldKind | null {
  if (flags?.key_changed) {
    return "changed";
  }
  if (flags?.verified) {
    return "verified";
  }
  return null;
}

/** The newest notice was recorded after the flags were read, so they predate a re-pin: re-read them. */
export function flagsPredateNotice(
  flagsReadAt: number,
  newestNoticeDetectedAt: string | null | undefined,
): boolean {
  if (!newestNoticeDetectedAt || flagsReadAt <= 0) {
    return false;
  }
  const detected = Date.parse(newestNoticeDetectedAt);
  return Number.isFinite(detected) && detected > flagsReadAt;
}
