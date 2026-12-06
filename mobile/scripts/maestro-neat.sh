#!/usr/bin/env bash
# A bot is an App you download and run (#2383), end to end on ONE device.
#
#   NEAT_BIN=<packaged neat> NEAT_BIN_V2=<rebuilt neat> mobile/scripts/maestro-neat.sh <device-id>
#
# NEAT_BIN is the neat example App as a person downloads it: one file, made by
# `pollis app package` (apps/neat), with the server compiled into its runtime.
# NEAT_BIN_V2 is the same App rebuilt with any small code change, so it has a
# different App hash. Each is copied into an empty directory and run there with
# no Pollis settings in the environment beyond the dev gate key (#1242: api-dev
# serves only clients that send it; a prod build needs none).
#
# The driver counts what neat posted from its own log (`posted 1` lines), so
# "neat said nothing" is exact: a message that must get no answer is always
# followed by one that must, and the count must then have grown by exactly one.
#
#  1. The App's first run prints a pairing code. 6-neat.yaml: a fresh admin
#     creates a group with #General and ${QUIET}, types the code in Bots → Add a
#     bot, sees the App (neat), switches ${QUIET} off, adds the bot (its only
#     approval) and says "neat" in #General; the bot answers.
#  2. Ignored text: its own answer (which says "neat") never wakes it again, and
#     "neatly" does not trigger it.
#  3. Restart: the App stops and starts again, prints no new code, answers.
#  4. Channel grants: "neat" in ${QUIET}, which was never granted, gets nothing.
#  5. A new App hash needs a new approval: the rebuilt App (NEAT_BIN_V2) runs on
#     the same installation; the bot's page shows the update waiting and neat
#     posts nothing until the admin approves it (9-neat-bot.yaml approve).
#  6. Channel grants again: #General is switched off and ${QUIET} on; answers
#     stop in #General and start in ${QUIET} (9-neat-bot.yaml grants).
#  7. Removal: the admin deletes the bot (9-neat-bot.yaml delete); the App
#     stops by itself with a message that says what happened and what to run,
#     never in a loop. Run again after that, it pairs again with a new code, and
#     the admin adds it again (10-neat-readd.yaml); it answers.
#
# NEAT_OLD_CLIENT=1 instead checks the two-step path of a device app from
# before #2383 (1.0.46 and older, which create the bot from the code alone):
# 11-neat-old-client.yaml adds the bot, approves the App waiting on its page,
# and neat answers. NEAT_BIN_V2 is not needed then.
#
# Needs: a Release build against the dev DS on the device and .maestro/.env.
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: NEAT_BIN=<file> NEAT_BIN_V2=<file> maestro-neat.sh <device-id>}"
NEAT_BIN="${NEAT_BIN:?set NEAT_BIN to the packaged neat App (pollis app package in apps/neat)}"
if [ -z "${NEAT_OLD_CLIENT:-}" ]; then
  NEAT_BIN_V2="${NEAT_BIN_V2:?set NEAT_BIN_V2 to neat rebuilt with a small code change (a new App hash)}"
fi
HERE="$(cd "$(dirname "$0")/.." && pwd)"
ENV_FILE="$HERE/.maestro/.env"
FLOWS="$HERE/.maestro/two-client/bots"
REPLY="I just think it's neat!"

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
QUIET="quiet"

if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"

WORK="$(mktemp -d)"
cp "$NEAT_BIN" "$WORK/neat"
chmod +x "$WORK/neat"
if [ -n "${NEAT_BIN_V2:-}" ]; then
  cp "$NEAT_BIN_V2" "$WORK/neat-v2"
  chmod +x "$WORK/neat-v2"
