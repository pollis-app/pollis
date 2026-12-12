#!/usr/bin/env bash
# Moving a group from Discord (#1180) on ONE device plus a dev-DS peer.
#
#   mobile/scripts/maestro-discord-move.sh <device-id> [ipad]
#
# The peer is `pollis-tui`'s `discord_move_peer` example (a test-harness build that never ships).
# It signs up, creates a group, seeds a live move from a Discord server with imported messages
# from Alice, Bob and Carol, invites the device's fresh account by email, pins a Discord-proof
# invite link. The dev relay (TEST_SIGNIN only) stands in for Discord's sign-in page for that
# server: its buttons sign a real attestation, with the dev claim key, for the claiming device's
# own nonce, as Alice, Bob (a Discord admin) or Carol. It prints:
#   PEER_ID= PEER_HANDLE= SERVER_NAME= INVITE_TOKEN= ALICE_ID= BOB_ID= CAROL_ID=
#   ALICE_TEXT= BOB_TEXT=   then, once the device's account exists and is invited,
#   TEST_SIGNIN_ALICE= TEST_SIGNIN_BOB= TEST_SIGNIN_CAROL= PEER_READY, then stays online (as a member
#   it wraps the ingest ring at the epoch the device joins at) until this script stops it
# The flows, `.maestro/two-client/discord-move/`:
#   1-prompt    accept; the Connect Discord prompt; the pinned invite's landing; the sheet, closed
#   2-claim     Connect Discord, "Sign in as Bob (admin)" in the sheet; the claim lands, admin;
#               Connected accounts lists the group
#   3-labels    "from Discord" / "not on Pollis" on rows; the sheet's "Brought in from Discord"
#   4-assign    the member list's unclaimed authors; assign Carol to the peer; unassign
#   5-progress  Bring in history's progress card; the Finish and Remove everything sheets
#
# Needs: a Release build against the dev DS on the device, .maestro/.env filled in, and
# POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler `dev_personal` when unset).
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-discord-move.sh <device-id> [ipad]}"
IPAD="${2:-}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/discord-move"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
[ "$IPAD" = "ipad" ] && ENV_ARGS+=(-e IPAD=1)
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)"
PRIMARY_EMAIL="${BASE%@*}-dmv-$STAMP@${BASE#*@}"
PEER_EMAIL="${BASE%@*}-dmvpeer-$STAMP@${BASE#*@}"
GROUP_NAME="Moved $STAMP"

if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"
export POLLIS_DELIVERY_URL="${POLLIS_DELIVERY_URL:-https://api-dev.pollis.com}"
export R2_S3_ENDPOINT="${R2_S3_ENDPOINT:-https://unused.invalid}"
export R2_PUBLIC_URL="${R2_PUBLIC_URL:-https://unused.invalid}"
export LIVEKIT_URL="${LIVEKIT_URL:-wss://unused.invalid}"
export POLLIS_GROUP_NAME="$GROUP_NAME"

echo "==> building the peer"
(cd "$REPO" && cargo build -q -p pollis-tui --example discord_move_peer)
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO/target}"
PEER_BIN="$TARGET_DIR/debug/examples/discord_move_peer"
PEER_DIR="$(mktemp -d)"
PEER_OUT="$PEER_DIR/peer.out"
trap 'kill "${PEER_PID:-}" 2>/dev/null || true; [ -n "${MOVE_KEEP_LOGS:-}" ] && cp "$PEER_DIR"/peer.* "$MOVE_KEEP_LOGS"/ 2>/dev/null; rm -rf "$PEER_DIR"' EXIT

await_peer() {
  for _ in $(seq 1 "$2"); do
    grep -q "^$1" "$PEER_OUT" 2>/dev/null && return 0
    # The peer exits once it has printed everything; only an exit before the line is a failure.
    kill -0 "$PEER_PID" 2>/dev/null || { grep -q "^$1" "$PEER_OUT" && return 0; cat "$PEER_DIR/peer.err" >&2; exit 1; }
    sleep 1
  done
  echo "peer never printed $1" >&2
  cat "$PEER_DIR/peer.err" >&2
  exit 1
}
val() { sed -n "s/^$1=//p" "$PEER_OUT" | head -1; }

echo "==> the peer signs up, creates \"$GROUP_NAME\" and seeds a moved server"
POLLIS_DATA_DIR="$PEER_DIR/peer" "$PEER_BIN" "$PEER_EMAIL" "$PRIMARY_EMAIL" \
  >"$PEER_OUT" 2>"$PEER_DIR/peer.err" &
PEER_PID=$!
# The move runs through the dev relay (copying, then live) before the texts are printed.
await_peer BOB_TEXT= 900

VARS=(-e GROUP_NAME="$GROUP_NAME" -e MAESTRO_PEER_HANDLE="$(val PEER_HANDLE)" -e PEER_ID="$(val PEER_ID)")
for key in SERVER_NAME INVITE_TOKEN ALICE_ID BOB_ID CAROL_ID ALICE_TEXT BOB_TEXT; do
  VARS+=(-e "$key=$(val "$key")")
done

run() {
  echo "==> $1"
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${VARS[@]}" "${@:2}"
}

# Part 1 signs the device up; the peer invites it once the account exists, then prints the rest.
run "1/5 accept; the prompt, the pinned invite's landing, the sign-in sheet" \
  -e MAESTRO_EMAIL="$PRIMARY_EMAIL" "$FLOWS/1-prompt.yaml"
await_peer PEER_READY 120
for key in TEST_SIGNIN_ALICE TEST_SIGNIN_BOB TEST_SIGNIN_CAROL; do
  VARS+=(-e "$key=$(val "$key")")
done
run "2/5 Connect Discord through the test sign-in; the claim lands" "$FLOWS/2-claim.yaml"
run "3/5 labels" "$FLOWS/3-labels.yaml"
run "4/5 the member list and assign" "$FLOWS/4-assign.yaml"
run "5/5 the progress card" "$FLOWS/5-progress.yaml"

kill "$PEER_PID" 2>/dev/null || true
PEER_PID=""
echo "==> discord move passed"
