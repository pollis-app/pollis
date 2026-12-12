/**
 * The app-owned sign-in window (#1180), over `src-tauri/src/auth_window.rs`: Discord's own pages
 * open there, never in the system browser. A page that navigates to an app link (`pollis://…`)
 * hands it back here and the window closes.
 */

import { invoke, subscribe } from "./invoke";

/** Open `url` in the sign-in window, titled `title`; replaces what it showed. */
export function openAuthWindow(url: string, title: string): Promise<void> {
  return invoke<void>("auth_window_open", { url, title });
}

/** Close the sign-in window, if it is open. */
export function closeAuthWindow(): Promise<void> {
  return invoke<void>("auth_window_close");
}

/** A page in the window went to an app link; the window has closed. */
export function onAuthWindowReturned(cb: (url: string) => void): () => void {
  return subscribe<{ url: string }>("auth-window:returned", (payload) => {
    if (payload && typeof payload.url === "string") {
      cb(payload.url);
    }
  });
}

/** The window went away (closed by hand, or after a return). */
export function onAuthWindowClosed(cb: () => void): () => void {
  return subscribe("auth-window:closed", () => cb());
}

/** The query of an app link the window returned, as `pollis://discord-move?…` carries it; null for another link. */
export function appLinkParams(url: string, path: string): Record<string, string> | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.protocol !== "pollis:") {
    return null;
  }
  // `pollis://discord-move?…`: the host is the path's first part.
  const where = `${parsed.host}${parsed.pathname}`.replace(/\/+$/, "");
  if (where !== path) {
    return null;
  }
  const out: Record<string, string> = {};
  parsed.searchParams.forEach((value, key) => {
    out[key] = value;
  });
  return out;
}
