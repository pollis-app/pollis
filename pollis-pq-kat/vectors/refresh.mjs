#!/usr/bin/env node
/**
 * refresh.mjs — rebuild the vendored post-quantum test vectors.
 *
 *   node pollis-pq-kat/vectors/refresh.mjs
 *
 * Downloads each upstream file at the pinned commit below, refuses it unless
 * its SHA-256 matches the one recorded here, keeps the subset `pollis-pq-kat`
 * runs (ML-DSA-44 / ML-KEM-768 / X25519 / X-Wing only; each entry's `subset`
 * says what), writes it under this directory and rewrites `sources.json`: per
 * file, where it came from, under which licence, and the SHA-256 of both the
 * upstream file and the vendored one. `tests/integrity.rs` checks the vendored
 * files against `sources.json`, so a hand edit is caught.
 *
 * To move to newer vectors: bump the commit, run with UPDATE_UPSTREAM_SHA=1 to
 * print the new upstream digests, paste them into SOURCES, run again, and say
 * in the PR what changed upstream.
 */

import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

const ACVP = "c719d09ba78c58c8a2083f0967c23fafb2e088bc";
const WYCHEPROOF = "c0cfeee0654850a5f407628a00381e6e685227cd";
const XWING = "984c2f7a93b8f8d8f8073ebb53f9f4ce50b5babd";

const ACVP_LICENCE = {
  spdx: "NIST-PD",
  note: "NIST ACVP-Server (usnistgov/ACVP-Server): a work of the US Government, not subject to copyright in the US (17 U.S.C. 105).",
};
const WYCHEPROOF_LICENCE = {
  spdx: "Apache-2.0",
  note: "Project Wycheproof (C2SP/wycheproof), Copyright Google LLC and the Wycheproof authors.",
};
const XWING_LICENCE = {
  spdx: "BSD-3-Clause",
  note: "Test vectors of draft-connolly-cfrg-xwing-kem (dconnolly/draft-connolly-cfrg-xwing-kem): IETF Trust Legal Provisions, which license code components under the Revised BSD licence.",
};

const acvpUrl = (dir) =>
  `https://raw.githubusercontent.com/usnistgov/ACVP-Server/${ACVP}/gen-val/json-files/${dir}/internalProjection.json`;
const wycheproofUrl = (f) => `https://raw.githubusercontent.com/C2SP/wycheproof/${WYCHEPROOF}/testvectors_v1/${f}`;

const first = (n) => (tests) => tests.slice(0, n);
const all = (tests) => tests;

