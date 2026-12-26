#!/usr/bin/env bash
# How fast a message reaches the chat UI (#1610), on ONE device plus a dev-DS peer.
#
#   mobile/scripts/maestro-live-message.sh <device-id>
#
# The peer is `pollis-tui`'s `live_message_peer` example (a test-harness build that never
# ships): it signs up a fresh account, accepts the DM the device opens with it, and then sends
# whenever a flow asks it over loopback HTTP (`.maestro/scripts/peer-send.js`), so each step
# sends and then waits on the screen with a tight timeout:
#   1. into the open conversation: on screen within 2 s of the DS having it;
#   2. while on the Direct list: opening the conversation shows it at once, no loading line;
#   3. after more than 30 s in the background: within 3 s of opening it on resume.
#
# Needs: a Release build against the dev DS on the device, .maestro/.env filled in, and
# POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler `dev_personal` when unset).
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

# shellcheck source=maestro-peer.sh
source "$(dirname "$0")/maestro-peer.sh"

echo "==> 1/2 a live message, and one opened from the list"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e PEER_PORT="$PORT" "$FLOWS/2-live.yaml"

echo "==> in the background for 35 s"
sleep 35

echo "==> 2/2 resume"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e PEER_PORT="$PORT" "$FLOWS/3-resume.yaml"
curl -fsS "http://127.0.0.1:$PORT/quit" >/dev/null || true
echo "==> live message passed"
