#!/usr/bin/env bash
# A migration file that is on the base branch is never modified, renamed or deleted (#2545).
#
# Applied migrations are immutable: the runner records each version once (`schema_migrations`),
# so an edit to an applied file never reaches a database that already ran it, and dev and prod
# would quietly run different histories. A change to the schema is a new numbered file.
#
#   scripts/check-migrations-immutable.sh <base ref>    (e.g. origin/main)
set -euo pipefail

base="${1:?usage: check-migrations-immutable.sh <base ref>}"
dirs=(pollis-schema/migrations pollis-schema/migrations-log)

changed="$(git diff --no-renames --diff-filter=MDT --name-only "$base"...HEAD -- "${dirs[@]}")"
if [ -n "$changed" ]; then
  echo "These migrations are already on $base and must not change; add a new numbered migration instead:" >&2
  echo "$changed" | sed 's/^/  /' >&2
  exit 1
fi
echo "No migration on $base was changed."
