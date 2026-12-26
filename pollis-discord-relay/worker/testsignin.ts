// The dev relay's stand-in for Discord (#1180), so a whole move can be driven on one device
// against the dev DS: "Add Test Server" instead of Discord's Add to server, "Sign in as …"
// instead of Discord's sign-in for a claim, and a fake Discord API for the test servers.
//
// Inert unless `TEST_SIGNIN` is set, which only `wrangler.dev.jsonc` does
// (worker-tests/testsignin.test.ts proves the prod config cannot serve any of it). It serves
// only test servers: ids of 17 digits starting with 1, a range older than Discord itself, so
// never a real server. It signs only with a dev claim key (`DISCORD_CLAIM_KID` `dev-…`), which
// prod apps and the prod DS reject.

import { escapeHtml } from "./page.ts";
import { type DiscordCall, type DiscordResult } from "./discord-api.ts";
import { type Env } from "./env.ts";

export const ADD_BUTTON = "Add Test Server";
export const TEST_USERS = [
  { key: "alice", id: "10000000000000201", name: "Alice", button: "Sign in as Alice", manage: false, nick: null, avatar: "test_alice", server_avatar: null },
  { key: "bob", id: "10000000000000202", name: "Bob", button: "Sign in as Bob (admin)", manage: true, nick: "Bob the Builder", avatar: null, server_avatar: "test_bob" },
  { key: "carol", id: "10000000000000203", name: "Carol", button: "Sign in as Carol", manage: false, nick: null, avatar: null, server_avatar: null },
] as const;

/** A test user's picture (an 8 × 8 PNG), served for their CDN paths. */
const TEST_AVATAR = Uint8Array.from(atob("iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGM4EaCBFTEMLQkAaplQAc/OcKAAAAAASUVORK5CYII="), (c) => c.charCodeAt(0));
export const TEST_SERVER_NAME = "Test Server";

/** On only with `TEST_SIGNIN` and a dev claim key (or the apps' test key, which only test builds accept). */
export function testSigninOn(env: Env): boolean {
  const kid = env.DISCORD_CLAIM_KID ?? "";
  return env.TEST_SIGNIN === "1" && (kid.startsWith("dev-") || kid === "test-1");
}

/** A test server's (or its channels') id: 17 digits starting with 1, older than Discord. */
export function isTestId(id: string): boolean {
  return /^1[0-9]{16}$/.test(id);
}

/** A fresh test server id. */
export function newTestGuildId(): string {
  const b = new Uint32Array(2);
  crypto.getRandomValues(b);
  const n = (BigInt(b[0]) * 4294967296n + BigInt(b[1])) % 9_000_000_000_000_000n;
  // Room for its channel ids (+1 … +9) inside the range.
  return (10_000_000_000_000_000n + (n / 10n) * 10n).toString();
}

function html(title: string, body: string): Response {
  return new Response(
    `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="referrer" content="no-referrer"><title>${escapeHtml(title)}</title><style>:root{color-scheme:light dark}body{margin:0;font:16px/1.5 system-ui,sans-serif;background:Canvas;color:CanvasText}main{max-width:32rem;margin:10vh auto 0;padding:0 1rem}a.b{display:block;margin:0.75rem 0;padding:0.875rem 1rem;border-radius:0.5rem;background:#5865f2;color:#fff;text-decoration:none;text-align:center;font-weight:600}a.l{display:block;margin-top:1.5rem;color:inherit}</style></head><body><main><h1>${escapeHtml(title)}</h1>${body}</main></body></html>`,
    {
      status: 200,
      headers: {
        "content-type": "text/html; charset=utf-8",
        "cache-control": "no-store",
        "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'",
        "referrer-policy": "no-referrer",
      },
    },
  );
}

/** The Add to server stand-in: one button, and the real Discord screen as a link. */
export function addPage(env: Env, state: string, realUrl: string): Response {
  const origin = env.PUBLIC_ORIGIN.replace(/\/+$/, "");
  const confirm = `${origin}/test-signin/add/confirm?${new URLSearchParams({ state })}`;
  return html(
    "Test Discord",
    `<p>This is the dev relay. Add a test server with a few channels and messages, or use Discord.</p>` +
      `<a class="b" href="${escapeHtml(confirm)}">${ADD_BUTTON}</a>` +
      `<a class="l" href="${escapeHtml(realUrl)}">Use Discord instead</a>`,
  );
}

