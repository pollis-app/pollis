// #2465: a claimed Discord author is shown as the member who holds the accepted claim.
import test from "node:test";
import assert from "node:assert/strict";

import { acceptedClaim, canClaim, claimantId, claimedMember, withdrawable } from "../src/utils/discordClaim.ts";

const alice = { source: "discord", author_id: "1001", author_is_bot: false };
const ghBot = { source: "discord", author_id: "1003", author_is_bot: true };
const slack = { source: "slack", author_id: "1001", author_is_bot: false };
const claims = [
  { claimId: "c1", discordUserId: "1001", userId: "u_mia", accepted: true },
  { claimId: "c2", discordUserId: "1001", userId: "u_bob", accepted: false },
  { claimId: "c3", discordUserId: "1002", userId: "u_bob", accepted: false },
];
const members = [{ user_id: "u_mia", display_name: "Mia" }, { user_id: "u_bob" }];

test("the accepted claim's member is shown; a pending one is not", () => {
  assert.equal(claimedMember(alice, claims, members)?.user_id, "u_mia");
  assert.equal(claimedMember({ ...alice, author_id: "1002" }, claims, members), null);
  assert.equal(acceptedClaim(alice, claims)?.claimId, "c1");
});

test("only Discord authors who are not bots are claimed", () => {
  assert.equal(claimedMember(slack, claims, members), null);
  assert.equal(claimedMember({ ...ghBot, author_id: "1001" }, claims, members), null);
  assert.equal(claimedMember(null, claims, members), null);
});

test("a claimer who left the member list keeps the Discord author", () => {
  assert.equal(claimedMember(alice, claims, [{ user_id: "u_bob" }]), null);
});

test("claiming is offered unless the viewer already holds the claim", () => {
  assert.equal(canClaim(alice, claims, "u_mia"), false);
  assert.equal(canClaim(alice, claims, "u_bob"), true);
  assert.equal(canClaim(alice, [], "u_bob"), true);
  assert.equal(canClaim(ghBot, [], "u_bob"), false);
  assert.equal(canClaim(alice, claims, null), false);
});

test("a member withdraws their own claims; an admin any", () => {
  assert.deepEqual(withdrawable(claims, "u_bob", false).map((c) => c.claimId), ["c2", "c3"]);
  assert.deepEqual(withdrawable(claims, "u_bob", true).map((c) => c.claimId), ["c1", "c2", "c3"]);
  assert.deepEqual(withdrawable(claims, null, true), []);
});

test("a moved group's attribution from the core wins over the claim list (#1180)", () => {
  const assigned = { ...alice, author_id: "1002", claimed_user_id: "u_bob" };
  assert.equal(claimantId(assigned, claims), "u_bob");
  assert.equal(claimedMember(assigned, claims, members)?.user_id, "u_bob");
  assert.equal(canClaim(assigned, claims, "u_bob"), false);
  assert.equal(canClaim(assigned, claims, "u_mia"), true);
  assert.equal(claimantId({ ...alice, claimed_user_id: null }, claims), "u_mia");
  assert.equal(claimantId({ ...alice, author_id: "1009" }, claims), null);
  assert.equal(claimantId({ ...slack, claimed_user_id: "u_bob" }, claims), null);
});
