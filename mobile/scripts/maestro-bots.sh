#!/usr/bin/env bash
# Bots (#1182) on ONE device plus two `pollis-bot` hosts on this machine.
#
#   mobile/scripts/maestro-bots.sh <device-id>
#
# There is no bot without an App (#2383): host 1 pairs with App v1
# (`pollis-bot pair --artifact <v1>`) and prints its pairing code. Part 1
# (flows/bots.yaml) signs a fresh admin in, creates a group, is refused a
# wrong code, types the real one, sees v1 (the App the host filed), narrows
# it and adds the bot, which approves v1 in the same step; `pair` exits.
# Host 1 runs (`pollis-bot run --webhook`). Host 2 asks to join the same bot
# (`pollis-bot add-host --bot <bot id> --artifact <v1>`); part 2
# (3-add-host.yaml) types its code, and running host 1 verifies the approval
# and hands over the key; host 2 runs.
#
# Part 3, Apps (#2005, #2018): flows/bot-app-approval.yaml runs in the
# background, checks the approval part 1 made and narrows it in place; the
# driver then swaps in v2 (a widening update) with `pollis-bot app install`
# and later removes the files (the refusal notice); `pollis-bot post` nudges
# a job so the host re-checks and reports. Then a commands App is
# installed, approved (4b-approve-app.yaml) and used from the composer
# (5-commands.yaml).
#
# Part 4, alerts: both hosts get the alerts App
# (pollis-bot/tests/fixtures/alerts-app), the admin approves the update
# (4c-approve-alerts.yaml), the script posts an alert through host 1's webhook
# (`pollis-bot post`), and 2-alert.yaml sees it in #General with the Bot badge,
# and the badge on the member list. Calls with a wrong secret (bearer, then
# signature) get 401 and post nothing. Part 5 (4-revoke-delete.yaml) revokes host 2
# and deletes the bot; the script then stops both hosts and removes their
# installations (`pollis-bot forget`).
#
# Needs: a Release build against the dev DS on the device, .maestro/.env filled
# in, and POLLIS_DEV_ACCESS_KEY for the dev gate (read from Doppler
# `dev_personal` when unset). Builds `pollis-bot` from this checkout.
#
# The `pollis-bot` command lines are the ones below (BOT_* variables); keep
# them in step with the runtime's CLI and with the add-host command the Bots
# page shows (mobile/lib/bots.ts botAddHostCommand).
set -euo pipefail
# shellcheck source=maestro-app-id.sh
source "$(dirname "$0")/maestro-app-id.sh"

DEVICE="${1:?usage: maestro-bots.sh <device-id>}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$HERE/.." && pwd)"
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
ADMIN_EMAIL="${BASE%@*}-bots-$STAMP@${BASE#*@}"
GROUP_NAME="Bots $STAMP"
BOT_NAME="Alerts $STAMP"
ALERT_TEXT="disk 91% on nas-$STAMP"

# The dev gate key (#1242). Unset is fine while the gate is in `report` mode.
if [ -z "${POLLIS_DEV_ACCESS_KEY:-}" ] && command -v doppler >/dev/null; then
  POLLIS_DEV_ACCESS_KEY="$(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain 2>/dev/null | cut -d, -f1 || true)"
fi
export POLLIS_DEV_ACCESS_KEY="${POLLIS_DEV_ACCESS_KEY:-}"
export POLLIS_DELIVERY_URL="${POLLIS_DELIVERY_URL:-https://api-dev.pollis.com}"
# The bot only sends text; these must be set but are never contacted.
export R2_S3_ENDPOINT="${R2_S3_ENDPOINT:-https://unused.invalid}"
export R2_PUBLIC_URL="${R2_PUBLIC_URL:-https://unused.invalid}"
export LIVEKIT_URL="${LIVEKIT_URL:-wss://unused.invalid}"

