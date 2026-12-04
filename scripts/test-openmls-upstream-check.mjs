// Unit tests for scripts/openmls-upstream-check.mjs (#2307). No network: the pure pieces only.
import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  COPIES,
  PQ_SUITE,
  PQ_SUITE_NAME,
  advisoriesAfterPin,
  carriedFixes,
  copyDrift,
  isCarried,
  isSecurityLooking,
  parseIanaSuites,
  pinnedRev,
  reviewedReason,
} from "./openmls-upstream-check.mjs";

const repo = join(dirname(fileURLToPath(import.meta.url)), "..");
const sha256 = (t) => createHash("sha256").update(t).digest("hex");

test("reads the pinned rev from the workspace manifest, and the baseline matches it", () => {
  const rev = pinnedRev(readFileSync(join(repo, "Cargo.toml"), "utf8"));
  assert.match(rev, /^[0-9a-f]{40}$/);
  const baseline = JSON.parse(readFileSync(join(repo, "patches/openmls-upstream-baseline.json"), "utf8"));
  assert.equal(baseline.rev, rev, "the pin moved without a reviewed baseline (--update-baseline)");
  for (const c of COPIES) {
    assert.ok(baseline.copies[c.local], `${c.local} has a reviewed baseline`);
    const namedIn = c.backport ? "Cargo.toml" : "README.md";
    assert.match(readFileSync(join(repo, c.local, namedIn), "utf8"), new RegExp(rev), `${c.local}/${namedIn} names the pin`);
  }
  assert.throws(() => pinnedRev("[patch.crates-io]\n"), /no `openmls/);
  // `openmls` patched to the copy: the rev comes from its siblings.
  const sibling = 'openmls = { path = "patches/openmls" }\nopenmls_traits = { git = "x", rev = "' + "a".repeat(40) + '" }\n';
  assert.equal(pinnedRev(sibling), "a".repeat(40));
});

// #2337: the backport copy's manifest is what tells the checker which advisories and
// upstream commits it already carries.
test("the backport copy's carried advisories and commits are read from its manifest", () => {
  const carried = carriedFixes(readFileSync(join(repo, "patches/openmls/Cargo.toml"), "utf8"));
  for (const id of ["GHSA-gc79-23g3-8g52", "GHSA-94v4-rg25-x625", "GHSA-p276-g3f3-wwgh", "GHSA-w62v-gv48-63rh", "GHSA-rrmv-c79f-cf5r"]) {
    assert.ok(carried.advisories.has(id), id);
  }
  for (const sha of ["1f97f9db4", "977ddb7a1", "60c7dbb0c", "3ad260d8d", "1f97f9db40331296b96048fef38d337e05247e14"]) {
    assert.ok(isCarried(sha, carried), sha);
  }
  // Named in the prose but not applied.
  assert.ok(!isCarried("8948a1481", carried));
  assert.ok(!isCarried("157ce3ab8", carried));
});

// The #2337 follow-up triaged every security-looking upstream commit the checker listed: each
// is either carried by the copy or recorded as reviewed with a reason, never both.
test("security-looking upstream commits are carried or reviewed with a reason", () => {
  const carried = carriedFixes(readFileSync(join(repo, "patches/openmls/Cargo.toml"), "utf8"));
  const { reviewedCommits } = JSON.parse(readFileSync(join(repo, "patches/openmls-upstream-baseline.json"), "utf8"));
  assert.ok(isCarried("94bf73a5", carried));
  for (const sha of ["c10873be", "99800a91", "7c94cc35", "fe0567eb", "ce54fc10", "84a3e80c"]) {
    assert.ok(reviewedReason(sha, reviewedCommits), sha);
    assert.ok(!isCarried(sha, carried), `${sha} is either carried or reviewed`);
  }
  for (const [sha, reason] of Object.entries(reviewedCommits)) {
    assert.match(sha, /^[0-9a-f]{40}$/);
    assert.ok(reason.length > 10 && !reason.includes("\n"), `${sha} has a one-line reason`);
  }
  assert.equal(reviewedReason("94bf73a5", reviewedCommits), undefined);
  assert.equal(reviewedReason("deadbeef", undefined), undefined);
});

test("a copy is clean when it equals upstream or matches the reviewed port, and drift otherwise", () => {
  const upstream = { "src/lib.rs": "upstream", "src/provider.rs": "same", "Cargo.toml": "up-toml" };
  const local = { "src/lib.rs": "ported", "src/provider.rs": "same", "Cargo.toml": "local-toml" };
  const reviewed = {
    "src/lib.rs": { upstream: sha256("upstream"), local: sha256("ported") },
    "Cargo.toml": { upstream: sha256("up-toml"), local: sha256("local-toml") },
  };
  assert.deepEqual(copyDrift(upstream, local, reviewed, sha256), []);
  // A local edit after review.
  assert.equal(copyDrift(upstream, { ...local, "src/lib.rs": "ported+edit" }, reviewed, sha256).length, 1);
  // Upstream changed the file at a new pin.
  assert.equal(copyDrift({ ...upstream, "src/lib.rs": "upstream v2" }, local, reviewed, sha256).length, 1);
  // A difference nobody reviewed.
  assert.equal(copyDrift(upstream, { ...local, "src/provider.rs": "changed" }, reviewed, sha256).length, 1);
  // Files on one side only.
  assert.match(copyDrift({ ...upstream, "src/new.rs": "x" }, local, reviewed, sha256)[0], /upstream only/);
  assert.match(copyDrift(upstream, { ...local, "src/mine.rs": "x" }, reviewed, sha256)[0], /copy only/);
  // A file a backported commit added, once reviewed; edited after review it is drift again.
  const added = { ...reviewed, "src/added.rs": { upstream: null, local: sha256("x") } };
  assert.deepEqual(copyDrift(upstream, { ...local, "src/added.rs": "x" }, added, sha256), []);
  assert.equal(copyDrift(upstream, { ...local, "src/added.rs": "x2" }, added, sha256).length, 1);
});

test("security-looking upstream subjects are flagged, including private-fork merges", () => {
  for (const s of ["Merge commit from fork", "Fix Unbounded Recursion (#2260)", "fix: add missing signature key uniqueness check", "Check provider support in KeyPackageIn::validate", "Out-of-bounds panic in DeserializeBytes", "zeroize exported secrets"]) {
    assert.ok(isSecurityLooking(s), s);
  }
  for (const s of ["chore: prepare 0.10.0-rc.1", "doc: memory storage is for testing only", "tests(aad): add more aad tests"]) {
    assert.ok(!isSecurityLooking(s), s);
  }
});

// The situation this checker exists for: advisories
// published against openmls after the rev Pollis pins. Every one of them must be flagged.
test("advisories published after the pinned rev are flagged; older ones are not", () => {
  const pinDate = "2026-07-23T12:06:40+02:00";
  const advisories = [
    { ghsa_id: "GHSA-a", published_at: "2026-10-08T10:00:00Z", severity: "high", summary: "a" },
    { ghsa_id: "GHSA-b", published_at: "2026-08-25T10:00:00Z", severity: "medium", summary: "b" },
    { ghsa_id: "GHSA-c", published_at: "2026-02-04T10:00:00Z", severity: "high", summary: "c" },
    { ghsa_id: "GHSA-d", published_at: "2026-07-23T09:00:00Z", severity: "low", summary: "d" },
  ];
  assert.deepEqual(advisoriesAfterPin(advisories, pinDate).map((a) => a.ghsa_id), ["GHSA-a", "GHSA-b"]);
});

test("the IANA CSV parser finds the suite Pollis runs by name, under whatever value it gets", () => {
  const csv = [
    "Value,Name,Recommended,Reference",
    "0x0001,MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519,Y,[RFC9420]",
    `0x0020,${PQ_SUITE_NAME},Y,[RFC-to-be]`,
    "0x0008-0x0F9F,Unassigned,,",
  ].join("\n");
  const suites = parseIanaSuites(csv);
  assert.equal(suites.find((s) => s.name === PQ_SUITE_NAME)?.value, 0x0020);
  assert.equal(PQ_SUITE, 0x0052);
});
