// Every Discord REST call goes through the `DiscordApi` singleton Durable Object, which keeps
// Discord's rate-limit state for the one bot that serves every moving group.
//
// - Global: at most 45 requests a second (Discord allows 50), plus any global 429 back-off.
// - Per route: the `X-RateLimit-Bucket` / `-Remaining` / `-Reset-After` headers.
// - A wait of up to ~1 s is slept out. Anything longer is returned as `rate_limited` with the
//   wait, so `/v1/pull` can answer with what it has and `retry_after_ms`.
//
// The same object also holds the global quota for claim sign-ins (#2465): one counter per
// minute over everyone, no per-client anything, so nothing about a client (an address, a
// header) is ever looked at or kept.

import { type DoState, type Env, discordApiBase, now, readSecret, sleep, SINGLETON } from "./env.ts";
import { callDoJson, json, opOf } from "./http.ts";
import { FILE_OUTCOME_KINDS } from "./files.ts";
import { FakeDiscord, testSigninOn } from "./testsignin.ts";

export const GLOBAL_PER_SECOND = 45;
export const MAX_WAIT_MS = 1000;
export const USER_AGENT = "DiscordBot (https://pollis.com, 1)";
export const CLAIMS_PER_MINUTE = 120;

export interface DiscordCall {
  method: "GET" | "POST" | "DELETE" | "PATCH" | "PUT";
  path: string;
  query?: Record<string, string>;
  // bot: `Authorization: Bot <token>`; bearer: a user token (never stored); client: the OAuth
  // token exchange, which carries client_id + client_secret in the form instead.
  auth: "bot" | "bearer" | "client";
  bearer?: string;
  form?: Record<string, string>;
  /** A JSON body (a bot post, a permission overwrite). */
  json?: unknown;
}

export type DiscordResult =
  | { kind: "ok"; status: number; body: unknown }
  | { kind: "error"; status: number; body: unknown }
  | { kind: "rate_limited"; retry_after_ms: number };

/** Route key (method + path with ids masked, the major parameter kept) for bucket lookup. */
export function routeKey(method: string, path: string): { route: string; major: string } {
  const parts = path.split("?")[0].split("/");
  let major = "";
  const masked = parts.map((part, i) => {
    if (!/^[0-9]+$/.test(part)) {
      return part;
    }
    if (!major && i > 0 && ["channels", "guilds", "webhooks"].includes(parts[i - 1])) {
      major = part;
      return ":major";
    }
    return ":id";
  });
  return { route: `${method} ${masked.join("/")}`, major };
}

interface Bucket {
  remaining: number;
  resetAt: number;
}

export class RateLimiter {
  sent: number[] = [];
  globalUntil = 0;
  routeBucket = new Map<string, string>();
  buckets = new Map<string, Bucket>();
  perSecond: number;

  constructor(perSecond = GLOBAL_PER_SECOND) {
    this.perSecond = perSecond;
  }

  private bucketKey(route: string, major: string): string {
    return `${this.routeBucket.get(route) ?? route}|${major}`;
  }

  /** Milliseconds to wait before this route may be called; 0 = go. */
  waitFor(route: string, major: string, t: number): number {
    this.sent = this.sent.filter((s) => s > t - 1000);
    let wait = 0;
    if (this.sent.length >= this.perSecond) {
      wait = this.sent[0] + 1000 - t;
    }
    wait = Math.max(wait, this.globalUntil - t);
    const b = this.buckets.get(this.bucketKey(route, major));
    if (b && b.remaining <= 0 && b.resetAt > t) {
      wait = Math.max(wait, b.resetAt - t);
    }
    return Math.max(0, Math.ceil(wait));
  }

  take(route: string, major: string, t: number): void {
    this.sent.push(t);
    const b = this.buckets.get(this.bucketKey(route, major));
    if (b && b.resetAt > t) {
      b.remaining -= 1;
    }
  }

  update(route: string, major: string, headers: Headers, t: number): void {
    const hash = headers.get("x-ratelimit-bucket");
    if (hash) {
      this.routeBucket.set(route, hash);
    }
    const remaining = headers.get("x-ratelimit-remaining");
    const resetAfter = headers.get("x-ratelimit-reset-after");
    if (remaining !== null && resetAfter !== null) {
      const r = Number(remaining);
      const s = Number(resetAfter);
      if (Number.isFinite(r) && Number.isFinite(s)) {
        this.buckets.set(this.bucketKey(route, major), { remaining: r, resetAt: t + s * 1000 });
      }
    }
  }

  on429(route: string, major: string, retryMs: number, global: boolean, t: number): void {
    if (global) {
      this.globalUntil = Math.max(this.globalUntil, t + retryMs);
    } else {
      this.buckets.set(this.bucketKey(route, major), { remaining: 0, resetAt: t + retryMs });
    }
  }
}

/** `retry_after` of a 429: the JSON body (seconds, float), else the Retry-After header. */
export function retryAfterMs(headers: Headers, body: unknown): number {
  const fromBody = (body as { retry_after?: unknown } | null)?.retry_after;
  if (typeof fromBody === "number" && Number.isFinite(fromBody)) {
    return Math.ceil(fromBody * 1000);
  }
  const h = Number(headers.get("retry-after"));
  return Number.isFinite(h) && h > 0 ? Math.ceil(h * 1000) : 1000;
}

const FILE_OUTCOMES_KEY = "file_outcomes";

export class DiscordApi {
  state: DoState;
  env: Env;
  limiter = new RateLimiter();
  fake = new FakeDiscord();

