#!/usr/bin/env bash
# One channel kind (#2557) on ONE device plus a dev-DS peer.
#
#   mobile/scripts/maestro-former-voice.sh <device-id>
#
# The peer is `pollis-tui`'s `former_voice_peer` example (a test-harness build
# that never ships), standing in for a desktop: it creates a group with
# #General and a `lounge` channel made the way clients before #2557 made a
# voice channel, invites the device's fresh account by email and waits for it
# to accept, posts in `lounge`, then waits for the device's reply there. The
# device lists `lounge` as an ordinary text channel (mobile has no call UI),
# sees the desktop's message and replies. The peer must see the reply before
# it exits 0.
#
# Needs: a Release build against the dev DS on the device, .maestro/.env filled
# in, and POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler
# `dev_personal` when unset).
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-former-voice.sh <device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/former-voice"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)"
PRIMARY_EMAIL="${BASE%@*}-fv-$STAMP@${BASE#*@}"
PEER_EMAIL="${BASE%@*}-fvpeer-$STAMP@${BASE#*@}"
GROUP_NAME="One kind $STAMP"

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
(cd "$REPO" && cargo build -q -p pollis-tui --example former_voice_peer)
PEER_BIN="${CARGO_TARGET_DIR:-$REPO/target}/debug/examples/former_voice_peer"
PEER_DIR="$(mktemp -d)"
PEER_OUT="$PEER_DIR/peer.out"
# Set FORMER_VOICE_KEEP_LOGS=<dir> to keep the peer's output for a failed run.
trap 'kill "${PEER_PID:-}" 2>/dev/null || true; [ -n "${FORMER_VOICE_KEEP_LOGS:-}" ] && cp "$PEER_DIR"/peer.* "$FORMER_VOICE_KEEP_LOGS"/ 2>/dev/null; rm -rf "$PEER_DIR"' EXIT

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

echo "==> the desktop stand-in creates \"$GROUP_NAME\" with a former voice channel"
POLLIS_DATA_DIR="$PEER_DIR/peer" "$PEER_BIN" admin "$PEER_EMAIL" "$PRIMARY_EMAIL" \
  >"$PEER_OUT" 2>"$PEER_DIR/peer.err" &
PEER_PID=$!
await_peer PEER_CHANNEL_ID= 90
CHANNEL_ID="$(sed -n 's/^PEER_CHANNEL_ID=//p' "$PEER_OUT")"
echo "    former voice channel: $CHANNEL_ID"

echo "==> device lists it as a text channel, reads the desktop's message, replies"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e MAESTRO_EMAIL="$PRIMARY_EMAIL" \
  -e GROUP_NAME="$GROUP_NAME" -e CHANNEL_ID="$CHANNEL_ID" \
  "$FLOWS/1-former-voice-channel.yaml"

echo "==> the desktop stand-in sees the reply"
wait "$PEER_PID" || { cat "$PEER_DIR/peer.err" >&2; exit 1; }
PEER_PID=""
grep '^PEER_SAW_REPLY' "$PEER_OUT"
echo "==> former-voice passed"
