/* OTA code-signing key rollover (#2306): the key registry, which key serves which binary, and a 4096-bit key end to end. */

import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import {
  KEY_ID,
  assertCodeSigningCertificate,
  assertKeyMatchesCertificate,
  assertLedgerKeys,
  compareVersions,
  currentSigningKey,
  parseSigningKeys,
  parseStoreBuilds,
  signBody,
  signingKeyForRuntimeVersion,
  signingKeyForVersion,
  verifyBody,
  type OtaSigningKey,
  type StoreBuild,
} from "../scripts/ota/lib.ts";
import { expoSign, makeTestSigner } from "./ota-test-signer.ts";

const here = dirname(fileURLToPath(import.meta.url));
const mobile = join(here, "..");
const require = createRequire(import.meta.url);

const MAIN: OtaSigningKey = { keyid: "main", certificate: "ota-code-signing.pem", secret: "OTA_CODE_SIGNING_KEY", firstVersion: "1.0.0" };
const NEXT: OtaSigningKey = {
  keyid: "ota-2026",
  certificate: "ota-code-signing-ota-2026.pem",
  secret: "OTA_CODE_SIGNING_KEY_OTA_2026",
  firstVersion: "1.0.47",
};
const RV_OLD = "1".repeat(40);
const RV_NEW = "2".repeat(40);

function registry(keys: unknown[]): string {
  return JSON.stringify({ keys });
}

function build(version: string, runtimeVersion: string, extra: Partial<StoreBuild> = {}): StoreBuild {
  return { platform: "android", channel: "play", version, commit: "c".repeat(40), runtimeVersion, ...extra };
}

test("the committed registry parses, starts with the original key, and its newest certificate is committed", () => {
  const keys = parseSigningKeys(readFileSync(join(mobile, "store", "ota-signing-keys.json"), "utf8"));
  assert.deepEqual(keys[0], MAIN);
  assert.equal(keys[0].keyid, KEY_ID);
  for (const k of keys) {
    const pem = join(mobile, "store", k.certificate);
    assert.ok(existsSync(pem), `${k.certificate} is committed`);
    assertCodeSigningCertificate(readFileSync(pem, "utf8"));
  }
  // A new key starts at the version that ships it: package.json must have reached it.
  const pkg = JSON.parse(readFileSync(join(mobile, "package.json"), "utf8")) as { version: string };
  assert.ok(compareVersions(pkg.version, currentSigningKey(keys).firstVersion) >= 0);
});

test("the signing job is handed every key in the registry, and no other secret", () => {
  const keys = parseSigningKeys(readFileSync(join(mobile, "store", "ota-signing-keys.json"), "utf8"));
  const workflow = readFileSync(join(mobile, "..", ".github", "workflows", "mobile-ota-release.yml"), "utf8");
  const step = workflow.slice(workflow.indexOf("- name: Re-check and sign"));
  const envBlock = step.slice(0, step.indexOf("run:"));
  const passed = [...envBlock.matchAll(/^\s+(OTA_CODE_SIGNING_KEY\w*): \$\{\{ secrets\.(\w+) \}\}$/gm)];
  for (const [, name, secret] of passed) {
    assert.equal(name, secret, `${name} is passed from the secret of the same name`);
  }
  assert.deepEqual(passed.map((m) => m[1]).sort(), keys.map((k) => k.secret).sort());
});

test("the app config embeds the newest key's certificate and id", () => {
  const appConfig = require("../app.config.js") as { OTA: { OTA_CERT_PATH: string; OTA_KEY_ID: string } };
  const keys = parseSigningKeys(readFileSync(join(mobile, "store", "ota-signing-keys.json"), "utf8"));
  assert.equal(appConfig.OTA.OTA_CERT_PATH, `./store/${currentSigningKey(keys).certificate}`);
  assert.equal(appConfig.OTA.OTA_KEY_ID, currentSigningKey(keys).keyid);
});

test("every recorded binary names the key the registry gives its version, when it names one", () => {
  const keys = parseSigningKeys(readFileSync(join(mobile, "store", "ota-signing-keys.json"), "utf8"));
  const builds = parseStoreBuilds(readFileSync(join(mobile, "store", "runtime-versions.json"), "utf8"));
  assert.doesNotThrow(() => assertLedgerKeys(builds, keys));
});