  constructor(state: DoState, env: Env) {
    this.state = state;
    this.env = env;
  }

  async fetch(request: Request): Promise<Response> {
    const { op, body } = await opOf(request);
    if (op === "call") {
      return json(await this.call(body as unknown as DiscordCall));
    }
    if (op === "claim_quota") {
      return json(await this.quota("claims", CLAIMS_PER_MINUTE));
    }
    // #2545: what became of every move's files, summed. Counts only: no move, group, server,
    // file name or link is kept with them.
    if (op === "file_outcomes_add") {
      const totals = (await this.state.storage.get<Record<string, number>>(FILE_OUTCOMES_KEY)) ?? {};
      for (const k of FILE_OUTCOME_KINDS) {
        const v = (body as Record<string, unknown>)[k];
        if (typeof v === "number" && Number.isInteger(v) && v > 0) {
          totals[k] = (totals[k] ?? 0) + v;
        }
      }
      await this.state.storage.put(FILE_OUTCOMES_KEY, totals);
      return json({ ok: true });
    }
    if (op === "file_outcomes") {
      const totals = (await this.state.storage.get<Record<string, number>>(FILE_OUTCOMES_KEY)) ?? {};
      return json(Object.fromEntries(FILE_OUTCOME_KINDS.map((k) => [k, totals[k] ?? 0])));
    }
    return json({ error: "not_found" }, 404);
  }

  /** A fixed one-minute window over everyone (`key` names the counter), no per-client anything. */
  async quota(key: string, perMinute: number): Promise<{ ok: boolean; retry_after_ms: number }> {
    const t = now(this.env);
    const window = Math.floor(t / 60000);
    const rec = (await this.state.storage.get<{ window: number; count: number }>(key)) ?? {
      window,
      count: 0,
    };
    const current = rec.window === window ? rec : { window, count: 0 };
    if (current.count >= perMinute) {
      return { ok: false, retry_after_ms: (window + 1) * 60000 - t };
    }
    current.count += 1;
    await this.state.storage.put(key, current);
    return { ok: true, retry_after_ms: 0 };
  }

  async call(c: DiscordCall): Promise<DiscordResult> {
    // The dev relay's test servers never reach Discord.
    if (testSigninOn(this.env) && FakeDiscord.handles(c)) {
      return this.fake.call(c, now(this.env));
    }
    const { route, major } = routeKey(c.method, c.path);
    const headers = new Headers({ "user-agent": USER_AGENT });
    let body: string | undefined;
    if (c.auth === "bot") {
      const token = await readSecret(this.env.DISCORD_BOT_TOKEN);
      if (!token) {
        return { kind: "error", status: 500, body: { message: "bot token not configured" } };
      }
      headers.set("authorization", `Bot ${token}`);
    } else if (c.auth === "bearer") {
      headers.set("authorization", `Bearer ${c.bearer ?? ""}`);
    }
    if (c.auth === "client" || c.form) {
      const form = new URLSearchParams(c.form ?? {});
      if (c.auth === "client") {
        const secret = await readSecret(this.env.DISCORD_CLIENT_SECRET);
        if (!secret) {
          return { kind: "error", status: 500, body: { message: "client secret not configured" } };
        }
        form.set("client_id", this.env.DISCORD_CLIENT_ID);
        form.set("client_secret", secret);
      }
      headers.set("content-type", "application/x-www-form-urlencoded");
      body = form.toString();
    } else if (c.json !== undefined) {
      headers.set("content-type", "application/json");
      body = JSON.stringify(c.json);
    }
    const qs = c.query && Object.keys(c.query).length > 0 ? "?" + new URLSearchParams(c.query).toString() : "";
    const url = discordApiBase(this.env) + c.path + qs;
    const doFetch = this.env.DISCORD_FETCH ?? ((r: Request) => fetch(r));

    for (let attempt = 0; attempt < 4; attempt++) {
      const wait = this.limiter.waitFor(route, major, now(this.env));
      if (wait > MAX_WAIT_MS) {
        return { kind: "rate_limited", retry_after_ms: wait };
      }
      if (wait > 0) {
        await sleep(this.env, wait);
        continue;
      }
      this.limiter.take(route, major, now(this.env));
      let res: Response;
      try {
        res = await doFetch(new Request(url, { method: c.method, headers, body }));
      } catch {
        return { kind: "error", status: 502, body: null };
      }
      const t = now(this.env);
      this.limiter.update(route, major, res.headers, t);
      const text = await res.text();
      let parsed: unknown = null;
      if (text) {
        try {
          parsed = JSON.parse(text);
        } catch {
          parsed = null;
        }
      }
      if (res.status === 429) {
        const retry = retryAfterMs(res.headers, parsed);
        const global =
          res.headers.get("x-ratelimit-global") === "true" || (parsed as { global?: unknown } | null)?.global === true;
        this.limiter.on429(route, major, retry, global, t);
        if (retry > MAX_WAIT_MS) {
          return { kind: "rate_limited", retry_after_ms: retry };
        }
        continue;
      }
      if (res.status >= 200 && res.status < 300) {
        return { kind: "ok", status: res.status, body: parsed };
      }
      return { kind: "error", status: res.status, body: parsed };
    }
    return { kind: "rate_limited", retry_after_ms: MAX_WAIT_MS };
  }
}

/** Calls Discord through the DiscordApi singleton. */
export async function discord(env: Env, c: DiscordCall): Promise<DiscordResult> {
  const res = await callDoJson<DiscordResult>(env.DISCORD_API_DO, SINGLETON, "call", c);
  return res.body;
}
