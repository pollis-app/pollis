// #1180: the review step's choices and the progress card's numbers.
import test from "node:test";
import assert from "node:assert/strict";

import { etaMinutes, initialChoices, mappingFrom, NEW_CHANNEL, progressShare } from "../src/utils/discordMove.ts";
import type { MovePreviewChannel } from "../src/types/discordMove.ts";

const channels: MovePreviewChannel[] = [
  { discord_id: "d1", name: "general", slug: "general", category: null, private: false, proposed: { action: "merge", pollis_channel_id: "c_general" } },
  { discord_id: "d2", name: "help", slug: "help", category: "Text", private: false, proposed: { action: "create" } },
  { discord_id: "d3", name: "mods", slug: "mods", category: "Staff", private: true, proposed: { action: "skip" } },
];

test("the review starts from the proposals: merges, creations, private channels off", () => {
  assert.deepEqual(initialChoices(channels), {
    d1: { include: true, target: "c_general" },
    d2: { include: true, target: NEW_CHANNEL },
    d3: { include: false, target: NEW_CHANNEL },
  });
});

test("the mapping names every channel, in Discord's order", () => {
  const choices = initialChoices(channels);
  assert.deepEqual(mappingFrom(channels, choices), [
    { discord_id: "d1", action: "merge", pollis_channel_id: "c_general" },
    { discord_id: "d2", action: "create" },
    { discord_id: "d3", action: "skip" },
  ]);
  const changed = { ...choices, d1: { include: true, target: NEW_CHANNEL }, d2: { include: true, target: "c_general" }, d3: { include: true, target: NEW_CHANNEL } };
  assert.deepEqual(mappingFrom(channels, changed).map((m) => m.action), ["create", "merge", "create"]);
  assert.deepEqual(mappingFrom(channels, {}).map((m) => m.action), ["skip", "skip", "skip"]);
});

test("the time left is in whole minutes, rounded up; unknown stays unknown", () => {
  assert.equal(etaMinutes({ eta_seconds: null }), null);
  assert.equal(etaMinutes({ eta_seconds: 30 }), 0);
  assert.equal(etaMinutes({ eta_seconds: 61 }), 2);
  assert.equal(etaMinutes({ eta_seconds: -1 }), null);
});

test("the bar follows messages when their total is known, else channels", () => {
  const base = { state: "copying" as const, channels: { done: 1, total: 4 }, messages: { done: 50, total: 200 } };
  assert.equal(progressShare(base), 0.25);
  assert.equal(progressShare({ ...base, messages: { done: 50, total: null } }), 0.25);
  assert.equal(progressShare({ ...base, channels: { done: 0, total: 0 }, messages: { done: 5, total: null } }), 0);
  assert.equal(progressShare({ ...base, state: "live" }), 1);
});
