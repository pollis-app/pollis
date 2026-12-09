#!/usr/bin/env bash
# A contact verified on the account's other device is verified on this phone too (#2482), on ONE
# device plus two dev-DS peers.
#
#   mobile/scripts/maestro-cross-device-verification.sh <device-id>
#
# The peers are `pollis-tui`'s `cross_read_peer` example (a test-harness build that never ships),
# the same ones `maestro-cross-device-unread.sh` uses:
#   * `owner` signs up an account as its FIRST device and prints the recovery key; part 1 enrolls
#     the device under test into that account with it;
#   * `sender` (another account) opens a DM with the account.
# Then:
#   2. the phone opens the DM: no shield;
#   3. the owner device marks the sender verified -> its sealed push makes the DS nudge the phone,
#      whose open chat gains the shield, and the safety number reads Verified;
#   4. the owner device removes the verification -> the open safety number drops to "Mark
#      verified" and the shield goes; the phone goes to the background;
#   5. the owner device verifies the sender again while the phone is away -> back in the
#      foreground, the shield is there.
#
# Needs: a Release build against the dev DS on the device, .maestro/.env filled in, and
# POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler `dev_personal` when unset). The DS
# must carry #2482 (`/v1/verifications/*` and the `verifications_changed` nudge).
# POLLIS_PEER_TARGET overrides the peers' cargo target dir.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-cross-device-verification.sh <device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/cross-device-verification"
ENROLL="$HERE/.maestro/two-client/cross-device-unread/1-enroll.yaml"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_RECOVERY_KEY=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)"
OWNER_EMAIL="${BASE%@*}-xverify-$STAMP@${BASE#*@}"
SENDER_EMAIL="${BASE%@*}-xverifypeer-$STAMP@${BASE#*@}"

if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"
export POLLIS_DELIVERY_URL="${POLLIS_DELIVERY_URL:-https://api-dev.pollis.com}"
export R2_S3_ENDPOINT="${R2_S3_ENDPOINT:-https://unused.invalid}"
export R2_PUBLIC_URL="${R2_PUBLIC_URL:-https://unused.invalid}"
export LIVEKIT_URL="${LIVEKIT_URL:-wss://unused.invalid}"

TARGET="${POLLIS_PEER_TARGET:-$REPO/target}"
echo "==> building the peers"
(cd "$REPO" && CARGO_TARGET_DIR="$TARGET" cargo build -q -p pollis-tui --example cross_read_peer)
PEER_BIN="$TARGET/debug/examples/cross_read_peer"
PEER_DIR="$(mktemp -d)"
OWNER_OUT="$PEER_DIR/owner.out"
SENDER_OUT="$PEER_DIR/sender.out"
export CROSS_READ_SIGNAL_DIR="$PEER_DIR/signals"
mkdir -p "$CROSS_READ_SIGNAL_DIR"
trap 'kill "${OWNER_PID:-}" "${SENDER_PID:-}" 2>/dev/null || true; rm -rf "$PEER_DIR"' EXIT

await_line() {
  local out="$1" pid="$2" err="$3" want="$4" secs="$5"
  for _ in $(seq 1 "$secs"); do
    grep -q "^$want" "$out" 2>/dev/null && return 0
    kill -0 "$pid" 2>/dev/null || { cat "$err" >&2; exit 1; }
    sleep 1
  done
  echo "peer never printed $want" >&2
  cat "$err" >&2
  exit 1
}
owner_says() { await_line "$OWNER_OUT" "$OWNER_PID" "$PEER_DIR/owner.err" "$1" "$2"; }
sender_says() { await_line "$SENDER_OUT" "$SENDER_PID" "$PEER_DIR/sender.err" "$1" "$2"; }
# The owner reads the contact to (un)verify from the signal file.
decide() { echo "$SENDER_ID" > "$CROSS_READ_SIGNAL_DIR/$1"; }
run_flow() {
  local flow="$1"
  shift
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "$@" "$flow"
}

echo "==> owner peer signs up as the account's first device"
POLLIS_DATA_DIR="$PEER_DIR/owner" "$PEER_BIN" owner "$OWNER_EMAIL" >"$OWNER_OUT" 2>"$PEER_DIR/owner.err" &
OWNER_PID=$!
owner_says PEER_USER_ID= 90
KEY="$(sed -n 's/^PEER_RECOVERY_KEY=//p' "$OWNER_OUT")"
OWNER_ID="$(sed -n 's/^PEER_USER_ID=//p' "$OWNER_OUT")"

echo "==> 1/5 device joins the account with the recovery key"
run_flow "$ENROLL" -e MAESTRO_EMAIL="$OWNER_EMAIL" -e MAESTRO_RECOVERY_KEY="$KEY"
owner_says PEER_SAW_PHONE= 120

echo "==> sender opens a DM with the account; the owner device accepts"
POLLIS_DATA_DIR="$PEER_DIR/sender" "$PEER_BIN" sender "$SENDER_EMAIL" "$OWNER_ID" \
  >"$SENDER_OUT" 2>"$PEER_DIR/sender.err" &
SENDER_PID=$!
sender_says PEER_SENDER_READY 120
HANDLE="$(sed -n 's/^PEER_SENDER_HANDLE=//p' "$SENDER_OUT")"
SENDER_ID="$(sed -n 's/^PEER_SENDER_ID=//p' "$SENDER_OUT")"
owner_says PEER_ACCEPTED 300

echo "==> 2/5 device opens the DM: no shield"
run_flow "$FLOWS/2-open-dm.yaml" -e MAESTRO_PEER_HANDLE="$HANDLE"

echo "==> 3/5 the owner device verifies the sender: the phone follows on the nudge"
decide verify-1
owner_says PEER_VERIFIED_1 120
run_flow "$FLOWS/3-verified-elsewhere.yaml"

echo "==> 4/5 the owner device removes the verification: the later decision wins"
decide unverify-1
owner_says PEER_UNVERIFIED_1 120
run_flow "$FLOWS/4-unverified-elsewhere.yaml"

echo "==> 5/5 verified again while the phone is in the background: shown on return"
decide verify-2
owner_says PEER_VERIFIED_2 120
run_flow "$FLOWS/5-resume.yaml"
echo "==> cross-device-verification passed"