echo "==> building pollis-bot"
(cd "$REPO" && cargo build -q -p pollis-bot)
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO/target}"
BOT_BIN="$TARGET_DIR/debug/pollis-bot"
WORK="$(mktemp -d)"
# Set BOTS_KEEP_LOGS=<dir> to keep both hosts' output for a failed run.
cleanup() {
  kill "${HOST1_PID:-}" "${HOST2_PID:-}" 2>/dev/null || true
  [ -n "${BOTS_KEEP_LOGS:-}" ] && cp "$WORK"/*.out "$WORK"/*.err "$BOTS_KEEP_LOGS"/ 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT

# Each host is its own data directory (and keystore namespace): nothing is shared.
WEBHOOK="127.0.0.1:$((20000 + RANDOM % 20000))"
APP_DIR="$WORK/app"
BOT_PAIR=(pair --name host-1 --artifact "$APP_DIR")
BOT_RUN_WEBHOOK=(run --webhook "$WEBHOOK")
BOT_RUN=(run)

# Wait (up to $3 seconds) for a line matching $2 in host $1's output; fail if it dies first.
await_host() {
  local name="$1" pattern="$2" secs="$3" pid
  pid="$(eval echo "\${${name}_PID}")"
  for _ in $(seq 1 "$secs"); do
    grep -qiE "$pattern" "$WORK/$name.out" 2>/dev/null && return 0
    kill -0 "$pid" 2>/dev/null || { echo "$name exited" >&2; cat "$WORK/$name.err" >&2; exit 1; }
    sleep 1
  done
  echo "$name never printed /$pattern/" >&2
  cat "$WORK/$name.out" "$WORK/$name.err" >&2
  exit 1
}

# The eight-character pairing code (enrollment-SAS alphabet) on the host's
# "Pairing code:" line (stdout).
code_of() {
  grep -E 'Pairing code:' "$WORK/$1.out" | grep -oE '\b[0-9A-HJKMNP-TV-Z]{8}\b' | head -1
}

# Wait for a `pair`/`add-host` process to exit; it prints `paired: bot <id> …` (stderr) on success.
await_paired() {
  local name="$1" secs="$2" pid
  pid="$(eval echo "\${${name}_PID}")"
  for _ in $(seq 1 "$secs"); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 1
  done
  # Runs in a command substitution, so it cannot `wait` on the host: success is the `paired:` line.
  if kill -0 "$pid" 2>/dev/null || ! grep -qE 'paired: bot [0-9A-Z]+' "$WORK/$name.err"; then
    echo "$name did not finish pairing" >&2
    cat "$WORK/$name.out" "$WORK/$name.err" >&2
    exit 1
  fi
  grep -oE 'paired: bot [0-9A-Z]+' "$WORK/$name.err" | awk '{print $3}' | head -1
}

# Wait (up to $3 seconds) until `pollis-bot status` for host $1 shows installation $2 connected.
# Fails at once, with the host's log, if its `run` has exited (e.g. no App installed).
await_connected() {
  local name="$1" id="$2" secs="$3" dir pid
  dir="$WORK/$(echo "$name" | tr '[:upper:]' '[:lower:]')"
  pid="$(eval echo "\${${name}_PID}")"
  for _ in $(seq 1 "$secs"); do
    # The installation's block runs from its id line to the next blank line (`app:`, then the state).
    "$BOT_BIN" --data-dir "$dir" status 2>/dev/null | sed -n "/^$id /,/^\$/p" | grep -q '^ *connected' && return 0
    kill -0 "$pid" 2>/dev/null || { echo "$name's runtime exited before installation $id connected" >&2; cat "$WORK/$name.err" >&2; exit 1; }
    sleep 1
  done
  echo "installation $id in $dir never reported connected" >&2
  "$BOT_BIN" --data-dir "$dir" status >&2 || true
  exit 1
}

# ---------------------------------------------------------------- Apps (#2005, #2018)
# The bot's hosts run an App from a directory on this machine. The fixture App
# (pollis-app-host/fixtures/test-app.wasm) is the component; each version is
# that component with a different pollis-app.json, so each has its own App hash.
# The alerts App (part 4) is the published alerts build the desktop e2e uses.
APP_HOST="api.example.com"
APP_NEW_HOST="hooks.example.com"
APP_COMMAND="echo"
APP_REPLY="echo-$STAMP"
FIXTURE="$REPO/pollis-app-host/fixtures/test-app.wasm"
ALERTS_APP="$REPO/pollis-bot/tests/fixtures/alerts-app"

# Write version $1 of the App into $APP_DIR (component + manifest).
app_version() {
  mkdir -p "$APP_DIR"
  cp "$FIXTURE" "$APP_DIR/app.wasm"
  case "$1" in
    v1) cat >"$APP_DIR/pollis-app.json" <<JSON
{"name":"triage","version":"1.0.0","triggers":["messages"],
 "read":{"channels":["#general"],"history":30},"actions":["post","reply"],"egress":["$APP_HOST"]}
JSON
    ;;
    v2) cat >"$APP_DIR/pollis-app.json" <<JSON
{"name":"triage","version":"2.0.0","triggers":["messages","schedule"],
 "read":{"channels":["#general"],"history":30},"actions":["post","reply"],"egress":["$APP_HOST","$APP_NEW_HOST"],
 "schedules":[{"name":"digest","every":3600}]}
JSON
    ;;
    # An update of 4a's App (whose #General grant 4a narrowed off): "*" is new access, so the
    # admin can grant #General again by switching it on (4b-approve-app.yaml).
    commands) cat >"$APP_DIR/pollis-app.json" <<JSON
{"name":"echo","version":"1.0.0","triggers":["commands","mentions"],
 "read":{"channels":["*"]},"actions":["post","reply"],
 "commands":[{"name":"$APP_COMMAND","description":"Echo for the e2e","arg_hint":"<text>"}]}
JSON
    ;;
    # The alerts App: a webhook call {"channel","text"} becomes one post. An update of 4b's App
    # whose new access is the `webhook` trigger (4c-approve-alerts.yaml switches it on).
    alerts)
      rm -rf "$APP_DIR"
      cp -R "$ALERTS_APP" "$APP_DIR"
    ;;
  esac
}

# The App hash `app install` prints for host $1 (and fails the script if it prints none).
install_app() {
  local hash
  hash="$("$BOT_BIN" --data-dir "$WORK/$1" app install --installation "$BOT_ID" --artifact "$APP_DIR" \
    | sed -n 's/^ *App hash: *//p' | head -1)"
  [ -n "$hash" ] || { echo "app install on $1 printed no App hash" >&2; exit 1; }
  echo "$hash"
}

