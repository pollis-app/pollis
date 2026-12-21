// `Gateway`: the singleton (shard 0) that keeps one outbound WebSocket to Discord's Gateway for
// edits, deletes and server removals. The protocol lives in gateway-protocol.ts; this object only
// owns the socket, the heartbeat timer and the routing of events to Guild objects.
//
// An alarm every ~60 s checks that our own connection is alive and reconnects it if not. That is
// a liveness check of the socket, not polling Discord's REST API.

import { discord } from "./discord-api.ts";
import { type DoState, type Env, now, readSecret, type SocketLike } from "./env.ts";
import {
  type GatewayAction,
  type GatewayInput,
  type GatewayState,
  gatewayIntents,
  gatewayStep,
  gatewayUrl,
  initialState,
} from "./gateway-protocol.ts";
import { callDo, json, opOf } from "./http.ts";

export const LIVENESS_MS = 60_000;

interface StoredSession {
  session_id: string | null;
  resume_url: string | null;
  seq: number | null;
}

async function defaultConnect(url: string): Promise<SocketLike> {
  // Workers open an outbound WebSocket with an Upgrade fetch over https.
  const res = await fetch(url.replace(/^wss:/, "https:"), { headers: { Upgrade: "websocket" } });
  const ws = (res as unknown as { webSocket: (WebSocket & { accept(): void }) | null }).webSocket;
  if (!ws) {
    throw new Error("gateway did not upgrade");
  }
  ws.accept();
  return ws as unknown as SocketLike;
}

export class Gateway {
  state: DoState;
  env: Env;
  gw: GatewayState = initialState();
  socket: SocketLike | null = null;
  heartbeatTimer: ReturnType<typeof setTimeout> | null = null;
  reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  lastFrameAt = 0;
  loaded = false;
  token = "";
  queue: Promise<void> = Promise.resolve();

  constructor(state: DoState, env: Env) {
    this.state = state;
    this.env = env;
  }

  async fetch(request: Request): Promise<Response> {
    const { op } = await opOf(request);
    await this.load();
    if (op === "ensure") {
      const stopped = await this.state.storage.get("stopped");
      if (!stopped && (await this.state.storage.getAlarm()) === null) {
        await this.state.storage.setAlarm(now(this.env));
      }
      return json({ ok: true, phase: this.gw.phase, stopped: stopped ?? null });
    }
    if (op === "status") {
      return json({ phase: this.gw.phase, stopped: (await this.state.storage.get("stopped")) ?? null });
    }
    return json({ error: "not_found" }, 404);
  }

  private async load(): Promise<void> {
    if (this.loaded) {
      return;
    }
    this.loaded = true;
    const s = await this.state.storage.get<StoredSession>("session");
    if (s) {
      this.gw.session_id = s.session_id;
      this.gw.resume_url = s.resume_url;
      this.gw.seq = s.seq;
    }
  }

  async alarm(): Promise<void> {
    await this.load();
    if (await this.state.storage.get("stopped")) {
      return;
    }
    const t = now(this.env);
    const stale = Math.max(2 * (this.gw.heartbeat_interval ?? 45_000), 90_000);
    if (!this.socket || (this.lastFrameAt > 0 && t - this.lastFrameAt > stale)) {
      await this.connect(this.gw.session_id !== null);
    } else {
      await this.persistSession();
    }
    await this.state.storage.setAlarm(now(this.env) + LIVENESS_MS);
  }

