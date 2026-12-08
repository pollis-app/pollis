// pollis-discord-relay: passes Discord messages, edits and deletes to the Discord bridge App
// (#1180). Holds the bot token and OAuth secret; never Pollis content or keys.
//
// Nothing here logs: no console output, no request headers, no client address. Workers Logs and
// Logpush are off in both configs (worker-tests/no-client-ip.test.ts).

import { CLAIM_STATE_PREFIX, claimCallback, claimStart } from "./claim.ts";
import { ID_RE, installationIdFor, newInstallationSecret, SECRET_RE, sha256b64url } from "./crypto.ts";
import { DiscordApi } from "./discord-api.ts";
import { type Env, SINGLETON } from "./env.ts";
import { Gateway } from "./gateway.ts";
import { Guild } from "./guild.ts";
import { callDo, callDoJson, error, HttpError, readJsonObject, toResponse } from "./http.ts";
import { Installation } from "./installation.ts";
import { page } from "./page.ts";

export { DiscordApi, Gateway, Guild, Installation };

/** Resolves `Authorization: Bearer <secret>` to the installation's object name and secret hash. */
async function appAuth(request: Request): Promise<{ installationId: string; secretHash: string }> {
  const header = request.headers.get("authorization") ?? "";
  const m = /^Bearer (\S+)$/.exec(header);
  if (!m || !SECRET_RE.test(m[1])) {
    throw new HttpError(401, "unauthorized", "Send the installation secret as a Bearer token.");
  }
  return { installationId: await installationIdFor(m[1]), secretHash: await sha256b64url(m[1]) };
}

async function createInstallation(env: Env): Promise<Response> {
  const quota = await callDoJson<{ ok: boolean; retry_after_ms: number }>(
    env.DISCORD_API_DO,
    SINGLETON,
    "installation_quota",
    {},
  );
  if (!quota.body.ok) {
    return error(429, "rate_limited", "Too many installations are being created right now; try again shortly.", {
      retry_after_ms: quota.body.retry_after_ms,
    });
  }
  const secret = newInstallationSecret();
  const installationId = await installationIdFor(secret);
  const res = await callDo(env.INSTALLATION, installationId, "create", {
    installation_id: installationId,
    secret_hash: await sha256b64url(secret),
  });
  if (res.status !== 201) {
    return res;
  }
  return new Response(JSON.stringify({ installation_id: installationId, secret }), {
    status: 201,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store" },
  });
}

async function oauthCallback(url: URL, env: Env): Promise<Response> {
  const state = url.searchParams.get("state") ?? "";
  // Claims (#2465) share the application's one redirect URL.
  if (state.startsWith(CLAIM_STATE_PREFIX)) {
    return claimCallback(url, env, state);
  }
  const [installationId, linkId, extra] = state.split(".");
  if (extra !== undefined || !ID_RE.test(installationId ?? "") || !ID_RE.test(linkId ?? "")) {
    return page(400, "This link has expired", "Start linking again from Pollis.");
  }
  return callDo(env.INSTALLATION, installationId, "oauth", {
    link_id: linkId,
    code: url.searchParams.get("code"),
    guild_id: url.searchParams.get("guild_id"),
    error: url.searchParams.get("error"),
  });
}

async function route(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const path = url.pathname;

  if (path === "/oauth/callback") {
    if (request.method !== "GET") {
      throw new HttpError(405, "method_not_allowed", "Use GET.");
    }
    return oauthCallback(url, env);
  }
  if (path === "/claim/start") {
    if (request.method !== "GET") {
      throw new HttpError(405, "method_not_allowed", "Use GET.");
    }
    return claimStart(url, env);
  }
  // The apps show "Bring in a Discord server" only when this answers 200: a relay
  // without its Discord application (the placeholder id) is not ready for anyone.
  if (path === "/v1/health") {
    if (request.method !== "GET") {
      throw new HttpError(405, "method_not_allowed", "Use GET.");
    }
    if (!/^\d{17,20}$/.test(env.DISCORD_CLIENT_ID ?? "")) {
      throw new HttpError(503, "not_configured", "The Discord application is not configured yet.");
    }
    return new Response(JSON.stringify({ ok: true }), { status: 200, headers: { "content-type": "application/json" } });
  }
  if (!path.startsWith("/v1/")) {
    throw new HttpError(404, "not_found", "No such endpoint.");
  }
  if (request.method !== "POST") {
    throw new HttpError(405, "method_not_allowed", "Use POST.");
  }

  if (path === "/v1/installations") {
    await readJsonObject(request);
    return createInstallation(env);
  }

  const app: Record<string, string> = { "/v1/links": "links_create", "/v1/pull": "pull", "/v1/unlink": "unlink" };
  if (path in app) {
    const auth = await appAuth(request);
    const body = await readJsonObject(request);
    return callDo(env.INSTALLATION, auth.installationId, app[path], { ...body, secret_hash: auth.secretHash });
  }

  const m = /^\/v1\/links\/([^/]+)\/(preview|config|unlink)$/.exec(path);
  if (m) {
    const linkId = m[1];
    const body = await readJsonObject(request);
    const installationId = body.installation_id;
    if (!ID_RE.test(linkId) || typeof installationId !== "string" || !ID_RE.test(installationId)) {
      throw new HttpError(404, "not_found", "This link does not exist or has expired.");
    }
    const op = m[2] === "unlink" ? "client_unlink" : m[2];
    return callDo(env.INSTALLATION, installationId, op, { ...body, link_id: linkId });
  }

  throw new HttpError(404, "not_found", "No such endpoint.");
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      return await route(request, env);
    } catch (e) {
      return toResponse(e);
    }
  },

  // A cron trigger keeps the Gateway started after a deploy, before any App pulls.
  async scheduled(_controller: unknown, env: Env): Promise<void> {
    await callDo(env.GATEWAY, SINGLETON, "ensure", {});
  },
};