# Restart both hosts' runtimes (a handler is built at start).
restart_hosts() {
  kill "$HOST1_PID" "$HOST2_PID" 2>/dev/null || true
  wait "$HOST1_PID" "$HOST2_PID" 2>/dev/null || true
  "$BOT_BIN" --data-dir "$WORK/host1" "${BOT_RUN_WEBHOOK[@]}" >"$WORK/HOST1.out" 2>"$WORK/HOST1.err" &
  HOST1_PID=$!
  "$BOT_BIN" --data-dir "$WORK/host2" "${BOT_RUN[@]}" >"$WORK/HOST2.out" 2>"$WORK/HOST2.err" &
  HOST2_PID=$!
  await_connected HOST1 "$BOT_ID" 120
  await_connected HOST2 "$BOT_ID" 120
}

# Run one job on host 1 so it re-checks the App and reports (a webhook call is
# a job). The channel does not exist, so the alerts App (part 4) posts nothing either;
# the fixture App runs the raw body as a script and finds nothing to do.
nudge() {
  "$BOT_BIN" --data-dir "$WORK/host1" post --installation "$BOT_ID" --channel no-such-channel "nudge" >/dev/null 2>&1 || true
}

# Wait (up to $2 two-second rounds) until host 1 logs that it runs App hash $1, while the
# background approval flow (if any) is still going.
await_running() {
  for _ in $(seq 1 "$2"); do
    grep -q "running App $1" "$WORK/HOST1.err" 2>/dev/null && return 0
    if [ -n "${MAESTRO_PID:-}" ] && ! kill -0 "$MAESTRO_PID" 2>/dev/null; then
      echo "the approval flow ended before App $1 ran" >&2
      return 1
    fi
    nudge
    sleep 2
  done
  echo "host 1 never ran App $1" >&2
  cat "$WORK/HOST1.err" >&2
  exit 1
}

