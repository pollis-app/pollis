// #2401: only a `pollis://join/…` link the core accepts reaches joinLinkStore; the newest wins.
import { test } from "node:test";
import assert from "node:assert/strict";
import { isJoinAppLink, receiveJoinLink } from "../lib/joinLinks.ts";
import { joinLinkStore } from "../stores/joinLinkStore.ts";

const info = (url: string) => ({ url, invite: true, cert_pinned: false });

test("only the join app link shape is offered to the core", () => {
  assert.ok(isJoinAppLink("pollis://join/chat.acme.lan#AQ"));
  assert.ok(isJoinAppLink("  POLLIS://Join/chat.acme.lan#AQ"));
  for (const url of [null, undefined, "", "pollis://m/a/b", "pollis://discord-claim?x=1", "https://chat.acme.lan/join#AQ"]) {
    assert.ok(!isJoinAppLink(url), String(url));
  }
});

test("a link the core accepts is kept, a refused one is not, the newest wins", async () => {
  joinLinkStore.clear();
  const warn = console.warn;
  console.warn = () => {};
  const asked: string[] = [];
  const parse = async (link: string) => {
    asked.push(link);
    if (link.includes("bad")) {
      throw new Error("core_error:join_link_invalid");
    }
    return info(`https://${link.slice("pollis://join/".length).split("#")[0]}`);
  };
  assert.equal(await receiveJoinLink("pollis://m/a/b", parse), false);
  assert.deepEqual(asked, [], "not a join link: the core is never asked");
  assert.equal(await receiveJoinLink(" pollis://join/a.lan#AQ\n", parse), true);
  assert.equal(joinLinkStore.pending?.link, "pollis://join/a.lan#AQ");
  assert.equal(await receiveJoinLink("pollis://join/bad.lan#AQ", parse), false);
  assert.equal(joinLinkStore.pending?.info.url, "https://a.lan", "a refused link leaves the kept one");
  assert.equal(await receiveJoinLink("pollis://join/b.lan#AQ", parse), true);
  assert.equal(joinLinkStore.pending?.info.url, "https://b.lan");
  console.warn = warn;
  joinLinkStore.clear();
});
