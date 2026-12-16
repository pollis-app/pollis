#!/usr/bin/env bash
# A reaction to my message pushes the phone, reads "Reacted ❤️ to “good job”", and a tap opens
# the conversation at that message (#2531), on ONE Android device plus a dev-DS peer.
#
#   [FILLER=3] mobile/scripts/maestro-reaction-push.sh <android-device-id>
#
# The peer is `pollis-tui`'s `reaction_push_peer` example. The device must actually RECEIVE
# pushes, so this needs:
#   * an Android emulator/phone with Google Play services (FCM);
#   * a Release build of a #2531 binary (it registers the `reaction` push capability) against a
#     DS running #2531's code (the dev DS once deployed).
# Android only: the tray is read with `dumpsys notification`, which iOS has no equivalent of.
#
#   1. the device signs up; the notification permission is granted;
#   2. it opens a DM with the peer (accepted), writes "good job" and "second one", and waits in
#      the chat while the peer writes FILLER more (default 3, read there, so nothing is posted);
#      then it registers its token and goes to the background. FILLER=30 buries both off
#      screen, a deeper check that the tap jumps to the message (and a burst of 30 pushes);
#   3. the peer reacts ❤️ to "good job" -> one notification, "<peer>" / "Reacted ❤️ to “good
#      job”", on the `reactions` channel; tapping it opens the DM at "good job";
#   4. the app process is killed (am kill), the peer reacts 🎉 to "second one" -> the notification is posted with
#      no app process; the tap cold-starts the app, through the PIN, at "second one".
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-reaction-push.sh <android-device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/reaction-push"
APP=com.pollis.mobile
FILLER="${FILLER:-3}"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)"
PRIMARY_EMAIL="${BASE%@*}-react-$STAMP@${BASE#*@}"
PEER_EMAIL="${BASE%@*}-reactpeer-$STAMP@${BASE#*@}"

if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"
export POLLIS_DELIVERY_URL="${POLLIS_DELIVERY_URL:-https://api-dev.pollis.com}"
export R2_S3_ENDPOINT="${R2_S3_ENDPOINT:-https://unused.invalid}"
export R2_PUBLIC_URL="${R2_PUBLIC_URL:-https://unused.invalid}"
export LIVEKIT_URL="${LIVEKIT_URL:-wss://unused.invalid}"

# The app's notification records in the tray, one line each, without Android's own
# AUTOGROUP_SUMMARY. Only the `reactions` channel counts: a push FCM held for an account an
# earlier run signed out of can still arrive and post the generic "New message" on `default`.
tray_records() {
  adb -s "$DEVICE" shell dumpsys notification --noredact \
    | grep "NotificationRecord(.*pkg=$APP" | grep -v GROUP_SUMMARY | grep "channel=reactions" || true
}
tray_count() { tray_records | grep -c . || true; }
dump_tray() { adb -s "$DEVICE" shell dumpsys notification --noredact | grep -A40 "pkg=$APP" >&2 || true; }

await_tray() {
  for _ in $(seq 1 "$2"); do
    [ "$(tray_count)" -eq "$1" ] && return 0
    sleep 1
  done
  echo "tray holds $(tray_count) notification(s), expected $1" >&2
  dump_tray
  exit 1
}

# The reaction notification must stay: nothing but a read after it may clear it (#2531). Wait
# with the shade closed, then check it is still the same one.
assert_reaction_stays() {
  local before after
  before="$(tray_records | sed -n 's/.* tag=\([^ ]*\) .*/\1/p' | head -1)"
  sleep 15
  after="$(tray_records | sed -n 's/.* tag=\([^ ]*\) .*/\1/p' | head -1)"
  if [ -z "$after" ] || [ "$after" != "$before" ]; then
    echo "the reaction notification ${before:0:4}… was cleared within 15 s (now: ${after:-none})" >&2
    adb -s "$DEVICE" logcat -d -b events | grep "notification_cancel.*${before}" >&2 || true
    exit 1
  fi
  echo "    still in the tray 15 s later"
}

