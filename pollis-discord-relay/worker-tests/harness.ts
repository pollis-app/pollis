/*
 * Test harness: in-memory Durable Object namespaces, a fake clock, a mocked Discord (REST +
 * OAuth + CDN) the relay reaches through the `DISCORD_FETCH` / `FILE_FETCH` hooks, and a fake
 * Delivery Service and bucket (`DS_FETCH`, `FILE_FETCH`). No network anywhere.
 */

import worker, { ClaimPickup, DiscordApi, Gateway, Guild, Move } from "../worker/index.ts";
import { rotationMessage } from "../worker/move.ts";
import { ticketMac } from "../worker/ticket.ts";
import { aad, base64 as b64std } from "../worker/seal.ts";
import { ml_kem768 } from "@noble/post-quantum/ml-kem.js";
import type { DoState, DoStorage, Env } from "../worker/env.ts";
import { base64url } from "../worker/crypto.ts";

// ---------------------------------------------------------------- Durable Object fakes

export class FakeStorage implements DoStorage {
  data = new Map<string, unknown>();
  alarm: number | null = null;

  async get<T>(key: string): Promise<T | undefined> {
    return this.data.has(key) ? (structuredClone(this.data.get(key)) as T) : undefined;
  }
  puts: string[][] = [];
  async put(key: string | Record<string, unknown>, value?: unknown): Promise<void> {
    const entries = typeof key === "string" ? { [key]: value } : key;
    this.puts.push(Object.keys(entries));
    for (const [k, v] of Object.entries(entries)) {
      this.data.set(k, structuredClone(v));
    }
  }
  async delete(key: string | string[]): Promise<boolean> {
    for (const k of Array.isArray(key) ? key : [key]) {
      this.data.delete(k);
    }
    return true;
  }
  async list<T>(options: { prefix?: string; startAfter?: string; limit?: number } = {}): Promise<Map<string, T>> {
    const keys = [...this.data.keys()]
      .filter((k) => k.startsWith(options.prefix ?? "") && (options.startAfter === undefined || k > options.startAfter))
      .sort();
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
  /**
   * A stub, as workerd's: a redirect answer is followed (fetched from the same object again)
   * unless the request says `redirect: "manual"`.
   */
  get(id: unknown) {
    return {
      fetch: async (r: Request) => {
        const res = await this.instance(String(id)).fetch(r);
        const location = res.headers.get("location");
        if (res.status >= 300 && res.status < 400 && location && r.redirect !== "manual") {
          return this.instance(String(id)).fetch(new Request(location, { method: "GET" }));
        }
        return res;
      },
    };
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
/** A Discord user as the mock shows them everywhere: a message's author, a member, `/users/@me`. */
export function mockUser(id: string): { id: string; username: string; global_name: string | null; avatar: string } {
  return { id, username: `user${id.slice(-1)}`, global_name: id === U_OWNER ? "Owner" : null, avatar: "abc" };
}
export const R_MOD = "300000000000000001";
export const R_MEMBER = "300000000000000002";
export const R_BOT = "300000000000000003";
export const R_BOOSTER = "300000000000000004";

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
  roles: { id: string; name: string; permissions: string; managed?: boolean; mentionable?: boolean; position?: number; tags?: Record<string, unknown> }[];
  members: Map<string, string[]>;
  channels: Record<string, unknown>[];
  /** The server's custom emoji (`GET /guilds/{id}` → `emojis`); absent: one, `:dragon:`. */
  emojis?: { id: string; name: string; animated: boolean }[];
  /** Members' server nicknames and pictures (Get Guild Member's `nick`, `avatar`). */
  profiles?: Map<string, { nick?: string; avatar?: string }>;
}

/** A real picture (an 8 × 8 PNG): what the CDN serves for any profile picture. */
export const AVATAR_PNG = Uint8Array.from(atob("iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGM4EaCBFTEMLQkAaplQAc/OcKAAAAAASUVORK5CYII="), (c) => c.charCodeAt(0));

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
  posts: { channel: string; content: string }[] = [];
  pins: { channel: string; message: string }[] = [];
  locks: { channel: string; target: string; deny: string }[] = [];
  /** Attachment bytes served by the CDN, by URL. */
  cdn = new Map<string, Uint8Array>();
  /** A status the CDN answers instead, by URL (#2545). */
  cdnStatus = new Map<string, number>();

  constructor(clock: { t: number }) {
    this.clock = clock;
    const everyone = (perms: string) => ({ id: G1, name: "@everyone", permissions: perms });
    this.guilds.set(G1, {
      id: G1,
      name: "Dragon's Den <&>",
      owner_id: U_OWNER,
      roles: [
        everyone("1024"),
        { id: R_MOD, name: "Mods", permissions: "32", position: 3, mentionable: true },
        { id: R_MEMBER, name: "Members", permissions: "66560", position: 1 },
        // #294: an integration's own role (a bot's) and the booster role, which never become tags.
        { id: R_BOT, name: "Some Bot", permissions: "0", position: 4, managed: true, tags: { bot_id: "400000000000000001" } },
        { id: R_BOOSTER, name: "Server Booster", permissions: "0", position: 2, managed: true, tags: { premium_subscriber: null } },
      ],
      members: new Map([
        [U_OWNER, []],
        [U_MOD, [R_MOD, R_BOOSTER]],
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
      author: { ...mockUser(author), discriminator: "0" },
      content,
      timestamp: new Date(ms).toISOString(),
      edited_timestamp: null,
      attachments: content.endsWith("0") ? [{ id: "1", filename: "a.png", size: 1234, url: "https://cdn.discordapp.com/attachments/a.png?ex=1", proxy_url: "https://media/x", content_type: "image/png", width: 4, height: 3 }] : [],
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
      return this.respond(200, mockUser(user), route);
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
        return this.respond(200, { user: mockUser(m[3]), roles, joined_at: "2020-01-01T00:00:00Z", ...(g.profiles?.get(m[3]) ?? {}) }, route);
      }
      return this.respond(200, {
        id: g.id,
        name: g.name,
        icon: null,
        owner_id: g.owner_id,
        roles: g.roles,
        emojis: g.emojis ?? [{ id: "5", name: "dragon", animated: false }],
        features: ["COMMUNITY"],
        description: "x",
        premium_tier: 2,
      }, route);
    }
    m = /^\/channels\/([0-9]+)\/messages$/.exec(path);
    if (m && req.method === "POST") {
      const g = this.guildOf(m[1]);
      if (!g || !this.botGuilds.has(g.id)) {
        return this.respond(403, { message: "Missing Access", code: 50001 }, route);
      }
      const body = JSON.parse(await req.text()) as { content: string };
      const posted = this.addMessage(m[1], this.clock.t, body.content, CLIENT_ID);
      (posted.author as Record<string, unknown>).bot = true;
      this.posts.push({ channel: m[1], content: body.content });
      return this.respond(200, posted, route);
    }
    m = /^\/channels\/([0-9]+)\/messages\/pins\/([0-9]+)$/.exec(path);
    if (m && req.method === "PUT") {
      this.pins.push({ channel: m[1], message: m[2] });
      // As Discord: the message now reads as pinned.
      const pinned = (this.messages.get(m[1]) ?? []).find((x) => x.id === m?.[2]);
      if (pinned) {
        pinned.pinned = true;
      }
      return this.respond(204, null, route);
    }
    m = /^\/channels\/([0-9]+)\/permissions\/([0-9]+)$/.exec(path);
    if (m && req.method === "PUT") {
      const g = this.guildOf(m[1]);
      const ch = g?.channels.find((c) => c.id === m?.[1]);
      const body = JSON.parse(await req.text()) as Record<string, unknown>;
      if (ch) {
        const list = ((ch.permission_overwrites as Record<string, unknown>[]) ?? []).filter((o) => o.id !== m?.[2]);
        list.push({ id: m[2], ...body });
        ch.permission_overwrites = list;
      }
      this.locks.push({ channel: m[1], target: m[2], deny: String(body.deny) });
      return this.respond(204, null, route);
    }
    m = /^\/channels\/([0-9]+)$/.exec(path);
    if (m && req.method === "GET") {
      const ch = this.guildOf(m[1])?.channels.find((c) => c.id === m?.[1]);
      return ch ? this.respond(200, structuredClone(ch), route) : this.respond(404, { message: "Unknown Channel" }, route);
    }
    m = /^\/channels\/([0-9]+)\/messages\/([0-9]+)$/.exec(path);
    if (m && req.method === "GET") {
      const one = (this.messages.get(m[1]) ?? []).find((x) => x.id === m?.[2]);
      return one ? this.respond(200, structuredClone(one), route) : this.respond(404, { message: "Unknown Message", code: 10008 }, route);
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

// ---------------------------------------------------------------- the fake Delivery Service

export const GROUP = "01JGROUPAAAAAAAAAAAAAAAAAA";
export const MOVE_KEY = btoa(String.fromCharCode(...new Uint8Array(32).fill(5)));

export interface FakeRecord {
  id: string;
  conversation_id: string;
  kind: string;
  target_id: string | null;
  key_id: number;
  sig: string;
  sig_kid: string;
  ciphertext: string;
  quiet: boolean;
  sent_at_ms: number;
  attachments: string[];
  /** A secret channel's record (#2555): the channel key it is sealed to. */
  key_sha256?: string;
}

/** The DS's relay surface, in memory: what the relay may write, checked as the DS checks it. */
export class FakeDs {
  writers = new Map<string, string>();
  guilds = new Map<string, string>();
  states = new Map<string, string>();
  progress = new Map<string, Record<string, unknown>>();
  records: FakeRecord[] = [];
  keyId = 1;
  publicKey = "";
  /** What member devices registered per ring entry (`/v1/relay/key`). */
  registry = new Map<number, { public_key: string; signing_public: string }>();
  reset = 0;
  /** The SHA-256 (hex) of the newest registered public key, as the DS compares it. */
  async newestSha(): Promise<string> {
    const pk = this.registry.get(this.keyId)?.public_key ?? this.publicKey;
    const d = new Uint8Array(await crypto.subtle.digest("SHA-256", Uint8Array.from(atob(pk), (c) => c.charCodeAt(0))));
    return [...d].map((b) => b.toString(16).padStart(2, "0")).join("");
  }
  objects = new Set<string>();
  uploads = 0;
  finished = new Map<string, boolean>();
  /** Why Discord's step failed, per group (`/v1/relay/link-error`, #2545). */
  linkErrors = new Map<string, string>();
  /** The next this many record posts are refused (503), as a DS restart would. */
  refuseRecords = 0;
  /** Groups whose writer was registered with `name_from_server` (#2545). */
  nameFromServer = new Set<string>();
  bucket = new Map<string, Uint8Array>();
  /** The role changes the relay reported (`/v1/relay/member-roles`, #294). */
  memberRoles: { group_id: string; discord_user_id: string; roles: string[] }[] = [];
  log: string[] = [];

  async sha(s: string): Promise<string> {
    const d = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s)));
    return [...d].map((b) => b.toString(16).padStart(2, "0")).join("");
  }

  fetch = async (req: Request): Promise<Response> => {
    const url = new URL(req.url);
    const body = JSON.parse(await req.text()) as Record<string, unknown>;
    const g = String(body.group_id);
    this.log.push(url.pathname);
    const ok = (b: unknown = { status: "ok" }) => new Response(JSON.stringify(b), { status: 200 });
    const refuse = (status: number, code: string) => new Response(JSON.stringify({ error: code, code }), { status });
    if (url.pathname === "/v1/relay/writer") {
      if (this.states.has(g) && this.states.get(g) !== "linking") {
        return refuse(409, "in_progress");
      }
      this.writers.set(g, String(body.writer_hash));
      this.states.set(g, "linking");
      this.linkErrors.delete(g);
      if (body.name_from_server === true) {
        this.nameFromServer.add(g);
      }
      return ok({ status: "ok", reset: this.reset });
    }
    const bearer = (req.headers.get("authorization") ?? "").replace(/^Bearer /, "");
    if (!this.writers.has(g) || (await this.sha(bearer)) !== this.writers.get(g)) {
      return refuse(401, "unauthorized");
    }
    switch (url.pathname) {
      case "/v1/relay/bind": {
        const owner = this.guilds.get(String(body.guild_id));
        if (owner && owner !== g) {
          return refuse(409, "server_taken");
        }
        this.guilds.set(String(body.guild_id), g);
        this.states.set(g, "review");
        return ok();
      }
      case "/v1/relay/key": {
        const k = this.registry.get(Number(body.key_id));
        return ok({ key: k ? { key_id: Number(body.key_id), ...k } : null, newest_key_id: this.keyId });
      }
      case "/v1/relay/records": {
        const recs = body.records as FakeRecord[];
        // A secret channel's record goes to its own key (#2555); the rest to the newest ring key.
        if (recs.some((r) => r.key_sha256 === undefined && r.key_id !== this.keyId) || body.key_sha256 !== (await this.newestSha())) {
          return refuse(409, "stale_key");
        }
        if (recs.some((r) => typeof r.sig !== "string" || !r.sig || typeof r.sig_kid !== "string" || !r.sig_kid)) {
          return refuse(400, "bad_request");
        }
        if (this.refuseRecords > 0) {
          this.refuseRecords -= 1;
          return refuse(503, "unavailable");
        }
        let stored = 0;
        const superseded: string[] = [];
        for (const r of recs) {
          // As the DS: an edit older than one stored for its target is set aside (#2545).
          if (r.kind === "edit" && this.records.some((x) => x.kind === "edit" && x.target_id === r.target_id && x.sent_at_ms > r.sent_at_ms)) {
            superseded.push(r.id);
            continue;
          }
          if (!this.records.some((x) => x.id === r.id)) {
            this.records.push(r);
            stored += 1;
          }
        }
        return ok({ status: "ok", stored, ...(superseded.length > 0 ? { superseded } : {}) });
      }
      case "/v1/relay/progress":
        this.progress.set(g, { ...(this.progress.get(g) ?? {}), ...body });
        if (typeof body.state === "string") {
          this.states.set(g, body.state);
        }
        return ok();
      case "/v1/relay/attachments/claim": {
        const id = String(body.content_hash);
        if (this.objects.has(id)) {
          return ok({ status: "stored" });
        }
        return ok({ status: "upload", put_url: `https://r2.test/media/${id}.enc`, put_headers: [["if-none-match", "*"]] });
      }
      case "/v1/relay/attachments/register": {
        const id = String(body.content_hash);
        if (!this.bucket.has(`media/${id}.enc`)) {
          return refuse(400, "invalid_request");
        }
        this.objects.add(id);
        return ok();
      }
      case "/v1/relay/link-error":
        if (this.states.get(g) === "linking") {
          this.linkErrors.set(g, String(body.error));
        }
        return ok();
      case "/v1/relay/member-roles":
        // A claimed member's roles changed on Discord (#294).
        this.memberRoles.push({ group_id: g, discord_user_id: String(body.discord_user_id), roles: body.roles as string[] });
        return ok();
      case "/v1/relay/finish":
        this.finished.set(g, body.lock_channels === true);
        this.states.set(g, "finished");
        this.writers.delete(g);
        return ok();
      default:
        return refuse(404, "not_found");
    }
  };
}

// ---------------------------------------------------------------- the relay under test

export interface Relay {
  env: Env;
  clock: { t: number };
  mock: MockDiscord;
  ds: FakeDs;
  moves: FakeNamespace<Move>;
  guilds: FakeNamespace<Guild>;
  api: FakeNamespace<DiscordApi>;
  gateways: FakeNamespace<Gateway>;
  pickups: FakeNamespace<ClaimPickup>;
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

const TEST_PUBLIC_KEY_HOLDER = { value: "" };

export function makeRelay(overrides: Record<string, unknown> = {}, start = T0 + 365 * 86_400_000): Relay {
  const clock = { t: start };
  const mock = new MockDiscord(clock);
  const ds = new FakeDs();
  ds.publicKey = TEST_PUBLIC_KEY_HOLDER.value;
  const files = async (req: Request): Promise<Response> => {
    const url = new URL(req.url);
    // workerd refuses any other redirect mode when the Request is built (#2545); Node does
    // not, so the harness does it for workerd.
    if (req.redirect !== "follow" && req.redirect !== "manual") {
      throw new TypeError(`Invalid redirect value, must be one of "follow" or "manual"`);
    }
    if (url.hostname === "cdn.discordapp.com") {
      const status = mock.cdnStatus.get(url.origin + url.pathname);
      if (status !== undefined) {
        return new Response(null, { status, headers: status >= 300 && status < 400 ? { location: "https://elsewhere.test/" } : {} });
      }
      const picture = /\/avatars\/(?:[0-9]+\/)?[A-Za-z0-9_]+\.png$/.test(url.pathname) ? AVATAR_PNG : null;
      const bytes = mock.cdn.get(url.origin + url.pathname) ?? picture ?? new TextEncoder().encode(`file at ${url.pathname}`);
      return new Response(bytes, { status: 200 });
    }
    if (url.hostname === "r2.test" && req.method === "PUT") {
      ds.uploads += 1;
      ds.bucket.set(url.pathname.slice(1), new Uint8Array(await req.arrayBuffer()));
      return new Response(null, { status: 200 });
    }
    throw new Error(`unexpected network access: ${url.origin}`);
  };
  const env = {
    DISCORD_CLIENT_ID: CLIENT_ID,
    DS_URL: "https://ds.test",
    MOVE_TICKET_KEY: { get: async () => MOVE_KEY },
    DS_FETCH: ds.fetch,
    FILE_FETCH: files,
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
  Object.assign(env, overrides);
  const moves = new FakeNamespace((s) => new Move(s, env));
  const guilds = new FakeNamespace((s) => new Guild(s, env));
  const api = new FakeNamespace((s) => new DiscordApi(s, env));
  const gateways = new FakeNamespace((s) => new Gateway(s, env));
  const pickups = new FakeNamespace((s) => new ClaimPickup(s, env));
  Object.assign(env, { MOVE: moves, GUILD: guilds, DISCORD_API_DO: api, GATEWAY: gateways, CLAIM_PICKUP: pickups });

  const relay: Relay = {
    env,
    clock,
    mock,
    ds,
    moves,
    guilds,
    api,
    gateways,
    pickups,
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
      await moves.runDueAlarms(clock.t);
      await guilds.runDueAlarms(clock.t);
      await pickups.runDueAlarms(clock.t);
    },
    async advance(ms: number) {
      clock.t += ms;
      await relay.runAlarms();
    },
  };
  return relay;
}

// ---------------------------------------------------------------- flows

export async function ticket(relay: Relay, group = GROUP, user = "01JADMIN"): Promise<string> {
  const exp = relay.clock.t + 60_000;
  return `${group}.${user}.${exp}.${await ticketMac(MOVE_KEY, group, user, exp)}`;
}

/** A claim state as `/claim/start` signs it (#2545). */
export async function claimState(relay: Relay, n: string, ret: string, g?: string): Promise<string> {
  const r = await relay.call("GET", `/claim/start?${new URLSearchParams({ n, ret, ...(g ? { g } : {}) })}`);
  if (r.status !== 302) {
    throw new Error(`claim/start: ${r.status} ${r.text}`);
  }
  return new URL(r.headers.get("location") as string).searchParams.get("state") as string;
}

export async function callback(relay: Relay, state: string, params: Record<string, string>) {
  const qs = new URLSearchParams({ state, ...params });
  return relay.call("GET", `/oauth/callback?${qs}`);
}

/** A member's key ticket (`<group>.<user>.<exp>.key.<mac>`), as the DS mints it. */
export async function keyTicket(relay: Relay, group = GROUP, user = "01JMEMBER"): Promise<string> {
  const exp = relay.clock.t + 60_000;
  const k = await crypto.subtle.importKey("raw", Uint8Array.from(atob(MOVE_KEY), (c) => c.charCodeAt(0)), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const mac = await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(`pollis-move-ticket-v1\0${group}\0${user}\0${exp}\0key`));
  return `${group}.${user}.${exp}.key.${base64url(new Uint8Array(mac))}`;
}

/** Begins a move and completes Discord's Add to server for `user` on `guild`. */
export async function linkMove(relay: Relay, user: string, guild: string, group = GROUP) {
  const begin = await relay.call("POST", "/v1/moves/begin", { body: { group_id: group, ticket: await ticket(relay, group), key: await deviceKey(1) } });
  if (begin.status !== 200) {
    throw new Error(`begin: ${begin.status} ${begin.text}`);
  }
  const state = new URL(begin.json.authorize_url).searchParams.get("state") as string;
  const code = relay.mock.authorize(user, guild);
  const back = await callback(relay, state, { code, guild_id: guild, permissions: "0" });
  return { begin, state, back, location: back.headers.get("location") ?? "" };
}

export async function configureMove(
  relay: Relay,
  channels: { discord_id: string; pollis_channel_id: string; key?: { key_id: number; public_key: string } }[],
  group = GROUP,
  extra: Record<string, unknown> = {},
) {
  return relay.call("POST", "/v1/moves/configure", {
    body: { group_id: group, ticket: await ticket(relay, group), channels, invite_url: "https://pollis.com/invite/sel.secret", group_name: "Dragons", ...extra },
  });
}

/** Runs alarms until the move stops asking for more (the backfill is done or waiting). */
export async function drain(relay: Relay, rounds = 200): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    const ran = await relay.moves.runDueAlarms(relay.clock.t);
    if (ran === 0) {
      return;
    }
  }
}

// ---------------------------------------------------------------- the test ingest key

const X_SEED = new Uint8Array(32).fill(0x11);
const KEM_SEED = new Uint8Array(64).fill(0x22);

async function xPrivate(): Promise<CryptoKey> {
  const pkcs8 = new Uint8Array([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20, ...X_SEED]);
  return crypto.subtle.importKey("pkcs8", pkcs8, { name: "X25519" }, true, ["deriveBits"]);
}

/** The test ingest key's public half (X25519 ‖ ML-KEM-768), as the DS serves it. */
export async function testPublicKey(): Promise<Uint8Array> {
  const jwk = (await crypto.subtle.exportKey("jwk", await xPrivate())) as { x: string };
  const x = Uint8Array.from(atob(jwk.x.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
  const { publicKey } = ml_kem768.keygen(KEM_SEED);
  const pk = new Uint8Array(32 + publicKey.length);
  pk.set(x);
  pk.set(publicKey, 32);
  return pk;
}

/** What a member's device does (`pollis-core`'s `seal::open`), for tests only. */
export async function openRecord(groupId: string, r: FakeRecord): Promise<any> {
  const sealed = Uint8Array.from(atob(r.ciphertext), (c) => c.charCodeAt(0));
  const eph = sealed.slice(1, 33);
  const kemCt = sealed.slice(33, 33 + 1088);
  const nonce = sealed.slice(33 + 1088, 33 + 1088 + 12);
  const { secretKey } = ml_kem768.keygen(KEM_SEED);
  const ssKem = ml_kem768.decapsulate(kemCt, secretKey);
  const peer = await crypto.subtle.importKey("raw", eph, { name: "X25519" }, false, []);
  const ssX = new Uint8Array(await crypto.subtle.deriveBits({ name: "X25519", public: peer } as never, await xPrivate(), 256));
  const enc = new TextEncoder();
  const pk = await testPublicKey();
  const transcript = new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array([...eph, ...kemCt, ...pk])));
  const id = new Uint8Array(8);
  new DataView(id.buffer).setBigUint64(0, BigInt(r.key_id));
  const info = new Uint8Array([...enc.encode("pollis-ingest-seal-v1"), 0, ...id, ...enc.encode(groupId), 0, ...transcript]);
  const ikm = await crypto.subtle.importKey("raw", new Uint8Array([...ssKem, ...ssX]), "HKDF", false, ["deriveBits"]);
  const bits = await crypto.subtle.deriveBits({ name: "HKDF", hash: "SHA-256", salt: enc.encode("pollis-ingest-seal-v1"), info }, ikm, 256);
  const key = await crypto.subtle.importKey("raw", bits, { name: "AES-GCM" }, false, ["decrypt"]);
  const fields = { group_id: groupId, record_id: r.id, conversation_id: r.conversation_id, kind: r.kind as "message", target_id: r.target_id, quiet: r.quiet, sent_at_ms: r.sent_at_ms };
  const plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv: nonce, additionalData: aad(fields) }, key, sealed.slice(33 + 1088 + 12));
  return JSON.parse(new TextDecoder().decode(plain));
}

