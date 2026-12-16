#!/usr/bin/env bash
# Turn the /migrate page's screenshots (e2e/website-migrate-shots.spec.ts, written to $1) into the
# WebP files website/migrate.html shows. Needs cwebp (brew install webp).
#
#   MIGRATE_SHOTS=/tmp/migrate pnpm --filter @pollis/e2e e2e:ui website-migrate-shots --project chromium
#   scripts/website-migrate-shots.sh /tmp/migrate
set -euo pipefail

src="${1:?usage: scripts/website-migrate-shots.sh <directory of PNGs>}"
out="$(cd "$(dirname "$0")/.." && pwd)/website/media/migrate"
mkdir -p "$out"
for png in "$src"/*.png; do
  name="$(basename "$png" .png)"
  cwebp -quiet -q 82 -m 6 "$png" -o "$out/$name.webp"
done
ls -l "$out"
