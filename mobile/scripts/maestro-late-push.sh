#!/usr/bin/env bash
# A message push that arrives after its message was read stays quiet (#2536), on ONE device plus
# two dev-DS peers; an unread one still shows. Real pushes.
#
#   [LATE_WAIT=620] mobile/scripts/maestro-late-push.sh <device-id>
#
# The peers are `pollis-tui`'s `cross_read_peer` example (as maestro-cross-device-unread.sh):
# `owner` is the account's first device, `sender` another account writing to it. The phone
# enrolls into the owner's account, opens the DM once (notification permission) and goes to the
# background. Then:
#   1. unread: the sender writes twice -> one normal notification with both (Android: posted,
#      rich; iOS: the extension's fetch shows them); the second push finds both already shown
#      (`covered`) -> nothing more posted (Android), quiet (iOS), never a second "New message";
#      the owner device reads them -> it clears;
#   2. (Android) read elsewhere, late: the phone's push connection is cut (Play services is
#      firewalled both ways), the sender writes, the owner device reads it,
#      then the connection comes back and the held push arrives -> nothing is posted;
#   3. (Android) read here, late: the connection is cut, the sender writes, the phone opens the DM
#      (stores and reads it) and goes back to the background; after LATE_WAIT seconds (past the
#      core's 10-minute fallback, so the fetch finds nothing new) the push arrives -> the fetch
#      answers `dismissed` with no items and nothing is posted. Before #2536 this was the
#      generic "New message".
#
# Needs a Release build of #2536 against a dev DS carrying the fetch's `dismissed` flag (#2537),
# .maestro/.env filled in, POLLIS_DEV_ACCESS_KEY (read from Doppler `dev_personal` when unset).
# Android: an emulator with Google Play services and `adb root` (a google_apis image). iOS: a
# simulator that receives real APNs pushes (Apple silicon), booted. iOS runs part 1 only: a
# simulator's pushes cannot be held back (one sent to a shut-down simulator is dropped, not
# delivered at boot), so the late cases are Android's; plugins/notification-service/harness
# covers the extension's side of them.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-late-push.sh <device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
UNREAD_FLOWS="$HERE/.maestro/two-client/cross-device-unread"
FLOWS="$HERE/.maestro/two-client/late-push"
APP=com.pollis.mobile
LATE_WAIT="${LATE_WAIT:-620}"
ANDROID=1
if [[ "$DEVICE" =~ ^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}$ ]]; then
  ANDROID=0
fi

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_RECOVERY_KEY=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)-$$"
OWNER_EMAIL="${BASE%@*}-late-$STAMP@${BASE#*@}"
SENDER_EMAIL="${BASE%@*}-latepeer-$STAMP@${BASE#*@}"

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

GMS_UID=""
CUT=0
# Android only. Play services' FCM connection is cut both ways: its uid cannot send, and nothing
# comes in from FCM's ports, so data already flowing on the open connection stops too (an OUTPUT
# rule alone lets it in). Never force-stop Play services: a stopped package stays down until
# something starts it, and FCM never reconnects. Restoring toggles airplane mode so it
# reconnects at once instead of on its own backoff.
FCM_IN=(-p tcp --sport 5228:5230 -j DROP)
restore_push() {
  [ "$CUT" = 1 ] || return 0
  for t in iptables ip6tables; do
    while adb -s "$DEVICE" shell "$t -D OUTPUT -m owner --uid-owner $GMS_UID -j REJECT" 2>/dev/null; do :; done
    while adb -s "$DEVICE" shell "$t -D INPUT ${FCM_IN[*]}" 2>/dev/null; do :; done
  done
  adb -s "$DEVICE" shell cmd connectivity airplane-mode enable
  sleep 3
  adb -s "$DEVICE" shell cmd connectivity airplane-mode disable
  CUT=0
}
cut_push() {
  for t in iptables ip6tables; do
    adb -s "$DEVICE" shell "$t -I OUTPUT -m owner --uid-owner $GMS_UID -j REJECT"
    adb -s "$DEVICE" shell "$t -I INPUT ${FCM_IN[*]}"
  done
  CUT=1
  sleep 3
}
cleanup() {
  restore_push || true
  kill "${OWNER_PID:-}" "${SENDER_PID:-}" 2>/dev/null || true
  rm -rf "$PEER_DIR"
}
trap cleanup EXIT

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
signal() { touch "$CROSS_READ_SIGNAL_DIR/$1"; }
run_flow() {
  local flow="$1"
  shift
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "$@" "$flow"
}

