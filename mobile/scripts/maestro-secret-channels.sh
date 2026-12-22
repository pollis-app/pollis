#!/usr/bin/env bash
# Secret channels (#2555) on ONE device plus a DS peer.
#
#   mobile/scripts/maestro-secret-channels.sh <device-id>
#
# The peer is `pollis-tui`'s `membership_peer` example in `admin` mode (a
# test-harness build that never ships): it creates a group with #General,
# invites the device's fresh account by email, waits for it to accept, invites a
# third account that stays pending, and makes the device an admin.
# Part 1 (two-client/secret-channels/1-create-add-leave.yaml) accepts, makes a
# secret channel, adds the peer from its member page and leaves it (the peer
# keeps it, so it is not deleted, and this account no longer sees it). Part 2
# (2-admin-count-delete.yaml), once the device is an admin, finds it in Group
# settings as "1 secret channel you're not in" and deletes it. Part 3
# (3-admin-roles.yaml, #294, #2581) makes a role with the peer in it, checks the
# composer's picker offers it, gives a secret channel to it (the peer is in
# through the role), takes the role off (the peer is out) and gives it back. Part 4
# (4-roles-on-people.yaml, #2580) reads the roles on the Members page and the
# peer's profile, changes the peer's roles there, revokes the pending invite
# (the peer then makes the phone a member again) and reads the role pages as a
# member, with no edit controls.
#
# Needs: a Release build on the device against a DS that carries the #2555
# endpoints (the dev DS once this branch is deployed there, else a local DS:
# .maestro/README.md, "Two-client flows"), .maestro/.env filled in, and
# POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler `dev_personal`
# when unset). POLLIS_DELIVERY_URL points the peer at the same DS as the build.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-secret-channels.sh <device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/secret-channels"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
# The device's id in the stamp, so runs on two devices at once never share an account.
STAMP="$(date +%Y%m%d%H%M%S)-$(printf '%s' "$DEVICE" | tr -cd 'A-Za-z0-9' | tail -c 6)"
PRIMARY_EMAIL="${BASE%@*}-sec-$STAMP@${BASE#*@}"
ADMIN_EMAIL="${BASE%@*}-secadmin-$STAMP@${BASE#*@}"
PENDING_EMAIL="${BASE%@*}-secpending-$STAMP@${BASE#*@}"
GROUP_NAME="Secret $STAMP"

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
# Part 4 (#2580): once the phone revokes the pending invite, the peer makes it a member again.
export POLLIS_PEER_DEMOTE_PHONE=1

echo "==> building the peer"
(cd "$REPO" && cargo build -q -p pollis-tui --example membership_peer)
PEER_BIN="${CARGO_TARGET_DIR:-$REPO/target}/debug/examples/membership_peer"
PEER_DIR="$(mktemp -d)"
PEER_OUT="$PEER_DIR/peer.out"
# Set SECRET_KEEP_LOGS=<dir> to keep the peer's output for a failed run.
trap 'kill "${PEER_PID:-}" 2>/dev/null || true; [ -n "${SECRET_KEEP_LOGS:-}" ] && cp "$PEER_DIR"/peer.* "$SECRET_KEEP_LOGS"/ 2>/dev/null; rm -rf "$PEER_DIR"' EXIT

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

# The peer invites this account (it stays pending) before it promotes the device.
echo "==> the pending invitee signs up"
POLLIS_DATA_DIR="$PEER_DIR/pending" "$PEER_BIN" signup "$PENDING_EMAIL" >/dev/null

echo "==> the group's creator signs up and creates \"$GROUP_NAME\""
POLLIS_DATA_DIR="$PEER_DIR/admin" "$PEER_BIN" admin "$ADMIN_EMAIL" "$PRIMARY_EMAIL" "$PENDING_EMAIL" \
  >"$PEER_OUT" 2>"$PEER_DIR/peer.err" &
PEER_PID=$!
await_peer PEER_HANDLE= 60
HANDLE="$(sed -n 's/^PEER_HANDLE=//p' "$PEER_OUT")"
echo "    creator handle: $HANDLE"

G=(-e GROUP_NAME="$GROUP_NAME" -e MAESTRO_PEER_HANDLE="$HANDLE")
# SECRET_SHOTS=<dir> keeps the screenshots (and Maestro's logs) there.
OUT_ARGS=()
if [ -n "${SECRET_SHOTS:-}" ]; then
  mkdir -p "$SECRET_SHOTS"
  OUT_ARGS=(--test-output-dir "$SECRET_SHOTS")
fi

echo "==> 1/2 device accepts, makes a secret channel, adds the peer, leaves"
maestro --device "$DEVICE" test ${OUT_ARGS[@]+"${OUT_ARGS[@]}"} "${ENV_ARGS[@]}" "${G[@]}" -e MAESTRO_EMAIL="$PRIMARY_EMAIL" \
  "$FLOWS/1-create-add-leave.yaml"

echo "==> the creator makes the device an admin"
await_peer PEER_PROMOTED 300

echo "==> 2/2 the admin sees the count and deletes the channel it is not in"
maestro --device "$DEVICE" test ${OUT_ARGS[@]+"${OUT_ARGS[@]}"} "${ENV_ARGS[@]}" "${G[@]}" "$FLOWS/2-admin-count-delete.yaml"

echo "==> 3/3 the admin's roles (#294) with the peer: the mention picker, the secret channel pickers"
maestro --device "$DEVICE" test ${OUT_ARGS[@]+"${OUT_ARGS[@]}"} "${ENV_ARGS[@]}" "${G[@]}" "$FLOWS/3-admin-roles.yaml"

echo "==> 4/4 roles on people (#2580): the Members page, a profile, and the member's read-only view"
maestro --device "$DEVICE" test ${OUT_ARGS[@]+"${OUT_ARGS[@]}"} "${ENV_ARGS[@]}" "${G[@]}" "$FLOWS/4-roles-on-people.yaml"
await_peer PEER_DEMOTED 60

echo "==> secret-channels passed"
