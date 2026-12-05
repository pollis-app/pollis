import { test } from "node:test";
import assert from "node:assert/strict";
import { testApp } from "@pollis-inc/app/testing";

// Runs the built App in the same sandbox the bot runtime uses, offline.
const app = await testApp();

test('"neat" gets the reply, in the same channel', async () => {
  const result = await app.send({ text: "that is neat", channel: "random" });
  assert.ok(result.ok, result.error?.message);
  assert.deepEqual(result.posts, [{ channel: "random", text: "I just think it's neat!" }]);
});

test("any case and punctuation count", async () => {
  for (const text of ["NEAT", "Neat!", "so... neat?"]) {
    const result = await app.send(text);
    assert.equal(result.posts.length, 1, text);
  }
});

test("a word that only contains it does not", async () => {
  for (const text of ["neatly done", "a neater way", "nothing to see"]) {
    const result = await app.send(text);
    assert.ok(result.ok, result.error?.message);
    assert.deepEqual(result.actions, [], text);
  }
});
