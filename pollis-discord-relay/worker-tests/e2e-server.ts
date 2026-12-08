/*
 * The relay over a mocked Discord, served on a loopback port, for the end-to-end flows test
 * (`src-tauri/tests/flows/discord_bridge.rs`): a real Pollis group on the in-process DS, the
 * built Discord bridge App on a real bot host, and this relay between them.
 *
 *   node worker-tests/e2e-server.ts   → prints `listening <port>` on stdout, then serves
 *
 * Every relay route is the Worker's own (`worker.fetch` through the test harness's in-memory
 * Durable Objects). Test-only routes under `/__test/` stand in for Discord itself:
 *   POST /__test/authorize { state, user?, guild? }  the admin finishes Discord's "Add to server"
 *   POST /__test/message   { channel?, content, author? }  someone writes in a Discord channel
 *   POST /__test/edit      { id, content, attachments? }   the Gateway reports an edit in #general
 *   GET  /__test/ids                                 the mock's guild, channel and user ids
 * Never deployed: it lives under worker-tests/ and binds 127.0.0.1 only.
 */

import { createServer, type IncomingMessage, type ServerResponse } from "node:http";

import { CH, G1, U_OWNER, U_PLAIN, callback, makeRelay } from "./harness.ts";

const relay = makeRelay();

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

const server = createServer(async (req, res) => {
  try {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const text = await body(req);
    if (url.pathname === "/__test/ids") {
      send(res, 200, "application/json", JSON.stringify({ guild: G1, channels: CH, owner: U_OWNER, member: U_PLAIN }));
      return;
    }
    if (url.pathname === "/__test/authorize") {
      const input = JSON.parse(text || "{}") as { state: string; user?: string; guild?: string };
      const guild = input.guild ?? G1;
      const code = relay.mock.authorize(input.user ?? U_OWNER, guild);
      const page = await callback(relay, input.state, { code, guild_id: guild, permissions: "66560" });
      send(res, page.status, "text/html", page.text);
      return;
    }
    if (url.pathname === "/__test/edit") {
      // As the Gateway's MESSAGE_UPDATE would deliver it (#2462: with the files the message still has).
      const input = JSON.parse(text || "{}") as Record<string, unknown>;
      const r = await relay.guilds.get(G1).fetch(
        new Request("https://do/gateway_event", {
          method: "POST",
          body: JSON.stringify({ guild_id: G1, kind: "edit", channel_id: CH.GENERAL, edited_timestamp: relay.clock.t, ...input }),
        }),
      );
      send(res, r.status, "application/json", await r.text());
      return;
    }
    if (url.pathname === "/__test/message") {
      const input = JSON.parse(text || "{}") as { channel?: string; content: string; author?: string };
      relay.clock.t += 1000;
      const m = relay.mock.addMessage(input.channel ?? CH.GENERAL, relay.clock.t, input.content, input.author ?? U_PLAIN);
      send(res, 200, "application/json", JSON.stringify(m));
      return;
    }
    const auth = req.headers.authorization;
    const secret = auth?.startsWith("Bearer ") ? auth.slice(7) : undefined;
    const r = await relay.call(req.method ?? "GET", `${url.pathname}${url.search}`, { raw: text || "{}", secret });
    send(res, r.status, r.headers.get("content-type") ?? "application/json", r.text);
  } catch (e) {
    send(res, 500, "application/json", JSON.stringify({ error: "e2e_server", message: String(e) }));
  }
});

server.listen(0, "127.0.0.1", () => {
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : 0;
  process.stdout.write(`listening ${port}\n`);
});