  async connect(resume: boolean): Promise<void> {
    this.closeSocket(4000);
    this.token = (await readSecret(this.env.DISCORD_BOT_TOKEN)) ?? "";
    if (!this.token) {
      return;
    }
    let base = resume ? this.gw.resume_url : null;
    if (!base) {
      const r = await discord(this.env, { method: "GET", path: "/gateway/bot", auth: "bot" });
      const body = (r.kind === "ok" ? r.body : null) as {
        url?: unknown;
        session_start_limit?: { remaining?: number };
      } | null;
      if (!body || typeof body.url !== "string" || body.session_start_limit?.remaining === 0) {
        // Try again on the next liveness alarm.
        return;
      }
      base = body.url;
      resume = false;
    }
    this.step({ type: "connect", resume });
    const connect = this.env.GATEWAY_CONNECT ?? defaultConnect;
    let socket: SocketLike;
    try {
      socket = await connect(gatewayUrl(base));
    } catch {
      return;
    }
    this.socket = socket;
    this.lastFrameAt = now(this.env);
    socket.addEventListener("message", (ev) => {
      if (this.socket !== socket) {
        return;
      }
      this.lastFrameAt = now(this.env);
      let frame: unknown;
      try {
        frame = JSON.parse(String(ev.data));
      } catch {
        return;
      }
      if (typeof frame === "object" && frame !== null && typeof (frame as { op?: unknown }).op === "number") {
        this.enqueue({ type: "frame", frame: frame as { op: number } });
      }
    });
    socket.addEventListener("close", (ev) => {
      if (this.socket !== socket) {
        return;
      }
      this.socket = null;
      this.clearTimers();
      this.enqueue({ type: "closed", code: ev.code });
    });
    socket.addEventListener("error", () => {
      // A close event follows.
    });
  }

  private step(input: GatewayInput): GatewayAction[] {
    const { state, actions } = gatewayStep(this.gw, input, { token: this.token, random: Math.random, intents: gatewayIntents(this.env) });
    this.gw = state;
    return actions;
  }

  /** Inputs are handled one at a time, in arrival order. */
  enqueue(input: GatewayInput): Promise<void> {
    this.queue = this.queue.then(() => this.run(input)).catch(() => undefined);
    return this.queue;
  }

  /** Feeds one input through the protocol and carries out its actions. */
  async run(input: GatewayInput): Promise<void> {
    for (const a of this.step(input)) {
      await this.perform(a);
    }
  }

  private async perform(a: GatewayAction): Promise<void> {
    switch (a.type) {
      case "send":
        this.socket?.send(JSON.stringify(a.payload));
        break;
      case "heartbeat_in":
        if (this.heartbeatTimer) {
          clearTimeout(this.heartbeatTimer);
        }
        this.heartbeatTimer = setTimeout(() => this.enqueue({ type: "heartbeat_timer" }), a.ms);
        break;
      case "reconnect":
        this.closeSocket(4000);
        if (this.reconnectTimer) {
          clearTimeout(this.reconnectTimer);
        }
        this.reconnectTimer = setTimeout(() => void this.connect(a.resume), a.delay_ms);
        break;
      case "stop":
        this.closeSocket(1000);
        await this.state.storage.put("stopped", { reason: a.reason, at: now(this.env) });
        await this.state.storage.deleteAlarm();
        break;
      case "session_changed":
        await this.persistSession();
        break;
      case "dispatch": {
        const e = a.event;
        try {
          if (e.kind === "guild_removed") {
            await callDo(this.env.GUILD, e.guild_id, "guild_removed", { guild_id: e.guild_id });
          } else {
            await callDo(this.env.GUILD, e.guild_id, "gateway_event", e);
          }
        } catch {
          // A lost edit/delete is not retried; the message itself is unaffected.
        }
        break;
      }
    }
  }

  private async persistSession(): Promise<void> {
    await this.state.storage.put("session", {
      session_id: this.gw.session_id,
      resume_url: this.gw.resume_url,
      seq: this.gw.seq,
    } satisfies StoredSession);
  }

  private clearTimers(): void {
    if (this.heartbeatTimer) {
      clearTimeout(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
  }

  private closeSocket(code: number): void {
    this.clearTimers();
    const s = this.socket;
    this.socket = null;
    if (s) {
      try {
        s.close(code);
      } catch {
        // Already closed.
      }
    }
  }

  /** Test helper: drop the socket and every timer. */
  dispose(): void {
    this.closeSocket(1000);
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }
}
