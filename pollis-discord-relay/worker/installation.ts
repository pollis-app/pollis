// `Installation`: one per Discord bridge App installation. Holds the SHA-256 of the installation
// secret, its links (each link's Discord server, PKCE challenge, status and channel selection) and
// the edits/deletes waiting for the App to acknowledge them. Nothing else: no message content
// apart from those edits, no member lists, no user tokens.
//
// A server's messages and events are only ever served to the installation its link is bound to:
// every Discord read below is for a guild id taken from this object's own links, and a link only
// gets a guild id after the Guild object accepted the binding for this installation.

import { CHALLENGE_RE, randomId, sha256b64url, timingSafeEqual } from "./crypto.ts";
import {
  attachmentMeta,
  canManageGuild,
  type EditAttachment,
  isSnowflake,
  normalizeMessage,
  previewChannels,
  previewGuild,
  READABLE_CHANNEL_TYPES,
  type RelayMessage,
  snowflakeAt,
  snowflakeGt,
} from "./discord.ts";
import { discord, type DiscordResult } from "./discord-api.ts";
import { type DoState, type Env, now, SINGLETON } from "./env.ts";
import { badRequest, callDo, callDoJson, HttpError, json, opOf, toResponse } from "./http.ts";
import { page } from "./page.ts";

export const PENDING_TTL_MS = 15 * 60 * 1000;
export const UNCONFIGURED_TTL_MS = 24 * 60 * 60 * 1000;
export const IDLE_TTL_MS = 30 * 24 * 60 * 60 * 1000;
export const EVENT_TTL_MS = 7 * 24 * 60 * 60 * 1000;
export const EVENT_CAP = 1000;
export const EVENTS_PER_PULL = 100;
export const MAX_PENDING_LINKS = 5;
export const MAX_PULL_REQUESTS = 6;
export const MAX_CHANNELS = 500;
export const BOT_PERMISSIONS = "66560";
export const POLLIS_ID_RE = /^[A-Za-z0-9_-]{1,64}$/;
const VERIFIER_RE = /^[A-Za-z0-9._~-]{43,128}$/;

export interface Meta {
  installation_id: string;
  secret_hash: string;
  created_at: number;
  last_pull_at: number | null;
  rotation: number;
}

export interface ChannelConfig {
  discord_channel_id: string;
  name: string;
  pollis_channel_id: string;
  start_after: string;
}

export type Backfill = { mode: "all" } | { mode: "since"; since_ms: number } | { mode: "none" };

export interface Link {
  link_id: string;
  challenge: string;
  status: "pending" | "linked" | "configured";
  created_at: number;
  expires_at: number;
  guild_id: string | null;
  guild_name: string | null;
  linked_at: number | null;
  channels: ChannelConfig[];
  backfill: Backfill | null;
}

export type RelayEvent =
  | {
      seq: number;
      kind: "edit";
      channel_id: string;
      id: string;
      content: string;
      edited_timestamp: number | null;
      /** The files the message still has (#2462): names and sizes, never links. Null: not said. */
      attachments: EditAttachment[] | null;
    }
  | { seq: number; kind: "delete"; channel_id: string; id: string };

type StoredEvent = RelayEvent & { link_id: string; at: number };

const linkKey = (id: string) => `link:${id}`;
const eventKey = (seq: number) => `ev:${String(seq).padStart(12, "0")}`;

function rateLimited(ms: number): HttpError {
  return new HttpError(429, "rate_limited", "Discord is rate limiting the relay; try again shortly.", {
    retry_after_ms: ms,
  });
}

function discordFailure(r: DiscordResult): HttpError {
  if (r.kind === "rate_limited") {
    return rateLimited(r.retry_after_ms);
  }
  return new HttpError(502, "discord_error", "Discord did not answer as expected.");
}

export class Installation {
  state: DoState;
  env: Env;

  constructor(state: DoState, env: Env) {
    this.state = state;
    this.env = env;
  }

