import { test } from "node:test";
import assert from "node:assert/strict";
import { testApp } from "@pollis-inc/app/testing";

// The built App in the runtime's own sandbox, offline: the relay answers from fixtures.
const app = await testApp({
  grants: {
    channels: { general: "general", "p-general": "p-general", "p-lore": "p-lore" },
    actions: ["post", "reply", "edit_own", "delete_own"],
    egress: ["discord-relay.pollis.com", "discord-relay-dev.pollis.com"],
  },
});

const RELAY = "https://discord-relay.pollis.com";
const DEV_RELAY = "https://discord-relay-dev.pollis.com";
const CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const AUTHORIZE = "https://discord.com/oauth2/authorize?client_id=1&scope=bot%20identify&permissions=66560&response_type=code&state=INST.LINK";
const INSTALLATION = JSON.stringify({ id: "INST", secret: "prs_secret", relay: "prod" });

test("the manifest asks for the relay, a pull a minute and nothing else outside the group", () => {
  assert.deepEqual(app.manifest.egress, ["discord-relay.pollis.com", "discord-relay-dev.pollis.com"]);
  assert.deepEqual(app.manifest.schedules, [{ name: "pull", every: 60, offset: 0 }]);
  assert.deepEqual([...app.manifest.actions].sort(), ["delete_own", "edit_own", "post", "reply"]);
});

test("/discord link registers once and replies with Discord's Add to server URL", async () => {
  const result = await app.command("discord", `link ${CHALLENGE}`, {
    message: { channel: "general" },
    http: [
      { url: `${RELAY}/v1/installations`, method: "POST", status: 201, body: { installation_id: "INST", secret: "prs_secret" } },
      { url: `${RELAY}/v1/links`, method: "POST", status: 201, body: { link_id: "LINK", authorize_url: AUTHORIZE, expires_at: 1 } },
    ],
  });
  assert.ok(result.ok, result.error?.message);
  assert.deepEqual(result.replies, [`Add the Pollis relay to your Discord server: ${AUTHORIZE}`]);
  assert.deepEqual(JSON.parse(result.state.installation ?? "null"), { id: "INST", secret: "prs_secret", relay: "prod" });
  // Only the challenge leaves the group, with the installation's secret as its credential.
  const linkCall = result.fetches.find((f) => f.url.endsWith("/v1/links"));
  assert.deepEqual(JSON.parse(linkCall?.body ?? "{}"), { challenge: CHALLENGE });
  assert.ok(linkCall?.headers.some(([k, v]) => k === "authorization" && v === "Bearer prs_secret"));
});

test("a dev link uses the dev relay", async () => {
  const result = await app.command("discord", `link ${CHALLENGE} dev`, {
    message: { channel: "general" },
    http: [
      { url: `${DEV_RELAY}/v1/installations`, method: "POST", status: 201, body: { installation_id: "DEV", secret: "prs_dev" } },
      { url: `${DEV_RELAY}/v1/links`, method: "POST", status: 201, body: { link_id: "L", authorize_url: AUTHORIZE, expires_at: 1 } },
    ],
  });
  assert.ok(result.ok, result.error?.message);
  assert.equal(JSON.parse(result.state.installation ?? "{}").relay, "dev");
});

test("a relay error posts nothing and keeps nothing", async () => {
  const result = await app.command("discord", `link ${CHALLENGE}`, {
    message: { channel: "general" },
    state: { installation: INSTALLATION },
    http: [{ url: `${RELAY}/v1/links`, method: "POST", status: 503, body: { error: "unavailable" } }],
  });
  assert.equal(result.ok, false);
  assert.deepEqual(result.actions, []);
});

test("a scheduled pull forwards new Discord messages with their author and advances the cursors", async () => {
  const result = await app.schedule("pull", {
    state: { installation: INSTALLATION, cursors: JSON.stringify({ "11": "1000" }) },
    http: [
      {
        url: `${RELAY}/v1/pull`,
        method: "POST",
        body: {
          links: [{ link_id: "LINK", guild_id: "100", guild_name: "Dragon's Den", status: "configured" }],
          channels: [
            { discord_channel_id: "11", name: "general", pollis_channel_id: "p-general", start_after: "0" },
            { discord_channel_id: "12", name: "lore", pollis_channel_id: "p-lore", start_after: "0" },
          ],
          messages: [
            {
              channel_id: "11", id: "1001", type: 0,
              author: { id: "501", username: "ash", global_name: "Ash", bot: false },
              content: "rolled a <:nat20:9>", timestamp: 1600000000000, edited_timestamp: null,
              attachments: [], reply_to: null, sticker_names: [],
            },
            {
              channel_id: "12", id: "1002", type: 19,
              author: { id: "502", username: "misty", global_name: null, bot: false },
              content: "nice", timestamp: 1600000001000, edited_timestamp: null,
              attachments: [{ filename: "dice.png", size: 2048, content_type: "image/png" }], reply_to: "1001", sticker_names: [],
            },
          ],
          events: [{ seq: 3, kind: "edit", channel_id: "11", id: "990", content: "typo fixed", edited_timestamp: 1 }],
          more: false,
          retry_after_ms: null,
        },
      },
    ],
  });
  assert.ok(result.ok, result.error?.message);
  assert.deepEqual(result.actions, [
    {
      type: "forward",
      channel: "p-general",
      text: "rolled a :nat20:",
      origin: {
        source: "discord", authorId: "501", authorName: "Ash", authorUsername: "ash", authorIsBot: false,
        messageId: "1001", sentAt: 1600000000000, editedAt: null, replyTo: null,
      },
    },
    {
      type: "forward",
      channel: "p-lore",
      text: "nice\nAttachment: dice.png (2.0 KB)",
      origin: {
        source: "discord", authorId: "502", authorName: "misty", authorUsername: "misty", authorIsBot: false,
        messageId: "1002", sentAt: 1600000001000, editedAt: null, replyTo: "1001",
      },
    },
    { type: "editForwarded", channel: "p-general", sourceMessageId: "990", text: "typo fixed" },
  ]);
  assert.deepEqual(JSON.parse(result.state.cursors ?? "{}"), { "11": "1001", "12": "1002" });
  assert.equal(result.state.ack, "3");
  const sent = JSON.parse(result.fetches[0]?.body ?? "{}");
  assert.deepEqual(sent, { cursors: { "11": "1000" }, max: 24, ack_events: null });
});

test("an unregistered bot pulls nothing", async () => {
  const result = await app.schedule("pull");
  assert.ok(result.ok, result.error?.message);
  assert.deepEqual(result.fetches, []);
  assert.deepEqual(result.actions, []);
});
