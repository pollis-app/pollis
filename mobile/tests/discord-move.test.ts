/* Moving a group from Discord (#1180): the pure rules behind Bring in history, the review, the
   progress card, the join prompt and the member list, and the once-only finish of an app link. */
import test from "node:test";
import assert from "node:assert/strict";

import { QueryClient, QueryObserver } from "@tanstack/react-query";

import {
  appLinkParams,
  discordMoveQueryKeys,
  etaMinutes,
  flatParams,
  fraction,
  groupByCategory,
  hasClaimed,
  includedCount,
  initialChoices,
  isMovedGroup,
  mappingFromChoices,
  moveReturnParams,
  moveStep,
  discordSource,
  reconcileChoices,
  refreshMoveQueries,
  returnKey,
  showJoinPrompt,
  unclaimedAuthors,
  type ImportedAuthor,
  type MovePreview,
  type MoveStatus,
} from "../lib/discordMove.ts";
import { finishOnce, finishStarted } from "../lib/finishOnce.ts";
import { allowedChoice } from "../lib/discordMove.ts";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

const preview: MovePreview = {
  server: { id: "g1", name: "Acme" },
  retention_warning: null,
  channels: [
    { discord_id: "c1", name: "general", slug: "general", category: null, private: false, proposed: { action: "merge", pollis_channel_id: "p1" } },
    { discord_id: "c2", name: "Dev Talk", slug: "dev-talk", category: "Work", private: false, proposed: { action: "create" } },
    { discord_id: "c3", name: "mods", slug: "mods", category: "Work", private: true, proposed: { action: "skip" } },
    // A private channel the relay proposed to merge still starts off.
    { discord_id: "c4", name: "staff", slug: "staff", category: "Work", private: true, proposed: { action: "merge", pollis_channel_id: "p2" } },
  ],
};

function status(state: MoveStatus["state"]): MoveStatus {
  return {
    state,
    server_name: "Acme",
    server_id: "g1",
    channels: { done: 1, total: 2 },
    messages: { done: 10, total: null },
    files: { done: 0, total: 0 },
    eta_seconds: null,
    people: { moved: 0, total: 3 },
    invite_pinned: false,
    lock_channels: null,
  };
}

function author(id: string, over: Partial<ImportedAuthor> = {}): ImportedAuthor {
  return {
    source: "discord",
    external_id: id,
    display_name: id,
    message_count: 1,
    claimed_by: null,
    assigned_by_admin: false,
    deleted: false,
    ...over,
  };
}

test("the review starts from the core's proposals; a private channel is never merged", () => {
  const c = initialChoices(preview);
  assert.deepEqual(c.c1, { action: "merge", pollis_channel_id: "p1" });
  assert.deepEqual(c.c2, { action: "create" });
  assert.deepEqual(c.c3, { action: "skip" });
  // #2555: a private channel comes across as a new secret channel, even if a merge was proposed.
  assert.deepEqual(c.c4, { action: "create" });
  assert.equal(includedCount(c), 3);
});

test("a channel private on Discord takes only create or skip (#2555)", () => {
  const priv = { private: true };
  assert.deepEqual(allowedChoice(priv, { action: "merge", pollis_channel_id: "p1" }), { action: "create" });
  assert.deepEqual(allowedChoice(priv, { action: "skip" }), { action: "skip" });
  assert.deepEqual(allowedChoice(priv, { action: "create" }), { action: "create" });
  assert.deepEqual(allowedChoice({ private: false }, { action: "merge", pollis_channel_id: "p1" }), {
    action: "merge",
    pollis_channel_id: "p1",
  });
  const form = readFileSync(join(root, "components/move/ChannelTargetSheet.tsx"), "utf8");
  assert.match(form, /pollisChannels\.length > 0 && !channel\.private/);
});

