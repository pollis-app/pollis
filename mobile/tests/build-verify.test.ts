/* "Verify this build" on mobile (#2480): the launched OTA bundle's path is expo-updates' own
   layout, the bridge arm the hook calls exists with the shape it sends, and every string the
   section shows is in the shared catalogue. */
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { otaBundlePath } from "../lib/otaBundlePath.ts";

const here = import.meta.dirname;
const read = (rel: string) => readFileSync(join(here, rel), "utf8");

const IOS_DOCS = "file:///var/mobile/Containers/Data/Application/0A1B2C3D-0000-4000-8000-000000000000/Documents/";
const ANDROID_DOCS = "file:///data/user/0/com.pollis.mobile/files/";
const KEY = "9f86d081884c7d659a2feaa0c55ad015";

test("iOS: Application Support/.expo-internal, always .bundle", () => {
  assert.equal(
    otaBundlePath("ios", IOS_DOCS, { key: KEY, fileExtension: ".bundle" }),
    `/var/mobile/Containers/Data/Application/0A1B2C3D-0000-4000-8000-000000000000/Library/Application Support/.expo-internal/${KEY}.bundle`,
  );
  // iOS ignores the manifest's extension for the launch asset.
  assert.equal(
    otaBundlePath("ios", IOS_DOCS, { key: KEY }),
    otaBundlePath("ios", IOS_DOCS, { key: KEY, fileExtension: ".js" }),
  );
  // A documents directory of another shape is not guessed at.
  assert.equal(otaBundlePath("ios", "file:///var/mobile/elsewhere/", { key: KEY }), null);
});

test("Android: files/.expo-internal, the manifest's extension", () => {
  assert.equal(
    otaBundlePath("android", ANDROID_DOCS, { key: KEY, fileExtension: ".bundle" }),
    `/data/user/0/com.pollis.mobile/files/.expo-internal/${KEY}.bundle`,
  );
  assert.equal(
    otaBundlePath("android", ANDROID_DOCS, { key: KEY, fileExtension: "bundle" }),
    `/data/user/0/com.pollis.mobile/files/.expo-internal/${KEY}.bundle`,
  );
  assert.equal(
    otaBundlePath("android", ANDROID_DOCS.slice(0, -1), { key: KEY }),
    `/data/user/0/com.pollis.mobile/files/.expo-internal/${KEY}`,
  );
});

test("an unsafe or missing key, or no directory, gives no path", () => {
  for (const key of [undefined, "", "../x", "a/b", "..", 42]) {
    assert.equal(otaBundlePath("android", ANDROID_DOCS, { key }), null, String(key));
  }
  assert.equal(otaBundlePath("android", ANDROID_DOCS, { key: KEY, fileExtension: "/../x" }), null);
  assert.equal(otaBundlePath("android", null, { key: KEY }), null);
  assert.equal(otaBundlePath("android", ANDROID_DOCS, null), null);
});

test("the hook's command and argument shape are the core's", () => {
  const hook = read("../hooks/queries/useTransparency.ts");
  const bridge = read("../../pollis-core/src/bridge.rs");
  const core = read("../../pollis-core/src/commands/transparency.rs");
  assert.match(hook, /invoke<BuildVerifyReport>\("verify_own_build", \{ build: /);
  assert.match(bridge, /"verify_own_build" => \{\s*let build: crate::commands::transparency::MobileBuild = arg\(&args, "build"\)\?;/);
  // MobileBuild/RunningUpdate are camelCase on the wire; the hook sends exactly these fields.
  for (const field of ["platform", "app_version", "update", "id", "bundle_path", "install_channel"]) {
    assert.match(core, new RegExp(`pub ${field}: `), field);
  }
  for (const field of ["platform:", "appVersion:", "update:", "id:", "bundlePath:", "installChannel:"]) {
    assert.ok(hook.includes(field), field);
  }
});

test("every string the section shows is in the English catalogue", () => {
  const settings = JSON.parse(read("../../frontend/src/i18n/locales/en/settings.json"));
  const errors = JSON.parse(read("../../frontend/src/i18n/locales/en/errors.json"));
  const used = [
    ...read("../components/self/BuildVerifyLine.tsx").matchAll(/"(security\.[A-Za-z]+)"/g),
    ...read("../app/self/security.tsx").matchAll(/t\("(security\.(?:thisBuild|build|verif|verdicts)[A-Za-z]*)"/g),
  ].map((m) => m[1]);
  assert.ok(used.length >= 10, `found ${used.length}`);
  for (const key of used) {
    const [, item] = key.split(".");
    assert.equal(typeof settings.security[item], "string", key);
  }
  assert.equal(typeof errors.transparency.buildEmbedded, "string");
});

test("the pollis.com APK checks itself; the core keys that on the embedded channel (#2470)", () => {
  const hook = read("../hooks/queries/useTransparency.ts");
  const core = read("../../pollis-core/src/commands/transparency.rs");
  // The channel sent is the one the native build embedded, never Constants.expoConfig.
  assert.match(hook, /installChannel: info\.channel/);
  assert.match(core, /const SIDELOAD_CHANNEL: &str = "sideload";/);
  // The same value app.config.js bakes for the APK workflow.
  assert.match(read("../app.config.js"), /"sideload"/);
});
