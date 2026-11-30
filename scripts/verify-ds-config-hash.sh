#!/usr/bin/env bash
# Post-deploy check (#2253): is the running DS using the non-secret vars this deploy bound?
#
#   scripts/verify-ds-config-hash.sh <dev|prod> <version-url>
#
# GET /version reports `config_hash`, a SHA-256 of the non-secret vars the DS process started with
# (pollis-delivery/src/config_hash.rs). The expected value is the same hash of the vars the Worker
# forwards from this checkout's wrangler config (scripts/check-ds-config-chain.py --config-hash).
# No secret is in either hash.
#
# A deploy can roll the image while the container keeps an older environment. The Worker compares
# the reported hash on the requests it handles and restarts a stale container
# (worker/container-env.ts), so this script's own requests trigger that restart. It retries until
# WINDOW_SECONDS and fails if the hashes still differ, so a deploy never reports success on an old
# environment. The window is 10 minutes, as for the SHA check: on dev, a deployed var change was
# answered with the old hash for ~280s before the restarted container reported the new one.
#
# EXPECTED_OVERRIDE replaces the expected hash, to show by hand that a mismatch is caught.
set -uo pipefail

ENVIRONMENT="${1:?usage: verify-ds-config-hash.sh <dev|prod> <version-url>}"
URL="${2:?usage: verify-ds-config-hash.sh <dev|prod> <version-url>}"
WINDOW_SECONDS="${WINDOW_SECONDS:-600}"
CURL_TIMEOUT_SECONDS="${CURL_TIMEOUT_SECONDS:-60}"
INTERVAL_SECONDS="${INTERVAL_SECONDS:-6}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
EXPECTED="$(python3 "$ROOT/scripts/check-ds-config-chain.py" --config-hash "$ENVIRONMENT")" || exit 1
EXPECTED="${EXPECTED_OVERRIDE:-$EXPECTED}"
echo "Deployed config hash ($ENVIRONMENT): $EXPECTED"

start=$SECONDS
got=""
while :; do
  got="$(curl -fsS -m "$CURL_TIMEOUT_SECONDS" "$URL" 2>/dev/null | jq -r '.config_hash // empty' 2>/dev/null || true)"
  elapsed=$((SECONDS - start))
  if [ "$got" = "$EXPECTED" ]; then
    echo "✓ the running DS reports config_hash=$got after ${elapsed}s: the deployed vars reached it."
    exit 0
  fi
  echo "[${elapsed}s] running config_hash=${got:-none}"
  if [ "$elapsed" -ge "$WINDOW_SECONDS" ]; then
    break
  fi
  sleep "$INTERVAL_SECONDS"
done

echo "::error::The running DS reports config_hash=${got:-none}, not the deployed $EXPECTED, after ${elapsed}s: the container is running with another environment and the Worker did not restart it. Rerun the deploy with force_restart=true."
exit 1
