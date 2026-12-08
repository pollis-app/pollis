#!/usr/bin/env bash
# Forwarded messages (#1180) on ONE device plus a dev-DS peer.
#
#   mobile/scripts/maestro-discord-forwarded.sh <device-id>
#
# The peer is `pollis-tui`'s `discord_forward_peer` example (a test-harness
# build that never ships). It signs up, creates a group, invites the device's
# fresh account by email, waits for it to accept, then plays a Discord bridge:
# one message of its own, then five forwarded through
# `send_message_with_origin` (Alice twice, Bob, the "GitHub" Discord bot, Carol
# replying to Alice). It prints each forwarded message's id, which the flow uses
# to check the run grouping. Part 1, `.maestro/flows/discord-forwarded.yaml`,
# accepts and checks the rows name the Discord authors with the Discord tag;
# part 2, `two-client/discord-forwarded/2-sheet.yaml`, the grouping by id, the
# long-press sheet and the reply bar; part 3, `3-claim.yaml`, claiming (#2465).
#
# Needs: a Release build against the dev DS on the device, .maestro/.env filled
# in, and POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler
# `dev_personal` when unset).
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-discord-forwarded.sh <device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/discord-forwarded"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)"
PRIMARY_EMAIL="${BASE%@*}-dfw-$STAMP@${BASE#*@}"
PEER_EMAIL="${BASE%@*}-dfwpeer-$STAMP@${BASE#*@}"
GROUP_NAME="Discord $STAMP"

# The dev gate key (#1242). Unset is fine while the gate is in `report` mode.
if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"
export POLLIS_DELIVERY_URL="${POLLIS_DELIVERY_URL:-https://api-dev.pollis.com}"
# The peer only sends text; these must be set but are never contacted.
export R2_S3_ENDPOINT="${R2_S3_ENDPOINT:-https://unused.invalid}"
export R2_PUBLIC_URL="${R2_PUBLIC_URL:-https://unused.invalid}"
export LIVEKIT_URL="${LIVEKIT_URL:-wss://unused.invalid}"
export POLLIS_GROUP_NAME="$GROUP_NAME"

echo "==> building the peer"
(cd "$REPO" && cargo build -q -p pollis-tui --example discord_forward_peer)
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO/target}"
PEER_BIN="$TARGET_DIR/debug/examples/discord_forward_peer"
PEER_DIR="$(mktemp -d)"
PEER_OUT="$PEER_DIR/peer.out"
# Set FORWARDED_KEEP_LOGS=<dir> to keep the peer's output for a failed run.
trap 'kill "${PEER_PID:-}" 2>/dev/null || true; [ -n "${FORWARDED_KEEP_LOGS:-}" ] && cp "$PEER_DIR"/peer.* "$FORWARDED_KEEP_LOGS"/ 2>/dev/null; rm -rf "$PEER_DIR"' EXIT

# Wait (up to $2 seconds) for a line the peer prints; fail if it dies first.
await_peer() {
  for _ in $(seq 1 "$2"); do
    grep -q "^$1" "$PEER_OUT" 2>/dev/null && return 0
    kill -0 "$PEER_PID" 2>/dev/null || { cat "$PEER_DIR/peer.err" >&2; exit 1; }
    sleep 1
  done
  echo "peer never printed $1" >&2
  cat "$PEER_DIR/peer.err" >&2
  exit 1
}

echo "==> the peer signs up and creates \"$GROUP_NAME\""
POLLIS_DATA_DIR="$PEER_DIR/peer" "$PEER_BIN" "$PEER_EMAIL" "$PRIMARY_EMAIL" \
  >"$PEER_OUT" 2>"$PEER_DIR/peer.err" &
PEER_PID=$!
await_peer PEER_ID= 60
HANDLE="$(sed -n 's/^PEER_HANDLE=//p' "$PEER_OUT")"
echo "    peer handle: $HANDLE"

echo "==> 1/3 device accepts; the peer forwards once it sees the join"
# Part 1 waits for the forwarded messages itself, so it may start before PEER_READY.
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e MAESTRO_EMAIL="$PRIMARY_EMAIL" \
  -e GROUP_NAME="$GROUP_NAME" -e MAESTRO_PEER_HANDLE="$HANDLE" "$HERE/.maestro/flows/discord-forwarded.yaml"
await_peer PEER_READY 300
grep -E '^(A1|A2|B1|GH|C1)_ID=' "$PEER_OUT"

IDS=()
for key in A1_ID A2_ID B1_ID GH_ID C1_ID; do
  IDS+=(-e "$key=$(sed -n "s/^$key=//p" "$PEER_OUT")")
done

echo "==> 2/3 run grouping, the long-press sheet and the reply bar"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e GROUP_NAME="$GROUP_NAME" \
  -e MAESTRO_PEER_HANDLE="$HANDLE" "${IDS[@]}" "$FLOWS/2-sheet.yaml"

echo "==> 3/3 claiming (#2465): the entry point, the claims page, waiting and a cancelled sign-in"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e GROUP_NAME="$GROUP_NAME" \
  -e MAESTRO_PEER_HANDLE="$HANDLE" "$FLOWS/3-claim.yaml"

wait "$PEER_PID" || { cat "$PEER_DIR/peer.err" >&2; exit 1; }
PEER_PID=""
echo "==> forwarded messages passed"
