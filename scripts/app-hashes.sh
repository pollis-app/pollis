#!/usr/bin/env bash
# Build every App in apps/ and print "<app> <App hash>", one per line (#2431).
# CI runs it on Linux and on macOS and compares the output: the same source
# must give the same App hash on any machine. An App that publishes its hash
# in APP_HASH must also match it.
#
# Needs pollis-app-dev (POLLIS_APP_DEV_BIN or PATH) and a built sdk/ts.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cli="$root/sdk/ts/cli/dist/main.js"
status=0
for dir in "$root"/apps/*/; do
  app="$(basename "$dir")"
  if [ -f "$dir/package.json" ]; then
    (cd "$dir" && pnpm install --frozen-lockfile --ignore-workspace >&2)
  fi
  out="$(node "$cli" app build --dir "$dir")"
  hash="$(printf '%s\n' "$out" | sed -n 's/^App hash: //p')"
  if [ -z "$hash" ]; then
    printf '%s\n' "$out" >&2
    echo "$app: no App hash in the build output" >&2
    exit 1
  fi
  echo "$app $hash"
  if [ -f "$dir/APP_HASH" ] && [ "$(tr -d '[:space:]' < "$dir/APP_HASH")" != "$hash" ]; then
    echo "$app: builds to $hash, but its APP_HASH is $(cat "$dir/APP_HASH") (see apps/$app/README.md)" >&2
    status=1
  fi
done
exit "$status"
