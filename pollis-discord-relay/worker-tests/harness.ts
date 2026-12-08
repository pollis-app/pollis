/*
 * Test harness: in-memory Durable Object namespaces, a fake clock, and a mocked Discord (REST +
 * OAuth) that the relay reaches through the `DISCORD_FETCH` hook. No network anywhere.
 */

import worker, { DiscordApi, Gateway, Guild, Installation } from "../worker/index.ts";
import type { DoState, DoStorage, Env } from "../worker/env.ts";
import { base64url } from "../worker/crypto.ts";

// ---------------------------------------------------------------- Durable Object fakes

export class FakeStorage implements DoStorage {
  data = new Map<string, unknown>();
  alarm: number | null = null;

  async get<T>(key: string): Promise<T | undefined> {
    return this.data.has(key) ? (structuredClone(this.data.get(key)) as T) : undefined;
  }
  async put(key: string, value: unknown): Promise<void> {
    this.data.set(key, structuredClone(value));
  }
  async delete(key: string | string[]): Promise<boolean> {
    for (const k of Array.isArray(key) ? key : [key]) {
      this.data.delete(k);
    }
    return true;
  }
  async list<T>(options: { prefix?: string; limit?: number } = {}): Promise<Map<string, T>> {
    const keys = [...this.data.keys()].filter((k) => k.startsWith(options.prefix ?? "")).sort();
    const out = new Map<string, T>();
    for (const k of keys.slice(0, options.limit ?? keys.length)) {
      out.set(k, structuredClone(this.data.get(k)) as T);
    }
    return out;
  }
  async deleteAll(): Promise<void> {
    this.data.clear();
  }
  async getAlarm(): Promise<number | null> {
    return this.alarm;
  }
  async setAlarm(t: number): Promise<void> {
    this.alarm = t;
  }
  async deleteAlarm(): Promise<void> {
    this.alarm = null;
  }
}

interface DoInstance {
  fetch(r: Request): Promise<Response>;
  alarm?(): Promise<void>;
}

export class FakeNamespace<T extends DoInstance> {
  instances = new Map<string, T>();
  storages = new Map<string, FakeStorage>();
  make: (state: DoState) => T;

  constructor(make: (state: DoState) => T) {
    this.make = make;
  }
  idFromName(name: string): unknown {
    return name;
  }
  instance(name: string): T {
    let inst = this.instances.get(name);
    if (!inst) {
      const storage = new FakeStorage();
      this.storages.set(name, storage);
      inst = this.make({ storage });
      this.instances.set(name, inst);
    }
    return inst;
  }
  storage(name: string): FakeStorage {
    this.instance(name);
    return this.storages.get(name) as FakeStorage;
  }
  get(id: unknown) {
    return { fetch: (r: Request) => this.instance(String(id)).fetch(r) };
  }
  /** Runs every alarm that is due at `t`. */
  async runDueAlarms(t: number): Promise<number> {
    let ran = 0;
    for (const [name, storage] of this.storages) {
      if (storage.alarm !== null && storage.alarm <= t) {
        storage.alarm = null;
        await this.instances.get(name)?.alarm?.();
        ran += 1;
      }
    }
    return ran;
  }
}

// ---------------------------------------------------------------- mocked Discord

export const API = "https://discord.test/api/v10";
export const BOT_TOKEN = "test-bot-token";
export const CLIENT_ID = "123456789012345678";
export const CLIENT_SECRET = "test-client-secret";
export const ORIGIN = "https://discord-relay-dev.pollis.com";
export const EPOCH = 1420070400000n;

export function snowflake(ms: number, n = 0): string {
  return (((BigInt(ms) - EPOCH) << 22n) + BigInt(n)).toString();
}

export const G1 = "100000000000000001";
export const G2 = "100000000000000002";
export const U_OWNER = "200000000000000001";
export const U_MOD = "200000000000000002";
export const U_PLAIN = "200000000000000003";
export const U_ADMIN_EVERYONE = "200000000000000004";
export const U_OWNER2 = "200000000000000005";
export const R_MOD = "300000000000000001";
export const R_MEMBER = "300000000000000002";

export const CH = {
  CATEGORY: "400000000000000001",
  GENERAL: "400000000000000002",
  NEWS: "400000000000000003",
  VOICE: "400000000000000004",
  FORUM: "400000000000000005",
  EMPTY: "400000000000000006",
  QUIET: "400000000000000007",
  OTHER_GENERAL: "400000000000000101",
} as const;