/** The claim sign-in stand-in: one button per test user. */
export function claimPage(env: Env, state: string): Response {
  const origin = env.PUBLIC_ORIGIN.replace(/\/+$/, "");
  const buttons = TEST_USERS.map((u) => {
    const href = `${origin}/test-signin/claim?${new URLSearchParams({ state, user: u.key })}`;
    return `<a class="b" href="${escapeHtml(href)}">${escapeHtml(u.button)}</a>`;
  }).join("");
  return html("Test Discord", `<p>Sign in to the test server as one of its members.</p>${buttons}`);
}

// ---- the fake Discord API for test servers ----

const DAY = 86_400_000;
const T0 = Date.UTC(2024, 2, 1);

function snowflakeAt(ms: number, n: number): string {
  return (((BigInt(ms) - 1420070400000n) << 22n) + BigInt(n)).toString();
}

interface FakeChannel {
  id: string;
  type: number;
  name: string;
  position: number;
  parent_id: string | null;
  permission_overwrites: Record<string, unknown>[];
  last_message_id: string | null;
}

function channelsOf(guildId: string): FakeChannel[] {
  const g = BigInt(guildId);
  const id = (k: number) => (g + BigInt(k)).toString();
  return [
    { id: id(1), type: 4, name: "Text Channels", position: 0, parent_id: null, permission_overwrites: [], last_message_id: null },
    { id: id(2), type: 0, name: "general", position: 1, parent_id: id(1), permission_overwrites: [], last_message_id: null },
    { id: id(3), type: 5, name: "announcements", position: 2, parent_id: id(1), permission_overwrites: [], last_message_id: null },
    {
      id: id(4),
      type: 0,
      name: "staff",
      position: 3,
      parent_id: id(1),
      permission_overwrites: [{ id: guildId, type: 0, allow: "0", deny: "1024" }],
      last_message_id: null,
    },
    { id: id(5), type: 2, name: "Voice", position: 4, parent_id: null, permission_overwrites: [], last_message_id: null },
  ];
}

function seededMessages(guildId: string, channelId: string): Record<string, unknown>[] {
  const chans = channelsOf(guildId);
  const index = chans.findIndex((c) => c.id === channelId);
  if (index < 0 || chans[index].type === 4 || chans[index].type === 2) {
    return [];
  }
  const count = 3;
  const out: Record<string, unknown>[] = [];
  for (let i = 0; i < count; i++) {
    const u = TEST_USERS[i % 3];
    const ms = T0 + index * DAY + i * 3_600_000;
    out.push({
      id: snowflakeAt(ms, index * 100 + i),
      channel_id: channelId,
      type: 0,
      author: { id: u.id, username: u.key, global_name: u.name, avatar: u.avatar },
      content: `${u.name} in #${chans[index].name}, message ${i + 1}`,
      timestamp: new Date(ms).toISOString(),
      edited_timestamp: null,
      attachments:
        chans[index].name === "general" && i === 0
          ? [{ id: "1", filename: "hello.txt", size: 26, content_type: "text/plain", url: `https://cdn.discordapp.com/attachments/test-signin/${guildId}/hello.txt` }]
          : [],
    });
  }
  return out;
}

/** The bytes of a test server's file. */
export function testFile(url: string): Uint8Array | null {
  const path = url.split("?")[0];
  if (/^https:\/\/cdn\.discordapp\.com\/(guilds\/1[0-9]{16}\/users\/1[0-9]{16}\/)?avatars\/(1[0-9]{16}\/)?test_[a-z]+\.png$/.test(path)) {
    return TEST_AVATAR;
  }
  const m = /^https:\/\/cdn\.discordapp\.com\/attachments\/test-signin\/(1[0-9]{16})\/hello\.txt$/.exec(url.split("?")[0]);
  return m ? new TextEncoder().encode("hello from the test server") : null;
}

/** What the fake Discord keeps for test servers: posts and overwrites, in memory only. */
export class FakeDiscord {
  posted = new Map<string, Record<string, unknown>[]>();
  overwrites = new Map<string, Record<string, unknown>[]>();
  counter = 0;

  /** Whether `c` addresses a test server, so the fake answers it. */
  static handles(c: DiscordCall): boolean {
    const m = /^\/(guilds|channels|users\/@me\/guilds)\/([0-9]+)/.exec(c.path);
    return m !== null && isTestId(m[2]);
  }

  private guildOfChannel(channelId: string): string | null {
    if (!isTestId(channelId)) {
      return null;
    }
    const base = (BigInt(channelId) / 10n) * 10n;
    return base.toString();
  }