test("the registry refuses malformed or ambiguous keys", () => {
  assert.throws(() => parseSigningKeys(registry([])), /non-empty/);
  assert.throws(() => parseSigningKeys(registry([{ ...MAIN, keyid: "Main" }])), /keyid/);
  assert.throws(() => parseSigningKeys(registry([{ ...MAIN, certificate: "../evil.pem" }])), /certificate/);
  assert.throws(() => parseSigningKeys(registry([{ ...MAIN, secret: "R2_SECRET_KEY" }])), /secret/);
  assert.throws(() => parseSigningKeys(registry([{ ...MAIN, firstVersion: "1.0" }])), /firstVersion/);
  assert.throws(() => parseSigningKeys(registry([MAIN, { ...NEXT, keyid: "main" }])), /duplicate keyid/);
  assert.throws(() => parseSigningKeys(registry([MAIN, { ...NEXT, certificate: MAIN.certificate }])), /duplicate certificate/);
  assert.throws(() => parseSigningKeys(registry([MAIN, { ...NEXT, secret: MAIN.secret }])), /duplicate secret/);
  assert.throws(() => parseSigningKeys(registry([MAIN, { ...NEXT, firstVersion: "1.0.0" }])), /strictly increase/);
  assert.throws(() => parseSigningKeys(registry([NEXT, MAIN])), /strictly increase/);
  assert.equal(parseSigningKeys(registry([MAIN, NEXT])).length, 2);
});

test("a binary is served by the newest key that had shipped by its version", () => {
  const keys = [MAIN, NEXT];
  assert.equal(signingKeyForVersion(keys, "1.0.0").keyid, "main");
  assert.equal(signingKeyForVersion(keys, "1.0.46").keyid, "main");
  assert.equal(signingKeyForVersion(keys, "1.0.47").keyid, "ota-2026");
  assert.equal(signingKeyForVersion(keys, "1.1.0").keyid, "ota-2026");
  assert.equal(signingKeyForVersion(keys, "2.0.0").keyid, "ota-2026");
  assert.throws(() => signingKeyForVersion([NEXT], "1.0.46"), /no OTA signing key/);
  assert.equal(compareVersions("1.0.10", "1.0.9"), 1);
  assert.equal(currentSigningKey(keys).keyid, "ota-2026");
});

test("old runtime versions keep the old key after a rotation; new ones get the new key", () => {
  const keys = [MAIN, NEXT];
  const builds = [
    build("1.0.45", RV_OLD),
    build("1.0.45", RV_OLD, { channel: "sideload" }),
    build("1.0.47", RV_NEW, { otaKeyId: "ota-2026" }),
  ];
  assert.equal(signingKeyForRuntimeVersion("android", RV_OLD, builds, keys).keyid, "main");
  assert.equal(signingKeyForRuntimeVersion("android", RV_NEW, builds, keys).keyid, "ota-2026");
  // A runtime version no binary carries (a dry run) gets the key new builds embed.
  assert.equal(signingKeyForRuntimeVersion("ios", RV_OLD, builds, keys).keyid, "ota-2026");
  // One runtime version is one native layer, certificate included.
  const mixed = [build("1.0.46", RV_OLD), build("1.0.47", RV_OLD)];
  assert.throws(() => signingKeyForRuntimeVersion("android", RV_OLD, mixed, keys), /different OTA certificates/);
  assert.doesNotThrow(() => assertLedgerKeys(builds, keys));
  assert.throws(() => assertLedgerKeys([build("1.0.47", RV_NEW, { otaKeyId: "main" })], keys), /assigns version 1\.0\.47 to ota-2026/);
});

test("a 4096-bit key signs what expo-updates and the pipeline both verify, under its own key id", () => {
  const signer = makeTestSigner("Pollis OTA TEST ONLY 4096", 4096);
  assertCodeSigningCertificate(signer.certPem);
  assertKeyMatchesCertificate(signer.privateKeyPem, signer.certPem, "ota-2026");
  const body = JSON.stringify({ id: "x", runtimeVersion: RV_NEW });
  const header = signBody(body, signer.privateKeyPem, "ota-2026");
  assert.match(header, /keyid="ota-2026"/);
  verifyBody(body, header, signer.certPem, new Date(), "ota-2026");
  // A binary built with the old key id refuses it, and vice versa.
  assert.throws(() => verifyBody(body, header, signer.certPem), /keyid ota-2026 != main/);
  // expo's own signer (what the app's verifier is tested against) accepts the 4096-bit pair.
  const expoSig = expoSign(signer, body);
  assert.doesNotThrow(() => verifyBody(body, `sig="${expoSig}", keyid="ota-2026", alg="rsa-v1_5-sha256"`, signer.certPem, new Date(), "ota-2026"));
  // The old key cannot pass for the new one.
  const old = makeTestSigner();
  assert.throws(() => verifyBody(body, signBody(body, old.privateKeyPem, "ota-2026"), signer.certPem, new Date(), "ota-2026"), /does not verify/);
});
