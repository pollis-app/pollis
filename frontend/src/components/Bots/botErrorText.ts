import type { TFunction } from "i18next";
import { errorMessage } from "../../utils/errorMessage";
import { botErrorKind } from "../../utils/bots";
import { isAppNotAvailableError } from "../../utils/botApps";

/** What a Bots page says about a failed pairing, add-host, revoke or delete (#1182). */
export function botErrorText(err: unknown, t: TFunction<"channels">, fallback: string): string {
  // #2387: Pollis no longer serves this App, so adding it (which approves it) is refused.
  if (isAppNotAvailableError(err)) {
    return t("channels:bots.app.errors.notAvailable");
  }
  switch (botErrorKind(err)) {
    case "codeMismatch":
      return t("channels:bots.errors.codeMismatch");
    case "capReached":
      return t("channels:bots.errors.capReached");
    case "requestExpired":
      return t("channels:bots.errors.requestExpired");
    case "needsApp":
      return t("channels:bots.errors.needsApp");
    case "appNotApproved":
      return t("channels:bots.errors.appNotApproved");
    default:
      return errorMessage(err, fallback);
  }
}
