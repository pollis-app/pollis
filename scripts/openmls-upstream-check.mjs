#!/usr/bin/env node
// Compares Pollis's copies of OpenMLS crates and its openmls pin with upstream (#2307).
//
//   node scripts/openmls-upstream-check.mjs [--json <file>] [--offline]
//
// Report-only: prints a Markdown report (only a count with --summary-only, which CI uses) and exits 0
// when nothing needs a person, 2 when something does (a copy drifted from the upstream
// file it was taken from, upstream changed a copied crate since the pin, a security-looking
// upstream commit or a new openmls advisory, or a ciphersuite code-point change). Network
// trouble is reported as a warning, never as "all clear". Run monthly by
// .github/workflows/openmls-upstream.yml; never a merge gate.
//
// Node built-ins plus `git` (and `gh` for advisories, when present). No npm tree.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync, appendFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const UPSTREAM = "https://github.com/openmls/openmls";

// Each in-tree copy and the upstream directory it was taken from (#1846). The copies differ
// from upstream only by reviewed changes (dependency ports, the ML-DSA verifying-key cache,
// hedged ML-DSA signing #2321; each Cargo.toml says which); the baseline
// file records, per file, the hashes of the upstream and the local bytes that review covered.
// Any other difference (a local edit, or a file upstream changed at a new pin) is drift.
// patches/openmls-sqlite-storage is a stand-in, not a copy, so it is not listed.
// patches/openmls (#2337) is `openmls` at the pin plus upstream fix commits backported onto it:
// its Cargo.toml lists them, so upstream's later changes to that crate are not, by themselves,
// changes the copy missed (the security-looking ones are still reported unless it carries them).
export const COPIES = [
  { local: "patches/openmls-rust-crypto", upstream: "openmls_rust_crypto" },
  { local: "patches/openmls-basic-credential", upstream: "basic_credential" },
  { local: "patches/openmls", upstream: "openmls", backport: true },
];
// The copy whose Cargo.toml names the upstream commits and advisories it carries.
const BACKPORT_MANIFEST = "patches/openmls/Cargo.toml";
const BASELINE = "patches/openmls-upstream-baseline.json";

// The ciphersuite Pollis runs, under its provisional code point, and its name in the draft.
// draft-08 (November 2026) proposes 0x0020 for this exact suite; IANA has not assigned it.
export const PQ_SUITE = 0x0052;
export const PQ_SUITE_NAME = "MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44";
const IANA_CSV = "https://www.iana.org/assignments/mls/mls-ciphersuites.csv";
const DRAFT = "draft-ietf-mls-pq-ciphersuites";
const DRAFT_API = `https://datatracker.ietf.org/api/v1/doc/document/${DRAFT}/?format=json`;
// The draft revision this repo's suite was checked against (whitepaper §6.10).
export const KNOWN_DRAFT_REV = "08";

// Subjects worth a human look. Deliberately broad: a false positive costs a minute.
export const SECURITY_RE =
  /\b(merge commit from fork|recursion|unbounded|uniqueness|missing [a-z ]*check|secur\w*|vuln\w*|cve-\d|ghsa-|rustsec|advisor\w*|constant[- ]time|timing|side[- ]channel|overflow|out[- ]of[- ]bounds|panic|dos|denial|forg\w*|bypass|validat\w*|verif\w*|zeroiz\w*|leak\w*)\b/i;

// The rev every openmls crate is pinned to. Since #2337 `openmls` itself is patched to the
// in-tree copy, so the rev is read from its siblings (`openmls_traits`) when it has none.
export function pinnedRev(cargoToml) {
  const m =
    cargoToml.match(/^openmls\s*=\s*\{[^}]*rev\s*=\s*"([0-9a-f]{40})"/m) ??
    cargoToml.match(/^openmls_traits\s*=\s*\{[^}]*rev\s*=\s*"([0-9a-f]{40})"/m);
  if (!m) {
    throw new Error("no `openmls = { git = …, rev = … }` (or `openmls_traits`) pin in the workspace Cargo.toml");
  }
  return m[1];
}

