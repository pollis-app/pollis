#!/usr/bin/env bash
# Regenerate website/rebuild-ledger.json — the durable public record of every
# release's independent-rebuild verdict (#877).
#
# Why this exists. `rebuild-verify.yml` genuinely rebuilds the Linux AppImage
# payload for a released tag from public source, with no Pollis secrets, and
# asserts the hash it gets against the public ML-DSA-44 binaries transparency
# log. That is the strongest reproducibility claim the project has — and until
# now its verdict went to a job log and a default-90-day CI artifact, with no
# page linking to it. After 90 days the evidence for "every release is rebuilt"
# was simply gone. This turns each verdict into a committed file the website
# renders and git history retains permanently.
#
# Why a script rather than a step inside rebuild-verify.yml. That workflow is
# deliberately a SEPARATE TRUST DOMAIN: it references no `secrets.*`, so a third
# party can fork it and run the identical check with no credentials from us (see
# its header). Giving it credentials to publish its own verdict would destroy
# the one property that makes its verdict worth reading. So the verdict is
# collected out-of-band, from the public Actions API, by this script.
#
# The ledger cannot silently rot: `rebuild-ledger.yml` runs this script after
# every rebuild-verify run and opens the PR (#1041), and `website-verify.yml`
# runs `--check` daily and fails while new runs are unpublished.
#
# TAG RESOLUTION, and why it is layered. A `workflow_run`-triggered run reports
# `headBranch: main` and a `headSha` that is main's tip, NOT the tag's commit —
# the tag lives only in `github.event.workflow_run.head_branch`, which the API
# does not expose on the triggered run. So:
#   1. `run-name:` in rebuild-verify.yml now puts the tag in the run title, so
#      every FUTURE run is resolved from `displayTitle` with no extra calls.
#   2. Older runs are resolved by grepping their job log, which is authoritative.
#   3. Logs expire (90 days), so a tag already recorded in the committed ledger
#      is reused and never re-fetched. The file is its own permanent memory —
#      which is the whole point of the exercise.
#
# Usage:
#   scripts/rebuild-ledger.sh              # rewrite website/rebuild-ledger.json
#   scripts/rebuild-ledger.sh --check      # exit 1 if it is out of date
#
# Requires: gh (authenticated), jq.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${REPO_ROOT}/website/rebuild-ledger.json"
WORKFLOW="rebuild-verify.yml"

# The commit that fixed the false-red bug (#939). Before it, this workflow could
# report "did not reproduce" for a release that was merely not yet published
# into the log: `pollis-verify release` exits 0 over an empty artifact set, so
# the wait loop broke on the first attempt and the rebuild was compared against
# nothing. Two release runs went red exactly that way (v1.9.4, v1.9.5) and both
# in fact reproduced byte-identically. The ledger carries the boundary so a
# reader is not left to assume every historical red was a real reproducibility
# failure — and so that nobody quietly deletes the reds instead.
FALSE_RED_FIX_COMMIT="8df524ba"
FALSE_RED_FIX_DATE="2026-08-16"

for tool in gh jq; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: $tool is required" >&2
    exit 127
  fi
done

# One API page of the newest 100 runs keeps this cheap enough for a daily cron.
# Runs older than that page are not lost: every run already in the committed
# ledger is carried over below, so the file only ever grows.
runs="$(gh run list --workflow="$WORKFLOW" --limit 100 \
  --json conclusion,createdAt,event,databaseId,displayTitle,headSha,headBranch 2>/dev/null)"

if [ -z "$runs" ] || [ "$runs" = "[]" ]; then
  echo "error: no runs returned for $WORKFLOW — is gh authenticated?" >&2
  exit 1
fi

prev='{"runs":[]}'
if [ -f "$OUT" ]; then
  prev="$(cat "$OUT")"
fi

