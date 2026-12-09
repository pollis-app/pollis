#!/usr/bin/env bash
# "Verify this build" on the pollis.com APK (#2470), on the Android emulator.
#
#   mobile/scripts/maestro-apk-verify.sh <apk>
#
# <apk> is a Release APK built with the SIDELOAD install channel (POLLIS_RELEASE_KEY=sideload
# at prebuild and Gradle). Locally, sign it with the Expo template's debug keystore so it
# replaces the emulator's test app in place (same key as every local test build):
#
#   POLLIS_RELEASE_KEY=sideload POLLIS_SIDELOAD_STORE_FILE="$PWD/android/app/debug.keystore" \
#   POLLIS_SIDELOAD_STORE_PASSWORD=android POLLIS_SIDELOAD_KEY_ALIAS=androiddebugkey \
#   POLLIS_SIDELOAD_KEY_PASSWORD=android \
#     ./gradlew :app:assembleRelease -PreactNativeArchitectures=arm64-v8a
#
# The script:
#   1. installs the APK and checks the copy Android installed (`pm path` -> base.apk) is
#      byte-for-byte the file, which is what lets the app hash its own APK;
#   2. asks the public log (verify.pollis.com) what the verdict must be: `pending` while
#      `mobile-v<version>` is not logged, `verified` if this APK is one of its `signed` leaves,
#      else `mismatch`;
#   3. signs up a fresh account and runs .maestro/scripted/apk-verify/apk-verify.yaml with it.
# Needs .maestro/.env filled in; the app talks to the dev DS from mobile/.env.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

APK="${1:?usage: maestro-apk-verify.sh <sideload-channel apk>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
# adb, and the Java runtime Maestro needs.
# shellcheck disable=SC1091
source "$HERE/android-env.sh" >/dev/null
MAE="$HERE/.maestro"
ENV_FILE="$MAE/.env"
LOG="${POLLIS_TRANSPARENCY_URL:-https://verify.pollis.com}"
PACKAGE=com.pollis.mobile

channel="$(unzip -p "$APK" assets/app.config | jq -r '.extra.installChannel')"
version="$(unzip -p "$APK" assets/app.config | jq -r '.version')"
[ "$channel" = sideload ] || { echo "$APK embeds install channel '$channel', not sideload" >&2; exit 1; }
want="$(shasum -a 256 "$APK" | cut -d' ' -f1)"
echo "==> $APK: version $version, sha256 $want"

DEVICE="${ANDROID_SERIAL:-$(adb devices | awk '/^emulator-[0-9]+\tdevice$/{print $1; exit}')}"
[ -n "$DEVICE" ] || { echo "no running emulator (boot pollis_e2e first)" >&2; exit 1; }
adb -s "$DEVICE" install -r "$APK" >/dev/null

# 1. The installed copy is the file.
installed="$(adb -s "$DEVICE" shell pm path "$PACKAGE" | sed -n 's/^package://p' | tr -d '\r' | grep '/base.apk$' | head -1)"
[ -n "$installed" ] || { echo "no base.apk for $PACKAGE" >&2; exit 1; }
splits="$(adb -s "$DEVICE" shell pm path "$PACKAGE" | grep -vc '/base.apk' || true)"
got="$(adb -s "$DEVICE" exec-out cat "$installed" | shasum -a 256 | cut -d' ' -f1)"
echo "==> installed $installed (${splits} split(s)): sha256 $got"
[ "$got" = "$want" ] || { echo "Android's installed copy differs from the APK" >&2; exit 1; }

# 2. What the log says the verdict must be.
report="$(curl -fsS --max-time 30 "$LOG/verify/release/mobile-v$version" 2>/dev/null || echo '{}')"
if [ "$(jq -r '.found // false' <<<"$report")" != true ]; then
  expect=pending
elif jq -e --arg h "$want" '.artifacts[] | select(.layer == "signed" and .artifact_sha256 == $h)' <<<"$report" >/dev/null; then
  expect=verified
else
  expect=mismatch
fi
echo "==> $LOG: mobile-v$version -> expect $expect"

# 3. The flow, on a fresh account.
ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
EMAIL="${BASE%@*}-apkverify-$(date +%Y%m%d%H%M%S)@${BASE#*@}"
OUT="$MAE/artifacts/$(date +%Y-%m-%d)/android"
mkdir -p "$OUT/.debug"
maestro --device "$DEVICE" test --debug-output "$OUT/.debug" ${ENV_ARGS[@]+"${ENV_ARGS[@]}"} \
  -e MAESTRO_EMAIL="$EMAIL" -e EXPECT_VERDICT="$expect" "$MAE/scripted/apk-verify/apk-verify.yaml"
find "$OUT/.debug" -name 'apk-verify-*.png' -exec cp {} "$OUT/" \; 2>/dev/null || true
echo "==> apk verify: passed ($expect). Screenshots: $OUT"
