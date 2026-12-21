// Discord Gateway protocol as pure functions: (state, input) -> (state, actions). No socket, no
// timers, no storage here, so every transition is unit-testable.
//
// Only new messages, edits, deletes, "these reactions changed", a member's roles (#294, with the
// Server Members intent) and "the bot was removed from a server" leave this module (#1180: a
// moving group's live forwarding). Everything else is ignored.

import { attachmentMeta, type EditAttachment, isoToMs } from "./discord.ts";

/** GUILDS, GUILD_MESSAGES, GUILD_MESSAGE_REACTIONS (#1180: reaction counts), MESSAGE_CONTENT. */
export const INTENTS = (1 << 0) | (1 << 9) | (1 << 10) | (1 << 15);

/** Server Members (privileged): `GUILD_MEMBER_UPDATE`, so a role change reaches a moved group's roles (#294). */
export const GUILD_MEMBERS_INTENT = 1 << 1;

/** The intents to identify with: Server Members only when the relay is configured for it. */
export function gatewayIntents(env: { DISCORD_MEMBER_INTENT?: string }): number {
  return env.DISCORD_MEMBER_INTENT === "1" ? INTENTS | GUILD_MEMBERS_INTENT : INTENTS;
}

export const OP = {
  DISPATCH: 0,
  HEARTBEAT: 1,
  IDENTIFY: 2,
  RESUME: 6,
  RECONNECT: 7,
  INVALID_SESSION: 9,
  HELLO: 10,
  HEARTBEAT_ACK: 11,
} as const;

/** Close codes after which reconnecting cannot help: stop and report. */
export const FATAL_CLOSE_CODES = new Set([4004, 4010, 4011, 4012, 4013, 4014]);
/** Close codes after which the session cannot be resumed. */
export const FRESH_SESSION_CLOSE_CODES = new Set([4007, 4009]);

export interface GatewayState {
  phase: "idle" | "connecting" | "identifying" | "resuming" | "ready" | "stopped";
  // Whether the current connection should RESUME on HELLO.
  resume: boolean;
  seq: number | null;
  session_id: string | null;
  resume_url: string | null;
  heartbeat_interval: number | null;
  awaiting_ack: boolean;
  stop_reason: string | null;
}

export function initialState(): GatewayState {
  return {
    phase: "idle",
    resume: false,
    seq: null,
    session_id: null,
    resume_url: null,
    heartbeat_interval: null,
    awaiting_ack: false,
    stop_reason: null,
  };
}

export type RelayGatewayEvent =
  | { kind: "create"; guild_id: string; channel_id: string; id: string; message: Record<string, unknown> }
  | {
      kind: "edit";
      guild_id: string;
      channel_id: string;
      id: string;
      content: string;
      edited_timestamp: number | null;
      /** The files the message still has (#2462); null when the update did not say. */
      attachments: EditAttachment[] | null;
      /** Pinned now; null when the update did not say. */
      pinned: boolean | null;
      /** The message's type and author, so only a pin of a copied message is copied. */
      type: number | null;
      author_id: string | null;
    }
  | { kind: "delete"; guild_id: string; channel_id: string; id: string }
  /** The reactions of message `id` changed: only which message, never who or with what. */
  | { kind: "reaction"; guild_id: string; channel_id: string; id: string }
  | { kind: "member_roles"; guild_id: string; user_id: string; roles: string[] }
  | { kind: "guild_removed"; guild_id: string };

export type GatewayAction =
  | { type: "send"; payload: { op: number; d: unknown } }
  | { type: "heartbeat_in"; ms: number }
  | { type: "reconnect"; resume: boolean; delay_ms: number }
  | { type: "stop"; reason: string }
  | { type: "dispatch"; event: RelayGatewayEvent }
  | { type: "session_changed" };

export type GatewayInput =
  | { type: "connect"; resume: boolean }
  | { type: "frame"; frame: { op: number; d?: unknown; s?: number | null; t?: string | null } }
  | { type: "heartbeat_timer" }
  | { type: "closed"; code: number };