  async fetch(request: Request): Promise<Response> {
    const { op, body } = await opOf(request);
    try {
      switch (op) {
        case "create":
          return await this.create(body);
        case "links_create":
          return await this.createLink(body);
        case "pull":
          return json(await this.pull(body));
        case "unlink": {
          await this.authApp(body);
          await this.unlinkById(String(body.link_id ?? ""));
          return json({});
        }
        case "preview":
          return json(await this.preview(body));
        case "config":
          return json(await this.configure(body));
        case "client_unlink": {
          const { link } = await this.authClient(body);
          await this.unlink(link, true);
          return json({});
        }
        case "oauth":
          return await this.oauth(body);
        case "event":
          return json(await this.appendEvent(body));
        case "guild_removed": {
          const link = await this.state.storage.get<Link>(linkKey(String(body.link_id)));
          if (link && link.guild_id === body.guild_id) {
            await this.unlink(link, false);
          }
          return json({});
        }
        default:
          return json({ error: "not_found", message: "Unknown operation." }, 404);
      }
    } catch (e) {
      return toResponse(e);
    }
  }

  // ---- auth ----

  private async authApp(body: Record<string, unknown>): Promise<Meta> {
    const meta = await this.state.storage.get<Meta>("meta");
    if (!meta || typeof body.secret_hash !== "string" || !timingSafeEqual(meta.secret_hash, body.secret_hash)) {
      throw new HttpError(401, "unauthorized", "The installation secret is not valid.");
    }
    return meta;
  }

  private async authClient(body: Record<string, unknown>): Promise<{ meta: Meta; link: Link }> {
    const meta = await this.state.storage.get<Meta>("meta");
    const linkId = typeof body.link_id === "string" ? body.link_id : "";
    const link = meta ? await this.state.storage.get<Link>(linkKey(linkId)) : undefined;
    if (!meta || !link || (link.status === "pending" && link.expires_at <= now(this.env))) {
      throw new HttpError(404, "not_found", "This link does not exist or has expired.");
    }
    if (typeof body.verifier !== "string" || !VERIFIER_RE.test(body.verifier)) {
      throw badRequest("The verifier must be 43 to 128 characters of [A-Za-z0-9._~-].");
    }
    const challenge = await sha256b64url(body.verifier);
    if (!timingSafeEqual(challenge, link.challenge)) {
      throw new HttpError(403, "forbidden", "The verifier does not match this link.");
    }
    return { meta, link };
  }

  // ---- app-facing ----

  private async create(body: Record<string, unknown>): Promise<Response> {
    if (await this.state.storage.get("meta")) {
      throw new HttpError(409, "conflict", "This installation already exists.");
    }
    const meta: Meta = {
      installation_id: String(body.installation_id),
      secret_hash: String(body.secret_hash),
      created_at: now(this.env),
      last_pull_at: null,
      rotation: 0,
    };
    await this.state.storage.put("meta", meta);
    await this.reschedule();
    return json({ ok: true }, 201);
  }

  private async links(): Promise<Link[]> {
    const map = await this.state.storage.list<Link>({ prefix: "link:" });
    return [...map.values()].sort((a, b) => a.created_at - b.created_at || (a.link_id < b.link_id ? -1 : 1));
  }

  private async createLink(body: Record<string, unknown>): Promise<Response> {
    const meta = await this.authApp(body);
    if (typeof body.challenge !== "string" || !CHALLENGE_RE.test(body.challenge)) {
      throw badRequest("challenge must be a base64url SHA-256 (43 characters).");
    }
    const t = now(this.env);
    const pending = (await this.links()).filter((l) => l.status === "pending");
    while (pending.length >= MAX_PENDING_LINKS) {
      const oldest = pending.shift() as Link;
      await this.state.storage.delete(linkKey(oldest.link_id));
    }
    const link: Link = {
      link_id: randomId(),
      challenge: body.challenge,
      status: "pending",
      created_at: t,
      expires_at: t + PENDING_TTL_MS,
      guild_id: null,
      guild_name: null,
      linked_at: null,
      channels: [],
      backfill: null,
    };
    await this.state.storage.put(linkKey(link.link_id), link);
    await this.reschedule();
    return json(
      {
        link_id: link.link_id,
        authorize_url: authorizeUrl(this.env, meta.installation_id, link.link_id),
        expires_at: link.expires_at,
      },
      201,
    );
  }