export const T0 = Date.UTC(2026, 10, 1);

interface MockGuild {
  id: string;
  name: string;
  owner_id: string;
  roles: { id: string; name: string; permissions: string }[];
  members: Map<string, string[]>;
  channels: Record<string, unknown>[];
}

export interface Logged {
  method: string;
  path: string;
  query: string;
  auth: string | null;
}

export class MockDiscord {
  clock: { t: number };
  guilds = new Map<string, MockGuild>();
  messages = new Map<string, Record<string, unknown>[]>();
  botGuilds = new Set<string>();
  codes = new Map<string, { user_id: string; guild_id: string }>();
  tokens = new Map<string, string>();
  log: Logged[] = [];
  counter = 0;
  left: string[] = [];
  // Next responses forced to 429, matched by path regex.
  forced429: { re: RegExp; retry_after: number; global: boolean }[] = [];
  // Bucket state reported in X-RateLimit headers, per route.
  remaining = 40;

  constructor(clock: { t: number }) {
    this.clock = clock;
    const everyone = (perms: string) => ({ id: G1, name: "@everyone", permissions: perms });
    this.guilds.set(G1, {
      id: G1,
      name: "Dragon's Den <&>",
      owner_id: U_OWNER,
      roles: [
        everyone("1024"),
        { id: R_MOD, name: "Mods", permissions: "32" },
        { id: R_MEMBER, name: "Members", permissions: "66560" },
      ],
      members: new Map([
        [U_OWNER, []],
        [U_MOD, [R_MOD]],
        [U_PLAIN, [R_MEMBER]],
        [U_ADMIN_EVERYONE, []],
      ]),
      channels: [
        { id: CH.CATEGORY, type: 4, name: "Text Channels", position: 0, parent_id: null, guild_id: G1, nsfw: false },
        { id: CH.GENERAL, type: 0, name: "general", position: 1, parent_id: CH.CATEGORY, topic: "Hi", permission_overwrites: [], last_message_id: null, guild_id: G1, rate_limit_per_user: 0 },
        { id: CH.NEWS, type: 5, name: "announcements", position: 2, parent_id: CH.CATEGORY, topic: null, permission_overwrites: [], last_message_id: null, guild_id: G1 },
        { id: CH.VOICE, type: 2, name: "Lounge", position: 3, parent_id: null, permission_overwrites: [], last_message_id: null, guild_id: G1, bitrate: 64000 },
        { id: CH.FORUM, type: 15, name: "help", position: 4, parent_id: null, permission_overwrites: [], last_message_id: null, guild_id: G1 },
        { id: CH.EMPTY, type: 0, name: "empty", position: 5, parent_id: CH.CATEGORY, permission_overwrites: [], last_message_id: null, guild_id: G1 },
        { id: CH.QUIET, type: 0, name: "quiet", position: 6, parent_id: CH.CATEGORY, permission_overwrites: [], last_message_id: null, guild_id: G1 },
      ],
    });
    this.guilds.set(G2, {
      id: G2,
      name: "Other Place",
      owner_id: U_OWNER2,
      roles: [{ id: G2, name: "@everyone", permissions: "0" }],
      members: new Map([[U_OWNER2, []]]),
      channels: [
        { id: CH.OTHER_GENERAL, type: 0, name: "general", position: 0, parent_id: null, permission_overwrites: [], last_message_id: null, guild_id: G2 },
      ],
    });
    // 250 messages in #general a minute apart, 3 in #announcements, 1 in #quiet, 5 in Other Place.
    for (let i = 0; i < 250; i++) {
      this.addMessage(CH.GENERAL, T0 + i * 60_000, `general ${i}`, U_PLAIN, i % 50 === 7 ? 19 : 0);
    }
    for (let i = 0; i < 3; i++) {
      this.addMessage(CH.NEWS, T0 + i * 3_600_000, `news ${i}`, U_OWNER);
    }
    this.addMessage(CH.QUIET, T0, "quiet 0", U_OWNER);
    for (let i = 0; i < 5; i++) {
      this.addMessage(CH.OTHER_GENERAL, T0 + i * 1000, `secret of other place ${i}`, U_OWNER2);
    }
  }

  guildOf(channelId: string): MockGuild | undefined {
    for (const g of this.guilds.values()) {
      if (g.channels.some((c) => c.id === channelId)) {
        return g;
      }
    }
    return undefined;
  }

