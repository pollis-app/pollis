/* Claimed Discord messages (#2465): desktop's discordClaim.ts copied verbatim. */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { claimedMember } from "../lib/discordClaim.ts";

const here = dirname(fileURLToPath(import.meta.url));
const read = (p: string) => readFileSync(join(here, p), "utf8");

test("mobile/lib/discordClaim.ts is desktop's discordClaim.ts, byte for byte", () => {
  assert.equal(
    read("../lib/discordClaim.ts"),
    read("../../frontend/src/utils/discordClaim.ts"),
    "edit frontend/src/utils/discordClaim.ts and copy it to mobile/lib/discordClaim.ts",
  );
});

test("the accepted claim's member is shown", () => {
  const origin = { source: "discord", author_id: "1001", author_is_bot: false };
  const claims = [{ claimId: "c1", discordUserId: "1001", userId: "u_mia", accepted: true }];
  assert.equal(claimedMember(origin, claims, [{ user_id: "u_mia" }])?.user_id, "u_mia");
});
