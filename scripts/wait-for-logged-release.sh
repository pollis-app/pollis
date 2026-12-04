#!/usr/bin/env bash
#
# wait-for-logged-release.sh — block until a release's updater artifacts are in the
# PUBLISHED binaries transparency log, or give up (#2315).
#
# The desktop app installs an update only when the downloaded file is a logged
# artifact of that release (pollis-core `verify_update_artifact`, fail-closed). So
# the update manifests (`update-*.json`) must not point at a release before the
# log does: a client offered it early would refuse it. desktop-release.yml runs
# this between attest-and-log (which dispatches the tree rebuild) and publishing
# the manifests.
#
# Usage: wait-for-logged-release.sh <tag> <file>...
#   Each <file> is an updater artifact exactly as the manifests will serve it.
#   Succeeds when the log's report for <tag> verifies (found, chain_valid) and
#   lists every file's sha256 as an included, non-`exe` artifact.
#
# Env: VERIFY_BASE (default https://verify.pollis.com; any curl URL, file:// in
#      tests), WAIT_SECONDS (default 5400), POLL_SECONDS (default 60).
#
# The client re-verifies everything itself against its pinned ML-DSA key; this
# gate only decides WHEN the manifests go out, so reading the log's own
# precomputed report is enough here.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=scripts/lib/payload-hash.sh
. "$here/lib/payload-hash.sh"

tag="${1:?usage: wait-for-logged-release.sh <tag> <file>...}"
shift
[ "$#" -gt 0 ] || { echo "::error::wait-for-logged-release: no updater artifacts given"; exit 1; }

base="${VERIFY_BASE:-https://verify.pollis.com}"
wait_s="${WAIT_SECONDS:-5400}"
poll_s="${POLL_SECONDS:-60}"

want=()
for f in "$@"; do
  [ -f "$f" ] || { echo "::error::wait-for-logged-release: no such artifact: $f"; exit 1; }
  want+=("$(sha_file "$f")  $(basename "$f")")
done

# logged_report_covers <report.json> <sha>... — 0 when the report verifies and
# lists every sha as an included, non-exe artifact; prints what is missing.
logged_report_covers() {
  local report="$1"; shift
  if ! jq -e '.found == true and .chain_valid == true' "$report" >/dev/null 2>&1; then
    echo "  not yet: the log does not list ${tag} as a verified release"
    return 1
  fi
  local sha missing=0
  for sha in "$@"; do
    if ! jq -e --arg s "$sha" \
         'any(.artifacts[]; .included == true and .layer != "exe" and .artifact_sha256 == $s)' \
         "$report" >/dev/null 2>&1; then
      echo "  not yet: ${sha:0:12}… is not among ${tag}'s logged artifacts"
      missing=1
    fi
  done
  return "$missing"
}

shas=()
for w in "${want[@]}"; do
  shas+=("${w%%  *}")
  echo "waiting for ${w#*  } (${w:0:12}…) in ${tag}'s log entry"
done

report="$(mktemp)"
trap 'rm -f "$report"' EXIT
deadline=$(( $(date +%s) + wait_s ))
while :; do
  if curl -fsSL --max-time 30 "${base%/}/verify/release/${tag}" -o "$report" 2>/dev/null \
     && logged_report_covers "$report" "${shas[@]}"; then
    echo "every updater artifact of ${tag} is in the published binaries log"
    exit 0
  fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    echo "::error::${tag}'s updater artifacts are not in the published binaries log after ${wait_s}s."
    echo "::error::  The update manifests were NOT published, so no desktop client is offered"
    echo "::error::  ${tag} yet (it would refuse an unlogged update). Fix attest-and-log or"
    echo "::error::  transparency-publish, then re-run this workflow's failed jobs."
    exit 1
  fi
  sleep "$poll_s"
done
