#!/usr/bin/env bash
# Exercise scripts/verify-ds-config-hash.sh (#2253) offline: `curl` is a stub that answers a
# scripted sequence of /version bodies (the last one repeats), so the window logic is tested
# without a deploy. The check must pass once the running hash matches the deployed one (after the
# Worker's restart), and must fail on a mismatch that never clears.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/bin"

# Prints the next body from $WORK/bodies (one per line; the last repeats). "DOWN" is a timeout.
cat > "$WORK/bin/curl" <<STUB
#!/usr/bin/env bash
echo "\$*" >> "$WORK/curl.log"
n=\$(cat "$WORK/n" 2>/dev/null || echo 0)
n=\$((n + 1))
echo "\$n" > "$WORK/n"
total=\$(wc -l < "$WORK/bodies")
line=\$(( n < total ? n : total ))
body=\$(sed -n "\${line}p" "$WORK/bodies")
if [ "\$body" = DOWN ]; then
  exit 28
fi
printf '%s' "\$body"
STUB
chmod +x "$WORK/bin/curl"
export PATH="$WORK/bin:$PATH"
export INTERVAL_SECONDS=0 CURL_TIMEOUT_SECONDS=1

DEPLOYED="$(python3 "$ROOT/scripts/check-ds-config-chain.py" --config-hash dev)"
[[ "$DEPLOYED" =~ ^[0-9a-f]{64}$ ]] || { echo "FAIL: --config-hash dev printed '$DEPLOYED'" >&2; exit 1; }
[ "$DEPLOYED" != "$(python3 "$ROOT/scripts/check-ds-config-chain.py" --config-hash prod)" ] ||
  { echo "FAIL: dev and prod bind different vars, so their hashes differ" >&2; exit 1; }

pass=0
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { pass=$((pass + 1)); echo "ok - $*"; }
body() { printf '{"service":"pollis-delivery","sha":"abc","config_hash":"%s"}' "$1"; }
# run <window-seconds> <bodies…>: the script's output in $WORK/out, its exit status echoed.
run() {
  local window="$1"
  shift
  printf '%s\n' "$@" > "$WORK/bodies"
  rm -f "$WORK/n" "$WORK/curl.log"
  local rc=0
  WINDOW_SECONDS="$window" "$ROOT/scripts/verify-ds-config-hash.sh" dev https://ds.test/version > "$WORK/out" 2>&1 || rc=$?
  echo "$rc"
}

[ "$(run 5 "$(body "$DEPLOYED")")" = 0 ] || fail "a matching hash passes: $(cat "$WORK/out")"
grep -q "https://ds.test/version" "$WORK/curl.log" || fail "it reads the given /version URL"
ok "a matching hash passes at once"

# The stale container reports the old hash until a request finds it, then the restart blocks.
[ "$(run 5 "$(body old)" "$(body old)" DOWN DOWN "$(body "$DEPLOYED")")" = 0 ] ||
  fail "a mismatch cleared by the restart passes: $(cat "$WORK/out")"
[ "$(wc -l < "$WORK/curl.log" | tr -d ' ')" = 5 ] || fail "it polled until the match"
ok "rides out the env restart (old hash, then timeouts, then the deployed hash)"

# Not vacuous: a persistent mismatch fails once the window has passed, and names the fix.
[ "$(run 2 "$(body old)")" = 1 ] || fail "a persistent mismatch must fail"
grep -q "force_restart=true" "$WORK/out" || fail "the failure names the remedy: $(cat "$WORK/out")"
ok "a persistent mismatch fails"

# A build that reports no hash (older than #2253) never passes for a match it cannot show.
[ "$(run 2 '{"service":"pollis-delivery","sha":"abc"}')" = 1 ] || fail "no reported hash must fail"
ok "no reported hash fails"

echo "verify-ds-config-hash.sh: $pass checks passed"
