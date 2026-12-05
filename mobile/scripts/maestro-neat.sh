#!/usr/bin/env bash
# A bot is an App you download and run (#2383), end to end on ONE device.
#
#   NEAT_BIN=<packaged neat file> mobile/scripts/maestro-neat.sh <device-id>
#
# NEAT_BIN is the neat example App as a person downloads it: one file, made by
# `pollis app package` (apps/neat), with the server compiled into its runtime.
# It is copied into an empty directory and run there with no Pollis settings in
# the environment beyond the dev gate key (#1242: api-dev serves only clients
# that send it; a prod build needs none).
#
# 1. The App's first run prints a pairing code.
# 2. two-client/bots/6-neat.yaml: a fresh admin creates a group, types the code
#    in Bots → Add a bot, sees the App, adds the bot (its only approval), and
#    says "neat" in #General; the bot answers "I just think it's neat!".
# 3. The App is stopped and started again: it must print no new code.
# 4. two-client/bots/7-neat-again.yaml: "neat" gets a second answer.
#
# Needs: a Release build against the dev DS on the device and .maestro/.env.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: NEAT_BIN=<file> maestro-neat.sh <device-id>}"
NEAT_BIN="${NEAT_BIN:?set NEAT_BIN to the packaged neat App (pollis app package in apps/neat)}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/bots"

ENV_ARGS=()
while IFS= read -r line; do
  case "$line" in ''|\#*|MAESTRO_EMAIL=*|MAESTRO_PEER_HANDLE=*) continue;; esac
  ENV_ARGS+=(-e "$line")
done < "$ENV_FILE"
BASE="$(sed -n 's/^MAESTRO_EMAIL=//p' "$ENV_FILE" | head -1)"
BASE="${BASE:-pollis-e2e+primary@example.com}"
STAMP="$(date +%Y%m%d%H%M%S)"
ADMIN_EMAIL="${BASE%@*}-neat-$STAMP@${BASE#*@}"
GROUP_NAME="Neat $STAMP"

if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"

WORK="$(mktemp -d)"
cp "$NEAT_BIN" "$WORK/neat"
chmod +x "$WORK/neat"
NEAT_PID=""
cleanup() {
  [ -n "$NEAT_PID" ] && kill "$NEAT_PID" 2>/dev/null || true
  [ -n "${NEAT_KEEP_LOGS:-}" ] && cp "$WORK"/*.log "$NEAT_KEEP_LOGS"/ 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT

# Start the App from its own directory with no Pollis server settings.
start_neat() {
  (cd "$WORK" && env -u POLLIS_DELIVERY_URL -u LIVEKIT_URL -u R2_S3_ENDPOINT -u R2_PUBLIC_URL -u POLLIS_BOT_DATA_DIR \
    ./neat --data-dir "$WORK/data" >"$WORK/$1.log" 2>&1) &
  NEAT_PID=$!
}

# Wait (up to $3 s) for /$2/ in log $1; fail if the App exits first.
await_log() {
  for _ in $(seq 1 "$3"); do
    grep -qE "$2" "$WORK/$1.log" 2>/dev/null && return 0
    kill -0 "$NEAT_PID" 2>/dev/null || { echo "neat exited" >&2; cat "$WORK/$1.log" >&2; exit 1; }
    sleep 1
  done
  echo "neat never logged /$2/" >&2
  cat "$WORK/$1.log" >&2
  exit 1
}

echo "==> first run: neat prints its pairing code"
start_neat first
await_log first 'Pairing code:' 60
BOT_CODE="$(grep -E 'Pairing code:' "$WORK/first.log" | grep -oE '\b[0-9A-HJKMNP-TV-Z]{8}\b' | head -1)"
echo "    code: $BOT_CODE"

G=(-e GROUP_NAME="$GROUP_NAME" -e SAY="that is neat")
echo "==> 1/2 an admin adds the bot by its code, sees the App, says neat"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
  -e BOT_CODE="$BOT_CODE" "$FLOWS/6-neat.yaml"
grep -q "paired: bot" "$WORK/first.log" || { echo "neat did not pair" >&2; cat "$WORK/first.log" >&2; exit 1; }

echo "==> restart: no new code, it just runs"
kill "$NEAT_PID"; wait "$NEAT_PID" 2>/dev/null || true
start_neat second
for i in $(seq 1 120); do
  "$WORK/neat" --data-dir "$WORK/data" status 2>/dev/null | grep -q '^ *connected' && break
  kill -0 "$NEAT_PID" 2>/dev/null || { echo "neat exited after the restart" >&2; cat "$WORK/second.log" >&2; exit 1; }
  [ "$i" = 120 ] && { echo "neat never reported connected after the restart" >&2; cat "$WORK/second.log" >&2; exit 1; }
  sleep 1
done
if grep -q 'Pairing code' "$WORK/second.log"; then
  echo "neat asked for a new code after a restart" >&2
  exit 1
fi

echo "==> 2/2 neat answers again after the restart"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e SAY="Neat!" "$FLOWS/7-neat-again.yaml"
echo "==> neat: paired once, answered, restarted without a code, answered again"
