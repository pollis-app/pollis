// pollis-discord-relay: moves a Discord server's history into a Pollis group (#1180,
// docs/discord-move.md). Pollis runs it; it writes into the group through the DS, sealed to the
// group's ingest public key, and can read nothing it wrote. It holds the bot token, the OAuth
// secret, the claim key and the move ticket key; never a Pollis key.
//
// Nothing here logs: no console output, no request headers, no client address. Workers Logs and
// Logpush are off in both configs (worker-tests/no-client-ip.test.ts).

import { CLAIM_STATE_PREFIX, claimCallback, claimStart, testClaim } from "./claim.ts";
import { ClaimPickup, PICKUP_HASH_RE } from "./claim-pickup.ts";
import { addPage, testSigninOn } from "./testsignin.ts";
import { DiscordApi } from "./discord-api.ts";
import { type Env, SINGLETON } from "./env.ts";
import { Gateway } from "./gateway.ts";
import { Guild } from "./guild.ts";
import { callDo, HttpError, json, readJsonObject, toResponse } from "./http.ts";
import { checkState } from "./ticket.ts";
import { backToApp, Move, MOVE_STATE_PREFIX } from "./move.ts";
import { page } from "./page.ts";

export { ClaimPickup, DiscordApi, Gateway, Guild, Move };

const GROUP_RE = /^[A-Za-z0-9_-]{1,64}$/;

/** `<group>.<nonce>` of a move state the relay signed (#2545); "" for any other. */
async function moveState(env: Env, signed: string): Promise<string> {
  const state = signed.startsWith(MOVE_STATE_PREFIX) ? await checkState(env, signed) : null;
  return state ? state.slice(MOVE_STATE_PREFIX.length) : "";
}

async function oauthCallback(url: URL, env: Env): Promise<Response> {
  const state = url.searchParams.get("state") ?? "";
  // Claims (#2465) share the application's one redirect URL.
  if (state.startsWith(CLAIM_STATE_PREFIX)) {
    return claimCallback(url, env, state);
  }
  if (state.startsWith(MOVE_STATE_PREFIX)) {
    const [groupId, nonce, extra] = (await moveState(env, state)).split(".");
    if (extra !== undefined || !GROUP_RE.test(groupId ?? "") || !/^[a-z2-7]{26}$/.test(nonce ?? "")) {
      return page(400, "This link has expired", "Start again from Pollis.");
    }
    return callDo(env.MOVE, groupId, "oauth", {
      group_id: groupId,
      nonce,
      code: url.searchParams.get("code"),
      guild_id: url.searchParams.get("guild_id"),
      error: url.searchParams.get("error"),
    });
  }
  return page(400, "This link has expired", "Start again from Pollis.");
}

const MOVE_OPS: Record<string, string> = {
  "/v1/moves/begin": "begin",
  "/v1/moves/preview": "preview",
  "/v1/moves/configure": "configure",
  "/v1/moves/remind": "remind",
  "/v1/moves/refetch": "refetch",
  "/v1/moves/undo": "undo",
  "/v1/moves/finish": "finish",
  "/v1/moves/key": "key",
  "/v1/moves/member-roles": "member_roles",
};

async function route(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const path = url.pathname;

  if (path === "/oauth/callback") {
    if (request.method !== "GET") {
      throw new HttpError(405, "method_not_allowed", "Use GET.");
    }
    return oauthCallback(url, env);
  }
  // The dev relay's stand-ins for Discord (testsignin.ts); a 404 everywhere else.
  if (path.startsWith("/test-signin/")) {
    if (request.method !== "GET" || !testSigninOn(env)) {
      throw new HttpError(404, "not_found", "No such endpoint.");
    }
    if (path === "/test-signin/claim") {
      return testClaim(url, env);
    }
    const state = url.searchParams.get("state") ?? "";
    const [groupId, nonce, extra] = (await moveState(env, state)).split(".");
    if (extra !== undefined || !GROUP_RE.test(groupId ?? "") || !/^[a-z2-7]{26}$/.test(nonce ?? "")) {
      throw new HttpError(404, "not_found", "No such endpoint.");
    }
    if (path === "/test-signin/add") {
      const real = url.searchParams.get("real") ?? "";
      return addPage(env, state, real.startsWith("https://discord.com/oauth2/authorize?") ? real : "https://discord.com/");
    }
    if (path === "/test-signin/add/confirm") {
      return callDo(env.MOVE, groupId, "test_bind", { group_id: groupId, nonce });
    }
    throw new HttpError(404, "not_found", "No such endpoint.");
  }
  if (path === "/claim/start") {
    if (request.method !== "GET") {
      throw new HttpError(405, "method_not_allowed", "Use GET.");
    }
    return claimStart(url, env);
  }
  // #2545: the device that started a claim collects its result with the pickup secret.
  if (path === "/claim/pickup") {
    if (request.method !== "POST") {
      throw new HttpError(405, "method_not_allowed", "Use POST.");
    }
    const body = await readJsonObject(request);
    const n = typeof body.n === "string" ? body.n : "";
    const p = typeof body.p === "string" ? body.p : "";
    if (!/^[A-Za-z0-9_-]{43}$/.test(n) || !PICKUP_HASH_RE.test(p)) {
      throw new HttpError(400, "bad_request", "n and p must be 43 base64url characters.");
    }
    const res = await callDo(env.CLAIM_PICKUP, n, "take", { p });
    return json(await res.json());
  }
  // The apps list Discord in Bring in history only when this answers 200: a relay without
  // its Discord application (the placeholder id) is not ready for anyone.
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
  const op = MOVE_OPS[path];
  if (!op) {
    throw new HttpError(404, "not_found", "No such endpoint.");
  }
  const body = await readJsonObject(request);
  if (typeof body.group_id !== "string" || !GROUP_RE.test(body.group_id)) {
    throw new HttpError(400, "bad_request", "group_id is not a Pollis id.");
  }
  return callDo(env.MOVE, body.group_id, op, body);
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    try {
      return await route(request, env);
    } catch (e) {
      if (e instanceof HttpError && e.status === 400 && new URL(request.url).pathname === "/oauth/callback") {
        return backToApp("", { error: "failed" });
      }
      return toResponse(e);
    }
  },

  // A cron trigger keeps the Gateway started after a deploy.
  async scheduled(_controller: unknown, env: Env): Promise<void> {
    await callDo(env.GATEWAY, SINGLETON, "ensure", {});
  },
};
