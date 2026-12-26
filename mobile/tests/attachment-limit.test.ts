// The composer's size limit, shared with desktop (design/attachmentLimit.ts).

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { MAX_ATTACHMENT_BYTES, splitByAttachmentLimit } from "../../design/attachmentLimit.ts";
import { MAX_BYTES } from "../lib/share/shareRules.ts";

const read = (p: string) => readFileSync(new URL(`../${p}`, import.meta.url), "utf8");

test("a file at the limit is kept, one byte over is refused, an unknown size is let through", () => {
  const files = [MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_BYTES + 1, undefined, null, 5 * 1024 ** 3];
  const { fits, tooLarge } = splitByAttachmentLimit(files, (size) => size);
  assert.deepEqual(fits, [MAX_ATTACHMENT_BYTES, undefined, null]);
  assert.deepEqual(tooLarge, [MAX_ATTACHMENT_BYTES + 1, 5 * 1024 ** 3]);
});

test("the composer and the share sheet use one limit", () => {
  assert.equal(MAX_ATTACHMENT_BYTES, MAX_BYTES);
});

test("the limit stays under the core's sealed cap", () => {
  const cap = read("../pollis-api/src/broker.rs").match(/R2_MEDIA_MAX_BYTES: u64 = (\d+) \* 1024 \* 1024/);
  assert.ok(cap);
  assert.ok(MAX_ATTACHMENT_BYTES < Number(cap[1]) * 1024 * 1024);
});

test("the picker checks sizes, and chat and Vault say what was left out", () => {
  const hook = read("hooks/useAttachmentPicker.ts");
  assert.match(hook, /splitByAttachmentLimit\(result\.assets, \(a\) => a\.fileSize\)/);
  assert.match(hook, /composer\.attachmentTooLarge/);
  for (const file of ["app/chat/[id].tsx", "app/vault.tsx"]) {
    assert.match(read(file), /attachNotice=\{attachNotice\}/, file);
  }
});