  addMessage(channelId: string, ms: number, content: string, author: string, type = 0): Record<string, unknown> {
    const list = this.messages.get(channelId) ?? [];
    // Snowflakes are unique across Discord: a global increment in the low bits.
    this.counter = (this.counter + 1) % 4096;
    const id = snowflake(ms, this.counter);
    const prev = list[list.length - 1];
    const m: Record<string, unknown> = {
      id,
      channel_id: channelId,
      type,
      author: { id: author, username: `user${author.slice(-1)}`, global_name: author === U_OWNER ? "Owner" : null, avatar: "abc", discriminator: "0" },
      content,
      timestamp: new Date(ms).toISOString(),
      edited_timestamp: null,
      attachments: content.endsWith("0") ? [{ id: "1", filename: "a.png", size: 1234, url: "https://cdn.discordapp.com/signed?ex=1", proxy_url: "https://media/x", content_type: "image/png" }] : [],
      embeds: [],
      mentions: [],
      pinned: false,
      ...(type === 19 && prev ? { message_reference: { message_id: prev.id, channel_id: channelId } } : {}),
      ...(content.endsWith("5") ? { sticker_items: [{ id: "9", name: "wave", format_type: 1 }] } : {}),
    };
    list.push(m);
    this.messages.set(channelId, list);
    const g = this.guildOf(channelId);
    const ch = g?.channels.find((c) => c.id === channelId);
    if (ch) {
      ch.last_message_id = id;
    }
    return m;
  }

  /** The user authorizes the bot for a guild on Discord's screen; returns the code. */
  /** A sign-in with `identify` only (a claim, #2465). */
  identify(userId: string): string {
    return this.authorize(userId, "");
  }

  authorize(userId: string, guildId: string): string {
    const code = `code-${this.codes.size + 1}`;
    this.codes.set(code, { user_id: userId, guild_id: guildId });
    return code;
  }

  private respond(status: number, body: unknown, route: string, extra: Record<string, string> = {}): Response {
    return new Response(body === null ? null : JSON.stringify(body), {
      status,
      headers: {
        "content-type": "application/json",
        "x-ratelimit-bucket": `bucket-${route}`,
        "x-ratelimit-limit": "50",
        "x-ratelimit-remaining": String(this.remaining),
        "x-ratelimit-reset-after": "1.0",
        ...extra,
      },
    });
  }