  private async pull(body: Record<string, unknown>) {
    const meta = await this.authApp(body);
    const t = now(this.env);

    const cursors: Record<string, string> = {};
    if (body.cursors !== undefined && body.cursors !== null) {
      if (typeof body.cursors !== "object" || Array.isArray(body.cursors)) {
        throw badRequest("cursors must be an object of channel id to snowflake.");
      }
      for (const [k, v] of Object.entries(body.cursors as Record<string, unknown>)) {
        if (!isSnowflake(k) || !isSnowflake(v)) {
          throw badRequest("cursors must map Discord channel ids to snowflake strings.");
        }
        cursors[k] = v;
      }
    }
    let max = 30;
    if (body.max !== undefined && body.max !== null) {
      if (typeof body.max !== "number" || !Number.isInteger(body.max) || body.max < 1 || body.max > 50) {
        throw badRequest("max must be an integer from 1 to 50.");
      }
      max = body.max;
    }
    const ack = body.ack_events;
    if (ack !== undefined && ack !== null && (typeof ack !== "number" || !Number.isInteger(ack) || ack < 0)) {
      throw badRequest("ack_events must be a non-negative integer or null.");
    }

    // Acknowledged events go before anything is answered.
    if (typeof ack === "number") {
      const evs = await this.state.storage.list<StoredEvent>({ prefix: "ev:" });
      const done = [...evs.entries()].filter(([, e]) => e.seq <= ack).map(([k]) => k);
      await this.deleteKeys(done);
    }

    const all = await this.links();
    const configured = all.filter((l) => l.status === "configured" && l.guild_id);
    const messages: RelayMessage[] = [];
    let more = false;
    let retryAfter: number | null = null;
    let requests = 0;

    // Rotate the starting link so a request budget spent on the first links never starves the rest.
    const rotation = configured.length > 0 ? meta.rotation % configured.length : 0;
    const order = [...configured.slice(rotation), ...configured.slice(0, rotation)];

    walk: for (const link of order) {
      if (requests >= MAX_PULL_REQUESTS) {
        more = true;
        break;
      }
      const chans = await discord(this.env, { method: "GET", path: `/guilds/${link.guild_id}/channels`, auth: "bot" });
      requests += 1;
      if (chans.kind === "rate_limited") {
        retryAfter = chans.retry_after_ms;
        more = true;
        break;
      }
      if (chans.kind !== "ok" || !Array.isArray(chans.body)) {
        continue;
      }
      const lastIds = new Map<string, string | null>();
      for (const c of chans.body as Record<string, unknown>[]) {
        lastIds.set(String(c.id), isSnowflake(c.last_message_id) ? c.last_message_id : null);
      }
      for (const ch of link.channels) {
        const cursor = cursors[ch.discord_channel_id] ?? ch.start_after;
        const last = lastIds.get(ch.discord_channel_id) ?? null;
        if (last === null || !snowflakeGt(last, cursor)) {
          continue;
        }
        if (messages.length >= max || requests >= MAX_PULL_REQUESTS) {
          more = true;
          continue;
        }
        const limit = Math.min(100, max - messages.length);
        const r = await discord(this.env, {
          method: "GET",
          path: `/channels/${ch.discord_channel_id}/messages`,
          query: { after: cursor, limit: String(limit) },
          auth: "bot",
        });
        requests += 1;
        if (r.kind === "rate_limited") {
          retryAfter = r.retry_after_ms;
          more = true;
          break walk;
        }
        if (r.kind !== "ok" || !Array.isArray(r.body)) {
          continue;
        }
        const batch = (r.body as Record<string, unknown>[])
          .filter((m) => isSnowflake(m.id) && snowflakeGt(m.id as string, cursor))
          .sort((a, b) => (BigInt(a.id as string) < BigInt(b.id as string) ? -1 : 1))
          .slice(0, limit);
        for (const m of batch) {
          messages.push(normalizeMessage(m, ch.discord_channel_id));
        }
        const newest = batch.length > 0 ? (batch[batch.length - 1].id as string) : cursor;
        if (batch.length >= limit && snowflakeGt(last, newest)) {
          more = true;
        }
      }
    }

    const evs = await this.state.storage.list<StoredEvent>({ prefix: "ev:", limit: EVENTS_PER_PULL });
    const events: RelayEvent[] = [...evs.values()]
      .sort((a, b) => a.seq - b.seq)
      .slice(0, EVENTS_PER_PULL)
      .map(publicEvent);

    meta.last_pull_at = t;
    meta.rotation = configured.length > 0 ? (meta.rotation + 1) % configured.length : 0;
    await this.state.storage.put("meta", meta);
    if ((await this.state.storage.getAlarm()) === null) {
      await this.reschedule();
    }
    if (configured.length > 0) {
      await ensureGateway(this.env);
    }

    return {
      links: all
        .filter((l) => l.status !== "pending")
        .map((l) => ({ link_id: l.link_id, guild_id: l.guild_id, guild_name: l.guild_name, status: l.status })),
      channels: configured.flatMap((l) => l.channels.map((c) => ({ ...c }))),
      messages,
      events,
      more,
      retry_after_ms: retryAfter,
    };
  }