echo "==> host 1 starts with no state, with App v1, and prints its pairing code"
app_version v1
"$BOT_BIN" --data-dir "$WORK/host1" "${BOT_PAIR[@]}" >"$WORK/HOST1.out" 2>"$WORK/HOST1.err" &
HOST1_PID=$!
await_host HOST1 'code' 60
BOT_CODE="$(code_of HOST1)"
[ -n "$BOT_CODE" ] || { echo "no pairing code from host 1" >&2; cat "$WORK/HOST1.out" >&2; exit 1; }
echo "    code: $BOT_CODE"

G=(-e GROUP_NAME="$GROUP_NAME" -e BOT_NAME="$BOT_NAME" -e ALERT_TEXT="$ALERT_TEXT")


echo "==> 1/5 admin creates \"$GROUP_NAME\" and pairs the bot"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
  -e BOT_CODE="$BOT_CODE" -e BOT_APP_NAME=triage -e APP_HOST="$APP_HOST" "$HERE/.maestro/flows/bots.yaml"

echo "==> host 1 picks up the approval and joins the group"
BOT_ID="$(await_paired HOST1 180)"
[ -n "$BOT_ID" ] || { echo "host 1 printed no bot id" >&2; cat "$WORK/HOST1.err" >&2; exit 1; }
echo "    bot: $BOT_ID"
# The bot's user id: the flows open its page from its member row (`row-member-<id>`).
G+=(-e BOT_ID="$BOT_ID")
# The App hash of v1, which host 1 paired with: `app install` of the App it already runs prints it.
V1_HASH="$(install_app host1)"
echo "    v1: $V1_HASH"

echo "==> host 1 runs App v1 (approved when the bot was added) with the webhook on $WEBHOOK"
"$BOT_BIN" --data-dir "$WORK/host1" "${BOT_RUN_WEBHOOK[@]}" >"$WORK/HOST1.out" 2>"$WORK/HOST1.err" &
HOST1_PID=$!
await_connected HOST1 "$BOT_ID" 120

echo "==> host 2 asks to join the same bot"
"$BOT_BIN" --data-dir "$WORK/host2" add-host --bot "$BOT_ID" --name host-2 --artifact "$APP_DIR" >"$WORK/HOST2.out" 2>"$WORK/HOST2.err" &
HOST2_PID=$!
await_host HOST2 'code' 60
HOST_CODE="$(code_of HOST2)"
[ -n "$HOST_CODE" ] || { echo "no pairing code from host 2" >&2; cat "$WORK/HOST2.out" >&2; exit 1; }
echo "    code: $HOST_CODE"

echo "==> 2/5 admin adds host 2; running host 1 hands it the key"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e HOST_CODE="$HOST_CODE" "$FLOWS/3-add-host.yaml"
HOST2_BOT="$(await_paired HOST2 180)"
[ "$HOST2_BOT" = "$BOT_ID" ] || { echo "host 2 joined '$HOST2_BOT', not $BOT_ID" >&2; exit 1; }
"$BOT_BIN" --data-dir "$WORK/host2" "${BOT_RUN[@]}" >"$WORK/HOST2.out" 2>"$WORK/HOST2.err" &
HOST2_PID=$!
await_connected HOST2 "$BOT_ID" 120
nudge

