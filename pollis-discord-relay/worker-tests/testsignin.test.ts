/*
 * The dev relay's stand-ins for Discord (#1180, worker/testsignin.ts): "Add Test Server" and the
 * test users' sign-in, over a fake Discord API for test servers. Only the dev config turns them
 * on, they sign only with a dev claim key, and they serve only test server ids.
 */

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { ADD_BUTTON, isTestId, TEST_USERS } from "../worker/testsignin.ts";
import { CLAIM_KEY_PAIR, configureMove, drain, GROUP, makeRelay, openRecord, ticket, deviceKey } from "./harness.ts";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const N = "B".repeat(43);

function vars(env: string): Record<string, unknown> {
  const raw = readFileSync(join(root, `wrangler.${env}.jsonc`), "utf8")
    .split("\n")
    .filter((l) => !l.trim().startsWith("//"))
    .join("\n");
  return (JSON.parse(raw) as { vars: Record<string, unknown> }).vars;
}

test("only the dev config turns the test pages on", () => {
  assert.equal(vars("dev").TEST_SIGNIN, "1");
  assert.equal(vars("dev").DISCORD_CLAIM_KID, "dev-1");
  assert.equal("TEST_SIGNIN" in vars("prod"), false, "wrangler.prod.jsonc must never set TEST_SIGNIN");
});

test("without TEST_SIGNIN (prod) no test page, no test server and no test sign-in is served", async () => {
  const relay = makeRelay({ DISCORD_CLAIM_KID: "prod-1" });
  for (const path of ["/test-signin/add?state=x", "/test-signin/add/confirm?state=x", `/test-signin/claim?state=claim.${N}.app.10000000000000010&user=bob`]) {
    assert.equal((await relay.call("GET", path)).status, 404, path);
  }
  const begin = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
  assert.match(begin.json.authorize_url, /^https:\/\/discord\.com\/oauth2\/authorize\?/);
  const claim = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=10000000000000010`);
  assert.match(claim.headers.get("location") as string, /^https:\/\/discord\.com\//, "the real sign-in, never the test page");
});

test("TEST_SIGNIN with a prod claim key stays off: the test pages sign with a dev key only", async () => {
  const relay = makeRelay({ TEST_SIGNIN: "1", DISCORD_CLAIM_KID: "prod-1" });
  assert.equal((await relay.call("GET", `/test-signin/claim?state=claim.${N}.app.10000000000000010&user=bob`)).status, 404);
});

test("dev: Add Test Server binds a test server, and the whole move runs against the fake Discord", async () => {
  const relay = makeRelay({ TEST_SIGNIN: "1", DISCORD_CLAIM_KID: "dev-1" });
  const begin = await relay.call("POST", "/v1/moves/begin", { body: { group_id: GROUP, ticket: await ticket(relay), key: await deviceKey(1) } });
  const page = new URL(begin.json.authorize_url);
  assert.equal(page.pathname, "/test-signin/add");
  const shown = await relay.call("GET", page.pathname + page.search);
  assert.ok(shown.text.includes(ADD_BUTTON), shown.text);
  assert.ok(shown.text.includes("discord.com/oauth2/authorize"), "the real screen stays one tap away");
  const confirm = /href="([^"]+add\/confirm[^"]+)"/.exec(shown.text)?.[1].replace(/&amp;/g, "&") as string;
  const back = await relay.call("GET", new URL(confirm).pathname + new URL(confirm).search);
  assert.equal(back.headers.get("location"), `pollis://discord-move?group=${GROUP}&result=ok`);
  const guild = [...relay.ds.guilds.keys()][0];
  assert.ok(isTestId(guild));

  const preview = await relay.call("POST", "/v1/moves/preview", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  const names = preview.json.channels.map((c: { name: string }) => c.name);
  assert.deepEqual(names, ["Text Channels", "general", "announcements", "staff", "Voice"]);
  const staff = preview.json.channels.find((c: { name: string }) => c.name === "staff");
  assert.equal(staff.permission_overwrites[0].deny, "1024", "a private channel");

  const ch = (name: string) => preview.json.channels.find((c: { name: string }) => c.name === name).id;
  await configureMove(relay, [
    { discord_id: ch("general"), pollis_channel_id: "p-general" },
    { discord_id: ch("announcements"), pollis_channel_id: "p-news" },
  ]);
  await drain(relay);
  assert.equal(relay.ds.states.get(GROUP), "live");
  assert.equal(relay.ds.records.length, 6, "three messages in each of two channels");
  const first = await openRecord(GROUP, relay.ds.records[0]);
  assert.equal(first.author.id, TEST_USERS[0].id);
  assert.equal(first.attachments.length, 1, "the test file was stored");
  // The test users' server profiles: Alice's own picture, Bob's nickname and server picture.
  assert.equal(first.author.name, "Alice");
  assert.ok(first.author.avatar, "Alice's picture was stored");
  const opened = await Promise.all(relay.ds.records.map((r) => openRecord(GROUP, r)));
  const bob = opened.find((b) => b.author.id === TEST_USERS[1].id);
  assert.equal(bob.author.name, "Bob the Builder");
  assert.ok(bob.author.avatar);
  const carol = opened.find((b) => b.author.id === TEST_USERS[2].id);
  assert.equal(carol.author.name, "Carol");
  assert.equal(carol.author.avatar, null, "no picture on Discord: none");
  const remind = await relay.call("POST", "/v1/moves/remind", { body: { group_id: GROUP, ticket: await ticket(relay) } });
  assert.equal(remind.status, 200);
  const finish = await relay.call("POST", "/v1/moves/finish", { body: { group_id: GROUP, ticket: await ticket(relay), lock_channels: true } });
  assert.equal(finish.status, 200, finish.text);
});

test("dev: a claim for a test server is a page of test users, each signed with the dev key", async () => {
  const relay = makeRelay({ TEST_SIGNIN: "1", DISCORD_CLAIM_KID: "dev-1" });
  const g = "10000000000000010";
  const start = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=${g}`);
  assert.equal(start.status, 200);
  for (const u of TEST_USERS) {
    assert.ok(start.text.includes(u.button), u.button);
  }
  const bob = /href="([^"]+user=bob)"/.exec(start.text)?.[1].replace(/&amp;/g, "&") as string;
  const back = await relay.call("GET", new URL(bob).pathname + new URL(bob).search);
  const loc = new URL(back.headers.get("location") as string);
  assert.equal(loc.protocol + loc.host + loc.pathname, "pollis:discord-claim");
  const [p] = (loc.searchParams.get("attestation") as string).split(".");
  const payload = JSON.parse(atob(p.replace(/-/g, "+").replace(/_/g, "/")));
  assert.deepEqual(payload.guild, { id: g, manage: true });
  assert.equal(payload.kid, "dev-1");
  assert.equal(payload.n, N);
  void CLAIM_KEY_PAIR;
  // A real server id never gets the test page.
  const real = await relay.call("GET", `/claim/start?n=${N}&ret=app&g=100000000000000001`);
  assert.equal(real.status, 302);
});
