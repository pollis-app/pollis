// Where a push payload says to route (#1122/#1157): ONLY the opaque `h`, no conversationId fallback. Import-free for node tests.

export type PayloadRouting = { handle: string } | null;

export function readPayloadRouting(data: unknown): PayloadRouting {
  if (typeof data !== "object" || data === null) {
    return null;
  }
  const handle = (data as { h?: unknown }).h;
  if (typeof handle === "string" && handle.length > 0) {
    return { handle };
  }
  return null;
}

/**
 * A resolved handle (`resolve_push_handle`). `messageId` (#2531): a reaction handle's reacted
 * message; `isDm`: its conversation's kind, which a reaction handle's `kind` ("reaction") does not
 * say. Both absent for every other kind and from an older core or DS.
 */
export type Routing = { conversationId: string; kind: string; messageId?: string; isDm?: boolean };

/** The bridge's answer, checked field by field; null when it names no conversation. */
export function readRouting(resolved: unknown): Routing | null {
  if (typeof resolved !== "object" || resolved === null) {
    return null;
  }
  const r = resolved as Record<string, unknown>;
  if (typeof r.conversationId !== "string" || typeof r.kind !== "string") {
    return null;
  }
  const out: Routing = { conversationId: r.conversationId, kind: r.kind };
  if (typeof r.messageId === "string" && r.messageId.length > 0) {
    out.messageId = r.messageId;
  }
  if (typeof r.isDm === "boolean") {
    out.isDm = r.isDm;
  }
  return out;
}
