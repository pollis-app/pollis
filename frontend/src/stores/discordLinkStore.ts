import { makeAutoObservable } from "mobx";

/**
 * The Discord result link the app was opened with (#2545): `pollis://discord-move?…` (a move's
 * Add to server) or `pollis://discord-claim?n=…` (Connect Discord), the relay result page's "Open
 * Pollis". Held until the hook for its flow takes it (`useDiscordMoveReturns`,
 * `useDiscordClaimReturns`). A convenience only: those flows also ask the core on window focus.
 */
class DiscordLinkStore {
  pending: string | null = null;

  constructor() {
    makeAutoObservable(this);
  }

  /** The newest link wins. */
  receive(url: string) {
    this.pending = url;
  }

  /** The pending link's query when it is a `pollis://<path>` link, which is then cleared; else null. */
  take(path: "discord-move" | "discord-claim"): Record<string, string> | null {
    const params = this.pending ? appLinkParams(this.pending, path) : null;
    if (params) {
      this.pending = null;
    }
    return params;
  }
}

/** The query of an app link, as `pollis://discord-move?…` carries it; null for another link. */
export function appLinkParams(url: string, path: string): Record<string, string> | null {
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    return null;
  }
  if (parsed.protocol !== "pollis:") {
    return null;
  }
  // `pollis://discord-move?…`: the host is the path's first part.
  const where = `${parsed.host}${parsed.pathname}`.replace(/\/+$/, "").toLowerCase();
  if (where !== path) {
    return null;
  }
  const out: Record<string, string> = {};
  parsed.searchParams.forEach((value, key) => {
    out[key] = value;
  });
  return out;
}

export const discordLinkStore = new DiscordLinkStore();
