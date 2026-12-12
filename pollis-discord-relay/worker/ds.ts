// The relay's calls to the Pollis Delivery Service (#1180): it writes a moving group's records
// and files as that group's ingest writer (`Authorization: Bearer <writer secret>`) and reads
// nothing but the group's newest ingest public key. Routes: `pollis-api/src/ingest.rs`.

import { type Env, readSecret } from "./env.ts";

export interface DsResult {
  status: number;
  body: Record<string, unknown>;
  /** The DS's refusal code (`stale_key`, `server_taken`, …), from `{ code }`. */
  code: string | null;
}

export function dsBase(env: Env): string {
  return (env.DS_URL || "https://api.pollis.com").replace(/\/+$/, "");
}

/** The dev DS's access key to send, if this relay has one: the first of `old,new`, trimmed. */
export async function devKey(env: Env): Promise<string | undefined> {
  const raw = await readSecret(env.DS_DEV_KEY);
  const first = raw?.split(",")[0]?.trim();
  return first || undefined;
}

export async function dsPost(env: Env, path: string, body: unknown, writer?: string): Promise<DsResult> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (writer) {
    headers.authorization = `Bearer ${writer}`;
  }
  const key = await devKey(env);
  if (key) {
    headers["x-pollis-dev-key"] = key;
  }
  const doFetch = env.DS_FETCH ?? ((r: Request) => fetch(r));
  let res: Response;
  try {
    res = await doFetch(new Request(dsBase(env) + path, { method: "POST", headers, body: JSON.stringify(body) }));
  } catch {
    return { status: 502, body: {}, code: null };
  }
  let parsed: Record<string, unknown> = {};
  try {
    parsed = (await res.json()) as Record<string, unknown>;
  } catch {
    parsed = {};
  }
  return { status: res.status, body: parsed, code: typeof parsed.code === "string" ? parsed.code : null };
}
