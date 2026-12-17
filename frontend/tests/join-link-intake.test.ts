/* Join links (#2401): the desktop intake moves the link the app was launched with, and each one
   opened while it runs, into joinLinkStore; nothing else lands there. */

import test from "node:test";
import assert from "node:assert/strict";

import { installInviteLinkIntake, installJoinLinkIntake } from "../src/utils/joinLinkIntake.ts";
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
