// Keeping optimistic sends on screen across a refetch (#1291) and the durable outbox's unsent rows (#1335). Pure.

export interface StubLike {
  id: string;
  pending?: boolean;
  failed?: boolean;
  /** The DS refused it for good: the outbox will not try again. */
  rejected?: boolean;
  /** The core's id for this send (#1335), named by Retry and Discard. */
  outboxId?: string;
  retryable?: boolean;
}

export function isLocalStub(m: StubLike): boolean {
  return m.id.startsWith("pending-") && (m.pending === true || m.failed === true);
}

export type Order = "newestFirst" | "oldestFirst";

/** A refetch's rows with cached stubs carried over; a FAILED stub the store lacks gets `retryable: false`. */
export function carryStubs<M extends StubLike>(
  fetched: M[],
  cached: ReadonlyArray<M> | undefined,
  order: Order = "newestFirst",
): M[] {
  const stored = new Set(fetched.map((m) => m.id));
  const stubs = (cached ?? [])
    .filter((m) => isLocalStub(m) && !(m.outboxId && stored.has(m.outboxId)))
    .map((m) => (m.failed === true ? { ...m, retryable: false } : m));
  if (stubs.length === 0) {
    return fetched;
  }
  return order === "newestFirst" ? [...stubs, ...fetched] : [...fetched, ...stubs];
}

interface LocalFile {
  id: string;
  object_key: string;
  localPreviewUri?: string;
}

/**
 * A stored unsent row has no file to show: the store knows neither the picked file nor its id (#2601).
 * Lend it both from the cached row of the same message, so its attachments still draw and open. Once a
 * file is uploaded the store's own id stands, and `follow` links the picked one to it for an open viewer.
 */
export function carryLocalFiles<M extends StubLike & { attachments?: LocalFile[] }>(
  fetched: M[],
  cached: ReadonlyArray<M> | undefined,
  follow: (from: string, to: string) => void,
): M[] {
  const local = new Map<string, LocalFile[]>();
  for (const m of cached ?? []) {
    if (m.attachments?.some((a) => a.localPreviewUri)) {
      local.set(m.outboxId ?? m.id, m.attachments);
    }
  }
  if (local.size === 0) {
    return fetched;
  }
  return fetched.map((m) => {
    const files = local.get(m.id);
    if (!files || !m.attachments) {
      return m;
    }
    const attachments = m.attachments.map((a, i) => {
      const file = files[i];
      if (!file?.localPreviewUri) {
        return a;
      }
      if (a.object_key) {
        follow(file.id, a.id);
        return a;
      }
      return { ...a, id: file.id, localPreviewUri: file.localPreviewUri };
    });
    return { ...m, attachments };
  });
}

/** The rows once a send settled, whatever a refetch did in between. */
export function settleSend<M extends StubLike>(
  rows: ReadonlyArray<M>,
  stubId: string,
  confirmed: M,
  order: Order = "newestFirst",
): M[] {
  if (rows.some((m) => m.id === confirmed.id)) {
    return rows
      .filter((m) => m.id !== stubId)
      .map((m) => (m.id === confirmed.id ? confirmed : m));
  }
  if (rows.some((m) => m.id === stubId)) {
    return rows.map((m) => (m.id === stubId ? confirmed : m));
  }
  return order === "newestFirst" ? [confirmed, ...rows] : [...rows, confirmed];
}

export type SendState = "pending" | "failed" | "rejected";

/** A pending row looks sent but offers no actions until delivered. */
export function unsentFlags(
  id: string,
  sendState: SendState | null | undefined,
): Pick<StubLike, "pending" | "failed" | "rejected" | "outboxId"> {
  if (sendState === "pending") {
    return { pending: true, outboxId: id };
  }
  if (sendState === "failed") {
    return { failed: true, outboxId: id };
  }
  if (sendState === "rejected") {
    return { failed: true, rejected: true, outboxId: id };
  }
  return {};
}

/** Why an unsent row is unsent: the outbox resends a `failed` row on reconnect; nothing resends the rest. */
export type UnsentReason = "willResend" | "notDelivered";

export function unsentReason(m: StubLike): UnsentReason | null {
  if (m.failed !== true) {
    return null;
  }
  return m.rejected === true || m.retryable === false
    ? "notDelivered"
    : "willResend";
}

/** The id for `retry_message`, or null when the core never stored the send. */
export function retryTarget(m: StubLike): string | null {
  if (m.failed !== true || !m.outboxId || m.retryable === false) {
    return null;
  }
  return m.outboxId;
}

export function mapOutboxRows<M extends StubLike>(
  rows: ReadonlyArray<M>,
  outboxId: string,
  fn: (m: M) => M,
): M[] {
  return rows.map((m) => (m.outboxId === outboxId || m.id === outboxId ? fn(m) : m));
}

export function withoutOutboxRows<M extends StubLike>(
  rows: ReadonlyArray<M>,
  outboxId: string,
): M[] {
  return rows.filter((m) => m.outboxId !== outboxId && m.id !== outboxId);
}

/** A change drawn before the core has stored it: rewrites one row. */
export type LocalChange<M> = (m: M) => M;

/**
 * Rows with the edits and deletes still in flight laid over them (#2141). The core writes the
 * row only once the DS took the change (#1555), seconds later, so a refetch in between reads the
 * old row; this keeps what the user did on screen until the change settles. Keyed by the core's
 * id, which a pending row's stub carries as `outboxId`.
 */
export function applyLocalChanges<M extends StubLike>(
  rows: M[],
  changes: ReadonlyMap<string, LocalChange<M>>,
): M[] {
  if (changes.size === 0) {
    return rows;
  }
  return rows.map((m) => {
    const change = changes.get(m.id) ?? (m.outboxId ? changes.get(m.outboxId) : undefined);
    return change ? change(m) : m;
  });
}

/** One row put back as it was (a refused change), wherever it sits now; the rest untouched. */
export function restoreRow<M extends StubLike>(rows: M[], id: string, before: M): M[] {
  return rows.map((m) => (m.id === id || m.outboxId === id ? before : m));
}
