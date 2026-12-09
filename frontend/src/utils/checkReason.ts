// The reason a transparency check (account-key audit, "verify this build") came out as it did,
// in the user's language (#2340). pollis-core sends it as `reason` beside the English `detail`
// (`CheckReason` in pollis-core/src/commands/transparency.rs); a reason this build does not know,
// or a core from before reasons, shows `detail` as before.
// mobile/lib/checkReason.ts is a copy; mobile/tests/check-reason.test.ts keeps the two identical
// and every Rust kind mapped.
import i18n from "i18next";

/** `CheckReason`, as serde tags it. */
export type CheckReason =
  | { kind: "log_key_untrusted" }
  | { kind: "log_key_set_unattributed" }
  | { kind: "history_invalid" }
  | { kind: "release_log_invalid" }
  | { kind: "self_different_key"; version: number }
  | { kind: "self_newer_key"; published: number; local: number }
  | { kind: "peer_key_absent" }
  | { kind: "build_not_attested"; release: string }
  | { kind: "log_key_unpinned" }
  | { kind: "log_unreachable" }
  | { kind: "build_unreadable" }
  | { kind: "build_no_fingerprint"; release: string }
  | { kind: "build_embedded" };

/** The reason in the user's language, or `detail` when there is none this build can word. */
export function checkReasonText(reason: CheckReason | null | undefined, detail: string): string {
  if (!reason) {
    return detail;
  }
  switch (reason.kind) {
    case "log_key_untrusted":
      return i18n.t("errors:transparency.logKeyUntrusted");
    case "log_key_set_unattributed":
      return i18n.t("errors:transparency.logKeySetUnattributed");
    case "history_invalid":
      return i18n.t("errors:transparency.historyInvalid");
    case "release_log_invalid":
      return i18n.t("errors:transparency.releaseLogInvalid");
    case "self_different_key":
      return i18n.t("errors:transparency.selfDifferentKey", { version: reason.version });
    case "self_newer_key":
      return i18n.t("errors:transparency.selfNewerKey", { published: reason.published, local: reason.local });
    case "peer_key_absent":
      return i18n.t("errors:transparency.peerKeyAbsent");
    case "build_not_attested":
      return i18n.t("errors:transparency.buildNotAttested", { release: reason.release });
    case "log_key_unpinned":
      return i18n.t("errors:transparency.logKeyUnpinned");
    case "log_unreachable":
      return i18n.t("errors:transparency.logUnreachable");
    case "build_unreadable":
      return i18n.t("errors:transparency.buildUnreadable");
    case "build_no_fingerprint":
      return i18n.t("errors:transparency.buildNoFingerprint", { release: reason.release });
    case "build_embedded":
      return i18n.t("errors:transparency.buildEmbedded");
    default:
      return detail;
  }
}