# Android: the app's notifications, without Android's own group summary.
tray_count() {
  adb -s "$DEVICE" shell dumpsys notification --noredact \
    | grep "NotificationRecord(.*pkg=$APP" | grep -vc GROUP_SUMMARY || true
}
await_tray() {
  for _ in $(seq 1 "$2"); do
    [ "$(tray_count)" -eq "$1" ] && return 0
    sleep 1
  done
  echo "tray holds $(tray_count) notification(s), expected $1" >&2
  exit 1
}
# Android: the rich-push handler's outcome lines (content-free) since the last `logcat -c`.
outcomes() {
  adb -s "$DEVICE" logcat -d -s PollisRichPush:I | grep "posting " || true
}
# Wait for the first push to reach the handler, let the rest of a burst land, print them, and
# require one line naming `want`; with `only`, every line must (nothing else was posted).
await_outcome() {
  local want="$1" secs="$2" only="${3:-}"
  for _ in $(seq 1 "$secs"); do
    if [ -n "$(outcomes)" ]; then
      sleep 10
      outcomes | sed 's/^/    /'
      outcomes | grep -qF "posting $want" || { echo "expected 'posting $want'" >&2; exit 1; }
      if [ -n "$only" ] && outcomes | grep -vqF "posting $want"; then
        echo "expected only 'posting $want'" >&2
        exit 1
      fi
      return 0
    fi
    sleep 1
  done
  echo "no push reached the handler in ${secs}s" >&2
  exit 1
}
# iOS: the notification extension's outcome lines since $1 (content-free).
nse_lines() {
  xcrun simctl spawn "$DEVICE" log show --info --style compact --start "$1" \
    --predicate 'subsystem == "com.pollis.ios.NotificationService"' 2>/dev/null \
    | grep -E "fetch (ok|failed)|generic text" || true
}
await_nse() {
  local since="$1" want="$2" secs="$3"
  for _ in $(seq 1 "$secs"); do
    if nse_lines "$since" | grep -q "fetch "; then
      # A burst is one push per message: let the rest land too.
      sleep 10
      nse_lines "$since" | sed 's/^/    /'
      nse_lines "$since" | grep -qE "$want" && return 0
      echo "expected the extension to log /$want/" >&2
      exit 1
    fi
    sleep 1
  done
  echo "no push reached the extension in ${secs}s" >&2
  exit 1
}
to_background() {
  if [ "$ANDROID" = 1 ]; then
    adb -s "$DEVICE" shell input keyevent KEYCODE_HOME
  else
    xcrun simctl launch "$DEVICE" com.apple.Preferences >/dev/null
  fi
}
now_ios() { date '+%Y-%m-%d %H:%M:%S'; }

if [ "$ANDROID" = 1 ]; then
  adb -s "$DEVICE" root >/dev/null
  adb -s "$DEVICE" wait-for-device
  GMS_UID="$(adb -s "$DEVICE" shell pm list packages -U com.google.android.gms | sed -n 's/^package:com\.google\.android\.gms uid:\([0-9]*\).*/\1/p' | head -1)"
  [ -n "$GMS_UID" ] || { echo "no Play services on $DEVICE" >&2; exit 1; }
fi