test("the mapping keeps the preview's order and only names a channel for a merge", () => {
  const c = { ...initialChoices(preview), c3: { action: "create" as const } };
  assert.deepEqual(mappingFromChoices(preview, c), [
    { discord_id: "c1", action: "merge", pollis_channel_id: "p1" },
    { discord_id: "c2", action: "create" },
    { discord_id: "c3", action: "create" },
    { discord_id: "c4", action: "create" },
  ]);
  // A channel with no choice at all is skipped, never dropped.
  assert.equal(mappingFromChoices(preview, {}).every((m) => m.action === "skip"), true);
});

test("a merge into a channel that is gone becomes a new channel", () => {
  const c = reconcileChoices(initialChoices(preview), new Set(["p9"]));
  assert.deepEqual(c.c1, { action: "create" });
  assert.deepEqual(c.c2, { action: "create" });
  assert.deepEqual(reconcileChoices(initialChoices(preview), new Set(["p1"])).c1, {
    action: "merge",
    pollis_channel_id: "p1",
  });
});

test("channels group by category, uncategorised first, Discord's order kept", () => {
  const groups = groupByCategory(preview.channels);
  assert.deepEqual(
    groups.map((g) => [g.category, g.channels.map((c) => c.discord_id)]),
    [
      [null, ["c1"]],
      ["Work", ["c2", "c3", "c4"]],
    ],
  );
});

test("each state has its page", () => {
  assert.equal(moveStep(null), "loading");
  assert.equal(moveStep(status("none")), "start");
  assert.equal(moveStep(status("linking")), "linking");
  assert.equal(moveStep(status("review")), "review");
  assert.equal(moveStep(status("copying")), "progress");
  assert.equal(moveStep(status("live")), "progress");
  assert.equal(moveStep(status("finished")), "finished");
  assert.equal(isMovedGroup(status("review")), false);
  assert.equal(isMovedGroup(status("live")), true);
  assert.equal(isMovedGroup(status("finished")), true);
});

test("progress: a bar only once a total is known; minutes left", () => {
  assert.equal(fraction({ done: 3, total: null }), null);
  assert.equal(fraction({ done: 0, total: 0 }), null);
  assert.equal(fraction({ done: 5, total: 10 }), 0.5);
  assert.equal(fraction({ done: 12, total: 10 }), 1);
  assert.equal(etaMinutes(null), null);
  assert.equal(etaMinutes(-1), null);
  assert.equal(etaMinutes(30), 0);
  assert.equal(etaMinutes(61), 2);
});

test("the relay's return link is read as a string map; other links are not", () => {
  assert.deepEqual(moveReturnParams("pollis://discord-move?group=g%201&result=ok"), { group: "g 1", result: "ok" });
  assert.deepEqual(moveReturnParams("pollis://discord-move/?group=g&error=access_denied"), {
    group: "g",
    error: "access_denied",
  });
  assert.deepEqual(moveReturnParams("pollis://discord-move"), {});
  assert.equal(moveReturnParams("pollis://discord-movex?group=g"), null);
  assert.equal(moveReturnParams("pollis://discord-claim?attestation=a"), null);
  assert.equal(moveReturnParams("pollis://discord-move?group=%E0%A4%A"), null);
  assert.deepEqual(appLinkParams("pollis://discord-claim?attestation=a.b", "pollis://discord-claim"), { attestation: "a.b" });
});

test("one return has one key, whichever road brought it", () => {
  const fromSheet = moveReturnParams("pollis://discord-move?result=ok&group=g")!;
  const fromRouter = flatParams({ group: "g", result: ["ok", "x"], extra: undefined });
  assert.equal(returnKey(fromSheet), returnKey(fromRouter));
});