resolved="[]"
while IFS=$'\t' read -r run_id created_at conclusion event head_sha head_branch title; do
  [ -n "$run_id" ] || continue

  # 0. Only runs of the workflow AS SHIPPED count as verdicts about a release.
  #
  #    A run on a feature branch is the workflow being BUILT, not a judgement on
  #    a release — but when it was dispatched against a real tag (which is how
  #    you test a reproducer at all) the tag resolves and it used to be published
  #    as that release's verdict. Fourteen such runs existed, thirteen of them
  #    red: nine from `fix/build-recipe-drift`, three from `diag/rebuild-artifact`
  #    and two from `feature/auto-verify-releases`, every one of them a red
  #    belonging to a workflow that was still being debugged, all of them
  #    attributed to v1.8.4. The existing "no tag means a development run"
  #    exclusion below only catches the ones where nothing resolved, which is the
  #    weaker half of the same rule.
  #
  #    Tag-triggered runs report the tag as the branch (`v1.9.3`), and
  #    `workflow_run`/`workflow_dispatch` runs from the default branch report
  #    `main`, so those two shapes are the whole of the legitimate set.
  case "$head_branch" in
    main|v[0-9]*) ;;
    *) continue ;;
  esac

  # 1. Already in the committed ledger — trust it and never re-fetch. This is
  #    what keeps verdicts readable long after their logs have expired.
  tag="$(printf '%s' "$prev" | jq -r --arg id "$run_id" \
    '(.runs // []) | map(select(.run_id == $id)) | .[0].tag // ""')"

  # 2. The run title (populated by `run-name:` from #877 onward).
  if [ -z "$tag" ]; then
    tag="$(printf '%s' "$title" | grep -oE 'v[0-9]+\.[0-9]+\.[0-9]+' | head -1 || true)"
  fi

  # 3. The job log, while it still exists.
  if [ -z "$tag" ] && [ "$conclusion" != "skipped" ]; then
    tag="$(gh run view "$run_id" --log 2>/dev/null \
      | grep -oE 'tag v[0-9]+\.[0-9]+\.[0-9]+' | head -1 \
      | grep -oE 'v[0-9]+\.[0-9]+\.[0-9]+' || true)"
  fi

  # 4. `headSha` -> tag, via git. This is the ONLY resolution that works for a
  #    SKIPPED run, which has no log at all — and skipped runs are the ones that
  #    matter most to record honestly, because a skipped run means a release was
  #    never rebuild-verified even though the workflow "ran after" it. Leaving
  #    them out would turn "runs after every release" into an unearned claim.
  #    Unreliable in general (headSha is main's tip for a workflow_run, which
  #    coincides with the tag commit only when the release tagged main's tip),
  #    hence last.
  if [ -z "$tag" ]; then
    tag="$(git -C "$REPO_ROOT" tag --points-at "$head_sha" 2>/dev/null \
      | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | head -1 || true)"
  fi

  # No tag means this was a development run on a feature branch — the workflow
  # being built, not a verdict about a release. Publishing those as failures
  # would badly misrepresent the record, so they are excluded.
  [ -n "$tag" ] || continue

  resolved="$(printf '%s' "$resolved" | jq \
    --arg tag "$tag" \
    --arg conclusion "$conclusion" \
    --arg created_at "$created_at" \
    --arg event "$event" \
    --arg run_id "$run_id" \
    --arg runs_base "${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-pollis-app/pollis}/actions/runs/" \
    '. += [{
       tag: $tag,
       conclusion: $conclusion,
       created_at: $created_at,
       event: $event,
       run_id: $run_id,
       run_url: ($runs_base + $run_id)
     }]')"
