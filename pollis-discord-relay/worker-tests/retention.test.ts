/*
 * Retention by Durable Object alarms: pending links 15 min, linked-but-unconfigured 24 h, events
 * 7 days, an installation with no pull for 30 days (all links unlinked, the bot leaves).
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { CH, G1, U_OWNER, configure, createInstallation, linkGuild, makeRelay, startLink } from "./harness.ts";

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

function links(relay: ReturnType<typeof makeRelay>, id: string) {
  return [...relay.installations.storage(id).data.keys()].filter((k) => k.startsWith("link:"));
}

test("a pending link is gone after 15 minutes", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  await startLink(relay, inst.secret);
  assert.equal(relay.installations.storage(inst.installation_id).alarm, relay.clock.t + 15 * MIN);
  await relay.advance(15 * MIN - 1);
  assert.equal(links(relay, inst.installation_id).length, 1);
  await relay.advance(1);
  assert.equal(links(relay, inst.installation_id).length, 0);
});

test("a linked but unconfigured link is unlinked after 24 hours, and the bot leaves", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  await linkGuild(relay, inst, U_OWNER, G1);
  await relay.advance(24 * HOUR - 1);
  assert.equal(links(relay, inst.installation_id).length, 1);
  await relay.advance(1);
  assert.equal(links(relay, inst.installation_id).length, 0);
  assert.deepEqual(relay.mock.left, [G1]);
  assert.equal(relay.guilds.storage(G1).data.get("binding"), undefined);
});

test("a configured link stays; its unacknowledged events go after 7 days", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_OWNER, G1);
  await configure(relay, inst, link, [{ discord_channel_id: CH.GENERAL, pollis_channel_id: "p" }]);
  await relay.guilds.get(G1).fetch(
    new Request("https://do/gateway_event", {
      method: "POST",
      body: JSON.stringify({ guild_id: G1, kind: "delete", channel_id: CH.GENERAL, id: "123456789012345678" }),
    }),
  );
  const storage = relay.installations.storage(inst.installation_id);
  assert.equal(storage.alarm, relay.clock.t + 7 * DAY);
  // Keep pulling (without acking) so the installation stays alive.
  for (let d = 0; d < 6; d++) {
    await relay.advance(DAY);
    await relay.call("POST", "/v1/pull", { secret: inst.secret, body: {} });
  }
  assert.equal([...storage.data.keys()].filter((k) => k.startsWith("ev:")).length, 1);
  await relay.advance(DAY);
  assert.equal([...storage.data.keys()].filter((k) => k.startsWith("ev:")).length, 0);
  assert.equal(links(relay, inst.installation_id).length, 1);
});

test("no pull for 30 days: every link is unlinked (the bot leaves) and the installation is deleted", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  const link = await linkGuild(relay, inst, U_OWNER, G1);
  await configure(relay, inst, link, [{ discord_channel_id: CH.GENERAL, pollis_channel_id: "p" }]);
  await relay.call("POST", "/v1/pull", { secret: inst.secret, body: {} });
  for (let d = 0; d < 29; d++) {
    await relay.advance(DAY);
  }
  assert.ok(relay.installations.storage(inst.installation_id).data.has("meta"));
  await relay.advance(DAY);
  const storage = relay.installations.storage(inst.installation_id);
  assert.equal(storage.data.size, 0);
  assert.equal(storage.alarm, null);
  assert.deepEqual(relay.mock.left, [G1]);
  assert.equal(relay.guilds.storage(G1).data.get("binding"), undefined);
  const r = await relay.call("POST", "/v1/pull", { secret: inst.secret, body: {} });
  assert.equal(r.status, 401);
});

test("an installation never pulled is deleted 30 days after creation", async () => {
  const relay = makeRelay();
  const inst = await createInstallation(relay);
  assert.equal(relay.installations.storage(inst.installation_id).alarm, relay.clock.t + 30 * DAY);
  await relay.advance(30 * DAY);
  assert.equal(relay.installations.storage(inst.installation_id).data.size, 0);
});