echo "==> 3/5 (4a) admin checks the approval adding the bot made, narrows and updates the App; the driver swaps versions on the host"
A=(-e APP_HOST="$APP_HOST" -e APP_NEW_HOST="$APP_NEW_HOST")
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" "${A[@]}" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
  "$HERE/.maestro/flows/bot-app-approval.yaml" &
MAESTRO_PID=$!
await_running "$V1_HASH" 300
# Stage 2 narrows the approved App in place (a new approval of the same hash); only then is there
# an update to install. Swapping sooner puts v2 on the page while stage 2 still edits v1.
await_running "$V1_HASH under approval 2" 300
app_version v2
V2_HASH="$(install_app host1)"
install_app host2 >/dev/null
echo "    v2: $V2_HASH"
nudge
await_running "$V2_HASH" 300
# The refusal stage: the files are gone.
rm -rf "$APP_DIR"
nudge
wait "$MAESTRO_PID"
MAESTRO_PID=""

echo "==> 3/5 (4b) a commands App is approved, then a member picks its command (#2018)"
app_version commands
CMD_HASH="$(install_app host1)"
install_app host2 >/dev/null
restart_hosts
nudge
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
  -e APP_COMMAND="$APP_COMMAND" "$FLOWS/4b-approve-app.yaml"
for _ in $(seq 1 60); do grep -q "running App $CMD_HASH" "$WORK/HOST1.err" && break; nudge; sleep 2; done
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e APP_COMMAND="$APP_COMMAND" -e APP_REPLY="$APP_REPLY" \
  "$FLOWS/5-commands.yaml"

echo "==> 4/5 the alerts App is approved and the bot posts an alert through its webhook"
app_version alerts
ALERTS_HASH="$(install_app host1)"
install_app host2 >/dev/null
echo "    alerts: $ALERTS_HASH"
restart_hosts
nudge
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" -e MAESTRO_EMAIL="$ADMIN_EMAIL" \
  "$FLOWS/4c-approve-alerts.yaml"
await_running "$ALERTS_HASH" 60
"$BOT_BIN" --data-dir "$WORK/host1" post --installation "$BOT_ID" --channel General "$ALERT_TEXT"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" "$FLOWS/2-alert.yaml"
# A call with a wrong secret (bearer, then signature) is refused and posts nothing.
POSTED="$(grep -c 'posted [1-9]' "$WORK/HOST1.err" || true)"
for auth in "Authorization: Bearer pbw_wrong-$STAMP" "X-Pollis-Signature: sha256=$(printf '0%.0s' $(seq 1 64))"; do
  STATUS="$(curl -s -o /dev/null -w '%{http_code}' -X POST "http://$WEBHOOK/hooks/$BOT_ID" -H "$auth" \
    -H 'Content-Type: application/json' -d "{\"channel\":\"General\",\"text\":\"wrong secret $STAMP\"}")"
  [ "$STATUS" = 401 ] || { echo "webhook answered $STATUS to a wrong secret (${auth%%:*}), not 401" >&2; exit 1; }
done
sleep 5
[ "$(grep -c 'posted [1-9]' "$WORK/HOST1.err" || true)" = "$POSTED" ] || { echo "a wrong-secret call posted" >&2; exit 1; }
echo "    wrong secrets refused (401), nothing posted"

echo "==> 5/5 admin revokes host 2 and deletes the bot"
maestro --device "$DEVICE" test "${ENV_ARGS[@]}" "${G[@]}" "$FLOWS/4-revoke-delete.yaml"

echo "==> both hosts stop and forget the deleted bot"
kill "$HOST1_PID" "$HOST2_PID" 2>/dev/null || true
wait "$HOST1_PID" "$HOST2_PID" 2>/dev/null || true
HOST1_PID=""
HOST2_PID=""
for host in host1 host2; do
  "$BOT_BIN" --data-dir "$WORK/$host" forget --installation "$BOT_ID"
  if [ -n "$(ls -A "$WORK/$host/installations" 2>/dev/null)" ]; then
    echo "$host still holds an installation after forget" >&2
    exit 1
  fi
done

echo "==> bots passed"