test("the join prompt shows in a moved group until claimed or dismissed", () => {
  const authors = [author("a"), author("b", { claimed_by: "me" })];
  assert.equal(showJoinPrompt({ status: status("live"), authors: [author("a")], selfId: "me", dismissed: false }), true);
  assert.equal(showJoinPrompt({ status: status("live"), authors, selfId: "me", dismissed: false }), false);
  assert.equal(showJoinPrompt({ status: status("live"), authors: [], selfId: "me", dismissed: true }), false);
  assert.equal(showJoinPrompt({ status: status("review"), authors: [], selfId: "me", dismissed: false }), false);
  assert.equal(hasClaimed(authors, "me"), true);
  assert.equal(hasClaimed(authors, null), false);
  // An accepted claim counts before the authors list has caught up with it.
  const claims = [{ userId: "me", accepted: true }];
  assert.equal(hasClaimed([], "me", claims), true);
  assert.equal(hasClaimed([], "me", [{ userId: "me", accepted: false }]), false);
  assert.equal(showJoinPrompt({ status: status("live"), authors: [], selfId: "me", dismissed: false, claims }), false);
});

test("the member list's unclaimed authors: most messages first, then by name", () => {
  const list = unclaimedAuthors([
    author("zed", { message_count: 5 }),
    author("amy", { message_count: 5 }),
    author("bob", { message_count: 9 }),
    author("cat", { message_count: 50, claimed_by: "u1" }),
  ]);
  assert.deepEqual(list.map((a) => a.external_id), ["bob", "amy", "zed"]);
  assert.deepEqual(unclaimedAuthors(null), []);
});

test("sources: only Discord's live move; the file imports are desktop's", () => {
  const all = [
    { id: "matrix", kind: "file" },
    { id: "discord", kind: "live" },
    { id: "slack", kind: "file" },
    { id: "telegram", kind: "file" },
  ] as const;
  assert.deepEqual(discordSource(all), { id: "discord", kind: "live" });
  assert.equal(discordSource(all.filter((s) => s.id !== "discord")), null);
  assert.equal(discordSource([{ id: "discord", kind: "file" }]), null);
  assert.equal(discordSource(null), null);
});

test("an app link's return is finished once, and only for a short while", async () => {
  let calls = 0;
  let clock = 1000;
  const now = () => clock;
  const run = () =>
    finishOnce(
      "k1",
      async () => {
        calls += 1;
        return calls;
      },
      now,
    );
  assert.equal(finishStarted("k1", now), false);
  const [a, b] = await Promise.all([run(), run()]);
  assert.equal(a, 1);
  assert.equal(b, 1);
  assert.equal(finishStarted("k1", now), true);
  assert.equal(await run(), 1);
  // A later attempt that comes back with the same link is finished again.
  clock += 31_000;
  assert.equal(finishStarted("k1", now), false);
  assert.equal(await run(), 2);
});

test("a new linking never reviews the channels of the server an Undo removed", async () => {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const key = discordMoveQueryKeys.preview("g1");
  // Each linking binds its own server: the fetch answers the one linked now.
  let server = "old-server";
  let release: () => void = () => {};
  const observer = new QueryObserver(qc, {
    queryKey: key,
    queryFn: () => new Promise<string>((resolve) => (release = () => resolve(server))),
    staleTime: 30_000,
  });
  const seen: (string | undefined)[] = [];
  const unsubscribe = observer.subscribe((r) => seen.push(r.data));
  release();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(qc.getQueryData(key), "old-server");

  // Undo, then begin again: the review must wait for the new server, never show the old one.
  server = "new-server";
  seen.length = 0;
  refreshMoveQueries(qc, "g1");
  assert.equal(qc.getQueryData(key), undefined);
  release();
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(qc.getQueryData(key), "new-server");
  assert.ok(!seen.includes("old-server"), `the old server's preview was shown: ${JSON.stringify(seen)}`);
  unsubscribe();
  qc.clear();
});

test("refreshing the move re-reads its status", async () => {
  const qc = new QueryClient();
  qc.setQueryData(discordMoveQueryKeys.status("g1"), { state: "none" });
  refreshMoveQueries(qc, "g1");
  assert.equal(qc.getQueryState(discordMoveQueryKeys.status("g1"))?.isInvalidated, true);
  qc.clear();
});