// What the backport copy says it carries: the advisory IDs named in its manifest, and the
// upstream commits its recipe cherry-picks (plus each pick's `same-as:` main counterpart).
export function carriedFixes(manifest) {
  const commits = [...manifest.matchAll(/cherry-pick (?:-m 1 )?([0-9a-f]{7,40})|same-as: ([0-9a-f]{7,40})/g)].map(
    (m) => m[1] ?? m[2],
  );
  return {
    advisories: new Set(manifest.match(/GHSA(?:-[0-9a-z]{4}){3}/g) ?? []),
    commits: [...new Set(commits)],
  };
}

// Whether upstream commit `sha` (any abbreviation) is one the copy carries.
export function isCarried(sha, carried) {
  return carried.commits.some((c) => c.startsWith(sha) || sha.startsWith(c));
}

// The reason recorded for a security-looking upstream commit reviewed and deliberately not
// carried (the baseline's `reviewedCommits`, full sha -> one line), or undefined.
export function reviewedReason(sha, reviewedCommits) {
  const hit = Object.keys(reviewedCommits ?? {}).find((c) => c.startsWith(sha) || sha.startsWith(c));
  return hit === undefined ? undefined : reviewedCommits[hit];
}

// Compares one copy's files with upstream's at the pin against the reviewed baseline.
// `upstreamFiles` maps path -> bytes (as utf8 strings) at the pin, `localFiles` the same for the
// copy, `reviewed` path -> { upstream, local } sha256 hex. Returns drift descriptions.
export function copyDrift(upstreamFiles, localFiles, reviewed, sha256) {
  const drift = [];
  const paths = new Set([...Object.keys(upstreamFiles), ...Object.keys(localFiles)]);
  for (const f of [...paths].sort()) {
    const theirs = upstreamFiles[f];
    const ours = localFiles[f];
    if (ours === undefined) {
      if (f.startsWith("src/") || f === "Cargo.toml") {
        drift.push(`\`${f}\` exists upstream only`);
      }
      continue;
    }
    if (theirs === undefined) {
      // A file a backported commit added is reviewed as `upstream: null`.
      const r = reviewed[f];
      if (!r || r.upstream !== null || r.local !== sha256(ours)) {
        drift.push(`\`${f}\` exists in the copy only`);
      }
      continue;
    }
    if (theirs === ours) {
      continue;
    }
    const r = reviewed[f];
    if (!r || r.upstream !== sha256(theirs) || r.local !== sha256(ours)) {
      drift.push(`\`${f}\` differs from upstream beyond the reviewed port`);
    }
  }
  return drift;
}

// Advisories published after the pinned commit: the pin cannot contain their fixes unless they
// landed before publication, so each one needs a person to check.
export function advisoriesAfterPin(advisories, pinDate) {
  const pin = new Date(pinDate).getTime();
  return advisories.filter((a) => new Date(a.published_at).getTime() > pin);
}

export function isSecurityLooking(subject) {
  return SECURITY_RE.test(subject);
}

// IANA CSV rows: Value,Name,Recommended,Reference,...  Values are "0x0001" or ranges.
export function parseIanaSuites(csv) {
  const out = [];
  for (const line of csv.split(/\r?\n/).slice(1)) {
    const m = line.match(/^"?(0x[0-9A-Fa-f]{4})"?,"?([^,"]*)"?/);
    if (m) {
      out.push({ value: parseInt(m[1], 16), name: m[2] });
    }
  }
  return out;
}

function git(args, cwd) {
  return execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 64 * 1024 * 1024 });
}

function listFiles(dir, base = dir) {
  const out = [];
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) {
      out.push(...listFiles(p, base));
    } else {
      out.push(relative(base, p));
    }
  }
  return out.sort();
}