# The one reaction notification in the tray reads "$1" / "$2" and is on the reactions channel.
assert_reaction() {
  local dump title text channel
  dump="$(adb -s "$DEVICE" shell dumpsys notification --noredact | sed -n "/NotificationRecord(.*pkg=$APP.*channel=reactions/,/NotificationRecord(/p")"
  title="$(printf '%s\n' "$dump" | sed -n 's/.*android\.title=String (\(.*\))$/\1/p' | head -1)"
  text="$(printf '%s\n' "$dump" | sed -n 's/.*android\.text=String (\(.*\))$/\1/p' | head -1)"
  channel="$(printf '%s\n' "$dump" | grep -oE "mId='[^']*'" | head -1 | sed "s/mId='\(.*\)'/\1/")"
  echo "    title:   $title"
  echo "    text:    $text"
  echo "    channel: $channel"
  echo "    handle:  $(tray_records | sed -n 's/.* tag=\([^ ]*\) .*/\1/p' | head -1 | cut -c1-4)…"
  # The keyboard may have capitalised the message's first letter ("Good job"): compare the
  # body case-insensitively, the title and channel exactly.
  local want_lc got_lc
  want_lc="$(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')"
  got_lc="$(printf '%s' "$text" | tr '[:upper:]' '[:lower:]')"
  if [ "$title" != "$1" ] || [ "$got_lc" != "$want_lc" ] || [ "$channel" != "reactions" ]; then
    echo "expected \"$1\" / \"$2\" on channel reactions" >&2
    dump_tray
    exit 1
  fi
}

echo "==> building the peer"
(cd "$REPO" && cargo build -q -p pollis-tui --example reaction_push_peer)
PEER_BIN="${CARGO_TARGET_DIR:-$REPO/target}/debug/examples/reaction_push_peer"
PEER_DIR="$(mktemp -d)"
mkdir -p "$PEER_DIR/signals"
trap 'kill "${PEER_PID:-}" 2>/dev/null || true; rm -rf "$PEER_DIR"' EXIT

await_peer() {
  local want="$1"
  for _ in $(seq 1 "$2"); do
    grep -q "^$want" "$PEER_DIR/peer.out" 2>/dev/null && return 0
    if ! kill -0 "$PEER_PID" 2>/dev/null; then
      grep -q "^$want" "$PEER_DIR/peer.out" 2>/dev/null && return 0
      cat "$PEER_DIR/peer.err" >&2
      exit 1
    fi
    sleep 1
  done
  echo "the peer never printed $want" >&2
  cat "$PEER_DIR/peer.err" >&2
  exit 1
}

echo "==> the peer signs up ($PEER_EMAIL)"
env REACTION_PEER_SIGNAL_DIR="$PEER_DIR/signals" POLLIS_DATA_DIR="$PEER_DIR/data" REACTION_PEER_FILLER="$FILLER" \
  "$PEER_BIN" "$PEER_EMAIL" >"$PEER_DIR/peer.out" 2>"$PEER_DIR/peer.err" &
PEER_PID=$!
await_peer PEER_HANDLE= 90
PEER="$(sed -n 's/^PEER_HANDLE=//p' "$PEER_DIR/peer.out")"
echo "    peer: $PEER"

# A run that failed mid-tap can leave the shade open over the app.
adb -s "$DEVICE" shell cmd statusbar collapse >/dev/null 2>&1 || true
echo "==> 1/4 device signs up ($PRIMARY_EMAIL)"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e MAESTRO_EMAIL="$PRIMARY_EMAIL" "$FLOWS/1-signup.yaml"
adb -s "$DEVICE" shell pm grant "$APP" android.permission.POST_NOTIFICATIONS

echo "==> 2/4 device opens the DM, writes, registers and goes to the background"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e MAESTRO_PEER_HANDLE="$PEER" -e FILLER="$FILLER" \
  "$FLOWS/2-open-dm-and-background.yaml"
await_peer PEER_FILLED 300
# The filler arrived while the chat was on screen, so it was read there and posted nothing;
# no reaction notification is up yet.
await_tray 0 30

echo "==> 3/4 the peer reacts ❤️ to \"good job\" (app in the background)"
touch "$PEER_DIR/signals/go-react-1"
await_peer PEER_REACTED_1 120
echo "    reacted at $(date -u +%H:%M:%SZ)"
# Late pushes for the filler (already read) are fetched one at a time ahead of it; allow for them.
await_tray 1 240
assert_reaction "$PEER" "Reacted ❤️ to “good job”"
assert_reaction_stays
adb -s "$DEVICE" shell cmd statusbar expand-notifications
sleep 2
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e EMOJI="❤️" -e TEXT="good job" -e PART=03 -e FILLER="$FILLER" \
  "$FLOWS/3-tap-opens-at-message.yaml"
await_tray 0 20
echo "    opened at the message; tray empty"

echo "==> 4/4 the app is killed; the peer reacts 🎉 to \"second one\""
# `am kill`, not force-stop: a force-stopped app is in the stopped state and FCM delivers it
# nothing, which no user's phone does (as maestro-push-dismiss.sh).
adb -s "$DEVICE" shell am kill "$APP"
sleep 2
if adb -s "$DEVICE" shell pidof "$APP" >/dev/null 2>&1; then
  echo "    note: an app process is still up after am kill; the tap may not be a cold start" >&2
else
  echo "    app process gone"
fi
touch "$PEER_DIR/signals/go-react-2"
await_peer PEER_REACTED_2 120
echo "    reacted at $(date -u +%H:%M:%SZ)"
await_tray 1 240
assert_reaction "$PEER" "Reacted 🎉 to “second one”"
assert_reaction_stays
adb -s "$DEVICE" shell cmd statusbar expand-notifications
sleep 2
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" -e EMOJI="🎉" -e TEXT="second one" -e PART=04 -e FILLER="$FILLER" \
  "$FLOWS/3-tap-opens-at-message.yaml"
await_tray 0 30
wait "$PEER_PID" || { cat "$PEER_DIR/peer.err" >&2; exit 1; }
PEER_PID=""
echo "==> reaction-push passed"
