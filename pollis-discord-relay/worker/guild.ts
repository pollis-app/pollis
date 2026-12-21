// `Guild`: one per Discord server. Holds which Pollis group's move the server is bound to, so a
// server moves into one group only, and the mapped channel ids, so Gateway events for other
// channels stop here. Also owns "the bot leaves this server", retried by alarm if Discord is
// busy. The DS keeps the same binding with a UNIQUE index, after Finish too; this copy only
// routes, and goes when the move finishes or is undone.

import { discord } from "./discord-api.ts";
import { type DoState, type Env, now } from "./env.ts";
import { callDoJson, json, opOf } from "./http.ts";

export interface GuildBinding {
  group_id: string;
  channels: string[];
}

interface PendingLeave {
  guild_id: string;
  attempts: number;
}

export const LEAVE_RETRY_MS = 60_000;
export const LEAVE_MAX_ATTEMPTS = 30;

export class Guild {
  state: DoState;
  env: Env;

  constructor(state: DoState, env: Env) {
    this.state = state;
    this.env = env;
  }

  async fetch(request: Request): Promise<Response> {
    const { op, body } = await opOf(request);
    const guildId = String(body.guild_id ?? "");
    const binding = await this.state.storage.get<GuildBinding>("binding");
    const mine = binding !== undefined && binding.group_id === body.group_id;
    switch (op) {
      case "get":
        return json({ binding: binding ?? null });
      case "bind": {
        // Atomic: no await between the check and the write.
        if (binding && !mine) {
          return json({ ok: false, conflict: true });
        }
        await this.state.storage.put("binding", {
          group_id: String(body.group_id),
          channels: binding?.channels ?? [],
        } satisfies GuildBinding);
        await this.state.storage.delete("leave");
        return json({ ok: true });
      }
      case "set_channels": {
        if (!binding || !mine) {
          return json({ ok: false });
        }
        binding.channels = (body.channels as string[]).slice();
        await this.state.storage.put("binding", binding);
        return json({ ok: true });
      }
      case "unbind_and_leave": {
        if (binding && !mine) {
          return json({ ok: false });
        }
        await this.state.storage.delete("binding");
        await this.leave(guildId, 0);
        return json({ ok: true });
      }
      case "leave_if_unbound": {
        if (binding) {
          return json({ ok: false });
        }
        await this.leave(guildId, 0);
        return json({ ok: true });
      }
      case "gateway_event": {
        // A member's roles (#294) are the server's, not a channel's.
        const serverWide = body.kind === "member_roles";
        if (!binding || (!serverWide && !binding.channels.includes(String(body.channel_id)))) {
          return json({ forwarded: false });
        }
        const r = await callDoJson<{ forwarded: boolean }>(this.env.MOVE, binding.group_id, "event", body);
        return json({ forwarded: r.body.forwarded === true });
      }
      case "guild_removed": {
        await this.state.storage.delete("leave");
        if (binding) {
          await this.state.storage.delete("binding");
          await callDoJson(this.env.MOVE, binding.group_id, "guild_removed", { guild_id: guildId });
        }
        return json({ ok: true });
      }
      default:
        return json({ error: "not_found" }, 404);
    }
  }

  private async leave(guildId: string, attempts: number): Promise<void> {
    const res = await discord(this.env, { method: "DELETE", path: `/users/@me/guilds/${guildId}`, auth: "bot" });
    // Done when Discord says so, or the bot is not in the server (404 Unknown Guild).
    const done = res.kind === "ok" || (res.kind === "error" && (res.status === 404 || res.status === 403));
    if (done || attempts + 1 >= LEAVE_MAX_ATTEMPTS) {
      await this.state.storage.delete("leave");
      return;
    }
    await this.state.storage.put("leave", { guild_id: guildId, attempts: attempts + 1 } satisfies PendingLeave);
    const delay = res.kind === "rate_limited" ? Math.max(res.retry_after_ms, 1000) : LEAVE_RETRY_MS;
    await this.state.storage.setAlarm(now(this.env) + delay);
  }

  async alarm(): Promise<void> {
    const pending = await this.state.storage.get<PendingLeave>("leave");
    const binding = await this.state.storage.get<GuildBinding>("binding");
    if (!pending || binding) {
      await this.state.storage.delete("leave");
      return;
    }
    await this.leave(pending.guild_id, pending.attempts);
  }
}