  call(c: DiscordCall, now: number): DiscordResult {
    const ok = (body: unknown, status = 200): DiscordResult => ({ kind: "ok", status, body });
    let m = /^\/users\/@me\/guilds\/([0-9]+)$/.exec(c.path);
    if (m && c.method === "DELETE") {
      return ok(null, 204);
    }
    m = /^\/guilds\/([0-9]+)(\/channels|\/members\/([0-9]+))?$/.exec(c.path);
    if (m && c.method === "GET") {
      const guildId = m[1];
      if (m[2] === "/channels") {
        return ok(
          channelsOf(guildId).map((ch) => ({
            ...ch,
            permission_overwrites: this.overwrites.get(ch.id) ?? ch.permission_overwrites,
            guild_id: guildId,
          })),
        );
      }
      if (m[3]) {
        const u = TEST_USERS.find((x) => x.id === m?.[3]);
        if (!u) {
          return { kind: "error", status: 404, body: { message: "Unknown Member" } };
        }
        // Bob holds Admins; Alice and Carol the Raid Team role, which anyone may mention (#294).
        return ok({
          user: { id: u.id, username: u.key, global_name: u.name, avatar: u.avatar },
          roles: [(BigInt(guildId) + (u.manage ? 9n : 10n)).toString()],
          nick: u.nick,
          avatar: u.server_avatar,
        });
      }
      return ok({
        id: guildId,
        name: TEST_SERVER_NAME,
        icon: null,
        owner_id: TEST_USERS[1].id,
        roles: [
          { id: guildId, name: "@everyone", permissions: "1024" },
          { id: (BigInt(guildId) + 9n).toString(), name: "Admins", permissions: "32", position: 2 },
          { id: (BigInt(guildId) + 10n).toString(), name: "Raid Team", permissions: "0", position: 1, mentionable: true },
        ],
        emojis: [],
      });
    }
    m = /^\/channels\/([0-9]+)$/.exec(c.path);
    if (m && c.method === "GET") {
      const guildId = this.guildOfChannel(m[1]);
      const ch = guildId ? channelsOf(guildId).find((x) => x.id === m?.[1]) : undefined;
      return ch ? ok({ ...ch, permission_overwrites: this.overwrites.get(ch.id) ?? ch.permission_overwrites }) : { kind: "error", status: 404, body: null };
    }
    m = /^\/channels\/([0-9]+)\/messages\/([0-9]+)$/.exec(c.path);
    if (m && c.method === "GET") {
      const guildId = this.guildOfChannel(m[1]);
      const one = guildId ? [...seededMessages(guildId, m[1]), ...(this.posted.get(m[1]) ?? [])].find((x) => x.id === m?.[2]) : undefined;
      return one ? ok(one) : { kind: "error", status: 404, body: { message: "Unknown Message" } };
    }
    m = /^\/channels\/([0-9]+)\/messages$/.exec(c.path);
    if (m && c.method === "GET") {
      const guildId = this.guildOfChannel(m[1]);
      if (!guildId) {
        return { kind: "error", status: 404, body: null };
      }
      const after = BigInt(c.query?.after ?? "0");
      const limit = Math.min(100, Number(c.query?.limit ?? "50"));
      const all = [...seededMessages(guildId, m[1]), ...(this.posted.get(m[1]) ?? [])];
      return ok(all.filter((x) => BigInt(x.id as string) > after).slice(0, limit).reverse());
    }
    if (m && c.method === "POST") {
      const content = String((c.json as { content?: unknown } | undefined)?.content ?? "");
      this.counter = (this.counter + 1) % 4096;
      const msg = {
        id: snowflakeAt(now, this.counter),
        channel_id: m[1],
        type: 0,
        author: { id: "0", username: "Pollis", bot: true },
        content,
        timestamp: new Date(now).toISOString(),
        attachments: [],
      };
      return ok(msg);
    }
    m = /^\/channels\/([0-9]+)\/messages\/pins\/([0-9]+)$/.exec(c.path);
    if (m && c.method === "PUT") {
      return ok(null, 204);
    }
    m = /^\/channels\/([0-9]+)\/permissions\/([0-9]+)$/.exec(c.path);
    if (m && c.method === "PUT") {
      const list = (this.overwrites.get(m[1]) ?? []).filter((o) => o.id !== m?.[2]);
      list.push({ id: m[2], ...(c.json as Record<string, unknown>) });
      this.overwrites.set(m[1], list);
      return ok(null, 204);
    }
    return { kind: "error", status: 404, body: { message: "Unknown" } };
  }
}
