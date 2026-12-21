/*
 * Discord roles come across as roles (#294): which of a server's roles a moved group gets a role for, the roles a
 * claim proves, what an admin assigning an author learns, and a role change on Discord while the
 * move is live (`GUILD_MEMBER_UPDATE`, with the Server Members intent only).
 *
 *   node --test worker-tests/*.test.ts
 */

import test from "node:test";
import assert from "node:assert/strict";

import { importableRoles } from "../worker/discord.ts";
import { gatewayIntents, gatewayStep, GUILD_MEMBERS_INTENT, initialState, INTENTS } from "../worker/gateway-protocol.ts";
import { CH, configureMove, drain, G1, GROUP, linkMove, makeRelay, R_BOOSTER, R_BOT, R_MEMBER, R_MOD, ticket, U_MOD, U_OWNER, U_OWNER2, U_PLAIN } from "./harness.ts";

test("only a server's own roles become tags: not @everyone, an integration's or the booster role", () => {
  const guild = {
    id: G1,
    roles: [
      { id: G1, name: "@everyone" },
      { id: R_MOD, name: "Mods" },
      { id: R_BOT, name: "Some Bot", managed: true, tags: { bot_id: "1" } },
      { id: R_BOOSTER, name: "Server Booster", managed: true, tags: { premium_subscriber: null } },
      { id: R_MEMBER, name: "Members", tags: {} },
    ],
  };
  assert.deepEqual(importableRoles(guild, { roles: [G1, R_BOT, R_MOD, R_BOOSTER, R_MEMBER, R_MOD] }), [R_MOD, R_MEMBER]);
  // A role the server no longer lists, or a malformed member, holds nothing.
  assert.deepEqual(importableRoles(guild, { roles: ["999", 7] }), []);
  assert.deepEqual(importableRoles(guild, null), []);
});

test("the preview carries each role's name, position, mentionable and managed flags for the app", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const r = await relay.call("POST", "/v1/moves/preview", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(r.status, 200, r.text);
  const mods = (r.json.guild.roles as Record<string, unknown>[]).find((x) => x.id === R_MOD);
  assert.deepEqual({ name: mods?.name, mentionable: mods?.mentionable, position: mods?.position }, { name: "Mods", mentionable: true, position: 3 });
  const bot = (r.json.guild.roles as Record<string, unknown>[]).find((x) => x.id === R_BOT);
  assert.equal(bot?.managed, true);
});

test("member-roles: an admin assigning an author learns that author's roles, and nothing for someone gone", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  const ask = async (user: string, t?: string) =>
    relay.call("POST", "/v1/moves/member-roles", { body: { group_id: GROUP, ticket: t ?? (await ticket(relay)), discord_user_id: user } });
  const mod = await ask(U_MOD);
  assert.equal(mod.status, 200, mod.text);
  assert.deepEqual(mod.json, { roles: [R_MOD] }, "the booster role is left out");
  assert.deepEqual((await ask(U_PLAIN)).json, { roles: [R_MEMBER] });
  assert.deepEqual((await ask(U_OWNER2)).json, { roles: [] }, "not in the server");
  assert.equal((await ask(U_MOD, "not-a-ticket")).status, 401);
  assert.equal((await ask("nope")).status, 400);
});

test("GUILD_MEMBER_UPDATE becomes a role change, never for a bot; the intent is asked for only when configured", () => {
  assert.equal(gatewayIntents({}), INTENTS);
  assert.equal(gatewayIntents({ DISCORD_MEMBER_INTENT: "1" }), INTENTS | GUILD_MEMBERS_INTENT);
  const ctx = { token: "tok", random: () => 0.5, intents: gatewayIntents({ DISCORD_MEMBER_INTENT: "1" }) };
  let s = gatewayStep(initialState(), { type: "connect", resume: false }, ctx).state;
  const hello = gatewayStep(s, { type: "frame", frame: { op: 10, d: { heartbeat_interval: 40000 } } }, ctx);
  s = hello.state;
  const identify = hello.actions.find((a) => a.type === "send") as { payload: { d: { intents: number } } };
  assert.equal(identify.payload.d.intents & GUILD_MEMBERS_INTENT, GUILD_MEMBERS_INTENT);
  const d = (data: unknown) => gatewayStep(s, { type: "frame", frame: { op: 0, t: "GUILD_MEMBER_UPDATE", s: 2, d: data } }, ctx).actions;
  assert.deepEqual(d({ guild_id: G1, user: { id: U_PLAIN }, roles: [R_MOD, 5] }), [
    { type: "dispatch", event: { kind: "member_roles", guild_id: G1, user_id: U_PLAIN, roles: [R_MOD] } },
  ]);
  assert.deepEqual(d({ guild_id: G1, user: { id: U_PLAIN, bot: true }, roles: [R_MOD] }), []);
  assert.deepEqual(d({ guild_id: G1, user: { id: U_PLAIN } }), [], "no roles listed: nothing to say");
});

async function gatewayEvent(relay: ReturnType<typeof makeRelay>, input: Record<string, unknown>) {
  const r = await relay.guilds.get(G1).fetch(new Request("https://do/gateway_event", { method: "POST", body: JSON.stringify({ guild_id: G1, ...input }) }));
  return (await r.json()) as { forwarded: boolean };
}

test("a role change while the move copies goes to the DS, its roles as a claim lists them; none before configure", async () => {
  const relay = makeRelay();
  await linkMove(relay, U_OWNER, G1);
  // In review: nothing is forwarded yet (no claim can exist before configure's invite).
  assert.equal((await gatewayEvent(relay, { kind: "member_roles", user_id: U_PLAIN, roles: [R_MOD] })).forwarded, false);
  assert.equal(relay.ds.memberRoles.length, 0);

  await configureMove(relay, [{ discord_id: CH.QUIET, pollis_channel_id: "p" }]);
  await drain(relay);
  // Server-wide: forwarded whatever channel, with @everyone and managed roles left out.
  const r = await gatewayEvent(relay, { kind: "member_roles", user_id: U_PLAIN, roles: [G1, R_MOD, R_BOOSTER] });
  assert.equal(r.forwarded, true);
  assert.deepEqual(relay.ds.memberRoles, [{ group_id: GROUP, discord_user_id: U_PLAIN, roles: [R_MOD] }]);
  // Every role taken away is a change too.
  await gatewayEvent(relay, { kind: "member_roles", user_id: U_PLAIN, roles: [] });
  assert.deepEqual(relay.ds.memberRoles[1], { group_id: GROUP, discord_user_id: U_PLAIN, roles: [] });
  // Nothing of it is kept on the relay.
  const kept = JSON.stringify([...relay.moves.storage(GROUP).data.values()]);
  assert.ok(!kept.includes(U_PLAIN), "no member id kept");
});