  fetch = async (req: Request): Promise<Response> => {
    const url = new URL(req.url);
    if (!url.href.startsWith(API)) {
      throw new Error(`unexpected network access: ${url.origin}`);
    }
    const path = url.pathname.slice(new URL(API).pathname.length);
    const auth = req.headers.get("authorization");
    this.log.push({ method: req.method, path, query: url.search, auth });
    const route = path.replace(/[0-9]{5,}/g, ":id");

    if (req.headers.get("user-agent") !== "DiscordBot (https://pollis.com, 1)") {
      return this.respond(400, { message: "bad user agent" }, route);
    }
    const forced = this.forced429.findIndex((f) => f.re.test(path));
    if (forced >= 0) {
      const f = this.forced429.splice(forced, 1)[0];
      return this.respond(429, { message: "You are being rate limited.", retry_after: f.retry_after, global: f.global }, route, {
        "retry-after": String(Math.ceil(f.retry_after)),
        ...(f.global ? { "x-ratelimit-global": "true" } : { "x-ratelimit-scope": "user" }),
      });
    }

    if (req.method === "POST" && path === "/oauth2/token") {
      const form = new URLSearchParams(await req.text());
      if (form.get("client_id") !== CLIENT_ID || form.get("client_secret") !== CLIENT_SECRET) {
        return this.respond(401, { error: "invalid_client" }, route);
      }
      if (form.get("redirect_uri") !== `${ORIGIN}/oauth/callback` || form.get("grant_type") !== "authorization_code") {
        return this.respond(400, { error: "invalid_request" }, route);
      }
      const grant = this.codes.get(form.get("code") ?? "");
      if (!grant) {
        return this.respond(400, { error: "invalid_grant" }, route);
      }
      this.codes.delete(form.get("code") ?? "");
      const token = `user-token-${this.tokens.size + 1}`;
      this.tokens.set(token, grant.user_id);
      // A claim's sign-in (#2465): `identify` only, no server.
      if (grant.guild_id === "") {
        return this.respond(200, { access_token: token, token_type: "Bearer", expires_in: 604800, scope: "identify" }, route);
      }
      // With "Requires OAuth2 Code Grant", the bot joins when the code is exchanged.
      this.botGuilds.add(grant.guild_id);
      const g = this.guilds.get(grant.guild_id) as MockGuild;
      return this.respond(200, {
        access_token: token,
        token_type: "Bearer",
        expires_in: 604800,
        refresh_token: "r",
        scope: "bot identify",
        guild: { id: g.id, name: g.name, owner_id: g.owner_id, roles: g.roles },
      }, route);
    }
    if (req.method === "GET" && path === "/users/@me") {
      const user = this.tokens.get((auth ?? "").replace(/^Bearer /, ""));
      if (!auth?.startsWith("Bearer ") || !user) {
        return this.respond(401, { message: "401: Unauthorized" }, route);
      }
      return this.respond(200, { id: user, username: "someone", global_name: null }, route);
    }

    // Everything below is a bot call.
    if (auth !== `Bot ${BOT_TOKEN}`) {
      return this.respond(401, { message: "401: Unauthorized" }, route);
    }
    if (req.method === "GET" && path === "/gateway/bot") {
      return this.respond(200, { url: "wss://gateway.discord.test", shards: 1, session_start_limit: { total: 1000, remaining: 999, reset_after: 0, max_concurrency: 1 } }, route);
    }
    let m = /^\/users\/@me\/guilds\/([0-9]+)$/.exec(path);
    if (m && req.method === "DELETE") {
      if (!this.botGuilds.has(m[1])) {
        return this.respond(404, { message: "Unknown Guild", code: 10004 }, route);
      }
      this.botGuilds.delete(m[1]);
      this.left.push(m[1]);
      return this.respond(204, null, route);
    }
    m = /^\/guilds\/([0-9]+)(\/channels|\/members\/([0-9]+))?$/.exec(path);
    if (m && req.method === "GET") {
      const g = this.guilds.get(m[1]);
      if (!g || !this.botGuilds.has(g.id)) {
        return this.respond(403, { message: "Missing Access", code: 50001 }, route);
      }
      if (m[2] === "/channels") {
        return this.respond(200, structuredClone(g.channels), route);
      }
      if (m[3]) {
        const roles = g.members.get(m[3]);
        if (!roles) {
          return this.respond(404, { message: "Unknown Member", code: 10007 }, route);
        }
        return this.respond(200, { user: { id: m[3] }, roles, joined_at: "2020-01-01T00:00:00Z" }, route);
      }
      return this.respond(200, {
        id: g.id,
        name: g.name,
        icon: null,
        owner_id: g.owner_id,
        roles: g.roles,
        emojis: [{ id: "5", name: "dragon", animated: false }],
        features: ["COMMUNITY"],
        description: "x",
        premium_tier: 2,
      }, route);
    }
    m = /^\/channels\/([0-9]+)\/messages$/.exec(path);
    if (m && req.method === "GET") {
      const g = this.guildOf(m[1]);
      if (!g || !this.botGuilds.has(g.id)) {
        return this.respond(403, { message: "Missing Access", code: 50001 }, route);
      }
      const after = BigInt(url.searchParams.get("after") ?? "0");
      const limit = Math.min(100, Number(url.searchParams.get("limit") ?? "50"));
      const page = (this.messages.get(m[1]) ?? []).filter((x) => BigInt(x.id as string) > after).slice(0, limit);
      // Discord returns newest first.
      return this.respond(200, structuredClone(page).reverse(), route);
    }
    return this.respond(404, { message: "404: Not Found" }, route);
  };
}

// ---------------------------------------------------------------- the relay under test

export interface Relay {
  env: Env;
  clock: { t: number };
  mock: MockDiscord;
  installations: FakeNamespace<Installation>;
  guilds: FakeNamespace<Guild>;
  api: FakeNamespace<DiscordApi>;
  gateways: FakeNamespace<Gateway>;
  call(method: string, path: string, opts?: { body?: unknown; secret?: string; raw?: string }): Promise<{ status: number; json: any; text: string; headers: Headers }>;
  runAlarms(): Promise<void>;
  advance(ms: number): Promise<void>;
}

/** The claim key the relay under test signs with (#2465): Ed25519, PKCS#8 in base64. */
export const CLAIM_KEY_PAIR = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
export const CLAIM_KEY_PKCS8 = btoa(
  String.fromCharCode(...new Uint8Array(await crypto.subtle.exportKey("pkcs8", CLAIM_KEY_PAIR.privateKey))),
);
export const CLAIM_KID = "test-1";

