// A container a rollout restarted with the previous start's environment is restarted with the
// deployed one (#1611: POLLIS_CLIENT_POLICY_URL never reached api-dev's container), and a check
// that found nothing running is repeated on the next request (#1624).

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { ENV_FINGERPRINT_KEY, envFingerprint, envVerdict, reportedVerdict } from "../worker/container-env.ts";

test("the fingerprint ignores key order and changes with any value or key", async () => {
  const a = await envFingerprint({ PORT: "8788", X: "1" });
  assert.equal(a, await envFingerprint({ X: "1", PORT: "8788" }));
  assert.notEqual(a, await envFingerprint({ PORT: "8788", X: "2" }));
  assert.notEqual(a, await envFingerprint({ PORT: "8788", X: "1", POLLIS_CLIENT_POLICY_URL: "u" }));
  assert.match(a, /^[0-9a-f]{64}$/);
});

test("the fingerprint never contains a value", async () => {
  const secret = "a-secret-value-that-must-not-be-stored";
  assert.ok(!(await envFingerprint({ TURSO_TOKEN: secret })).includes(secret));
});

test("only a running container with another (or no) recorded environment restarts", () => {
  assert.equal(envVerdict(true, "abc", "abc"), "settled");
  assert.equal(envVerdict(true, "old", "new"), "restart");
  // Started before fingerprints existed, or by a rollout: restart.
  assert.equal(envVerdict(true, undefined, "new"), "restart");
});

test("a container that is not running settles nothing (#1624)", () => {
  // The rollout may still start the replacement with the previous environment, so a deploy's
  // first request finding nothing running must not end the checks for this object.
  assert.equal(envVerdict(false, "old", "new"), "recheck");
  assert.equal(envVerdict(false, undefined, "new"), "recheck");
  assert.equal(envVerdict(false, "abc", "abc"), "recheck");
});

test("the Worker records each start's environment and reconciles until settled", () => {
  const src = readFileSync(new URL("../worker/index.ts", import.meta.url), "utf8");
  assert.ok(src.includes("this.ctx.storage.put(ENV_FINGERPRINT_KEY, await envFingerprint(envVars))"));
  // Only a "settled" verdict stops the checks; recheck, restart and errors leave them on.
  assert.ok(src.includes('return verdict === "settled";'));
  assert.ok(src.includes("if (await this.envCheck) {\n      this.envSettled = true;"));
  assert.ok(!src.includes("envReconciled ??="));
  // Reconciled before the request reaches the container.
  assert.ok(
    src.indexOf("await this.ensureEnvReconciled();") <
      src.lastIndexOf("return super.fetch(new Request(request, { headers }));"),
  );
  assert.equal(ENV_FINGERPRINT_KEY, "container-env-fingerprint");
});

// #2253: pinned in pollis-delivery/src/config_hash.rs and scripts/check-ds-config-chain.py too,
// so the DS's reported hash, the Worker's and the deploy workflow's agree.
test("the fingerprint matches the shared config-hash vector", async () => {
  const vector = {
    PORT: "8788",
    POLLIS_DS_REQUIRE_AUTH: "true",
    POLLIS_CLIENT_POLICY_URL: "https://cdn.pollis.com/dev/client-policy.json",
    RL_GET_MAX: 'é"x',
  };
  assert.equal(await envFingerprint(vector), "58cacad786dc39af1bc2f8fc82807858af9dbb1ad041baaf61970662f19e0813");
});

test("the running DS's report restarts a mismatch, and an older build without one has no say (#2253)", () => {
  assert.equal(reportedVerdict("abc", "abc"), "settled");
  assert.equal(reportedVerdict("old", "new"), "restart");
  assert.equal(reportedVerdict(undefined, "new"), "settled");
});

test("only a start made here records a fingerprint, and the report restarts at most once (#2253)", () => {
  const src = readFileSync(new URL("../worker/index.ts", import.meta.url), "utf8");
  // A container the base adopted already running was not given this environment.
  const startsHere = src.indexOf("const startsHere = !(this.ctx.container?.running ?? false);");
  assert.ok(startsHere > 0);
  assert.ok(startsHere < src.indexOf("await super.startAndWaitForPorts(ports, resolvedCancellation, {"));
  assert.ok(
    src.includes("if (startsHere) {\n      await this.ctx.storage.put(ENV_FINGERPRINT_KEY, await envFingerprint(envVars));"),
  );
  // The report is compared with the forwarded non-secret vars, and never restarts in a loop.
  assert.ok(src.includes('if (verdict === "settled" && !this.restartedOnReport) {'));
  assert.ok(src.includes("reportedVerdict(await this.runningConfigHash(), await envFingerprint(this.envVars))"));
  assert.ok(src.includes('this.restartedOnReport = verdict === "restart";'));
});
