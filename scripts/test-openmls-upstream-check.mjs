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
  copyDrift,
  isSecurityLooking,
  parseIanaSuites,
  pinnedRev,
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
    assert.match(readFileSync(join(repo, c.local, "README.md"), "utf8"), new RegExp(rev), `${c.local}/README.md names the pin`);
  }
  assert.throws(() => pinnedRev("[patch.crates-io]\n"), /no `openmls/);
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
});

test("security-looking upstream subjects are flagged, including private-fork merges", () => {
  for (const s of ["Merge commit from fork", "Fix Unbounded Recursion (#2260)", "fix: add missing signature key uniqueness check", "Check provider support in KeyPackageIn::validate", "Out-of-bounds panic in DeserializeBytes", "zeroize exported secrets"]) {
    assert.ok(isSecurityLooking(s), s);
  }
  for (const s of ["chore: prepare 0.10.0-rc.1", "doc: memory storage is for testing only", "tests(aad): add more aad tests"]) {
    assert.ok(!isSecurityLooking(s), s);
  }
});

// The situation this checker exists for (found on its first run, 2026-12-03): advisories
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