  // ---- client-facing ----

  private async preview(body: Record<string, unknown>) {
    const { link } = await this.authClient(body);
    if (link.status === "pending" || !link.guild_id) {
      return { status: "pending", guild: null, channels: null, config: null };
    }
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${link.guild_id}`, auth: "bot" });
    if (guild.kind !== "ok") {
      throw discordFailure(guild);
    }
    const chans = await discord(this.env, { method: "GET", path: `/guilds/${link.guild_id}/channels`, auth: "bot" });
    if (chans.kind !== "ok" || !Array.isArray(chans.body)) {
      throw discordFailure(chans);
    }
    return {
      status: link.status,
      guild: previewGuild(guild.body as Record<string, unknown>),
      channels: previewChannels(chans.body),
      config: link.status === "configured" ? { channels: link.channels, backfill: link.backfill } : null,
    };
  }

  private async configure(body: Record<string, unknown>) {
    const { meta, link } = await this.authClient(body);
    if (link.status === "pending" || !link.guild_id) {
      throw new HttpError(409, "not_linked", "Discord authorization has not finished for this link yet.");
    }
    const backfill = parseBackfill(body.backfill);
    if (!Array.isArray(body.channels)) {
      throw badRequest("channels must be an array.");
    }
    if (body.channels.length > MAX_CHANNELS) {
      throw badRequest(`At most ${MAX_CHANNELS} channels can be forwarded.`);
    }
    const wanted: { discord_channel_id: string; pollis_channel_id: string }[] = [];
    const seen = new Set<string>();
    for (const raw of body.channels as unknown[]) {
      const c = (raw ?? {}) as Record<string, unknown>;
      if (!isSnowflake(c.discord_channel_id)) {
        throw badRequest("Each channel needs a Discord channel id.");
      }
      if (typeof c.pollis_channel_id !== "string" || !POLLIS_ID_RE.test(c.pollis_channel_id)) {
        throw badRequest("Each Pollis channel id must be 1 to 64 characters of A-Z, a-z, 0-9, _ or -.");
      }
      if (seen.has(c.discord_channel_id)) {
        throw badRequest("A Discord channel is listed twice.");
      }
      seen.add(c.discord_channel_id);
      wanted.push({ discord_channel_id: c.discord_channel_id, pollis_channel_id: c.pollis_channel_id });
    }

    const chans = await discord(this.env, { method: "GET", path: `/guilds/${link.guild_id}/channels`, auth: "bot" });
    if (chans.kind !== "ok" || !Array.isArray(chans.body)) {
      throw discordFailure(chans);
    }
    const byId = new Map<string, Record<string, unknown>>();
    for (const c of chans.body as Record<string, unknown>[]) {
      byId.set(String(c.id), c);
    }
    const existing = new Map(link.channels.map((c) => [c.discord_channel_id, c]));
    const channels: ChannelConfig[] = [];
    for (const w of wanted) {
      const d = byId.get(w.discord_channel_id);
      if (!d) {
        throw badRequest(`Channel ${w.discord_channel_id} is not in this Discord server.`);
      }
      if (typeof d.type !== "number" || !READABLE_CHANNEL_TYPES.has(d.type)) {
        throw badRequest(`Channel ${w.discord_channel_id} is not a text channel the bot can read.`);
      }
      const prior = existing.get(w.discord_channel_id);
      const last = isSnowflake(d.last_message_id) ? d.last_message_id : "0";
      channels.push({
        discord_channel_id: w.discord_channel_id,
        name: typeof d.name === "string" ? d.name : "",
        pollis_channel_id: w.pollis_channel_id,
        start_after: prior
          ? prior.start_after
          : backfill.mode === "all"
            ? "0"
            : backfill.mode === "since"
              ? snowflakeAt(backfill.since_ms)
              : last,
      });
    }

    const set = await callDoJson<{ ok: boolean }>(this.env.GUILD, link.guild_id, "set_channels", {
      guild_id: link.guild_id,
      installation_id: meta.installation_id,
      link_id: link.link_id,
      channels: channels.map((c) => c.discord_channel_id),
    });
    if (!set.body.ok) {
      throw new HttpError(409, "not_linked", "This Discord server is no longer linked to this link.");
    }
    link.status = "configured";
    link.channels = channels;
    link.backfill = backfill;
    await this.state.storage.put(linkKey(link.link_id), link);
    // Events for channels no longer selected are dropped.
    const evs = await this.state.storage.list<StoredEvent>({ prefix: "ev:" });
    const keep = new Set(channels.map((c) => c.discord_channel_id));
    await this.deleteKeys(
      [...evs.entries()].filter(([, e]) => e.link_id === link.link_id && !keep.has(e.channel_id)).map(([k]) => k),
    );
    await this.reschedule();
    await ensureGateway(this.env);
    return { channels };
  }

  // ---- OAuth ----

  private async oauth(body: Record<string, unknown>): Promise<Response> {
    const meta = await this.state.storage.get<Meta>("meta");
    const link = meta ? await this.state.storage.get<Link>(linkKey(String(body.link_id))) : undefined;
    const t = now(this.env);
    if (!meta || !link || link.status !== "pending" || link.expires_at <= t) {
      return page(
        400,
        "This link has expired",
        "Start linking again from Pollis. Links are valid for 15 minutes and can be used once.",
      );
    }
    if (typeof body.error === "string" && body.error) {
      if (body.error === "access_denied") {
        return page(400, "Linking cancelled", "Nothing was linked. You can close this tab and go back to Pollis.");
      }
      return page(400, "Linking failed", "Discord did not finish the authorization. Start again from Pollis.");
    }
    if (typeof body.code !== "string" || !body.code) {
      return page(400, "Linking failed", "Discord sent no authorization code. Start again from Pollis.");
    }
    const busy = () => page(503, "Discord is busy", "Discord asked us to slow down. Start again from Pollis in a minute.");

    const token = await discord(this.env, {
      method: "POST",
      path: "/oauth2/token",
      auth: "client",
      form: {
        grant_type: "authorization_code",
        code: body.code,
        redirect_uri: redirectUri(this.env),
      },
    });
    if (token.kind === "rate_limited") {
      return busy();
    }
    const tok = (token.body ?? {}) as { access_token?: unknown; guild?: { id?: unknown } };
    if (token.kind !== "ok" || typeof tok.access_token !== "string") {
      return page(400, "Linking failed", "Discord did not accept the authorization. Start again from Pollis.");
    }
    const accessToken = tok.access_token;
    const guildId = tok.guild && isSnowflake(tok.guild.id) ? tok.guild.id : null;
    if (!guildId) {
      return page(400, "Linking failed", "Discord did not say which server the bot was added to.");
    }
    if (typeof body.guild_id === "string" && body.guild_id && body.guild_id !== guildId) {
      await callDo(this.env.GUILD, guildId, "leave_if_unbound", { guild_id: guildId });
      return page(400, "Linking failed", "The server Discord reported does not match. Start again from Pollis.");
    }

    // The authorizing user, read with their token, which is then dropped.
    const me = await discord(this.env, { method: "GET", path: "/users/@me", auth: "bearer", bearer: accessToken });
    const userId = me.kind === "ok" ? (me.body as { id?: unknown }).id : undefined;
    if (me.kind === "rate_limited") {
      await callDo(this.env.GUILD, guildId, "leave_if_unbound", { guild_id: guildId });
      return busy();
    }
    if (!isSnowflake(userId)) {
      await callDo(this.env.GUILD, guildId, "leave_if_unbound", { guild_id: guildId });
      return page(400, "Linking failed", "Discord did not say who authorized the bot. Start again from Pollis.");
    }

    // Re-check with the bot token: owner, Administrator or Manage Server.
    const guild = await discord(this.env, { method: "GET", path: `/guilds/${guildId}`, auth: "bot" });
    const member = await discord(this.env, {
      method: "GET",
      path: `/guilds/${guildId}/members/${userId}`,
      auth: "bot",
    });
    if (guild.kind === "rate_limited" || member.kind === "rate_limited") {
      await callDo(this.env.GUILD, guildId, "leave_if_unbound", { guild_id: guildId });
      return busy();
    }
    const g = guild.kind === "ok" ? (guild.body as Record<string, unknown>) : null;
    const m = member.kind === "ok" ? (member.body as { roles?: string[] }) : null;
    if (!g || !canManageGuild(g as { id: string; owner_id?: string }, m, userId)) {
      await callDo(this.env.GUILD, guildId, "leave_if_unbound", { guild_id: guildId });
      return page(
        403,
        "Not allowed",
        "Only the server owner or someone with Administrator or Manage Server can link a Discord server to Pollis.",
      );
    }

    const bind = await callDoJson<{ ok: boolean; previous: { installation_id: string; link_id: string } | null }>(
      this.env.GUILD,
      guildId,
      "bind",
      { guild_id: guildId, installation_id: meta.installation_id, link_id: link.link_id },
    );
    if (!bind.body.ok) {
      return page(
        409,
        "Already linked",
        "This Discord server is already linked to another Pollis group. Unlink it there first, then try again.",
      );
    }
    // The same installation re-linked the server through a new link: the old link goes.
    const prev = bind.body.previous;
    if (prev && prev.link_id !== link.link_id) {
      const old = await this.state.storage.get<Link>(linkKey(prev.link_id));
      if (old) {
        await this.forget(old);
      }
    }

    const guildName = typeof g.name === "string" ? g.name : "";
    link.status = "linked";
    link.guild_id = guildId;
    link.guild_name = guildName;
    link.linked_at = t;
    await this.state.storage.put(linkKey(link.link_id), link);
    await this.reschedule();
    return page(200, `Linked ${guildName} to Pollis`, `Linked ${guildName} to Pollis. You can close this tab and go back to Pollis.`);
  }

  // ---- gateway events ----

  private async appendEvent(body: Record<string, unknown>) {
    const link = await this.state.storage.get<Link>(linkKey(String(body.link_id)));
    const channelId = String(body.channel_id);
    if (
      !link ||
      link.status !== "configured" ||
      !link.channels.some((c) => c.discord_channel_id === channelId) ||
      !isSnowflake(body.id)
    ) {
      return { stored: false };
    }
    const t = now(this.env);
    const seq = ((await this.state.storage.get<number>("seq")) ?? 0) + 1;
    await this.state.storage.put("seq", seq);
    let ev: StoredEvent;
    if (body.kind === "edit" && typeof body.content === "string") {
      ev = {
        seq,
        kind: "edit",
        channel_id: channelId,
        id: body.id,
        content: body.content,
        edited_timestamp: typeof body.edited_timestamp === "number" ? body.edited_timestamp : null,
        attachments: Array.isArray(body.attachments) ? attachmentMeta(body.attachments) : null,
        link_id: link.link_id,
        at: t,
      };
    } else if (body.kind === "delete") {
      ev = { seq, kind: "delete", channel_id: channelId, id: body.id, link_id: link.link_id, at: t };
    } else {
      return { stored: false };
    }
    await this.state.storage.put(eventKey(seq), ev);
    // Cap: 1000 events and 7 days, oldest dropped first.
    const evs = [...(await this.state.storage.list<StoredEvent>({ prefix: "ev:" })).entries()];
    const drop = evs.filter(([, e], i) => i < evs.length - EVENT_CAP || e.at <= t - EVENT_TTL_MS).map(([k]) => k);
    await this.deleteKeys(drop);
    const alarm = await this.state.storage.getAlarm();
    if (alarm === null || alarm > t + EVENT_TTL_MS) {
      await this.reschedule();
    }
    return { stored: true, seq };
  }

  // ---- unlink and retention ----

  private async unlinkById(linkId: string): Promise<void> {
    const link = await this.state.storage.get<Link>(linkKey(linkId));
    if (!link) {
      throw new HttpError(404, "not_found", "No such link.");
    }
    await this.unlink(link, true);
  }

  /** Removes a link; `leave` also clears the Guild binding and makes the bot leave the server. */
  private async unlink(link: Link, leave: boolean): Promise<void> {
    if (leave && link.guild_id && link.status !== "pending") {
      const meta = await this.state.storage.get<Meta>("meta");
      await callDo(this.env.GUILD, link.guild_id, "unbind_and_leave", {
        guild_id: link.guild_id,
        installation_id: meta?.installation_id,
        link_id: link.link_id,
      });
    }
    await this.forget(link);
  }

  /** Deletes a link and its buffered events (no Discord call). */
  private async forget(link: Link): Promise<void> {
    await this.state.storage.delete(linkKey(link.link_id));
    const evs = await this.state.storage.list<StoredEvent>({ prefix: "ev:" });
    await this.deleteKeys([...evs.entries()].filter(([, e]) => e.link_id === link.link_id).map(([k]) => k));
    await this.reschedule();
  }

  private async deleteKeys(keys: string[]): Promise<void> {
    for (let i = 0; i < keys.length; i += 128) {
      await this.state.storage.delete(keys.slice(i, i + 128));
    }
  }

  /** Sets the alarm to the earliest retention deadline. */
  private async reschedule(): Promise<void> {
    const meta = await this.state.storage.get<Meta>("meta");
    if (!meta) {
      await this.state.storage.deleteAlarm();
      return;
    }
    let next = (meta.last_pull_at ?? meta.created_at) + IDLE_TTL_MS;
    for (const l of await this.links()) {
      if (l.status === "pending") {
        next = Math.min(next, l.expires_at);
      } else if (l.status === "linked" && l.linked_at !== null) {
        next = Math.min(next, l.linked_at + UNCONFIGURED_TTL_MS);
      }
    }
    const first = await this.state.storage.list<StoredEvent>({ prefix: "ev:", limit: 1 });
    for (const e of first.values()) {
      next = Math.min(next, e.at + EVENT_TTL_MS);
    }
    await this.state.storage.setAlarm(next);
  }

  async alarm(): Promise<void> {
    const t = now(this.env);
    const meta = await this.state.storage.get<Meta>("meta");
    if (!meta) {
      await this.state.storage.deleteAll();
      return;
    }
    if ((meta.last_pull_at ?? meta.created_at) + IDLE_TTL_MS <= t) {
      // No pull for 30 days: every link goes (the bot leaves), then the installation.
      for (const l of await this.links()) {
        await this.unlink(l, true);
      }
      await this.state.storage.deleteAlarm();
      await this.state.storage.deleteAll();
      return;
    }
    for (const l of await this.links()) {
      if (l.status === "pending" && l.expires_at <= t) {
        await this.forget(l);
      } else if (l.status === "linked" && l.linked_at !== null && l.linked_at + UNCONFIGURED_TTL_MS <= t) {
        await this.unlink(l, true);
      }
    }
    const evs = await this.state.storage.list<StoredEvent>({ prefix: "ev:" });
    await this.deleteKeys([...evs.entries()].filter(([, e]) => e.at + EVENT_TTL_MS <= t).map(([k]) => k));
    await this.reschedule();
  }
}

function publicEvent(e: StoredEvent): RelayEvent {
  if (e.kind === "edit") {
    return {
      seq: e.seq,
      kind: "edit",
      channel_id: e.channel_id,
      id: e.id,
      content: e.content,
      edited_timestamp: e.edited_timestamp,
      // An event buffered before #2462 has none: the App then keeps every file.
      attachments: e.attachments ?? null,
    };
  }
  return { seq: e.seq, kind: "delete", channel_id: e.channel_id, id: e.id };
}

function parseBackfill(raw: unknown): Backfill {
  const b = (raw ?? {}) as Record<string, unknown>;
  if (b.mode === "all") {
    return { mode: "all" };
  }
  if (b.mode === "none") {
    return { mode: "none" };
  }
  if (b.mode === "since") {
    if (typeof b.since_ms !== "number" || !Number.isFinite(b.since_ms) || b.since_ms < 1420070400000) {
      throw badRequest("backfill.since_ms must be a unix time in milliseconds, from 2015 on.");
    }
    return { mode: "since", since_ms: Math.floor(b.since_ms) };
  }
  throw badRequest('backfill must be { "mode": "all" }, { "mode": "since", "since_ms": n } or { "mode": "none" }.');
}

export function redirectUri(env: Env): string {
  return env.PUBLIC_ORIGIN.replace(/\/+$/, "") + "/oauth/callback";
}

export function authorizeUrl(env: Env, installationId: string, linkId: string): string {
  return (
    "https://discord.com/oauth2/authorize" +
    `?client_id=${encodeURIComponent(env.DISCORD_CLIENT_ID)}` +
    "&scope=bot%20identify" +
    `&permissions=${BOT_PERMISSIONS}` +
    "&response_type=code" +
    `&redirect_uri=${encodeURIComponent(redirectUri(env))}` +
    `&state=${installationId}.${linkId}`
  );
}

async function ensureGateway(env: Env): Promise<void> {
  try {
    await callDo(env.GATEWAY, SINGLETON, "ensure", {});
  } catch {
    // The Gateway is best effort here; its own alarm keeps it running once started.
  }
}
