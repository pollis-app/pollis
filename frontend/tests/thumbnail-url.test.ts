import { test } from "node:test";
import assert from "node:assert/strict";
import { thumbnailUrl } from "../src/utils/thumbnailUrl.ts";

test("only media-server URLs ask for a thumbnail", () => {
  assert.equal(thumbnailUrl("http://127.0.0.1:4100/tok/hash"), "http://127.0.0.1:4100/tok/hash?thumb");
  assert.equal(thumbnailUrl("blob:http://localhost/1"), "blob:http://localhost/1");
  assert.equal(thumbnailUrl("https://media.test/a.jpg"), "https://media.test/a.jpg");
});