// file: vendored path; url + upstream_sha256: the upstream file; groups:
// which test groups to keep; tests: which tests of a kept group; drop: group
// fields the tests never read (DER/PKCS#8 copies of a key already present raw).
const SOURCES = [
  {
    file: "acvp/ML-DSA-keyGen-FIPS204.json",
    url: acvpUrl("ML-DSA-keyGen-FIPS204"),
    upstream_sha256: "d4f2771fcb883f8cb77503b6e10416b0e2d4f7c20f5cd4998fa387a3b8ac9c8c",
    licence: ACVP_LICENCE,
    subset: "ML-DSA-44 group, first 10 tests",
    groups: (g) => g.parameterSet === "ML-DSA-44",
    tests: first(10),
  },
  {
    file: "acvp/ML-DSA-sigGen-FIPS204.json",
    url: acvpUrl("ML-DSA-sigGen-FIPS204"),
    upstream_sha256: "ba88872cab864233a00a440bd8702fc6592ab28c46f556d608c82e36a6b0d3b6",
    licence: ACVP_LICENCE,
    subset: "ML-DSA-44 pure (not HashML-DSA) groups: external, internal, external-mu; deterministic and hedged; first 5 tests each",
    groups: (g) => g.parameterSet === "ML-DSA-44" && g.preHash !== "preHash",
    tests: first(5),
  },
  {
    file: "acvp/ML-DSA-sigVer-FIPS204.json",
    url: acvpUrl("ML-DSA-sigVer-FIPS204"),
    upstream_sha256: "4854f7925098fab1a5d934ad9d18c7173588257fded326749977630d5fe9173a",
    licence: ACVP_LICENCE,
    subset: "ML-DSA-44 pure groups, every test",
    groups: (g) => g.parameterSet === "ML-DSA-44" && g.preHash !== "preHash",
    tests: all,
  },
  {
    file: "acvp/ML-KEM-keyGen-FIPS203.json",
    url: acvpUrl("ML-KEM-keyGen-FIPS203"),
    upstream_sha256: "1708c2d54d17a53577cd56694c002ef7a6687baaf05d567a077fee770a56d713",
    licence: ACVP_LICENCE,
    subset: "ML-KEM-768 group, first 10 tests",
    groups: (g) => g.parameterSet === "ML-KEM-768",
    tests: first(10),
  },
  {
    file: "acvp/ML-KEM-encapDecap-FIPS203.json",
    url: acvpUrl("ML-KEM-encapDecap-FIPS203"),
    upstream_sha256: "42d4cf0816c9998fd43259ffd28773944be096a94dff2140346fa3f6de75f055",
    licence: ACVP_LICENCE,
    subset: "ML-KEM-768 groups (encapsulation, decapsulation, both key checks), first 10 tests each",
    groups: (g) => g.parameterSet === "ML-KEM-768",
    tests: first(10),
  },
  {
    file: "wycheproof/mldsa_44_verify_test.json",
    url: wycheproofUrl("mldsa_44_verify_test.json"),
    upstream_sha256: "f70759c95146ff3057ae9708438f6e8d25ba822e3af11d2e87bb20d9a9c39d0e",
    licence: WYCHEPROOF_LICENCE,
    subset: "every test; publicKeyDer dropped",
    groups: () => true,
    tests: all,
    drop: ["publicKeyDer"],
  },
  {
    file: "wycheproof/mldsa_44_sign_seed_test.json",
    url: wycheproofUrl("mldsa_44_sign_seed_test.json"),
    upstream_sha256: "cc12df1c6c7dd5591195151ed2ae98708bf5de2df24bb06dc00b031f7c60b8cd",
    licence: WYCHEPROOF_LICENCE,
    subset: "every test; privateKeyPkcs8 dropped",
    groups: () => true,
    tests: all,
    drop: ["privateKeyPkcs8"],
  },
  {
    file: "wycheproof/mlkem_768_test.json",
    url: wycheproofUrl("mlkem_768_test.json"),
    upstream_sha256: "c59c067ae794c343df575dd90f6f7458f51881b11a22d6e9d8677c8d9ee21e90",
    licence: WYCHEPROOF_LICENCE,
    subset: "every edge-case group whole; the plain FIPS 203 group's first 20 tests",
    groups: () => true,
    tests: (tests, g) => (g.source?.name === "FIPS 203" ? tests.slice(0, 20) : tests),
  },
  {
    file: "wycheproof/mlkem_768_encaps_test.json",
    url: wycheproofUrl("mlkem_768_encaps_test.json"),
    upstream_sha256: "9d4381f94c40853bba430245b94968b7390d9175aacd9f1ae4e250a71c78b713",
    licence: WYCHEPROOF_LICENCE,
    subset: "the modulus-overflow group whole; the plain FIPS 203 group's first 20 tests",
    groups: () => true,
    tests: (tests, g) => (g.source?.name === "FIPS 203" ? tests.slice(0, 20) : tests),
  },
  {
    file: "wycheproof/x25519_test.json",
    url: wycheproofUrl("x25519_test.json"),
    upstream_sha256: "35c3f5231cf25cc640b524d403461deee9e49441d5d915a3a25b2c8ff5adbe7d",
    licence: WYCHEPROOF_LICENCE,
    subset: "every test",
    groups: () => true,
    tests: all,
  },
  {
    file: "xwing/test-vectors.json",
    url: `https://raw.githubusercontent.com/dconnolly/draft-connolly-cfrg-xwing-kem/${XWING}/spec/test-vectors.json`,
    upstream_sha256: "409efe197550b22985b4a0419418a0c5f2c2b193426c55bd998399ec8d3e614d",
    licence: XWING_LICENCE,
    subset: "byte for byte",
  },
];

const sha256 = (buf) => createHash("sha256").update(buf).digest("hex");

const manifest = [];
let drift = false;
for (const s of SOURCES) {
  const res = await fetch(s.url);
  if (!res.ok) {
    throw new Error(`${s.url}: HTTP ${res.status}`);
  }
  const raw = Buffer.from(await res.arrayBuffer());
  const digest = sha256(raw);
  if (digest !== s.upstream_sha256) {
    drift = true;
    console.error(`${s.file}: upstream sha256 ${digest}, expected ${s.upstream_sha256}`);
    if (!process.env.UPDATE_UPSTREAM_SHA) {
      continue;
    }
  }
  let out = raw;
  if (s.groups) {
    const doc = JSON.parse(raw.toString("utf8"));
    doc.testGroups = doc.testGroups.filter(s.groups).map((g) => {
      for (const k of s.drop ?? []) {
        delete g[k];
      }
      return { ...g, tests: s.tests(g.tests, g) };
    });
    out = Buffer.from(JSON.stringify(doc) + "\n");
  }
  mkdirSync(join(HERE, dirname(s.file)), { recursive: true });
  writeFileSync(join(HERE, s.file), out);
  manifest.push({
    file: s.file,
    source: s.url,
    upstream_sha256: s.upstream_sha256,
    subset: s.subset,
    sha256: sha256(out),
    licence: s.licence.spdx,
    licence_note: s.licence.note,
  });
  console.log(`${s.file}: ${out.length} bytes`);
}
if (drift) {
  console.error("upstream changed; sources.json not rewritten");
  process.exit(1);
}

const doc = {
  _comment:
    "Test-only data for pollis-pq-kat (ships in no product). Written by refresh.mjs; tests/integrity.rs checks every file's sha256.",
  files: manifest,
};
writeFileSync(join(HERE, "sources.json"), JSON.stringify(doc, null, 2) + "\n");
console.log(`sources.json: ${manifest.length} files`);