echo "==> owner peer signs up as the account's first device"
POLLIS_DATA_DIR="$PEER_DIR/owner" "$PEER_BIN" owner "$OWNER_EMAIL" >"$OWNER_OUT" 2>"$PEER_DIR/owner.err" &
OWNER_PID=$!
owner_says PEER_USER_ID= 90
KEY="$(sed -n 's/^PEER_RECOVERY_KEY=//p' "$OWNER_OUT")"
OWNER_ID="$(sed -n 's/^PEER_USER_ID=//p' "$OWNER_OUT")"

echo "==> the phone joins the account with the recovery key"
run_flow "$UNREAD_FLOWS/1-enroll.yaml" -e MAESTRO_EMAIL="$OWNER_EMAIL" -e MAESTRO_RECOVERY_KEY="$KEY"
owner_says PEER_SAW_PHONE= 120

echo "==> the sender opens a DM with the account; the owner device accepts"
POLLIS_DATA_DIR="$PEER_DIR/sender" "$PEER_BIN" sender "$SENDER_EMAIL" "$OWNER_ID" \
  >"$SENDER_OUT" 2>"$PEER_DIR/sender.err" &
SENDER_PID=$!
sender_says PEER_SENDER_READY 120
HANDLE="$(sed -n 's/^PEER_SENDER_HANDLE=//p' "$SENDER_OUT")"
owner_says PEER_ACCEPTED 300
run_flow "$UNREAD_FLOWS/2-open-dm.yaml" -e MAESTRO_PEER_HANDLE="$HANDLE"
to_background
sleep 5

echo "==> 1 unread: the sender writes twice, one normal notification shows both"
[ "$ANDROID" = 1 ] && adb -s "$DEVICE" logcat -c
SINCE="$(now_ios)"
signal go-1
sender_says PEER_SENT_1 120
# The second push of the burst finds both already shown by the first fetch: `covered`, so
# nothing more is posted (Android) or it lands quiet (iOS), never a second "New message".
if [ "$ANDROID" = 1 ]; then
  await_outcome rich 120
  if outcomes | grep -v "posting rich" | grep -vq "covered"; then
    echo "the burst's second push was not answered covered and silent" >&2
    exit 1
  fi
  [ "$(tray_count)" -ge 1 ] || { echo "the unread messages were not posted" >&2; exit 1; }
else
  await_nse "$SINCE" "fetch ok mode=full items=[1-9]" 120
  if nse_lines "$SINCE" | grep -q "generic text, quiet=false"; then
    echo "the burst's second push showed the ordinary generic banner" >&2
    exit 1
  fi
fi
signal read-1
owner_says PEER_READ_1 120
[ "$ANDROID" = 1 ] && await_tray 0 60

if [ "$ANDROID" = 0 ]; then
  echo "==> late-push passed (iOS: part 1)"
  exit 0
fi

echo "==> 2 read on the other device before the push arrives"
cut_push
signal go-2
sender_says PEER_SENT_2 120
sleep 5
signal read-2
owner_says PEER_READ_2 120
adb -s "$DEVICE" logcat -c
restore_push
await_outcome silent 180 only
sleep 15
[ "$(tray_count)" -eq 0 ] || { echo "a push read elsewhere was posted" >&2; exit 1; }
echo "    nothing posted"

echo "==> 3 read here before the push arrives; it arrives after ${LATE_WAIT}s"
cut_push
signal go-3
sender_says PEER_SENT_3 120
run_flow "$FLOWS/read-here.yaml" -e MAESTRO_PEER_HANDLE="$HANDLE" -e MAESTRO_LATE_TEXT="read this at your desk"
to_background
sleep "$LATE_WAIT"
adb -s "$DEVICE" logcat -c
restore_push
await_outcome "silent (mode=full items=0 dismissed" 180 only
sleep 15
[ "$(tray_count)" -eq 0 ] || { echo "a push read here was posted" >&2; exit 1; }
echo "    the fetch found nothing new, answered dismissed, nothing posted"
echo "==> late-push passed"