export function makeRelay(): Relay {
  const clock = { t: T0 + 365 * 86_400_000 };
  const mock = new MockDiscord(clock);
  const env = {
    DISCORD_CLIENT_ID: CLIENT_ID,
    PUBLIC_ORIGIN: ORIGIN,
    DISCORD_API: API,
    DISCORD_BOT_TOKEN: BOT_TOKEN,
    // A Secrets Store-shaped binding, as deployed.
    DISCORD_CLIENT_SECRET: { get: async () => CLIENT_SECRET },
    DISCORD_CLAIM_KEY: { get: async () => CLAIM_KEY_PKCS8 },
    DISCORD_CLAIM_KID: CLAIM_KID,
    DISCORD_FETCH: mock.fetch,
    CLOCK: () => clock.t,
    SLEEP: async (ms: number) => {
      clock.t += ms;
    },
  } as unknown as Env;
  const installations = new FakeNamespace((s) => new Installation(s, env));
  const guilds = new FakeNamespace((s) => new Guild(s, env));
  const api = new FakeNamespace((s) => new DiscordApi(s, env));
  const gateways = new FakeNamespace((s) => new Gateway(s, env));
  Object.assign(env, { INSTALLATION: installations, GUILD: guilds, DISCORD_API_DO: api, GATEWAY: gateways });

  const relay: Relay = {
    env,
    clock,
    mock,
    installations,
    guilds,
    api,
    gateways,
    async call(method, path, opts = {}) {
      const headers: Record<string, string> = { "content-type": "application/json" };
      if (opts.secret) {
        headers.authorization = `Bearer ${opts.secret}`;
      }
      const body = method === "GET" ? undefined : (opts.raw ?? JSON.stringify(opts.body ?? {}));
      const res = await worker.fetch(new Request(`${ORIGIN}${path}`, { method, headers, body }), env);
      const text = await res.text();
      let json: unknown = null;
      try {
        json = JSON.parse(text);
      } catch {
        json = null;
      }
      return { status: res.status, json, text, headers: res.headers };
    },
    async runAlarms() {
      await installations.runDueAlarms(clock.t);
      await guilds.runDueAlarms(clock.t);
    },
    async advance(ms: number) {
      clock.t += ms;
      await relay.runAlarms();
    },
  };
  return relay;
}

// ---------------------------------------------------------------- flows

export async function challengeOf(verifier: string): Promise<string> {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  return base64url(new Uint8Array(d));
}

export function newVerifier(): string {
  const b = new Uint8Array(32);
  crypto.getRandomValues(b);
  return base64url(b);
}

export async function createInstallation(relay: Relay): Promise<{ installation_id: string; secret: string }> {
  const r = await relay.call("POST", "/v1/installations", { body: {} });
  if (r.status !== 201) {
    throw new Error(`create installation: ${r.status} ${r.text}`);
  }
  return r.json;
}

export async function startLink(relay: Relay, secret: string) {
  const verifier = newVerifier();
  const r = await relay.call("POST", "/v1/links", { secret, body: { challenge: await challengeOf(verifier) } });
  if (r.status !== 201) {
    throw new Error(`create link: ${r.status} ${r.text}`);
  }
  return { ...(r.json as { link_id: string; authorize_url: string; expires_at: number }), verifier };
}

export async function callback(relay: Relay, state: string, params: Record<string, string>) {
  const qs = new URLSearchParams({ state, ...params });
  return relay.call("GET", `/oauth/callback?${qs}`);
}

/** Creates a link and completes Discord authorization for `user` on `guild`. */
export async function linkGuild(relay: Relay, inst: { installation_id: string; secret: string }, user: string, guild: string) {
  const link = await startLink(relay, inst.secret);
  const code = relay.mock.authorize(user, guild);
  const page = await callback(relay, `${inst.installation_id}.${link.link_id}`, { code, guild_id: guild, permissions: "66560" });
  return { ...link, page };
}

export async function configure(
  relay: Relay,
  inst: { installation_id: string },
  link: { link_id: string; verifier: string },
  channels: { discord_channel_id: string; pollis_channel_id: string }[],
  backfill: unknown = { mode: "all" },
) {
  return relay.call("POST", `/v1/links/${link.link_id}/config`, {
    body: { installation_id: inst.installation_id, verifier: link.verifier, channels, backfill },
  });
}