done < <(printf '%s' "$runs" | jq -r '.[] | [
  (.databaseId|tostring), .createdAt, .conclusion, .event, .headSha,
  (.headBranch // ""), (.displayTitle // "")
] | @tsv')

# Per-run classification of the pre-fix reds, established by reading the run
# logs rather than inferred from the date. "Before the fix" is necessary but not
# sufficient to call a red false — v1.9.3 was red before the fix AND genuinely
# produced different bytes. Publishing a blanket "reds before this date may be
# false" would quietly launder a real finding, so each one is classified
# individually and the evidence is recorded next to it.
#
# Three classes, because two were not enough (#944):
#   false_red          the run never performed the comparison (the #939 wait-loop
#                      bug, or — v1.8.4's two push runs — a workflow file GitHub
#                      could not even parse, so no job ran at all); the build in
#                      fact reproduced byte-identically.
#   environment_drift  the comparison was performed and the bytes differed, but
#                      the rebuild did not run in the environment the release
#                      recorded, so the divergence is not attributable to the
#                      source. Still red — inconclusive is not a pass.
#   real               the bytes differed with the environment held constant.
#                      The accusation. No run currently carries this class, and
#                      that fact should be checked, not assumed.
CLASSIFIED='{
  "43117782803": {
    "class": "false_red",
    "evidence": "No comparison was performed: the rebuild was never attempted. v1.19.9'"'"'s release run went red in attest-and-log during the 2026-11-11 ubuntu.com DNS outage, so its leaves were only written by the attest-release.yml backfill at 16:57 UTC, after that day'"'"'s 14:42 transparency-publish. This dispatch found v1.19.9 absent from the binaries tree and stopped at verify-log-inclusion, as designed. After a manual transparency-publish (43124687727) put it in the tree, run 43126114035 rebuilt the Linux AppImage and reproduced the logged payload."
  },
  "33119829575": {
    "class": "environment_drift",
    "evidence": "The workflow'"'"'s own #944 verdict, confirmed by hand — and the strongest drift case yet: ZERO member files differ. v1.10.4'"'"'s release (33117720048 build-linux) built on ubuntu22@20260824.273.3; this rebuild landed on the older ubuntu22@20260817.266.1 (mixed pool during GitHub'"'"'s gradual image roll), same helper image ubuntu24@20260823.283.1 on both. Logged payload a3260af3…, rebuilt d43b090e… — but the unpacked AppImage diff by origin reports 0 differing vendored host libraries AND 0 differing files built from Pollis source: every byte of content is identical, and the only divergence is a handful of bytes in the squashfs container itself (offsets 932112, 107124192–95), i.e. the packaging tool between the two ubuntu22 images, not the code. The rebuild is internally deterministic: rerun 2026-08-27 22:26 reproduced d43b090e… byte-for-byte again on the same 20260817 image. Reruns cannot currently converge because the pool no longer hands out the release'"'"'s 20260824 image alongside; the moment one does, this row can be upgraded to byte-for-byte the way v1.10.0'"'"'s was."
  },
  "31335810940": {
    "class": "false_red",
    "evidence": "No comparison was ever performed — no job even started. v1.8.4 tags 8cbce1e3, the very commit that introduced rebuild-verify.yml, and that first version of the file was unparseable by GitHub: the run has zero jobs (the Actions API reports total_count 0) and its name fell back to the raw workflow path .github/workflows/rebuild-verify.yml, which is also why gh run view finds no log. This run fired for the push of main at 21:02:50; a sibling (31335833629) fired 32 seconds later for the tag push. #798 (5595d409) repaired the unparseable workflow that night. Nothing was built and nothing was compared, so the red says nothing about the shipped bytes — and v1.8.4 in fact reproduces: run 31361471279 later rebuilt the Linux AppImage payload byte-for-byte (1a4213a1…) on the same runner image the release built on."
  },
  "31335833629": {
    "class": "false_red",
    "evidence": "Same parse failure as 31335810940, from the same push of 8cbce1e3 — this is the run created at 21:03:22, the same second as the tag-triggered desktop-release run for v1.8.4 (31335834158). Zero jobs, run name fell back to the workflow path, no log exists, no build or comparison ever happened. Fixed by #798 (5595d409); v1.8.4 was subsequently proven to reproduce byte-identically (run 31361471279, payload 1a4213a1…)."
  },
  "31356925574": {
    "class": "environment_drift",
    "evidence": "Recipe drift, not image drift — and not a finding against the shipped binary. The comparison was real: logged AppImage payload 1a4213a1…, rebuilt a5ee8d5e…, and the release (31335834158 build-linux) and this rebuild both ran on ubuntu22@20260720.234.2, so the runner image is ruled out. What differed is the build recipe: the log records LOG_DB_TOKEN empty in the build env, while the release baked that token into usr/bin/pollis — cause (5) of the v1.8.4 diagnosis in docs/reproducible-builds-residuals.md, whose recipe vars were being stood up that very morning. The diff matches exactly: the only differing file in the unpacked AppImage was usr/bin/pollis itself, with .text 64 bytes (0x40) smaller and every later section shifted — the documented signature of one absent baked constant (the 105,674,021 differing bytes are compression smear across the squashfs). Proven, not merely argued: run 31361471279, 84 minutes later — same tag, same workflow commit 5595d409, same ubuntu22@20260720.234.2 image, recipe var now populated — reproduced 1a4213a1… byte-for-byte. The source was never in question; the rebuild ran with an incomplete build environment. #987 has since removed LOG_DB_TOKEN from the client entirely."
  },
  "31753766171": {
    "class": "environment_drift",
    "evidence": "Explained by #944, and not a finding against the shipped binary. The tag was published and the log verified (found: true), and the AppImage genuinely differed: logged 07bccca8…, rebuilt a6767a4c…. The cause is that the two builds ran on different CI machine images — the release on ubuntu22@20260810.260.1, the rebuild 36 minutes later on ubuntu22@20260720.234.2, because GitHub rolls a re-imaged ubuntu-22.04 label out gradually. (Both read from the two runs'"'"' own logs; this tag'"'"'s leaf predates #939 and records runner_image \"unknown\", which is why the workflow could not tell at the time.) An AppImage vendors the app'"'"'s system libraries off the build machine, and seven differed in real code — libgssapi_krb5, libk5crypto, libkrb5, libkrb5support, libsqlite3, libsystemd, libudev — with changed .text sizes and shifted symbol addresses, not merely new build ids. The 105,863,272 differing bytes are compression smear across a squashfs, not the size of the change. The only difference in anything built from Pollis source was the ORDER of the twelve CSP content hashes inside usr/bin/pollis: the same twelve values, permuted, because tauri-codegen emits them in filesystem readdir order. That the twelve digests are identical is itself proof the frontend bundle reproduced byte-for-byte. Nothing indicates the shipped binary differs from the tagged source. Proven, not merely argued: re-running the identical rebuild on 2026-08-17 landed on ubuntu22@20260810.260.1 — the exact image the release built on — and reproduced 07bccca8… byte-for-byte (run 32036282718). Same source, same tag, one variable changed, and the bytes match. Full write-up: docs/reproducible-builds-residuals.md §6 and §6a."
  },
  "31866040326": {
    "class": "false_red",
    "evidence": "The tag was not yet in the binaries tree (found: false) and 0 bytes differed. v1.9.4 reproduced byte-identically; the red was the wait-loop bug."
  },
  "31903478733": {
    "class": "false_red",
    "evidence": "The tag was not yet in the binaries tree (found: false) and 0 bytes differed. v1.9.5 reproduced byte-identically; the red was the wait-loop bug."
  },
  "33783789041": {
    "class": "environment_drift",
    "evidence": "v1.11.1, and the narrowest drift on record — the workflow classified it itself while it ran and printed \"verdict: environment_drift\". Logged payload b0c238ce…, rebuilt 66293998…; the release (desktop-release build-linux) ran on ubuntu22@20260824.273.3, this rebuild twenty-two hours later on ubuntu22@20260831.284.1 — a re-imaged ubuntu-22.04 label, rolled out gradually as always — with the identical helper image ubuntu24@20260831.293.1 on both. The run’s own split by origin settles it: \"vendored host libraries (usr/lib/, copied off the runner by linuxdeploy): 4\" and \"everything else (built from Pollis source): 0\", printing \"ONLY vendored host libraries differ. Nothing built from Pollis source\". The four are libblkid.so.1, libbz2.so.1.0, libmount.so.1 and libp11-kit.so.0 — util-linux, bzip2 and p11-kit as shipped by the two images, none of them produced by this repository. Not one byte built from Pollis source differed: unlike v1.9.3 (§6a) the CSP hash order inside usr/bin/pollis is identical too, so the frontend bundle and the Rust binary both reproduced exactly. The 83,943,733 differing bytes are compression smear across a squashfs, not the size of the change. Still red, because an inconclusive rebuild is not a passing one, and a rerun can only converge once the pool hands out the release’s 20260824 image again. Full write-up: docs/reproducible-builds-residuals.md §6."
  },
  "32276578948": {
    "class": "environment_drift",
    "evidence": "v1.9.9, and the cleanest example of §6 yet — unlike v1.9.3 this one needed no diagnosis, because the post-#944 workflow classified it itself while it ran. It recorded: logged payload 6e76b988…, rebuilt c4f06c33…, release on ubuntu22@20260810.260.1+helper:ubuntu24@20260810.271.1, rebuild on ubuntu22@20260817.266.1+helper:ubuntu24@20260810.271.1 — a re-imaged ubuntu-22.04 label a week later — and printed \"verdict: environment_drift\". The run'"'"'s own vendored/Pollis-built split is the part that settles it: \"vendored host libraries (usr/lib/, copied off the runner by linuxdeploy): 1\" and \"ONLY vendored host libraries differ. Nothing built from Pollis source\". The single differing library is libpng16, and the ELF diff shows shifted symbol addresses (png_set_cHRM 0x1ef20 → 0x1eec0, png_write_rows 0x27560 → 0x27500) — a genuinely different upstream build of libpng vendored off a different image, not a rebuilt Pollis artifact. Nothing built from Pollis source differed at all, so this is a strictly narrower drift than v1.9.3, which also permuted the CSP hash order inside usr/bin/pollis (§6a). Still red, because an inconclusive rebuild is not a passing one. Full write-up: docs/reproducible-builds-residuals.md §6."
  },
  "38802259837": {
    "class": "environment_drift",
    "evidence": "v1.17.1, runner-image drift, and proven by its twin. The release (38798677042 build-linux) built on ubuntu22@20261004.315.1; this rebuild landed on ubuntu22@20261012.322.1, same helper image ubuntu24@20261012.334.1 on both. Logged payload 7c0789d0…, rebuilt aab3cf5b…. The unpacked AppImage diff by origin reports exactly 2 differing vendored host libraries, usr/lib/libpng16.so.16 and usr/lib/libxml2.so.2, both with grown .text sections (0x28509→0x28689 and 0x151b7b→0x151ccb), the signature of patched libpng/libxml2 packages in the newer image, and 0 differing files built from Pollis source, so usr/bin/pollis reproduced. The 43,381,682 differing bytes are compression smear across the squashfs. The mirror case confirms it: v1.17.2'"'"'s first rebuild (38851554692) hit the same two images the other way round and differed in the same two libraries only; its rerun landed on the release'"'"'s 20261012 image and reproduced a81f6058… byte-for-byte. Same source, one variable, matching bytes. v1.17.1'"'"'s own rerun cannot converge while the pool no longer hands out 20261004. Not a finding against the shipped binary."
  },
  "41690570875": {
    "class": "environment_drift",
    "evidence": "v1.18.3, runner-image drift, classified by the workflow itself (\"verdict: environment_drift\") and since proven by a rerun. The release (41679376236 build-linux) built on ubuntu22@20261101.347.1; this rebuild landed seventy minutes later on the older ubuntu22@20261026.341.1 (the re-imaged ubuntu-22.04 label rolled out gradually), same helper image ubuntu24@20261026.354.1 on both. Logged payload a6087ede…, rebuilt b4dd645e…. The run split the diff by origin: \"vendored host libraries (usr/lib/, copied off the runner by linuxdeploy): 2\" and \"everything else (built from Pollis source): 0\" — libbrotlicommon.so.1 and libbrotlidec.so.1 from the two images (libbrotlicommon .text 0x701a vs 0x6f9a), so usr/bin/pollis reproduced. The 83,455,572 differing bytes are compression smear across the squashfs. Proven: rerun 42082219385 (2026-11-05) landed on the release image ubuntu22@20261101.347.1 and reproduced a6087ede… byte-for-byte, verdict reproduced. Same source, one variable changed, matching bytes. Not a finding against the shipped binary."
  },
  "44438636881": {
    "class": "environment_drift",
    "evidence": "v1.19.18, runner-image drift, classified by the workflow itself (\"verdict: environment_drift\" in the Assert reproduced hash step of rebuild-linux), and the same shape as v1.10.4: zero member files differ. Log inclusion verified (verify-log-inclusion green), so the comparison was real. The release built on ubuntu22@20261111.360.2+helper:ubuntu24@20261111.127.1; this rebuild ran on ubuntu22@20261116.365.1+helper:ubuntu24@20261111.370.1. Logged payload 104d8fe9…, rebuilt 7c9136c8…. Both AppImages are exactly 111,630,840 bytes and only 2,394 bytes differ, in two clusters: 16 bytes at offsets 932097–932112 (the same squashfs header region as v1.10.4) and a run from offset 111606976 in the trailing squashfs tables. The unpacked AppImage diff by origin reports 0 differing vendored host libraries and 0 differing files built from Pollis source, so every file in the bundle, usr/bin/pollis included, is byte-identical; only the squashfs container written by the packaging tool on the two images differs. The rebuild is internally deterministic: rerun attempt 2 (job 135994162262, 2026-11-20) landed on the same ubuntu22@20261116.365.1 image and reproduced 7c9136c8… byte-for-byte with the identical 2,394-byte, 0-file diff. It cannot converge until the pool hands out the release image 20261111.360.2 again. Not a finding against the shipped binary."
  },
  "47381466187": {
    "class": "environment_drift",
    "evidence": "v1.19.25, recipe drift with the runner image held constant: the release (47372368458 build-linux) and this rebuild both ran on ubuntu22@20261129.378.1+helper:ubuntu24@20261129.29.1, and the workflow printed did_not_reproduce. Logged payload a43f1808…, rebuilt 716d491e…. The only differing file in the unpacked AppImage is usr/bin/pollis: .text is 0x22ad520 in the rebuild against 0x22ad4e0 shipped (64 bytes larger), every later section shifted by 0x40, .rodata the same size, .comment identical, and every vendored library identical. Cause: v1.19.25 added POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY (#2308) to the option_env! recipe before that value was provisioned. desktop-release.yml exports each recipe value unconditionally, so the release build saw it as an empty string and option_env! baked Some(\"\"), which folds the runtime fallback away; rebuild-verify.yml skipped empty values, so the rebuild compiled the None branch, which keeps a std::env::var lookup. The disassembly shows exactly that: only the rebuilt binary carries the 34-byte name POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY in the config env-name table and one extra lookup in the inlined config loader (lea of that name, length 0x22, call into env::var), with the register allocation around it reshuffled; the shipped binary has neither. The rebuild is internally deterministic: diagnostic rerun 47470922015 produced 716d491e… byte-for-byte again. Proven, not merely argued: run 47470997881 (2026-12-04), same tag and image, with the recipe exporting the empty value as the release does (#2378), reproduced a43f1808… byte-for-byte. The source was never in question; the rebuild ran with a different build environment."
  }
}'