async function fetchText(url) {
  const res = await fetch(url, { headers: { "user-agent": "pollis-openmls-upstream-check" }, signal: AbortSignal.timeout(30000) });
  if (!res.ok) {
    throw new Error(`${url}: HTTP ${res.status}`);
  }
  return res.text();
}

async function main() {
  const args = process.argv.slice(2);
  const offline = args.includes("--offline");
  // After reviewing a copy's differences (a pin move, or a deliberate local port), record them.
  const updateBaseline = args.includes("--update-baseline");
  const sha256 = (t) => createHash("sha256").update(t).digest("hex");
  const baselinePath = join(REPO, BASELINE);
  const baseline = existsSync(baselinePath) ? JSON.parse(readFileSync(baselinePath, "utf8")) : { rev: "", copies: {} };
  const newBaseline = {
    about:
      "Reviewed differences between patches/openmls-* and upstream at the pinned rev (#2307). Regenerate with `node scripts/openmls-upstream-check.mjs --update-baseline` after reviewing them. `reviewedCommits` (hand-written, kept by --update-baseline) lists security-looking upstream commits reviewed and deliberately not carried by patches/openmls, each with its reason.",
    rev: "",
    copies: {},
    reviewedCommits: baseline.reviewedCommits ?? {},
  };
  const reviewedCommits = newBaseline.reviewedCommits;
  const jsonOut = args.includes("--json") ? args[args.indexOf("--json") + 1] : undefined;
  const report = [];
  const warnings = [];
  const action = [];

  const rev = pinnedRev(readFileSync(join(REPO, "Cargo.toml"), "utf8"));
  const carried = existsSync(join(REPO, BACKPORT_MANIFEST))
    ? carriedFixes(readFileSync(join(REPO, BACKPORT_MANIFEST), "utf8"))
    : { advisories: new Set(), commits: [] };
  newBaseline.rev = rev;
  report.push(`# openmls upstream check`, "", `Pinned openmls rev: \`${rev}\``, "");
  if (baseline.rev !== rev && !updateBaseline) {
    action.push(`the pin moved (baseline reviewed at ${baseline.rev || "none"}): review the copies against upstream at the new rev, then rerun with --update-baseline`);
  }

  const work = mkdtempSync(join(tmpdir(), "openmls-upstream-"));
  try {
    // Blobless clone: full history for `git log`, file contents fetched on demand.
    git(["clone", "--quiet", "--filter=blob:none", "--no-checkout", UPSTREAM, work]);
    const head = git(["rev-parse", "origin/HEAD"], work).trim();
    const pinDate = git(["show", "-s", "--format=%cI", rev], work).trim();
    const behind = git(["rev-list", "--count", `${rev}..${head}`], work).trim();
    report.push(`Upstream main: \`${head}\` (${behind} commits after the pin, which is dated ${pinDate})`, "");

    // 1. Each copy against upstream at the pin, against the reviewed baseline.
    report.push("## In-tree copies against upstream at the pin", "");
    for (const c of COPIES) {
      const localDir = join(REPO, c.local);
      if (!existsSync(localDir)) {
        action.push(`${c.local} is gone: remove it from COPIES in this script`);
        continue;
      }
      const upstreamFiles = {};
      for (const f of git(["ls-tree", "-r", "--name-only", rev, "--", c.upstream], work).split("\n").filter(Boolean)) {
        upstreamFiles[f.slice(c.upstream.length + 1)] = git(["show", `${rev}:${f}`], work);
      }
      const localFiles = {};
      for (const f of listFiles(localDir)) {
        localFiles[f] = readFileSync(join(localDir, f), "utf8");
      }
      const reviewed = {};
      for (const f of Object.keys(localFiles)) {
        if (upstreamFiles[f] === undefined) {
          reviewed[f] = { upstream: null, local: sha256(localFiles[f]) };
        } else if (upstreamFiles[f] !== localFiles[f]) {
          reviewed[f] = { upstream: sha256(upstreamFiles[f]), local: sha256(localFiles[f]) };
        }
      }
      newBaseline.copies[c.local] = reviewed;
      // The backport copy keeps upstream's README byte for byte; its Cargo.toml names the rev.
      const namedIn = c.backport ? "Cargo.toml" : "README.md";
      if (!(localFiles[namedIn] ?? "").includes(rev)) {
        action.push(`${c.local}/${namedIn} does not name the pinned rev ${rev}`);
      }
      const drift = updateBaseline ? [] : copyDrift(upstreamFiles, localFiles, baseline.copies?.[c.local] ?? {}, sha256);
      if (drift.length > 0) {
        action.push(`${c.local} vs upstream \`${c.upstream}\`: ${drift.join(", ")}`);
        report.push(`- **${c.local}**: ${drift.join(", ")}`);
      } else {
        const changed = Object.keys(reviewed);
        report.push(`- ${c.local}: upstream \`${c.upstream}\` at the pin plus the reviewed port (${changed.length ? changed.join(", ") : "no changes"})`);
      }
    }
    if (updateBaseline) {
      writeFileSync(baselinePath, JSON.stringify(newBaseline, null, 2) + "\n");
      report.push("", `Baseline written to ${BASELINE}.`);
    }
    report.push("");

    // 2. Upstream changes to the copied crates (and the pinned crates) since the pin.
    report.push("## Upstream commits since the pin that touch copied or pinned crates", "");
    const paths = [...COPIES.map((c) => c.upstream), "openmls", "traits", "memory_storage"];
    const log = git(["log", "--format=%h%x09%cs%x09%s", `${rev}..${head}`, "--", ...paths], work).split("\n").filter(Boolean);
    if (log.length === 0) {
      report.push("None.");
    }
    for (const line of log.slice(0, 200)) {
      const [sha, date, subject] = line.split("\t");
      const reason = reviewedReason(sha, reviewedCommits);
      const flag = isCarried(sha, carried)
        ? " (carried by patches/openmls)"
        : reason !== undefined
          ? ` (reviewed, not carried: ${reason})`
          : isSecurityLooking(subject)
            ? " **(security-looking)**"
            : "";
      report.push(`- \`${sha}\` ${date} ${subject}${flag}`);
    }
    const copied = COPIES.filter((c) => !c.backport).map((c) => c.upstream);
    const copiedTouched = git(["log", "--format=%h", `${rev}..${head}`, "--", ...copied], work).split("\n").filter(Boolean);
    if (copiedTouched.length > 0) {
      action.push(`${copiedTouched.length} upstream commit(s) changed a copied crate since the pin: review them for the copies`);
    }
    const secCount = log.filter((l) => {
      const [sha, , subject] = l.split("\t");
      return (
        isSecurityLooking(subject ?? "") && !isCarried(sha, carried) && reviewedReason(sha, reviewedCommits) === undefined
      );
    }).length;
    if (secCount > 0) {
      action.push(`${secCount} security-looking upstream commit(s) since the pin`);
    }
    report.push("");

    // 3. Published openmls advisories.
    report.push("## Published openmls security advisories", "");
    if (offline) {
      report.push("Skipped (--offline).");
    } else {
      try {
        const out = execFileSync("gh", ["api", "repos/openmls/openmls/security-advisories?state=published&per_page=100"], {
          encoding: "utf8",
          stdio: ["ignore", "pipe", "pipe"],
        });
        const advisories = JSON.parse(out);
        if (advisories.length === 0) {
          report.push("None published.");
        }
        const late = new Set(advisoriesAfterPin(advisories, pinDate).map((a) => a.ghsa_id));
        for (const a of advisories) {
          const after = late.has(a.ghsa_id) && !carried.advisories.has(a.ghsa_id);
          const note = carried.advisories.has(a.ghsa_id)
            ? " (fix carried by patches/openmls)"
            : after
              ? " **(published after the pin)**"
              : "";
          report.push(`- ${a.ghsa_id} (${a.published_at.slice(0, 10)}, ${a.severity}): ${a.summary}${note}`);
          if (after) {
            action.push(`openmls advisory ${a.ghsa_id} was published after the pinned rev: check whether the pin includes the fix`);
          }
        }
      } catch (e) {
        warnings.push(`could not list openmls advisories (${String(e.message).split("\n")[0]}); check ${UPSTREAM}/security/advisories by hand`);
      }
    }
    report.push("");

    // 4. Ciphersuite code points.
    report.push(`## Post-quantum ciphersuite code point (Pollis runs 0x${PQ_SUITE.toString(16).padStart(4, "0")})`, "");
    if (offline) {
      report.push("Skipped (--offline).");
    } else {
      try {
        const suites = parseIanaSuites(await fetchText(IANA_CSV));
        const registered = suites.filter((s) => s.name && !/unassigned|reserved|private/i.test(s.name));
        const ours = registered.find((s) => s.value === PQ_SUITE);
        const named = registered.find((s) => s.name === PQ_SUITE_NAME);
        const pq = registered.filter((s) => /ML-?KEM|X-?Wing|MLDSA|ML-DSA/i.test(s.name));
        report.push(`IANA MLS registry: ${registered.length} assigned suites; post-quantum ones: ${pq.map((s) => `0x${s.value.toString(16).padStart(4, "0")} ${s.name}`).join(", ") || "none"}.`);
        if (ours) {
          action.push(`0x0052 is now registered as ${ours.name}: check it is the suite Pollis runs (X-Wing + ML-DSA-44) before relying on it`);
        }
        if (named) {
          action.push(`IANA registered ${PQ_SUITE_NAME} as 0x${named.value.toString(16).padStart(4, "0")}: start the successor-group migration from 0x0052 to it (docs/pq-hybrid-mls-design.md, "Moving to a registered code point")`);
        } else if (pq.length > 0) {
          action.push("IANA lists post-quantum MLS suites: plan the successor-group migration to a registered code point (whitepaper §6.10)");
        }
      } catch (e) {
        warnings.push(`could not read the IANA MLS registry (${String(e.message).split("\n")[0]})`);
      }
      try {
        const doc = JSON.parse(await fetchText(DRAFT_API));
        report.push(`${DRAFT}: latest revision -${doc.rev} (an RFC number appears here once published: ${doc.rfc ?? "none"}).`);
        if (doc.rev !== KNOWN_DRAFT_REV) {
          action.push(`${DRAFT} moved to -${doc.rev} (checked against -${KNOWN_DRAFT_REV}): read the code-point section, then update KNOWN_DRAFT_REV`);
        }
      } catch (e) {
        warnings.push(`could not read ${DRAFT} from the datatracker (${String(e.message).split("\n")[0]})`);
      }
    }
    report.push("");
  } finally {
    rmSync(work, { recursive: true, force: true });
  }

  report.push("## Result", "");
  if (action.length === 0 && warnings.length === 0) {
    report.push("Nothing to do.");
  }
  for (const a of action) {
    report.push(`- ACTION: ${a}`);
  }
  for (const w of warnings) {
    report.push(`- WARNING: ${w}`);
  }
  // --summary-only (the scheduled workflow): the repo and its Actions logs are public, so CI prints
  // only how many items need a look, never which; a maintainer runs the script locally for the
  // report. The failed run is the notification.
  const text = args.includes("--summary-only")
    ? `openmls upstream check: ${action.length} item(s) need review, ${warnings.length} warning(s). ` +
      "Run `node scripts/openmls-upstream-check.mjs` locally for the report.\n"
    : report.join("\n") + "\n";
  process.stdout.write(text);
  if (process.env.GITHUB_STEP_SUMMARY) {
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, text);
  }
  if (jsonOut) {
    writeFileSync(jsonOut, JSON.stringify({ rev, action, warnings }, null, 2) + "\n");
  }
  process.exitCode = action.length > 0 || warnings.length > 0 ? 2 : 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((e) => {
    console.error(e.stack ?? String(e));
    process.exitCode = 1;
  });
}
