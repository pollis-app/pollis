/* Join links (#2401): the desktop intake moves the link the app was launched with, and each one
   opened while it runs, into joinLinkStore; nothing else lands there. */

import test from "node:test";
import assert from "node:assert/strict";

import { installDiscordLinkIntake, installInviteLinkIntake, installJoinLinkIntake } from "../src/utils/joinLinkIntake.ts";
import { appLinkParams, discordLinkStore } from "../src/stores/discordLinkStore.ts";
import { inviteLinkStore } from "../src/stores/inviteLinkStore.ts";
import { joinLinkStore } from "../src/stores/joinLinkStore.ts";
import type { ReceivedJoinLink } from "../src/bridge/joinLinks.ts";

const link = (host: string): ReceivedJoinLink => ({
  link: `pollis://join/${host}#AQ`,
  info: { url: `https://${host}`, invite: false, cert_pinned: false },
});

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

test("the launch link and each later one reach the store, newest first", async () => {
  joinLinkStore.clear();
  const queue: (ReceivedJoinLink | null)[] = [link("a.lan"), null, link("b.lan")];
  let notify: () => void = () => {};
  let unsubscribed = false;
  const stop = installJoinLinkIntake(
    async () => queue.shift() ?? null,
    (cb) => {
      notify = cb;
      return () => {
        unsubscribed = true;
      };
    },
  );
  await settle();
  assert.equal(joinLinkStore.pending?.info.url, "https://a.lan", "taken at launch");
  notify();
  await settle();
  assert.equal(joinLinkStore.pending?.info.url, "https://a.lan", "an empty take keeps the pending one");
  notify();
  await settle();
  assert.equal(joinLinkStore.pending?.info.url, "https://b.lan", "the newest link wins");
  stop();
  assert.ok(unsubscribed);
  joinLinkStore.clear();
  assert.equal(joinLinkStore.pending, null);
});

test("a failed take leaves the store alone", async () => {
  joinLinkStore.clear();
  const warn = console.warn;
  console.warn = () => {};
  installJoinLinkIntake(
    async () => {
      throw new Error("shell gone");
    },
    () => () => {},
  );
  await settle();
  console.warn = warn;
  assert.equal(joinLinkStore.pending, null);
});

test("invite tokens from the shell reach inviteLinkStore, newest first", async () => {
  inviteLinkStore.clear();
  joinLinkStore.clear();
  const queue: (string | null)[] = ["sel.one", null, "sel.two"];
  let notify: () => void = () => {};
  const stop = installInviteLinkIntake(
    async () => queue.shift() ?? null,
    (cb) => {
      notify = cb;
      return () => {};
    },
  );
  await settle();
  assert.equal(inviteLinkStore.pending, "sel.one", "taken at launch");
  notify();
  await settle();
  assert.equal(inviteLinkStore.pending, "sel.one", "an empty take keeps the pending one");
  notify();
  await settle();
  assert.equal(inviteLinkStore.pending, "sel.two", "the newest link wins");
  stop();
  assert.equal(joinLinkStore.pending, null, "an invite is not a join link");
  inviteLinkStore.clear();
});

test("a Discord result link reaches its store, and only its own flow takes it (#2545)", async () => {
  installDiscordLinkIntake(async () => "pollis://discord-claim?n=abc", () => () => {});
  await settle();
  assert.equal(discordLinkStore.take("discord-move"), null, "a claim link is not the move's");
  assert.ok(discordLinkStore.pending, "left for the claim flow");
  assert.deepEqual(discordLinkStore.take("discord-claim"), { n: "abc" });
  assert.equal(discordLinkStore.pending, null, "taken once");
});

test("appLinkParams reads only pollis://<path> links", () => {
  assert.deepEqual(appLinkParams("pollis://discord-move?group=g&result=ok", "discord-move"), { group: "g", result: "ok" });
  assert.deepEqual(appLinkParams("POLLIS://Discord-Move/?error=access_denied", "discord-move"), { error: "access_denied" });
  assert.equal(appLinkParams("pollis://discord-movement?x=1", "discord-move"), null);
  assert.equal(appLinkParams("https://discord-move?x=1", "discord-move"), null);
  assert.equal(appLinkParams("not a url", "discord-move"), null);
});
