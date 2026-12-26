#!/usr/bin/env bash
# Picking a video over the 100 MB attachment limit (#2586), on one device.
#
#   mobile/scripts/maestro-oversized-attachment.sh <adb-serial|simulator-udid>
#
# The video is the composer fixture padded to 101 MB with an MP4 `free` box, so
# it still plays; it is made here because it is too big to commit. It signs up
# a fresh account, then runs .maestro/scripted/oversized-attachment/.
#
# Needs: a Release build against the dev DS on the device and .maestro/.env.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-oversized-attachment.sh <adb-serial|simulator-udid>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
MAE="$HERE/.maestro"
ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$MAE/.env"
EMAIL="pollis-e2e+oversized-$(date +%Y%m%d%H%M%S)@example.com"

NAME="pollis-oversized.mp4"
WORK="$(mktemp -d)"
REMOTE="/sdcard/DCIM/$NAME"
android() { [[ "$DEVICE" != *-*-*-*-* ]]; }
drop_from_android() {
  adb -s "$DEVICE" shell "content delete --uri content://media/external/video/media --where \"_display_name='$NAME'\"; rm -f $REMOTE" >/dev/null 2>&1 || true
}
cleanup() {
  rm -rf "$WORK"
  if android; then
    drop_from_android
  fi
}
trap cleanup EXIT

python3 - "$MAE/fixtures/composer-video.mp4" "$WORK/$NAME" <<'PY'
import struct, sys
data = open(sys.argv[1], "rb").read()
pad = 101 * 1024 * 1024 - len(data)
with open(sys.argv[2], "wb") as out:
    out.write(data + struct.pack(">I4s", pad, b"free"))
    out.truncate(101 * 1024 * 1024)
PY

echo "==> sign up"
maestro --device "$DEVICE" test ${ENV_ARGS[@]+"${ENV_ARGS[@]}"} -e MAESTRO_EMAIL="$EMAIL" "$MAE/setup/setup.yaml"

echo "==> seed a 101 MB video"
if android; then
  drop_from_android
  adb -s "$DEVICE" push "$WORK/$NAME" "$REMOTE" >/dev/null
  adb -s "$DEVICE" shell am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d "file://$REMOTE" >/dev/null
else
  xcrun simctl addmedia "$DEVICE" "$WORK/$NAME"
fi

maestro --device "$DEVICE" test ${ENV_ARGS[@]+"${ENV_ARGS[@]}"} -e MAESTRO_EMAIL="$EMAIL" \
  "$MAE/scripted/oversized-attachment/oversized-attachment.yaml"
echo "==> oversized attachment passed"