/** The ring entries' Ed25519 keys (entry n signs entry n + 1), as a member's device holds them. */
export const ENTRY_SIGNERS = [] as CryptoKeyPair[];
for (let i = 0; i < 8; i++) {
  ENTRY_SIGNERS.push((await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair);
}

/** What a member's device gives the relay for entry `id`: the test ingest key, and its signer. */
export async function deviceKey(id: number, publicKey?: string, signerIndex?: number) {
  const signing = new Uint8Array(await crypto.subtle.exportKey("raw", ENTRY_SIGNERS[signerIndex ?? id - 1].publicKey));
  return { key_id: id, public_key: publicKey ?? TEST_PUBLIC_KEY_HOLDER.value, signing_public: b64std(signing) };
}

/**
 * A rotation report for entry `id`, signed by entry `signedBy` (default `id - 1`; or by
 * `signer`). The device registers the entry on the DS first, as a rotating member does
 * (`register: false`: it did not, as a removed member cannot).
 */
export async function rotation(
  relay: Relay,
  id: number,
  opts: { signer?: CryptoKey; signedBy?: number; publicKey?: string; signerIndex?: number; ticket?: string; register?: boolean } = {},
) {
  const key = await deviceKey(id, opts.publicKey, opts.signerIndex);
  if (opts.register !== false) {
    relay.ds.registry.set(id, { public_key: key.public_key, signing_public: key.signing_public });
    relay.ds.keyId = id;
  }
  const msg = rotationMessage(GROUP, key);
  const by = opts.signedBy ?? id - 1;
  const sig = new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, opts.signer ?? ENTRY_SIGNERS[by - 1].privateKey, msg));
  return relay.call("POST", "/v1/moves/key", {
    body: { group_id: GROUP, ticket: opts.ticket ?? (await keyTicket(relay)), ...key, sigs: [{ key_id: by, sig: base64url(sig) }] },
  });
}

/** The test ingest key, base64, computed once. */
export const TEST_PUBLIC_KEY = b64std(await testPublicKey());
TEST_PUBLIC_KEY_HOLDER.value = TEST_PUBLIC_KEY;

