/*
 * The relay over a mocked Discord, served on a loopback port, for the end-to-end flows test
 * (`src-tauri/tests/flows/discord_move.rs`): real Pollis clients on the in-process DS, this
 * relay writing into their group through that DS, and Discord stood in for by the mock.
 *
 *   DS_URL=http://127.0.0.1:<port> MOVE_KEY=<base64 32 bytes> node worker-tests/e2e-server.ts
 *     → prints `listening <port>` on stdout, then serves
 *
 * Every relay route is the Worker's own (`worker.fetch` through the test harness's in-memory
 * Durable Objects), on the real clock. The relay signs claims with the apps' public test key
 * (seed 7 × 32, kid `test-1`), which only test builds accept. Test-only routes under
 * `/__test/` stand in for Discord itself:
 *   GET  /__test/ids                                  the mock's guild, channels and users
 *   POST /__test/authorize { url, user?, guild? }     the admin finishes Add to server → { location, status, page }
 *   POST /__test/claim { url, user }                  someone signs in for a claim → { location, status, page }
 *   POST /__test/message { channel?, content, author?, live?, pinned?, reactions?, member? }  someone writes in Discord
 *   POST /__test/react { group, channel?, id, reactions }  the message's reactions are now
 *                                                     `reactions` (Discord's form) and the Gateway
 *                                                     says so; the move reads it again at the next drain
 *   POST /__test/edit { channel?, id, content }       the Gateway reports an edit
 *   POST /__test/delete { channel?, id }              the Gateway reports a delete
 *   POST /__test/drain { group }                      run the backfill until it waits or is done
 *   POST /__test/profile { user, nick?, avatar? }     a member's server nickname and picture hash
 *   POST /__test/cdn { path, bytes_b64 }              what Discord's CDN serves at a path
 *   POST /__test/cdn_status { path, status }          the CDN answers `status` there instead (null: serve again)
 *   POST /__test/posts                                what the bot posted, pinned and locked
 *   POST /__test/auto                                 from now on, run due alarms as Cloudflare would
 *   POST /__test/pin_key { group }                    the move seals to a key that is not the ring's
 *                                                     (same id): what a repair must recover from
 *   POST /__test/fail_undo { count }                  the next `count` undo calls answer 503
 *   POST /__test/state { group }                      the move's stored meta and key (null once forgotten), and the servers the bot left
 *   POST /__test/fail_key { count }                   the next `count` rotation reports answer 503
 *   POST /__test/private { channel }                  the channel is for the Mods role only (#2555)
 *   POST /__test/emojis { emojis }                    the server's custom emoji: [{ id, name, animated }]
 *   POST /__test/member_roles { user, roles }         a member's roles change on Discord, and the Gateway says so (#294)
 *   GET  /__cdn/<path>                                Discord's CDN as the app reads it: what `/__test/cdn` set at <path>
 * Never deployed: it lives under worker-tests/ and binds 127.0.0.1 only.
 */

import { createServer, type IncomingMessage, type ServerResponse } from "node:http";

import { AVATAR_PNG, CH, G1, R_MEMBER, R_MOD, U_MOD, U_OWNER, U_PLAIN, U_OWNER2, TEST_PUBLIC_KEY, callback, makeRelay } from "./harness.ts";

/** How many more `/v1/moves/undo` calls answer 503 (`/__test/fail_undo`). */
let failUndo = 0;
/** How many more `/v1/moves/key` calls answer 503 (`/__test/fail_key`). */
let failKey = 0;

const seed = new Uint8Array(32).fill(7);
const prefix = Uint8Array.from([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20]);
const claimKey = btoa(String.fromCharCode(...prefix, ...seed));