fi
NEAT_PID=""
cleanup() {
  [ -n "$NEAT_PID" ] && kill "$NEAT_PID" 2>/dev/null || true
  [ -n "${NEAT_KEEP_LOGS:-}" ] && cp "$WORK"/*.log "$NEAT_KEEP_LOGS"/ 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $1" >&2
  [ -n "${LOG:-}" ] && tail -40 "$WORK/$LOG.log" >&2
  exit 1
}

# Start the App file $2 (default neat) from its own directory with no Pollis
# server settings, logging to $1.log.
start_neat() {
  LOG="$1"
  # The last run's status file would read "connected" before this run has checked anything.
  rm -f "$WORK/data/status.json"
  # `exec`, so $! is the App itself: killing a subshell would leave the App running on,
  # a second copy of the same bot (#2391).
  (cd "$WORK" && exec env -u POLLIS_DELIVERY_URL -u LIVEKIT_URL -u R2_S3_ENDPOINT -u R2_PUBLIC_URL -u POLLIS_BOT_DATA_DIR \
    "./${2:-neat}" --data-dir "$WORK/data" >"$WORK/$1.log" 2>&1) &
  NEAT_PID=$!
}

stop_neat() {
  kill "$NEAT_PID" 2>/dev/null || true
  wait "$NEAT_PID" 2>/dev/null || true
  NEAT_PID=""
}

# Wait (up to $3 s) for /$2/ in log $1; fail if the App exits first.
await_log() {
  for _ in $(seq 1 "$3"); do
    grep -qE "$2" "$WORK/$1.log" 2>/dev/null && return 0
    kill -0 "$NEAT_PID" 2>/dev/null || fail "neat exited while waiting for /$2/"
    sleep 1
  done
  fail "neat never logged /$2/"
}

await_connected() {
  for _ in $(seq 1 120); do
    "$WORK/neat" --data-dir "$WORK/data" status 2>/dev/null | grep -q '^ *connected' && return 0
    kill -0 "$NEAT_PID" 2>/dev/null || fail "neat exited before it connected"
    sleep 1
  done
  fail "neat never reported connected"
}

# How many messages neat has posted, over every run so far.
posts() {
  cat "$WORK"/*.log 2>/dev/null | grep -cE ': posted [1-9]' || true
}

# Wait (up to $2 s) until neat has posted exactly $1 messages in all; fail on more.
await_posts() {
  local want="$1" n
  for _ in $(seq 1 "$2"); do
    n="$(posts)"
    [ "$n" -gt "$want" ] && fail "neat posted $n messages, expected $want"
    [ "$n" -eq "$want" ] && return 0
    sleep 1
  done
  fail "neat posted $(posts) messages, expected $want"
}

# One message from the admin: say <channel> <text> <expect: reply|none|sent> <screenshot>.
say() {
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e CHANNEL="$1" -e SAY="$2" -e EXPECT="$3" \
    -e SHOT="$4" "$FLOWS/8-neat-say.yaml"
}

bot_page() {
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e BOT_ID="$BOT_ID" -e ACTION="$1" "$FLOWS/9-neat-bot.yaml"
}

code_in() {
  grep -E 'Pairing code:' "$WORK/$1.log" | grep -oE '\b[0-9A-HJKMNP-TV-Z]{8}\b' | head -1
}

G=(-e GROUP_NAME="$GROUP_NAME" -e QUIET="$QUIET")

echo "==> first run: neat prints its pairing code"
start_neat first
await_log first 'Pairing code:' 60
BOT_CODE="$(code_in first)"
echo "    code: $BOT_CODE"

if [ -n "${NEAT_OLD_CLIENT:-}" ]; then
  echo "==> [older app] add the bot from the code alone, then approve the App on its page"
  maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
    -e BOT_CODE="$BOT_CODE" "$FLOWS/11-neat-old-client.yaml"
  grep -q "paired: bot" "$WORK/first.log" || fail "neat did not pair"
  await_posts 1 120
  echo "PASS older app: bot added first, App approved on its page, one answer"
  exit 0
fi

echo "==> [pair] an admin adds the bot by its code (#$QUIET switched off), sees the App, says neat"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e SAY="that is neat" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
  -e BOT_CODE="$BOT_CODE" "$FLOWS/6-neat.yaml"
grep -q "paired: bot" "$WORK/first.log" || fail "neat did not pair"
BOT_ID="$(grep -oE 'paired: bot [0-9A-Z]+' "$WORK/first.log" | awk '{print $3}' | head -1)"
echo "    bot: $BOT_ID"
await_posts 1 120
echo "PASS pair: one answer to \"that is neat\""

echo "==> [ignored text] its own answer does not wake it; \"neatly\" does not trigger it"
say General "that went neatly" sent neat-10-neatly
say General "neat, again" reply neat-11-after-neatly
await_posts 2 180
echo "PASS ignored text: \"neatly\" and its own two answers got nothing; the next \"neat\" got one"

echo "==> [restart] no new code, it just runs"
stop_neat
start_neat second
await_connected
grep -q 'Pairing code' "$WORK/second.log" && fail "neat asked for a new code after a restart"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e SAY="Neat!" "$FLOWS/7-neat-again.yaml"
await_posts 3 180
echo "PASS restart: no new code, answered again"

echo "==> [grants] #$QUIET was never granted: no answer there"
say "$QUIET" "neat in quiet" none neat-12-quiet-ungranted
say General "neat in general" reply neat-13-general-granted
await_posts 4 180
say "$QUIET" "still quiet?" none neat-14-quiet-still-nothing
echo "PASS grants: nothing in #$QUIET, one answer in #General"

echo "==> [new App hash] the rebuilt App runs on the same installation and waits for approval"
stop_neat
start_neat v2 neat-v2
# Its first catch-up checks the approval and refuses: "this artifact's App hash <v2> is not the approved <v1>".
await_log v2 'is not the approved' 120
grep -q 'Pairing code' "$WORK/v2.log" && fail "the rebuilt App asked for a new code"
V2_HASH="$(grep -oE "App hash [0-9a-f]{64} is not the approved" "$WORK/v2.log" | grep -oE '[0-9a-f]{64}' | head -1)"
[ -n "$V2_HASH" ] || fail "neat-v2 never named its App hash"
echo "    v2: $V2_HASH (refused until approved)"
say General "neat while waiting" sent neat-15-waiting-message
bot_page approve
# Messages sent while it waited are not handed to it later; the next one is.
say General "neat once approved" reply neat-16-approved-answer
await_posts 5 180
grep -q "running App $V2_HASH" "$WORK/v2.log" || fail "neat never ran the approved v2"
echo "PASS new App hash: waited (no answer to \"neat while waiting\"), ran $V2_HASH only after approval"

echo "==> [grants] #General off, #$QUIET on: answers move"
bot_page grants
say General "neat in general, ungranted" sent neat-17-general-ungranted
say "$QUIET" "neat in quiet, granted" reply neat-18-quiet-granted
await_posts 6 180
echo "PASS grants: no answer in #General once it was removed, one in #$QUIET"

echo "==> [removal] the admin deletes the bot; neat stops with a clear message"
bot_page delete
for i in $(seq 1 180); do
  kill -0 "$NEAT_PID" 2>/dev/null || break
  [ "$i" = 180 ] && fail "neat kept running for 3 minutes after its bot was deleted"
  sleep 1
done
set +e
wait "$NEAT_PID"
RC=$?
set -e
NEAT_PID=""
echo "    neat exited ($RC); its last words:"
grep -E 'FAILED|runtime\]' "$WORK/v2.log" | tail -3 | cut -c1-300 | sed 's/^/      /'
[ "$RC" = 0 ] || fail "neat exited with $RC: a service manager would restart it in a loop"
[ "$(grep -c 'this bot was removed' "$WORK/v2.log")" = 1 ] || fail "neat did not say once that its bot was removed"
# Run again, it removes the old bot from this machine and pairs afresh.
start_neat after
for i in $(seq 1 60); do
  grep -q 'Pairing code:' "$WORK/after.log" && break
  kill -0 "$NEAT_PID" 2>/dev/null || break
  [ "$i" = 60 ] && fail "neat neither paired again nor exited after its bot was deleted"
  sleep 1
done
if ! grep -q 'Pairing code:' "$WORK/after.log"; then
  echo "    run after delete:"
  tail -5 "$WORK/after.log" | sed 's/^/      /'
  fail "running neat again after its bot was deleted does not pair it again"
fi
BOT_CODE="$(code_in after)"
echo "    new code: $BOT_CODE"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e BOT_CODE="$BOT_CODE" "$FLOWS/10-neat-readd.yaml"
await_log after 'paired: bot' 120
NEW_BOT="$(grep -oE 'paired: bot [0-9A-Z]+' "$WORK/after.log" | awk '{print $3}' | head -1)"
[ "$NEW_BOT" != "$BOT_ID" ] || fail "pairing again reused the deleted bot"
say General "neat, paired again" reply neat-19-paired-again
await_posts 7 180
echo "PASS removal: stopped cleanly once deleted, paired again as a new bot ($NEW_BOT), answered"

echo "==> neat: all cases passed"
