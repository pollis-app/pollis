/*
 * Discord rate limits: the pure limiter, and the DiscordApi object against the mocked Discord.
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { RateLimiter, routeKey, retryAfterMs, type DiscordResult } from "../worker/discord-api.ts";
import { BOT_TOKEN, G1, makeRelay, type Relay } from "./harness.ts";

test("route keys keep the major parameter and mask the rest", () => {
  assert.deepEqual(routeKey("GET", "/channels/123/messages"), { route: "GET /channels/:major/messages", major: "123" });
  assert.deepEqual(routeKey("GET", "/guilds/9/members/77"), { route: "GET /guilds/:major/members/:id", major: "9" });
  assert.deepEqual(routeKey("DELETE", "/users/@me/guilds/5"), { route: "DELETE /users/@me/guilds/:major", major: "5" });
  assert.deepEqual(routeKey("GET", "/users/@me"), { route: "GET /users/@me", major: "" });
});

test("global: at most 45 requests in any second", () => {
  const l = new RateLimiter();
  for (let i = 0; i < 45; i++) {
    assert.equal(l.waitFor("GET /x", "", 1000 + i), 0);
    l.take("GET /x", "", 1000 + i);
  }
  assert.equal(l.waitFor("GET /x", "", 1100), 900);
  assert.equal(l.waitFor("GET /x", "", 2000), 0);
});

test("per-route buckets follow X-RateLimit headers, shared by bucket hash, split by major parameter", () => {
  const l = new RateLimiter();
  const h = new Headers({ "x-ratelimit-bucket": "abc", "x-ratelimit-remaining": "0", "x-ratelimit-reset-after": "2.5" });
  l.update("GET /channels/:major/messages", "1", h, 0);
  assert.equal(l.waitFor("GET /channels/:major/messages", "1", 0), 2500);
  assert.equal(l.waitFor("GET /channels/:major/messages", "2", 0), 0);
  assert.equal(l.waitFor("GET /channels/:major/messages", "1", 2500), 0);
});

test("429: retry_after from the body (seconds), else Retry-After; global blocks every route", () => {
  assert.equal(retryAfterMs(new Headers(), { retry_after: 1.234 }), 1234);
  assert.equal(retryAfterMs(new Headers({ "retry-after": "3" }), null), 3000);
  const l = new RateLimiter();
  l.on429("GET /a", "", 5000, true, 0);
  assert.equal(l.waitFor("GET /b", "z", 100), 4900);
  l.on429("GET /c", "1", 700, false, 10_000);
  assert.equal(l.waitFor("GET /c", "1", 10_000), 700);
  assert.equal(l.waitFor("GET /d", "1", 10_000), 0);
});

async function apiCall(relay: Relay, path: string): Promise<DiscordResult> {
  return relay.api.instance("singleton").call({ method: "GET", path, auth: "bot" });
}

test("DiscordApi sends the bot token and User-Agent, waits out short limits, returns long ones", async () => {
  const relay = makeRelay();
  relay.mock.botGuilds.add(G1);
  const ok = await apiCall(relay, `/guilds/${G1}`);
  assert.equal(ok.kind, "ok");
  assert.equal(relay.mock.log[0].auth, `Bot ${BOT_TOKEN}`);

  // Short (0.4 s): slept out and retried inside the call.
  relay.mock.forced429.push({ re: /channels$/, retry_after: 0.4, global: false });
  const t0 = relay.clock.t;
  const short = await apiCall(relay, `/guilds/${G1}/channels`);
  assert.equal(short.kind, "ok");
  assert.ok(relay.clock.t - t0 >= 400 && relay.clock.t - t0 <= 1000);

  // Long (4 s): returned, not slept.
  relay.mock.forced429.push({ re: /channels$/, retry_after: 4, global: false });
  const t1 = relay.clock.t;
  const long = await apiCall(relay, `/guilds/${G1}/channels`);
  assert.deepEqual(long, { kind: "rate_limited", retry_after_ms: 4000 });
  assert.equal(relay.clock.t, t1);
  // The bucket stays closed without another request to Discord.
  const n = relay.mock.log.length;
  const again = await apiCall(relay, `/guilds/${G1}/channels`);
  assert.equal(again.kind, "rate_limited");
  assert.equal(relay.mock.log.length, n);
  // Other routes are unaffected.
  assert.equal((await apiCall(relay, `/guilds/${G1}`)).kind, "ok");
});

test("DiscordApi: an exhausted bucket (Remaining 0) is not called until it resets", async () => {
  const relay = makeRelay();
  relay.mock.botGuilds.add(G1);
  relay.mock.remaining = 0;
  assert.equal((await apiCall(relay, `/guilds/${G1}`)).kind, "ok");
  const n = relay.mock.log.length;
  const t = relay.clock.t;
  // Reset-After is 1.0 s: within the ~1 s budget, so slept out.
  assert.equal((await apiCall(relay, `/guilds/${G1}`)).kind, "ok");
  assert.equal(relay.mock.log.length, n + 1);
  assert.equal(relay.clock.t - t, 1000);
});

test("DiscordApi: the client secret is only sent on the token exchange, as form fields", async () => {
  const relay = makeRelay();
  const res = await relay.api.instance("singleton").call({
    method: "POST",
    path: "/oauth2/token",
    auth: "client",
    form: { grant_type: "authorization_code", code: "nope", redirect_uri: "https://discord-relay-dev.pollis.com/oauth/callback" },
  });
  assert.equal(res.kind, "error");
  assert.equal(relay.mock.log[0].auth, null);
});