const files = async (req: Request): Promise<Response> => {
  const url = new URL(req.url);
  if (url.hostname === "cdn.discordapp.com") {
    const status = relay.mock.cdnStatus.get(url.origin + url.pathname);
    if (status !== undefined) {
      return new Response(null, { status });
    }
    // A profile picture is a real one (an 8 × 8 PNG): the apps decode it for an alias.
    const picture = /\/avatars\/(?:[0-9]+\/)?[A-Za-z0-9_]+\.png$/.test(url.pathname) ? AVATAR_PNG : null;
    const bytes = relay.mock.cdn.get(url.origin + url.pathname) ?? picture ?? new TextEncoder().encode(`file at ${url.pathname}`);
    return new Response(bytes, { status: 200 });
  }
  return fetch(req);
};

const relay = makeRelay(
  {
    DS_URL: process.env.DS_URL,
    MOVE_TICKET_KEY: process.env.MOVE_KEY,
    DS_FETCH: (r: Request) => fetch(r),
    FILE_FETCH: files,
    DISCORD_CLAIM_KEY: claimKey,
    DISCORD_CLAIM_KID: "test-1",
    // The test servers too, for the device peer's seam (`discord_move::dev_seed`).
    TEST_SIGNIN: "1",
    CLOCK: () => Date.now(),
    SLEEP: (ms: number) => new Promise((r) => setTimeout(r, ms)),
  },
  Date.now(),
);

async function body(req: IncomingMessage): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const c of req) {
    chunks.push(c as Buffer);
  }
  return Buffer.concat(chunks).toString("utf8");
}

/** One answer, with its length, so the flows test's minimal HTTP/1.1 client reads it whole. */
function send(res: ServerResponse, status: number, type: string, text: string): void {
  res.writeHead(status, { "content-type": type, "content-length": Buffer.byteLength(text), connection: "close" });
  res.end(text);
}

async function gateway(input: Record<string, unknown>): Promise<string> {
  const r = await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ guild_id: G1, ...input }) }),
  );
  return r.text();
}

