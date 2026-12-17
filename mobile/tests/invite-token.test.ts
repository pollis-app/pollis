// A pasted invite link in Find group (#2545) is reduced to its token exactly as desktop's
// Join a Group does: mobile/lib/inviteToken.ts is a byte copy of frontend/src/utils/inviteToken.ts.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { completeInviteToken } from "../lib/inviteToken.ts";

const here = dirname(fileURLToPath(import.meta.url));
const TOKEN = `${"a".repeat(16)}.${"B_-9".repeat(10)}xyz`;

test("mobile/lib/inviteToken.ts is desktop's inviteToken.ts, byte for byte", () => {
  const mobile = readFileSync(join(here, "../lib/inviteToken.ts"), "utf8");
  const desktop = readFileSync(join(here, "../../frontend/src/utils/inviteToken.ts"), "utf8");
  assert.equal(mobile, desktop);
});

test("a pasted https or pollis:// invite link, or a bare code, gives its token", () => {
  assert.equal(TOKEN.length, 60);
  assert.equal(completeInviteToken(`https://pollis.com/invite/${TOKEN}`), TOKEN);
  assert.equal(completeInviteToken(`  pollis://invite/${TOKEN}  `), TOKEN);
  assert.equal(completeInviteToken(`https://pollis.com/invite/${TOKEN}?ref=x#frag`), TOKEN);
  assert.equal(completeInviteToken(TOKEN), TOKEN);
});

test("a group slug or a half-pasted link is not an invite", () => {
  assert.equal(completeInviteToken("my-group"), null);
  assert.equal(completeInviteToken("#general"), null);
  assert.equal(completeInviteToken(`https://pollis.com/invite/${TOKEN.slice(0, 40)}`), null);
  assert.equal(completeInviteToken(""), null);
});
