/**
 * Discord's app links reaching the desktop app (#2545), over `src-tauri/src/join_links.rs`.
 * Discord's pages open in the system browser; the relay's result page offers an "Open Pollis"
 * link: `pollis://discord-move?…` (a move's Add to server) or `pollis://discord-claim?n=…`
 * (Connect Discord). It is a convenience: the pages also check when the window regains focus,
 * and a move when its realtime status event arrives.
 */

import { subscribe } from "./invoke";

/** A `pollis://discord-move…` or `pollis://discord-claim…` link opened the app; the payload carries it. */
export function onAppLink(cb: (url: string) => void): () => void {
  return subscribe<{ url: string }>("app-link:received", (payload) => {
    if (payload && typeof payload.url === "string") {
      cb(payload.url);
    }
  });
}

/** The query of an app link, as `pollis://discord-move?…` carries it; null for another link. */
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