const server = createServer(async (req, res) => {
  try {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const text = await body(req);
    const input = (text ? JSON.parse(text) : {}) as Record<string, any>;
    if (url.pathname.startsWith("/__cdn/")) {
      // Discord's CDN as the app reads it (emoji pictures at configure): what `/__test/cdn` set.
      const bytes = relay.mock.cdn.get(`https://cdn.discordapp.com/${url.pathname.slice("/__cdn/".length)}`);
      res.writeHead(bytes ? 200 : 404, { "content-length": bytes ? bytes.length : 0, connection: "close" });
      res.end(bytes ? Buffer.from(bytes) : undefined);
      return;
    }
    switch (url.pathname) {
      case "/__test/ids":
        send(res, 200, "application/json", JSON.stringify({ guild: G1, channels: CH, owner: U_OWNER, moderator: U_MOD, member: U_PLAIN, outsider: U_OWNER2, roles: { mod: R_MOD, member: R_MEMBER } }));
        return;
      case "/__test/authorize": {
        const state = new URL(input.url).searchParams.get("state") as string;
        const guild = input.guild ?? G1;
        const code = relay.mock.authorize(input.user ?? U_OWNER, guild);
        const back = await callback(relay, state, { code, guild_id: guild, permissions: "0" });
        // A page (`return: "page"`, #2545) or the old redirect into the app.
        send(res, 200, "application/json", JSON.stringify({ location: back.headers.get("location"), status: back.status, page: back.text }));
        return;
      }
      case "/__test/claim": {
        const start = new URL(input.url);
        const r = await relay.call("GET", `${start.pathname}${start.search}`);
        const state = new URL(r.headers.get("location") as string).searchParams.get("state") as string;
        const code = relay.mock.identify(input.user ?? U_PLAIN);
        const back = await callback(relay, state, { code });
        send(res, 200, "application/json", JSON.stringify({ location: back.headers.get("location"), status: back.status, page: back.text }));
        return;
      }
      case "/__test/message": {
        const channel = input.channel ?? CH.GENERAL;
        relay.clock.t = Math.max(relay.clock.t + 1000, Date.now());
        const m = relay.mock.addMessage(channel, relay.clock.t, input.content, input.author ?? U_PLAIN);
        if (input.pinned === true) {
          m.pinned = true;
        }
        if (Array.isArray(input.reactions)) {
          m.reactions = input.reactions;
        }
        // The Gateway's member (live): the author's server profile as it is now.
        if (input.member && typeof input.member === "object") {
          m.member = input.member;
        }
        const forwarded = input.live ? await gateway({ kind: "create", channel_id: channel, id: m.id, message: m }) : null;
        send(res, 200, "application/json", JSON.stringify({ message: m, forwarded }));
        return;
      }
      case "/__test/profile": {
        // A member's server nickname and picture (Get Guild Member's `nick`, `avatar`).
        const g = relay.mock.guilds.get(G1);
        if (g) {
          g.profiles = g.profiles ?? new Map();
          g.profiles.set(input.user, { ...(input.nick ? { nick: input.nick } : {}), ...(input.avatar ? { avatar: input.avatar } : {}) });
        }
        send(res, 200, "application/json", JSON.stringify({ ok: g !== undefined }));
        return;
      }
      case "/__test/emojis": {
        // The server's custom emoji (`GET /guilds/{id}` → `emojis`).
        const g = relay.mock.guilds.get(G1);
        if (g) {
          g.emojis = input.emojis;
        }
        send(res, 200, "application/json", JSON.stringify({ ok: g !== undefined }));
        return;
      }
      case "/__test/private": {
        // @everyone denied View Channel, the Mods role allowed it: private on Discord.
        const ch = relay.mock.guilds.get(G1)?.channels.find((c) => c.id === input.channel);
        if (ch) {
          ch.permission_overwrites = [
            { id: G1, type: 0, allow: "0", deny: "1024" },
            { id: R_MOD, type: 0, allow: "1024", deny: "0" },
          ];
        }
        send(res, 200, "application/json", JSON.stringify({ ok: ch !== undefined }));
        return;
      }
      case "/__test/member_roles": {
        // A member's roles change on Discord (#294): the server says so, then the Gateway does.
        const g = relay.mock.guilds.get(G1);
        g?.members.set(input.user, input.roles);
        send(res, 200, "application/json", await gateway({ kind: "member_roles", user_id: input.user, roles: input.roles }));
        return;
      }
      case "/__test/edit":
        send(res, 200, "application/json", await gateway({ kind: "edit", channel_id: input.channel ?? CH.GENERAL, id: input.id, content: input.content, edited_timestamp: Date.now(), attachments: input.attachments ?? null }));
        return;
      case "/__test/pin": {
        // Pinned or unpinned on Discord: the message reads so, and the Gateway sends an update.
        const channel = input.channel ?? CH.GENERAL;
        const m = (relay.mock.messages.get(channel) ?? []).find((x) => x.id === input.id);
        if (m) {
          m.pinned = input.pinned === true;
        }
        const author = (m?.author ?? {}) as Record<string, unknown>;
        send(
          res,
          200,
          "application/json",
          await gateway({ kind: "edit", channel_id: channel, id: input.id, content: m?.content ?? "", edited_timestamp: null, attachments: null, pinned: input.pinned === true, type: m?.type ?? 0, author_id: author.id ?? null }),
        );
        return;
      }
      case "/__test/react": {
        // Reactions changed on Discord (#1180): the message reads so, and the Gateway says so.
        const channel = input.channel ?? CH.GENERAL;
        const m = (relay.mock.messages.get(channel) ?? []).find((x) => x.id === input.id);
        if (m) {
          m.reactions = input.reactions;
        }
        const out = await gateway({ kind: "reaction", channel_id: channel, id: input.id });
        // Read again at the next drain, not after the burst wait.
        const storage = relay.moves.storage(input.group);
        for (const [k, v] of storage.data) {
          if (k.startsWith("react:")) {
            (v as { due: number }).due = 0;
          }
        }
        storage.alarm = Math.min(storage.alarm ?? Date.now(), Date.now());
        send(res, 200, "application/json", out);
        return;
      }
      case "/__test/delete":
        send(res, 200, "application/json", await gateway({ kind: "delete", channel_id: input.channel ?? CH.GENERAL, id: input.id }));
        return;
      case "/__test/drain": {
        const storage = relay.moves.storage(input.group);
        for (let i = 0; i < 400 && storage.alarm !== null && storage.alarm <= Date.now() + 10_000; i++) {
          storage.alarm = null;
          await relay.moves.instance(input.group).alarm();
        }
        send(res, 200, "application/json", JSON.stringify({ meta: storage.data.get("meta") ?? null }));
        return;
      }
      case "/__test/auto":
        setInterval(() => void Promise.all([relay.moves.runDueAlarms(Date.now()), relay.guilds.runDueAlarms(Date.now())]).catch(() => undefined), 100).unref();
        send(res, 200, "application/json", "{}");
        return;
      case "/__test/pin_key": {
        const storage = relay.moves.storage(input.group);
        const key = storage.data.get("key") as { public_key: string };
        key.public_key = TEST_PUBLIC_KEY;
        send(res, 200, "application/json", "{}");
        return;
      }
      case "/__test/fail_key":
        failKey = Number(input.count ?? 0);
        send(res, 200, "application/json", "{}");
        return;
      case "/__test/fail_undo":
        failUndo = Number(input.count ?? 0);
        send(res, 200, "application/json", "{}");
        return;
      case "/__test/state":
        send(res, 200, "application/json", JSON.stringify({ meta: relay.moves.storage(input.group).data.get("meta") ?? null, key: relay.moves.storage(input.group).data.get("key") ?? null, left: relay.mock.left }));
        return;
      case "/__test/posts":
        send(res, 200, "application/json", JSON.stringify({ posts: relay.mock.posts, pins: relay.mock.pins, locks: relay.mock.locks }));
        return;
      case "/__test/cdn_status":
        // What Discord's CDN answers at a path instead of the file (#2545); `status: null` clears it.
        if (input.status === null) {
          relay.mock.cdnStatus.delete(`https://cdn.discordapp.com${input.path}`);
        } else {
          relay.mock.cdnStatus.set(`https://cdn.discordapp.com${input.path}`, Number(input.status));
        }
        send(res, 200, "application/json", "{}");
        return;
      case "/__test/cdn":
        relay.mock.cdn.set(`https://cdn.discordapp.com${input.path}`, Uint8Array.from(atob(input.bytes_b64), (c) => c.charCodeAt(0)));
        send(res, 200, "application/json", "{}");
        return;
      default: {
        if (url.pathname === "/v1/moves/key" && failKey > 0) {
          failKey -= 1;
          send(res, 503, "application/json", JSON.stringify({ error: "unavailable", code: "unavailable" }));
          return;
        }
        if (url.pathname === "/v1/moves/undo" && failUndo > 0) {
          failUndo -= 1;
          send(res, 503, "application/json", JSON.stringify({ error: "unavailable", code: "unavailable" }));
          return;
        }
        const r = await relay.call(req.method ?? "GET", `${url.pathname}${url.search}`, { raw: text || "{}" });
        const loc = r.headers.get("location");
        if (loc) {
          res.writeHead(r.status, { location: loc, "content-length": 0, connection: "close" });
          res.end();
          return;
        }
        send(res, r.status, r.headers.get("content-type") ?? "application/json", r.text);
      }
    }
  } catch (e) {
    send(res, 500, "application/json", JSON.stringify({ error: "e2e_server", message: String(e) }));
  }
});

server.listen(0, "127.0.0.1", () => {
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : 0;
  process.stdout.write(`listening ${port}\n`);
});
