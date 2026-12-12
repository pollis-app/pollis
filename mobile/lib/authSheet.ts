// Discord's own screens (adding the bot, Connect Discord; #1180) open in the system sign-in sheet:
// ASWebAuthenticationSession on iOS, a Custom Tab on Android. Pollis's relay sends the browser back
// to a `pollis://` app link. On iOS the sheet hands that link straight back here and the router
// never sees it; on Android the link also reaches the router, which opens the route registered for
// it. Both roads finish through `finishOnce`, so one return is finished exactly once.

import * as WebBrowser from "expo-web-browser";
import { KeyboardController } from "react-native-keyboard-controller";

export { finishOnce, finishStarted } from "./finishOnce";

export type SheetOutcome = { kind: "returned"; url: string } | { kind: "closed" };

/**
 * Open `url` in the system sign-in sheet and wait for it to come back to `returnUrl`. Resolves
 * `closed` when the person shuts the sheet (or Android cannot report the return; the app link
 * then arrives through the router instead).
 */
export async function openAuthSheet(url: string, returnUrl: string): Promise<SheetOutcome> {
  void KeyboardController.dismiss();
  const result = await WebBrowser.openAuthSessionAsync(url, returnUrl, {
    // Not ephemeral: a person already signed in to Discord in the browser stays signed in, as
    // Discord's own sign-in expects. Nothing Pollis-related is stored there.
    showInRecents: false,
  });
  if (result.type === "success" && typeof result.url === "string") {
    return { kind: "returned", url: result.url };
  }
  return { kind: "closed" };
}
