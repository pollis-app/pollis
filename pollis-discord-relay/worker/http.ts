// JSON responses, errors and the internal Durable Object call convention.

import type { DoNamespace } from "./env.ts";

export const MAX_BODY_BYTES = 256 * 1024;

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" },
  });
}

export function error(status: number, code: string, message: string, extra?: Record<string, unknown>): Response {
  return json({ error: code, message, ...(extra ?? {}) }, status);
}

/** Thrown inside handlers; turned into an error response at the edge. */
export class HttpError extends Error {
  status: number;
  code: string;
  extra?: Record<string, unknown>;
  constructor(status: number, code: string, message: string, extra?: Record<string, unknown>) {
    super(message);
    this.status = status;
    this.code = code;
    this.extra = extra;
  }
}

export function badRequest(message: string): HttpError {
  return new HttpError(400, "bad_request", message);
}

export function toResponse(e: unknown): Response {
  if (e instanceof HttpError) {
    return error(e.status, e.code, e.message, e.extra);
  }
  return error(500, "internal", "Something went wrong in the relay.");
}

/** Reads a JSON object body, bounded in size. */
export async function readJsonObject(request: Request): Promise<Record<string, unknown>> {
  const text = await request.text();
  if (text.length > MAX_BODY_BYTES) {
    throw new HttpError(413, "payload_too_large", "The request body is too large.");
  }
  if (text.trim() === "") {
    return {};
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw badRequest("The request body is not valid JSON.");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw badRequest("The request body must be a JSON object.");
  }
  return parsed as Record<string, unknown>;
}

export function stub(ns: DoNamespace, name: string) {
  return ns.get(ns.idFromName(name));
}

/** Calls an internal Durable Object operation: POST https://do/<op> with a JSON body, redirects not followed. */
export async function callDo(ns: DoNamespace, name: string, op: string, body: unknown): Promise<Response> {
  return stub(ns, name).fetch(
    new Request(`https://do/${op}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
      // An op may answer with a redirect for the browser (back to the app, `pollis://…`): hand
      // it back as is. Following it would fetch that URL from the same object again.
      redirect: "manual",
    }),
  );
}

export async function callDoJson<T = Record<string, unknown>>(
  ns: DoNamespace,
  name: string,
  op: string,
  body: unknown,
): Promise<{ status: number; body: T }> {
  const res = await callDo(ns, name, op, body);
  return { status: res.status, body: (await res.json()) as T };
}

/** Parses an internal op request inside a Durable Object. */
export async function opOf(request: Request): Promise<{ op: string; body: Record<string, unknown> }> {
  const op = new URL(request.url).pathname.replace(/^\/+/, "");
  const body = (await request.json().catch(() => ({}))) as Record<string, unknown>;
  return { op, body };
}
