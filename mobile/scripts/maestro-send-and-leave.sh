#!/usr/bin/env bash
# A message sent just before leaving the app arrives without reopening it. ANDROID ONLY.
#
#   mobile/scripts/maestro-send-and-leave.sh <emulator-id>
#
# Run it after changing sending, networking or the Android services. Each case sends with the
# link down and leaves, then asks a dev-DS peer whether the message came:
#   1. Data Saver on, the link returns while the send is still retrying: the foreground service
#      keeps the network open (SendKeeper);
#   2. the process is killed before the link returns: the job sends it (SendJobService).
# Same needs as maestro-live-message.sh.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"
# shellcheck source=maestro-peer.sh
source "$(dirname "$0")/maestro-peer.sh"
FLOWS="$HERE/.maestro/two-client/send-and-leave"
APP="$POLLIS_ANDROID_APP_ID"
SH=(adb -s "$DEVICE" shell)
SSID="$("${SH[@]}" cmd netpolicy list wifi-networks | head -1 | cut -d';' -f1)"

restore() {
  "${SH[@]}" cmd connectivity airplane-mode disable || true
  "${SH[@]}" cmd netpolicy set restrict-background false || true
  "${SH[@]}" "cmd netpolicy set metered-network $SSID undefined" || true
}
trap 'restore; kill "${PEER_PID:-}" 2>/dev/null || true; rm -rf "$PEER_DIR"' EXIT

flow() {
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e TEXT="$2" "$FLOWS/$1.yaml"
}
# The peer holds $1 of our messages (it waits up to 30 s), or fail.
arrived() {
  curl -fsS "http://127.0.0.1:$PORT/read?expect=$1" >/dev/null || { echo "message $1 never arrived" >&2; exit 1; }
}
leave_offline() {
  "${SH[@]}" cmd connectivity airplane-mode enable
  sleep 3
  flow 1-send-and-leave "$1"
}

arrived 1
echo "==> 1/2 Data Saver, the link returns mid-send"
# This command exits 255 even when it worked, so read the setting back.
"${SH[@]}" "cmd netpolicy set metered-network $SSID true" || true
"${SH[@]}" cmd netpolicy list wifi-networks | grep "^$SSID;true" >/dev/null || { echo "could not meter $SSID" >&2; exit 1; }
"${SH[@]}" cmd netpolicy set restrict-background true
leave_offline "left while sending"
"${SH[@]}" cmd connectivity airplane-mode disable
arrived 2
restore
flow 2-reopen "left while sending"

echo "==> 2/2 the process is killed before the link returns"
leave_offline "closed while sending"
# The hold ends once the send's own retries are spent; only then may Android kill the process.
sleep 40
"${SH[@]}" am kill "$APP"
sleep 2
if "${SH[@]}" pidof "$APP" >/dev/null; then echo "the app was not killed" >&2; exit 1; fi
"${SH[@]}" cmd connectivity airplane-mode disable
arrived 3
flow 2-reopen "closed while sending"
curl -fsS "http://127.0.0.1:$PORT/quit" >/dev/null || true
echo "==> send and leave passed"