export interface GatewayContext {
  token: string;
  random: () => number;
  /** Defaults to [`INTENTS`]. */
  intents?: number;
}

export function gatewayStep(
  prev: GatewayState,
  input: GatewayInput,
  ctx: GatewayContext,
): { state: GatewayState; actions: GatewayAction[] } {
  const state: GatewayState = { ...prev };
  const actions: GatewayAction[] = [];
  if (state.phase === "stopped") {
    return { state, actions };
  }

  const heartbeat = () => {
    actions.push({ type: "send", payload: { op: OP.HEARTBEAT, d: state.seq } });
    state.awaiting_ack = true;
  };
  const dropSession = () => {
    state.session_id = null;
    state.resume_url = null;
    state.seq = null;
    actions.push({ type: "session_changed" });
  };

  switch (input.type) {
    case "connect": {
      state.phase = "connecting";
      state.resume = input.resume && state.session_id !== null;
      state.awaiting_ack = false;
      state.heartbeat_interval = null;
      break;
    }
    case "heartbeat_timer": {
      if (state.heartbeat_interval === null) {
        break;
      }
      if (state.awaiting_ack) {
        // No ACK since the last heartbeat: a zombie connection. Resume on a new one.
        actions.push({ type: "reconnect", resume: true, delay_ms: 0 });
        break;
      }
      heartbeat();
      actions.push({ type: "heartbeat_in", ms: state.heartbeat_interval });
      break;
    }
    case "closed": {
      if (FATAL_CLOSE_CODES.has(input.code)) {
        state.phase = "stopped";
        state.stop_reason = `gateway closed with ${input.code}`;
        actions.push({ type: "stop", reason: state.stop_reason });
        break;
      }
      if (FRESH_SESSION_CLOSE_CODES.has(input.code)) {
        dropSession();
        actions.push({ type: "reconnect", resume: false, delay_ms: 1000 });
        break;
      }
      actions.push({ type: "reconnect", resume: state.session_id !== null, delay_ms: 1000 });
      break;
    }
    case "frame": {
      const f = input.frame;
      if (typeof f.s === "number") {
        state.seq = f.s;
      }
      switch (f.op) {
        case OP.HELLO: {
          const interval = Number((f.d as { heartbeat_interval?: unknown } | null)?.heartbeat_interval);
          state.heartbeat_interval = Number.isFinite(interval) && interval > 0 ? interval : 41250;
          state.awaiting_ack = false;
          // First heartbeat after interval * jitter, as Discord asks.
          actions.push({ type: "heartbeat_in", ms: Math.floor(state.heartbeat_interval * ctx.random()) });
          if (state.resume && state.session_id) {
            state.phase = "resuming";
            actions.push({
              type: "send",
              payload: { op: OP.RESUME, d: { token: ctx.token, session_id: state.session_id, seq: state.seq } },
            });
          } else {
            state.phase = "identifying";
            actions.push({
              type: "send",
              payload: {
                op: OP.IDENTIFY,
                d: {
                  token: ctx.token,
                  intents: ctx.intents ?? INTENTS,
                  properties: { os: "linux", browser: "pollis-discord-relay", device: "pollis-discord-relay" },
                },
              },
            });
          }
          break;
        }
        case OP.HEARTBEAT:
          heartbeat();
          break;
        case OP.HEARTBEAT_ACK:
          state.awaiting_ack = false;
          break;
        case OP.RECONNECT:
          actions.push({ type: "reconnect", resume: true, delay_ms: 0 });
          break;
        case OP.INVALID_SESSION: {
          const delay = 1000 + Math.floor(ctx.random() * 4000);
          if (f.d === true && state.session_id) {
            actions.push({ type: "reconnect", resume: true, delay_ms: delay });
          } else {
            dropSession();
            actions.push({ type: "reconnect", resume: false, delay_ms: delay });
          }
          break;
        }
        case OP.DISPATCH:
          dispatch(state, f.t ?? null, f.d, actions);
          break;
        default:
          break;
      }
      break;
    }
  }
  return { state, actions };
}