jq -n \
  --arg generated "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg fix_commit "$FALSE_RED_FIX_COMMIT" \
  --arg fix_date "$FALSE_RED_FIX_DATE" \
  --argjson classified "$CLASSIFIED" \
  --argjson resolved "$resolved" \
  --argjson prev "$prev" '
  {
    generated_at: $generated,
    workflow: "rebuild-verify.yml",
    false_red_fix: { commit: $fix_commit, date: $fix_date },
    runs: (
      ($resolved | map(.run_id)) as $fetched
      # The ledger is the durable record: a run the API page no longer returns
      # keeps the row it was published with.
      | $resolved + (($prev.runs // [])
          | map(select(.run_id as $id | $fetched | index($id) | not))
          | map(del(.classification, .evidence)))
      | map(. + (($classified[.run_id] // {}) | {classification: .class, evidence: .evidence}))
      | sort_by(.created_at) | reverse
    )
  }' > "${OUT}.tmp"

if [ "${1:-}" = "--check" ]; then
  if [ ! -f "$OUT" ]; then
    echo "::error::website/rebuild-ledger.json does not exist. Run scripts/rebuild-ledger.sh" >&2
    rm -f "${OUT}.tmp"
    exit 1
  fi
  # Compare on content only. Including the regenerated timestamp would fail the
  # check on every run for no reason, and a check that always fails gets muted.
  a="$(jq -S 'del(.generated_at)' "$OUT")"
  b="$(jq -S 'del(.generated_at)' "${OUT}.tmp")"
  rm -f "${OUT}.tmp"
  if [ "$a" != "$b" ]; then
    echo "::error::website/rebuild-ledger.json is out of date — rebuild-verify has run" >&2
    echo "::error::  since it was last published, so /assurance is under-reporting" >&2
    echo "::error::  the record." >&2
    # Which of the two reasons it is decides who has to do what, and getting it
    # wrong costs days: this check told us for a week to "merge the open PR"
    # while `gh pr create` had been failing and no PR existed at all (#1041).
    # So look, rather than assume the happy path.
    pr="$(gh pr list --head bot/rebuild-ledger --base main --state open \
      --json number --jq '.[0].number // empty' 2>/dev/null || true)"
    if [ -n "$pr" ]; then
      echo "::error::  The bot PR is open: merge #${pr}." >&2
    else
      echo "::error::  NO bot/rebuild-ledger PR is open. Either rebuild-ledger.yml has" >&2
      echo "::error::  not run since, or it ran and could not open one — check its last" >&2
      echo "::error::  run. 'GitHub Actions is not permitted to create or approve pull" >&2
      echo "::error::  requests' means Settings -> Actions -> General -> Workflow" >&2
      echo "::error::  permissions -> 'Allow GitHub Actions to create and approve pull" >&2
      echo "::error::  requests' is off and must be on." >&2
      echo "::error::  Or run scripts/rebuild-ledger.sh yourself and commit the result." >&2
    fi
    exit 1
  fi
  echo "rebuild ledger is up to date."
  exit 0
fi

mv "${OUT}.tmp" "$OUT"
echo "wrote $OUT ($(jq '.runs | length' "$OUT") release runs)"
