#!/usr/bin/env bash
#
# test-wait-for-logged-release.sh — the gate that holds back the desktop update
# manifests until the release is in the published binaries log (#2315).
#
# A release offered to clients before it is logged is refused by every client
# (fail-closed), so both directions matter: a logged release passes, and each way
# of not being logged yet holds the manifests back. No network: the "log" is a
# file:// directory.
#
# Run: ./scripts/test-wait-for-logged-release.sh
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
. "$here/lib/payload-hash.sh"

pass=0; fail=0
ok()   { pass=$((pass+1)); echo "  ok   — $1"; }
bad()  { fail=$((fail+1)); echo "  FAIL — $1"; }
check() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (expected '$3', got '$2')"; fi; }

if ! command -v jq >/dev/null 2>&1; then
  echo "  skip — jq not installed"
  exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

mkdir -p "$work/files" "$work/log/verify/release"
echo "mac updater" > "$work/files/Pollis.app.tar.gz"
echo "win installer" > "$work/files/Pollis_9.9.9_x64-setup.exe"
mac="$(sha_file "$work/files/Pollis.app.tar.gz")"
win="$(sha_file "$work/files/Pollis_9.9.9_x64-setup.exe")"

# report <found> <chain_valid> <artifact-json>...
report() {
  local found="$1" valid="$2"; shift 2
  local arts; arts="$(printf '%s\n' "$@" | jq -s '.')"
  jq -n --argjson f "$found" --argjson v "$valid" --argjson a "$arts" \
    '{release_tag:"v9.9.9", found:$f, chain_valid:$v, artifacts:$a}' \
    > "$work/log/verify/release/v9.9.9"
}
art() { jq -n --arg s "$1" --arg l "$2" --argjson i "$3" '{artifact_sha256:$s, layer:$l, included:$i}'; }

gate() {
  VERIFY_BASE="file://$work/log" WAIT_SECONDS=0 POLL_SECONDS=0 \
    "$here/wait-for-logged-release.sh" v9.9.9 \
    "$work/files/Pollis.app.tar.gz" "$work/files/Pollis_9.9.9_x64-setup.exe" >"$work/out" 2>&1
}

report true true "$(art "$mac" signed true)" "$(art "$win" signed true)"
gate; check "passes when every updater artifact is logged" "$?" "0"

report true true "$(art "$win" signed true)"
gate; check "holds back when one artifact is missing" "$?" "1"
grep -q "${mac:0:12}" "$work/out" && ok "names the missing artifact" || bad "missing artifact not named: $(cat "$work/out")"
grep -q "NOT published" "$work/out" && ok "says the manifests were held back" || bad "unclear: $(cat "$work/out")"

report true true "$(art "$mac" exe true)" "$(art "$win" signed true)"
gate; check "an exe leaf does not count" "$?" "1"

report true true "$(art "$mac" signed false)" "$(art "$win" signed true)"
gate; check "an entry without an inclusion proof does not count" "$?" "1"

report true false "$(art "$mac" signed true)" "$(art "$win" signed true)"
gate; check "holds back when the log does not verify" "$?" "1"

report false true
gate; check "holds back when the release is not in the log" "$?" "1"

rm -f "$work/log/verify/release/v9.9.9"
gate; check "holds back when the log has no report yet" "$?" "1"

VERIFY_BASE="file://$work/log" WAIT_SECONDS=0 "$here/wait-for-logged-release.sh" v9.9.9 "$work/files/nope" >/dev/null 2>&1
check "refuses a missing artifact file" "$?" "1"

echo
echo "passed: $pass   failed: $fail"
[ "$fail" -eq 0 ] || exit 1