function dispatch(state: GatewayState, t: string | null, d: unknown, actions: GatewayAction[]): void {
  const data = (d ?? {}) as Record<string, unknown>;
  const str = (v: unknown) => (typeof v === "string" ? v : null);
  switch (t) {
    case "READY": {
      state.phase = "ready";
      state.session_id = str(data.session_id);
      state.resume_url = str(data.resume_gateway_url);
      actions.push({ type: "session_changed" });
      break;
    }
    case "RESUMED":
      state.phase = "ready";
      break;
    case "MESSAGE_CREATE": {
      const guild = str(data.guild_id);
      const channel = str(data.channel_id);
      const id = str(data.id);
      if (guild && channel && id) {
        actions.push({ type: "dispatch", event: { kind: "create", guild_id: guild, channel_id: channel, id, message: data } });
      }
      break;
    }
    case "MESSAGE_UPDATE": {
      const guild = str(data.guild_id);
      const channel = str(data.channel_id);
      const id = str(data.id);
      // Partial updates (embeds unfurling) carry no content: not an edit.
      if (guild && channel && id && typeof data.content === "string") {
        actions.push({
          type: "dispatch",
          event: {
            kind: "edit",
            guild_id: guild,
            channel_id: channel,
            id,
            content: data.content,
            edited_timestamp: isoToMs(data.edited_timestamp),
            attachments: Array.isArray(data.attachments) ? attachmentMeta(data.attachments) : null,
            pinned: typeof data.pinned === "boolean" ? data.pinned : null,
            type: typeof data.type === "number" ? data.type : null,
            author_id: data.author && typeof data.author === "object" ? str((data.author as Record<string, unknown>).id) : null,
          },
        });
      }
      break;
    }
    case "MESSAGE_DELETE": {
      const guild = str(data.guild_id);
      const channel = str(data.channel_id);
      const id = str(data.id);
      if (guild && channel && id) {
        actions.push({ type: "dispatch", event: { kind: "delete", guild_id: guild, channel_id: channel, id } });
      }
      break;
    }
    case "MESSAGE_DELETE_BULK": {
      const guild = str(data.guild_id);
      const channel = str(data.channel_id);
      if (guild && channel && Array.isArray(data.ids)) {
        for (const id of data.ids) {
          if (typeof id === "string") {
            actions.push({ type: "dispatch", event: { kind: "delete", guild_id: guild, channel_id: channel, id } });
          }
        }
      }
      break;
    }
    case "MESSAGE_REACTION_ADD":
    case "MESSAGE_REACTION_REMOVE":
    case "MESSAGE_REACTION_REMOVE_ALL":
    case "MESSAGE_REACTION_REMOVE_EMOJI": {
      // The relay reads the message's counts again (`Move`); the reactor and emoji stay here.
      const guild = str(data.guild_id);
      const channel = str(data.channel_id);
      const id = str(data.message_id);
      if (guild && channel && id) {
        actions.push({ type: "dispatch", event: { kind: "reaction", guild_id: guild, channel_id: channel, id } });
      }
      break;
    }
    case "GUILD_MEMBER_UPDATE": {
      // Only with the Server Members intent. A bot's roles never put it in a Pollis role.
      const guild = str(data.guild_id);
      const user = (data.user ?? null) as Record<string, unknown> | null;
      const id = user ? str(user.id) : null;
      if (guild && id && user?.bot !== true && Array.isArray(data.roles)) {
        const roles = data.roles.filter((r): r is string => typeof r === "string");
        actions.push({ type: "dispatch", event: { kind: "member_roles", guild_id: guild, user_id: id, roles } });
      }
      break;
    }
    case "GUILD_DELETE": {
      // `unavailable: true` is an outage, not a removal.
      const guild = str(data.id);
      if (guild && data.unavailable !== true) {
        actions.push({ type: "dispatch", event: { kind: "guild_removed", guild_id: guild } });
      }
      break;
    }
    default:
      break;
  }
}

/** The URL to connect to: always v10 JSON, no compression. */
export function gatewayUrl(base: string): string {
  const u = new URL(base);
  u.searchParams.set("v", "10");
  u.searchParams.set("encoding", "json");
  return u.toString();
}
