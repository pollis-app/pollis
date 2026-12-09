#!/usr/bin/env node
// The sideload APK's binary-transparency leaves (#2470), for mobile-apk-release.yml.
// Writes the records `ota-publish.ts log-append` appends. Only node: built-ins.
//
//   node scripts/apk-attest.ts --tag mobile-v<version> --commit <sha> --source-date-epoch <s> \
//     --toolchain <toolchain.json> --dir <dir with pollis-v<version>-android-<abi>.apk> --out <records.json>

import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

import { APK_ABIS, apkRecords } from "./apk/lib.ts";

function arg(name: string): string {
  const i = process.argv.indexOf(`--${name}`);
  const v = i >= 0 ? process.argv[i + 1] : undefined;
  if (v === undefined || v.startsWith("--") || v === "") {
    console.error(`apk-attest: --${name} is required`);
    process.exit(1);
  }
  return v;
}

const tag = arg("tag");
const version = tag.replace(/^mobile-v/, "");
const dir = resolve(arg("dir"));
const toolchain = JSON.parse(readFileSync(resolve(arg("toolchain")), "utf8"));
try {
  const records = apkRecords({
    tag,
    commit: arg("commit"),
    sourceDateEpoch: Number(arg("source-date-epoch")),
    toolchain: {
      rustc: toolchain.rustc,
      node: toolchain.node,
      pnpm: toolchain.pnpm,
      runner_image: toolchain.runner_image,
    },
    apks: APK_ABIS.map((abi) => {
      const name = `pollis-v${version}-android-${abi}.apk`;
      return { abi, name, bytes: readFileSync(join(dir, name)) };
    }),
  });
  writeFileSync(resolve(arg("out")), JSON.stringify(records, null, 2) + "\n");
  for (const r of records) {
    console.log(`${r.arch} ${r.layer}: artifact ${r.artifact_sha256} payload ${r.payload_sha256}`);
  }
  console.log(`wrote ${records.length} leaves for ${tag}`);
} catch (e) {
  console.error(`apk-attest: ${(e as Error).message}`);
  process.exit(1);
}
