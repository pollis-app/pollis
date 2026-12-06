// `Guild`: one per Discord server. Holds which installation (and link) the server is bound to, so
// a server links to one installation only, and the selected channel ids so Gateway events for
// other channels stop here. Also owns "the bot leaves this server", retried by alarm if Discord
// is busy, and cancelled if the server is bound again meanwhile.

import { discord } from "./discord-api.ts";
import { type DoState, type Env, now } from "./env.ts";
import { callDoJson, json, opOf } from "./http.ts";

export interface GuildBinding {
  installation_id: string;
  link_id: string;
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
    switch (op) {
      case "get":
        return json({ binding: binding ?? null });
      case "bind": {
        // Atomic: no await between the check and the write.
        const installationId = String(body.installation_id);
        if (binding && binding.installation_id !== installationId) {
          return json({ ok: false, conflict: true });
        }
        await this.state.storage.put("binding", {
          installation_id: installationId,
          link_id: String(body.link_id),
          channels: [],
        } satisfies GuildBinding);
        await this.state.storage.delete("leave");
        return json({ ok: true, previous: binding ?? null });
      }
      case "set_channels": {
        if (!binding || binding.installation_id !== body.installation_id || binding.link_id !== body.link_id) {
          return json({ ok: false });
        }
        binding.channels = (body.channels as string[]).slice();
        await this.state.storage.put("binding", binding);
        return json({ ok: true });
      }
      case "unbind_and_leave": {
        // Only the binding's own link may clear it and send the bot away.
        if (binding && (binding.installation_id !== body.installation_id || binding.link_id !== body.link_id)) {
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
      case "gateway_event":
        return json(await this.gatewayEvent(binding, body));
      case "guild_removed": {
        await this.state.storage.delete("leave");
        if (!binding) {
          return json({ ok: true });
        }
        await this.state.storage.delete("binding");
        await callDoJson(this.env.INSTALLATION, binding.installation_id, "guild_removed", {
          link_id: binding.link_id,
          guild_id: guildId,
        });
        return json({ ok: true });
      }
      default:
        return json({ error: "not_found" }, 404);
    }
  }

  private async gatewayEvent(binding: GuildBinding | undefined, body: Record<string, unknown>) {
    if (!binding || !binding.channels.includes(String(body.channel_id))) {
      return { forwarded: false };
    }
    await callDoJson(this.env.INSTALLATION, binding.installation_id, "event", { ...body, link_id: binding.link_id });
    return { forwarded: true };
  }

  private async leave(guildId: string, attempts: number): Promise<void> {
    const res = await discord(this.env, { method: "DELETE", path: `/users/@me/guilds/${guildId}`, auth: "bot" });
    // Done when Discord says so, or the bot is not in the server (404 Unknown Guild).
    const done = (res.kind === "ok") || (res.kind === "error" && (res.status === 404 || res.status === 403));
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
