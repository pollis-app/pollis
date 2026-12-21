/*
 * Gateway: the pure protocol (frame in -> actions out), and the Gateway object driving a fake
 * socket end to end into a moving group's records.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { gatewayStep, initialState, INTENTS, type GatewayState } from "../worker/gateway-protocol.ts";
import type { SocketLike } from "../worker/env.ts";
import { BOT_TOKEN, CH, G1, GROUP, U_OWNER, U_PLAIN, configureMove, drain, linkMove, makeRelay } from "./harness.ts";

const ctx = { token: "tok", random: () => 0.5 };

function run(state: GatewayState, ...inputs: Parameters<typeof gatewayStep>[1][]) {
  let s = state;
  const all = [];
  for (const i of inputs) {
    const r = gatewayStep(s, i, ctx);
    s = r.state;
    all.push(...r.actions);
  }
  return { state: s, actions: all };
}

const hello = { type: "frame", frame: { op: 10, d: { heartbeat_interval: 40000 } } } as const;

test("HELLO -> IDENTIFY with GUILDS | GUILD_MESSAGES | GUILD_MESSAGE_REACTIONS | MESSAGE_CONTENT and a jittered first heartbeat", () => {
  const { state, actions } = run(initialState(), { type: "connect", resume: false }, hello);
  assert.equal(INTENTS, 1 | 512 | 1024 | 32768);
  assert.deepEqual(actions, [
    { type: "heartbeat_in", ms: 20000 },
    {
      type: "send",
      payload: { op: 2, d: { token: "tok", intents: 34305, properties: { os: "linux", browser: "pollis-discord-relay", device: "pollis-discord-relay" } } },
    },
  ]);
  assert.equal(state.phase, "identifying");
});

test("heartbeats carry the last seq; a missing ACK is a zombie connection -> resume", () => {
  let { state } = run(initialState(), { type: "connect", resume: false }, hello, {
    type: "frame",
    frame: { op: 0, t: "READY", s: 1, d: { session_id: "sess", resume_gateway_url: "wss://resume.discord.test" } },
  });
  assert.equal(state.phase, "ready");
  assert.equal(state.session_id, "sess");
  let r = run(state, { type: "heartbeat_timer" });
  assert.deepEqual(r.actions, [{ type: "send", payload: { op: 1, d: 1 } }, { type: "heartbeat_in", ms: 40000 }]);
  r = run(r.state, { type: "frame", frame: { op: 11 } }, { type: "heartbeat_timer" });
  assert.deepEqual(r.actions[0], { type: "send", payload: { op: 1, d: 1 } });
  // No ACK this time.
  r = run(r.state, { type: "heartbeat_timer" });
  assert.deepEqual(r.actions, [{ type: "reconnect", resume: true, delay_ms: 0 }]);
  // Discord asking for a heartbeat gets one at once.
  state = r.state;
  r = run(state, { type: "frame", frame: { op: 1 } });
  assert.equal(r.actions[0].type, "send");
});

test("RESUME on a reconnect with a session; opcode 7 asks for one", () => {
  const ready = run(initialState(), { type: "connect", resume: false }, hello, {
    type: "frame",
    frame: { op: 0, t: "READY", s: 5, d: { session_id: "sess", resume_gateway_url: "wss://resume.discord.test" } },
  }).state;
  const r7 = run(ready, { type: "frame", frame: { op: 7 } });
  assert.deepEqual(r7.actions, [{ type: "reconnect", resume: true, delay_ms: 0 }]);
  const r = run(ready, { type: "connect", resume: true }, hello);
  assert.deepEqual(r.actions[1], { type: "send", payload: { op: 6, d: { token: "tok", session_id: "sess", seq: 5 } } });
  assert.equal(r.state.phase, "resuming");
  const resumed = run(r.state, { type: "frame", frame: { op: 0, t: "RESUMED", s: 6 } });
  assert.equal(resumed.state.phase, "ready");
  assert.equal(resumed.state.seq, 6);
});

test("INVALID_SESSION: resumable -> resume, otherwise drop the session and identify", () => {
  const ready = run(initialState(), { type: "connect", resume: false }, hello, {
    type: "frame",
    frame: { op: 0, t: "READY", s: 5, d: { session_id: "sess", resume_gateway_url: "wss://r" } },
  }).state;
  const yes = run(ready, { type: "frame", frame: { op: 9, d: true } });
  assert.deepEqual(yes.actions, [{ type: "reconnect", resume: true, delay_ms: 3000 }]);
  const no = run(ready, { type: "frame", frame: { op: 9, d: false } });
  assert.deepEqual(no.actions, [{ type: "session_changed" }, { type: "reconnect", resume: false, delay_ms: 3000 }]);
  assert.equal(no.state.session_id, null);
  const again = run(no.state, { type: "connect", resume: true }, hello);
  assert.equal((again.actions[1] as { payload: { op: number } }).payload.op, 2);
});

test("close codes: 4004/4013/4014 stop and report; 4009 re-identifies; others resume", () => {
  const ready = run(initialState(), { type: "connect", resume: false }, hello, {
    type: "frame",
    frame: { op: 0, t: "READY", s: 5, d: { session_id: "sess", resume_gateway_url: "wss://r" } },
  }).state;
  for (const code of [4004, 4013, 4014]) {
    const r = run(ready, { type: "closed", code });
    assert.deepEqual(r.actions, [{ type: "stop", reason: `gateway closed with ${code}` }]);
    assert.equal(r.state.phase, "stopped");
    // Stopped stays stopped.
    assert.deepEqual(run(r.state, hello).actions, []);
  }
  assert.deepEqual(run(ready, { type: "closed", code: 4009 }).actions.at(-1), { type: "reconnect", resume: false, delay_ms: 1000 });
  assert.deepEqual(run(ready, { type: "closed", code: 1006 }).actions, [{ type: "reconnect", resume: true, delay_ms: 1000 }]);
});

test("dispatch filtering: new messages, edits with content, deletes, bulk deletes, removals", () => {
  const s = run(initialState(), { type: "connect", resume: false }, hello).state;
  const d = (t: string, data: unknown) => run(s, { type: "frame", frame: { op: 0, t, s: 2, d: data } }).actions;
  assert.equal(d("MESSAGE_CREATE", { id: "1", channel_id: "2", guild_id: "3", content: "hello" })[0].event.kind, "create");
  assert.deepEqual(d("MESSAGE_CREATE", { id: "1", channel_id: "2", content: "a DM" }), []);
  assert.deepEqual(d("MESSAGE_UPDATE", { id: "1", channel_id: "2", guild_id: "3", embeds: [] }), []);
  assert.deepEqual(d("MESSAGE_UPDATE", { id: "1", channel_id: "2", content: "dm, no guild" }), []);
  assert.deepEqual(d("MESSAGE_UPDATE", { id: "1", channel_id: "2", guild_id: "3", content: "new", edited_timestamp: "2026-12-01T00:00:00.000Z" }), [
    {
      type: "dispatch",
      event: { kind: "edit", guild_id: "3", channel_id: "2", id: "1", content: "new", edited_timestamp: Date.UTC(2026, 11, 1), attachments: null, pinned: null, type: null, author_id: null },
    },
  ]);
  // A pin comes as an update: it says whether the message is pinned now, its type and author.
  assert.deepEqual(d("MESSAGE_UPDATE", { id: "1", channel_id: "2", guild_id: "3", content: "hi", edited_timestamp: null, pinned: true, type: 0, author: { id: "7" } }), [
    {
      type: "dispatch",
      event: { kind: "edit", guild_id: "3", channel_id: "2", id: "1", content: "hi", edited_timestamp: null, attachments: null, pinned: true, type: 0, author_id: "7" },
    },
  ]);
  // #2462: an edit names the files the message still has, never their links.
  const withFiles = d("MESSAGE_UPDATE", {
    id: "1",
    channel_id: "2",
    guild_id: "3",
    content: "",
    edited_timestamp: null,
    attachments: [{ id: "9", filename: "a.png", size: 4, url: "https://cdn.discordapp.com/x?ex=1", proxy_url: "https://media/x", content_type: "image/png" }],
  });
  assert.deepEqual(withFiles, [
    {
      type: "dispatch",
      event: {
        kind: "edit",
        guild_id: "3",
        channel_id: "2",
        id: "1",
        content: "",
        edited_timestamp: null,
        attachments: [{ filename: "a.png", size: 4, content_type: "image/png" }],
        pinned: null,
        type: null,
        author_id: null,
      },
    },
  ]);
  assert.deepEqual(d("MESSAGE_DELETE", { id: "1", channel_id: "2", guild_id: "3" }), [
    { type: "dispatch", event: { kind: "delete", guild_id: "3", channel_id: "2", id: "1" } },
  ]);
  assert.equal(d("MESSAGE_DELETE_BULK", { ids: ["1", "4"], channel_id: "2", guild_id: "3" }).length, 2);
  // #1180: every reaction change names only its message; the reactor and the emoji stay behind.
  for (const t of ["MESSAGE_REACTION_ADD", "MESSAGE_REACTION_REMOVE", "MESSAGE_REACTION_REMOVE_ALL", "MESSAGE_REACTION_REMOVE_EMOJI"]) {
    assert.deepEqual(
      d(t, { user_id: "8", channel_id: "2", message_id: "1", guild_id: "3", emoji: { id: null, name: "👍" }, member: { user: { id: "8" } }, burst: false }),
      [{ type: "dispatch", event: { kind: "reaction", guild_id: "3", channel_id: "2", id: "1" } }],
      t,
    );
  }
  assert.deepEqual(d("MESSAGE_REACTION_ADD", { user_id: "8", channel_id: "2", message_id: "1", emoji: { name: "👍" } }), [], "a DM");
  assert.deepEqual(d("GUILD_DELETE", { id: "3", unavailable: true }), []);
  assert.deepEqual(d("GUILD_DELETE", { id: "3" }), [{ type: "dispatch", event: { kind: "guild_removed", guild_id: "3" } }]);
  assert.deepEqual(d("GUILD_CREATE", { id: "3", name: "x", channels: [] }), []);
  assert.deepEqual(d("TYPING_START", {}), []);
});

class FakeSocket implements SocketLike {
  sent: { op: number; d: unknown }[] = [];
  closed: number | null = null;
  url: string;
  listeners: Record<string, ((ev: never) => void)[]> = {};
  constructor(url: string) {
    this.url = url;
  }
  send(data: string) {
    this.sent.push(JSON.parse(data));
  }
  close(code?: number) {
    this.closed = code ?? 1000;
  }
  addEventListener(type: string, fn: (ev: never) => void) {
    (this.listeners[type] ??= []).push(fn);
  }
  emit(type: string, ev: unknown) {
    for (const fn of this.listeners[type] ?? []) {
      fn(ev as never);
    }
  }
}

test("Gateway object: connects on its alarm, identifies, and forwards a moving group's new messages, edits and deletes", async () => {
  const relay = makeRelay();
  const sockets: FakeSocket[] = [];
  relay.env.GATEWAY_CONNECT = async (url) => {
    const s = new FakeSocket(url);
    sockets.push(s);
    return s;
  };
  await linkMove(relay, U_OWNER, G1);
  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p" }]);
  await drain(relay);
  const backfilled = relay.ds.records.length;
  // Configuring started the Gateway: its alarm is due now.
  const storage = relay.gateways.storage("singleton");
  assert.ok(storage.alarm !== null && storage.alarm <= relay.clock.t);
  const gw = relay.gateways.instance("singleton");
  await gw.alarm();
  assert.equal(sockets.length, 1);
  assert.equal(sockets[0].url, "wss://gateway.discord.test/?v=10&encoding=json");
  assert.equal(storage.alarm, relay.clock.t + 60_000);

  const s = sockets[0];
  const frame = async (f: unknown) => {
    s.emit("message", { data: JSON.stringify(f) });
    await gw.queue;
  };
  await frame({ op: 10, d: { heartbeat_interval: 41250 } });
  assert.equal(s.sent[0].op, 2);
  assert.equal((s.sent[0].d as { token: string }).token, BOT_TOKEN);
  await frame({ op: 0, t: "READY", s: 1, d: { session_id: "sess", resume_gateway_url: "wss://resume.discord.test" } });
  assert.deepEqual(storage.data.get("session"), { session_id: "sess", resume_url: "wss://resume.discord.test", seq: 1 });

  const id = relay.mock.messages.get(CH.QUIET)![0].id as string;
  const fresh = { id: "999999999999999999", channel_id: CH.QUIET, guild_id: G1, type: 0, content: "hello", timestamp: new Date(relay.clock.t).toISOString(), author: { id: U_PLAIN, username: "x" }, attachments: [] };
  await frame({ op: 0, t: "MESSAGE_CREATE", s: 2, d: fresh });
  await frame({ op: 0, t: "MESSAGE_CREATE", s: 3, d: { ...fresh, id: "999999999999999998", channel_id: CH.GENERAL } });
  await frame({ op: 0, t: "MESSAGE_UPDATE", s: 4, d: { id, channel_id: CH.QUIET, guild_id: G1, content: "fixed typo", edited_timestamp: "2026-12-02T00:00:00.000Z" } });
  await frame({ op: 0, t: "MESSAGE_DELETE", s: 5, d: { id, channel_id: CH.NEWS, guild_id: G1 } });
  const kinds = relay.ds.records.slice(backfilled).map((r) => [r.kind, r.quiet]);
  assert.deepEqual(kinds, [["message", false], ["edit", true]], "only the mapped channel; the unmapped delete is dropped");
  const kept = JSON.stringify([...relay.moves.storage(GROUP).data.values()]);
  assert.ok(!kept.includes("hello") && !kept.includes("fixed typo"), "no content kept");

  // Server removed: the binding goes.
  await frame({ op: 0, t: "GUILD_DELETE", s: 6, d: { id: G1 } });
  assert.equal(relay.guilds.storage(G1).data.has("binding"), false);

  // A dropped socket is resumed with the session on the next connect.
  s.emit("close", { code: 1006 });
  await gw.queue;
  gw.dispose();
  await gw.connect(true);
  assert.equal(sockets.length, 2);
  assert.equal(sockets[1].url, "wss://resume.discord.test/?v=10&encoding=json");
  sockets[1].emit("message", { data: JSON.stringify({ op: 10, d: { heartbeat_interval: 41250 } }) });
  await gw.queue;
  assert.deepEqual(sockets[1].sent[0], { op: 6, d: { token: BOT_TOKEN, session_id: "sess", seq: 6 } });

  // A fatal close stops the Gateway and records why.
  sockets[1].emit("close", { code: 4014 });
  await gw.queue;
  assert.deepEqual(storage.data.get("stopped"), { reason: "gateway closed with 4014", at: relay.clock.t });
  assert.equal(storage.alarm, null);
  gw.dispose();
});
