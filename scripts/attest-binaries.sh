#!/usr/bin/env bash
#
# attest-binaries.sh — emit binary-transparency BinaryRecord leaves for one
# released tag (issue #453, Phase 2 "attest-and-log").
#
# For each shipped platform artifact it computes:
#   * payload_sha256  — the reproducible payload, hashed deterministically with
#     the signing material excluded. For Linux (AppImage/deb/rpm) the shipped
#     bytes ARE that payload (Tauri's minisign signature is detached), so it is
#     hashed here. For macOS/Windows the build job derives it from the artifact it
#     ships, normalizing that platform's per-signing material back out first
#     (sha_macos_payload / sha_windows_payload, #750), and publishes the digest as
#     a `*.payload-sha256` sidecar (see desktop-release.yml). This script reads
#     that sidecar rather than re-hashing the signed artifact raw: a leaf over
#     signed bytes embeds a per-signing CMS/Authenticode signature (and, on macOS,
#     an Apple-minted notarization ticket) and is unreproducible by construction,
#     forever, by anyone — worse than no leaf (#603/#704).
#   * artifact_sha256 — the SHIPPED, signed file's own sha256.
# and emits the leaves the `binaries` tenant consumes (see
# verifiable-log-builder/src/binaries.rs, matched field-for-field):
#   * platforms whose shipped file embeds a signature (macOS dmg, Windows nsis)
#     get TWO leaves — a `payload` leaf then a `signed` leaf, joined by the
#     shared payload_sha256 (payload FIRST, so the invariant's payload/signed
#     pairing rule is satisfied);
#   * platforms whose shipped bytes ARE the reproducible payload (Linux
#     AppImage/deb/rpm — Tauri's minisign signature is detached, and deb/rpm are
#     not signed here) get ONE `payload` leaf with artifact_sha256 == payload_sha256.
#   * every bundle EXCEPT the AppImage additionally gets an `exe` leaf holding the
#     sha256 of the main executable as installed. That leaf is what makes the
#     in-app "Verify this build" check work: a running app can hash the file it
#     is executing, but it can reproduce neither a sha_tree of an extracted
#     directory nor the installer file, so `payload` leaves are unmatchable from
#     inside an install. The AppImage needs no `exe` leaf — its shipped bytes ARE
#     the payload and the running app hashes them directly via $APPIMAGE, which
#     is a strictly stronger check (whole payload, not just the main binary).
#   * the macOS updater bundle (`.app.tar.gz`, what the auto-updater downloads)
#     gets a `signed` leaf of bundle `app`, bound to the dmg's payload (#2315): the
#     app installs only an update whose bytes are logged. The other platforms'
#     updaters download the installers already logged above.
#   * the release's SBOM gets a `payload` leaf after the binaries (bundle
#     `sbom`, platform and arch `any`; #1848, see the end).
#
# Output: a JSON array of BinaryRecords (this tag only) at $OUT, in publish
# order. The caller (desktop-release.yml) merges it into the accumulating
# records JSON on R2 and hands that to `builder build-binaries`.
#
# Reproducibility caveat (P2 vs P5): the macOS/Windows payload digest is computed
# in the build job with the signing material normalized out, so the `payload` leaf
# is no longer unreproducible by construction — and since #750 it is derived from
# the SHIPPED artifact, so an outsider holding the public .dmg/.exe can recompute
# it. It remains best-effort as a *rebuild-from-source* claim: since #877 the
# toolchain recipe records the real rustc/node/pnpm and a DATED runner image
# version rather than "unknown" and a floating label, but GitHub publishes no
# image digest to pin, and macOS/Windows have no
# `--remap-path-prefix` / matching-runner reproducer yet
# (docs/reproducible-builds-residuals.md §1–§2, docs/verifiable-builds-design.md
# §1.5, §6). What this delivers is the correct LEAF STRUCTURE and — for every
# platform — a payload hash over signature-free bytes bound to the signed wrapper.
set -euo pipefail

: "${RELEASE_TAG:?RELEASE_TAG required (e.g. v1.3.0)}"
: "${COMMIT:?COMMIT required (40-hex git sha)}"
: "${SOURCE_DATE_EPOCH:?SOURCE_DATE_EPOCH required (tag commit unix seconds)}"
: "${ARTIFACTS_DIR:?ARTIFACTS_DIR required (downloaded artifact root)}"
: "${OUT:?OUT required (output records JSON path)}"

# The toolchain recipe is NOT defaulted here (#877). It is read per-platform from
# the sidecar the build job published — see load_toolchain below — and a missing
# one fails the release. These are set by load_toolchain, never by the caller.
RUSTC_VERSION=""
NODE_VERSION=""
PNPM_VERSION=""
RUNNER_IMAGE=""
PROVENANCE_BASE="${PROVENANCE_BASE:-cdn.pollis.com/releases/${RELEASE_TAG}}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

records="[]"

# sha_file / sha_tree — the ONE canonical payload-hashing implementation, shared
# byte-for-byte with the independent rebuilder (.github/workflows/rebuild-verify.yml)
# via this sourced helper. The party that LOGS a hash and the party that
# INDEPENDENTLY RECOMPUTES it MUST hash identically, or a rebuilder cries wolf on
# an incidental formatting difference. One copy, sourced here and there.
# (sha_tree reads SOURCE_DATE_EPOCH — already required above.)
# shellcheck source=scripts/lib/payload-hash.sh
. "$(dirname "$0")/lib/payload-hash.sh"

# emit <platform> <arch> <bundle> <artifact_name> <layer> <payload_sha> <artifact_sha>
#
# The toolchain recipe comes from the globals load_toolchain set for the platform
# currently being processed — deliberately NOT a per-call argument. Passing the
# runner image per call is how the old code came to hardcode `macos-latest` /
# `ubuntu-22.04` string literals at every call site, floating labels that named
# no particular image; reading one loaded manifest makes a wrong recipe
# impossible to introduce one call site at a time.
emit() {
  local rec
  [ -n "$RUSTC_VERSION" ] || { echo "::error::attest: emit called before load_toolchain"; exit 1; }
  rec="$(jq -n \
    --arg release_tag "$RELEASE_TAG" \
    --arg commit "$COMMIT" \
    --arg platform "$1" --arg arch "$2" --arg bundle "$3" \
    --arg artifact_name "$4" --arg layer "$5" \
    --arg payload_sha256 "$6" --arg artifact_sha256 "$7" \
    --arg rustc "$RUSTC_VERSION" --arg node "$NODE_VERSION" --arg pnpm "$PNPM_VERSION" \
    --arg runner_image "$RUNNER_IMAGE" \
    --argjson source_date_epoch "$SOURCE_DATE_EPOCH" \
    --arg provenance_uri "${PROVENANCE_BASE}/${4}.intoto.jsonl" \
    '{release_tag:$release_tag, commit:$commit, platform:$platform, arch:$arch,
      bundle:$bundle, artifact_name:$artifact_name, layer:$layer,
      payload_sha256:$payload_sha256, artifact_sha256:$artifact_sha256,
      toolchain:{rustc:$rustc, node:$node, pnpm:$pnpm, runner_image:$runner_image,
                 source_date_epoch:$source_date_epoch},
      provenance_uri:$provenance_uri}')"
  records="$(jq -c ". + [${rec}]" <<<"$records")"
  # One line per leaf. This script runs under `set -e` in a release-critical job,
  # so an unexpected non-zero exit anywhere kills it; without a progress trail the
  # only evidence is "exit code 1" with no indication of which bundle was being
  # processed. Cheap breadcrumbs beat re-running with `bash -x`.
  echo "attest: ${1}/${3} ${5} payload=${6:0:12}… artifact=${7:0:12}…"
}

# Shared, unit-tested helpers (`need`, `find_installed_bin`, MAIN_BIN). Kept in
# their own file so scripts/test-attest-helpers.sh can exercise them without a
# real release — every attest failure so far lived in this layer.
# shellcheck source=scripts/lib/attest-helpers.sh
. "$(dirname "$0")/lib/attest-helpers.sh"

need jq "build the BinaryRecord leaves"
need tar "unpack the .deb payload tarball"
need sha256sum "hash payloads and artifacts"

find_one() { find "$ARTIFACTS_DIR" -type f -name "$1" 2>/dev/null | head -1; }

# require_payload_digest <label> <manifest-glob> — echo the payload sha256 the
# build job computed for a signed platform, or hard-fail.
#
# The build job is where the normalization happens (it has codesign/stapler on
# macOS and python3 + the PE stripper on Windows), and it publishes the digest as
# a `*.payload-sha256` sidecar — a release asset, so the backfill path in
# attest-release.yml can fetch it too. A missing or malformed sidecar is a HARD
# FAILURE, never a skip: emitting a `payload` leaf over the raw signed bytes
# instead would log a hash nobody can ever reproduce, which is exactly the bug
# #603/#704 exist to kill. Tags predating WS3 published no such sidecar and
# legitimately cannot be attested for these platforms.
require_payload_digest() {
  local label="$1" glob="$2" file sha
  file="$(find_one "$glob" || true)"
  if ! sha="$(read_payload_sha256 "${file:-}")"; then
    echo "::error::attest: payload digest manifest for ${label} not found or"
    echo "::error::  invalid — looked for '${glob}' under ${ARTIFACTS_DIR}, got"
    echo "::error::  '${file:-<no match>}'. The build job must compute the payload"
    echo "::error::  digest with the signing material normalized out and publish it"
    echo "::error::  as the '${glob}' release asset (desktop-release.yml). A tag"
    echo "::error::  predating WS3 (#704) published none and cannot be attested for"
    echo "::error::  ${label} — see docs/reproducible-builds-residuals.md §1."
    exit 1
  fi
  printf '%s' "$sha"
}

# load_toolchain <label> <manifest-glob> — populate the recipe globals for the
# platform about to be emitted, or hard-fail.
#
# The build job for each platform writes `pollis-<tag>-<platform>.toolchain.json`
# recording the rustc/node/pnpm it actually used and the dated runner image it
# ran on (scripts/lib/attest-helpers.sh :: write_toolchain_manifest). This job
# has none of those tools — it only downloads artifacts — so the values MUST come
# from there.
#
# A missing or malformed manifest is a HARD FAILURE, exactly like the payload
# digest sidecar. Emitting a leaf with a defaulted recipe is what produced 258
# leaves reading `rustc: "unknown"` across v1.3.4 → v1.9.7 (#877): permanent,
# signed, append-only, and wrong. Tags released before this landed published no
# manifest and legitimately cannot be re-attested with a true recipe — that is
# the correct outcome, not a reason to default.
load_toolchain() {
  local label="$1" glob="$2" file
  file="$(find_one "$glob" || true)"
  RUSTC_VERSION=""; NODE_VERSION=""; PNPM_VERSION=""; RUNNER_IMAGE=""
  if [ -n "${file:-}" ]; then
    RUSTC_VERSION="$(read_toolchain_field "$file" rustc || true)"
    NODE_VERSION="$(read_toolchain_field "$file" node || true)"
    PNPM_VERSION="$(read_toolchain_field "$file" pnpm || true)"
    RUNNER_IMAGE="$(read_toolchain_field "$file" runner_image || true)"
  fi
  if [ -z "$RUSTC_VERSION" ] || [ -z "$NODE_VERSION" ] || [ -z "$PNPM_VERSION" ] || [ -z "$RUNNER_IMAGE" ]; then
    echo "::error::attest: build-recipe manifest for ${label} not found or invalid —"
    echo "::error::  looked for '${glob}' under ${ARTIFACTS_DIR}, got '${file:-<no match>}'."
    echo "::error::  Every BinaryRecord leaf embeds this recipe permanently in an"
    echo "::error::  append-only tree, so a leaf is NOT emitted with defaults (#877)."
    echo "::error::  The build job must call write_toolchain_manifest and upload the"
    echo "::error::  '${glob}' sidecar (desktop-release.yml). A tag released before"
    echo "::error::  #877 published none and cannot be attested with a true recipe."
    exit 1
  fi
  echo "attest: ${label} recipe — rustc ${RUSTC_VERSION}, node ${NODE_VERSION}," \
       "pnpm ${PNPM_VERSION}, image ${RUNNER_IMAGE}"
}

# emit_exe <platform> <arch> <bundle> <artifact_name> <payload_sha> <path-to-exe>
#
# The `exe` leaf: the main executable as installed, hashed alone. This is the
# ONLY leaf a *running* app can reproduce — `payload` leaves are a sha_tree of an
# extracted directory or the installer file, and an installed process has neither
# preimage. Bound to the enclosing payload leaf via the shared payload_sha256
# (the invariant's derived-layer pairing rule), so an exe leaf can never float
# free of a published, reproducible payload.
#
# Hard failure, never a skip: a release whose exe leaf is missing ships an app
# that cannot verify itself, which is precisely the bug this layer exists to fix.
# Better to break the release job loudly than to publish an unverifiable build.
emit_exe() {
  local platform="$1" arch="$2" bundle="$3" name="$4" pay_sha="$5" exe="$6"
  if [ -z "${exe:-}" ] || [ ! -f "$exe" ]; then
    echo "::error::attest: main executable not found for ${bundle} (looked for ${MAIN_BIN}" \
         "at '${exe:-<no match>}') — the in-app build check cannot work for this platform"
    echo "::error::  without it. If the bundle layout changed, update MAIN_BIN or the"
    echo "::error::  extraction for this bundle in scripts/attest-binaries.sh."
    exit 1
  fi
  emit "$platform" "$arch" "$bundle" "$name" exe "$pay_sha" "$(sha_file "$exe")"
}


# ── macOS: .dmg wraps a reproducible .app payload (payload + signed) ──
dmg="$(find_one '*.dmg' || true)"
if [ -n "${dmg:-}" ]; then
  name="pollis-${RELEASE_TAG}-macos.dmg"
  art_sha="$(sha_file "$dmg")"
  # payload_sha256 is the NORMALIZED payload of the shipped .app: the bundle inside
  # this very .dmg, with Apple's per-signing-operation material (CMS signature,
  # stapled ticket, _CodeSignature manifests) stripped back out before hashing.
  # Computed in the build job by sha_macos_payload and published as this sidecar.
  # Before #750 it was instead a hash of a SEPARATE unsigned build — a bundle that
  # existed only inside CI, which nobody outside could obtain and therefore nobody
  # could check. Deriving it from the shipped artifact makes the leaf falsifiable by
  # a stranger holding the public .dmg, and drops the release's dependence on rustc
  # compiling one source tree to identical bytes twice.
  pay_sha="$(require_payload_digest "macOS .dmg" '*macos.payload-sha256')"
  load_toolchain "macOS .dmg" '*macos.toolchain.json'
  need 7z "extract the .app payload from the .dmg"
  ex="$work/dmg"; mkdir -p "$ex"
  # We still open the SIGNED .dmg — but only to reach the installed Mach-O for the
  # `exe` leaf below (what a running app hashes to self-verify), never for payload.
  # The .dmg carries the standard "drag to /Applications" symlink, on which p7zip
  # prints "Dangerous link path was ignored" and returns non-zero even though it
  # correctly skips only that symlink and extracts the .app. Tolerate the exit and
  # let the .app-present check be the real gate (a genuine failure leaves no .app).
  7z x -y -o"$ex" "$dmg" >/dev/null 2>&1 || true
  app="$(find "$ex" -maxdepth 4 -name '*.app' -type d | head -1 || true)"
  [ -n "${app:-}" ] || { echo "::error::attest: no .app payload found inside ${dmg}"; exit 1; }
  emit darwin aarch64 dmg "$name" payload "$pay_sha" "$pay_sha"
  emit darwin aarch64 dmg "$name" signed  "$pay_sha" "$art_sha"
  # The Mach-O the user actually runs, inside the signed bundle — bound to the
  # normalized payload via the shared pay_sha.
  emit_exe darwin aarch64 dmg "$name" "$pay_sha" "$app/Contents/MacOS/$MAIN_BIN"

  # The macOS UPDATER bundle (#2315): the `.app.tar.gz` the auto-updater downloads
  # and unpacks over the installed app. The desktop app refuses an update whose
  # downloaded bytes are not a logged artifact of that release, so this leaf is
  # what lets a macOS install update at all. It is a `signed` leaf of bundle `app`
  # (the same notarized `.app` the .dmg wraps, packed by the bundler), bound to the
  # dmg's payload leaf above via the shared pay_sha. Windows, AppImage, deb and rpm
  # need no extra leaf: the updater downloads exactly the installer logged above.
  #
  # Bound by evidence, not by assumption: the Mach-O inside the tarball must hash
  # to the dmg's `exe` leaf, or the two are different builds and the release's
  # attestation fails (updater_bundle_sha, scripts/lib/attest-helpers.sh).
  #
  # UPDATER_BUNDLES=required (the default) hard-fails without the tarball: a
  # release whose updater bundle is unlogged cannot be installed by the updater.
  # `skip` is for backfilling a tag released before #2315 (attest-release.yml),
  # whose GitHub release does not carry the tarball.
  updater="$(find_one '*.app.tar.gz' || true)"
  case "${UPDATER_BUNDLES:-required}" in
    required|skip) ;;
    *)
      echo "::error::attest: UPDATER_BUNDLES must be 'required' or 'skip', got '${UPDATER_BUNDLES}'"
      exit 1
      ;;
  esac
  if [ -n "${updater:-}" ]; then
    # Exits under set -e, after updater_bundle_sha has said why.
    updater_sha="$(updater_bundle_sha "$updater" "$app/Contents/MacOS/$MAIN_BIN")"
    emit darwin aarch64 app "$(basename "$updater")" signed "$pay_sha" "$updater_sha"
  elif [ "${UPDATER_BUNDLES:-required}" = "required" ]; then
    echo "::error::attest: macOS updater bundle (*.app.tar.gz) missing under ${ARTIFACTS_DIR}."
    echo "::error::  The desktop app installs only logged updates, so a release without this"
    echo "::error::  leaf cannot reach macOS. To backfill a tag released before #2315, set"
    echo "::error::  UPDATER_BUNDLES=skip."
    exit 1
  fi
fi

# ── Windows: NSIS .exe wraps a normalized exe+resources payload (payload + signed) ──
exe="$(find_one '*.exe' || true)"
if [ -n "${exe:-}" ]; then
  name="pollis-${RELEASE_TAG}-windows.exe"
  art_sha="$(sha_file "$exe")"
  # payload_sha256 is the NORMALIZED payload of the shipped installer: the tree
  # inside this very .exe, with the Authenticode material (certificate table plus
  # the PE checksum signtool recomputes over it) stripped from every executable
  # before hashing. Computed in the build job by sha_windows_payload and published
  # as this sidecar. Before #750 it was instead a hash of a SEPARATE unsigned
  # build — an installer that existed only inside CI, which nobody outside could
  # obtain and therefore nobody could check. Deriving it from the shipped artifact
  # makes the leaf falsifiable by a stranger holding the public .exe, and drops the
  # release's dependence on rustc compiling one source tree to identical bytes
  # twice (which failed the v1.8.3 release twice in a row).
  pay_sha="$(require_payload_digest "Windows NSIS .exe" '*windows.payload-sha256')"
  load_toolchain "Windows NSIS .exe" '*windows.toolchain.json'
  need 7z "extract the file tree from the NSIS installer"
  ex="$work/nsis"; mkdir -p "$ex"
  # We unpack the SIGNED installer here only to reach the installed exe for the
  # `exe` leaf below — that leaf is deliberately the SIGNED bytes, since it is what
  # a running app hashes to verify itself. The payload digest is not recomputed
  # here; it comes from the sidecar above.
  7z x -y -o"$ex" "$exe" >/dev/null
  # Drop installer scaffolding that is not part of the payload.
  rm -rf "$ex/\$PLUGINSDIR" "$ex/Uninstall.exe" 2>/dev/null || true
  emit windows x86_64 nsis "$name" payload "$pay_sha" "$pay_sha"
  emit windows x86_64 nsis "$name" signed  "$pay_sha" "$art_sha"
  # NSIS lays the install tree out flat, so the exe sits at the extraction root —
  # bound to the normalized payload via the shared pay_sha.
  emit_exe windows x86_64 nsis "$name" "$pay_sha" "$ex/${MAIN_BIN}.exe"
fi

# ── Linux: the shipped bytes ARE the reproducible payload (payload-only) ──
#
# All three Linux bundles come out of the same build-linux job, so they share one
# recipe manifest — loaded once here rather than per bundle.
# `find_one` echoes an empty string and still exits 0 when nothing matches (it
# ends in `head -1`), so presence is tested on the VALUE, never the exit status.
if [ -n "$(find_one '*.AppImage')$(find_one '*.deb')$(find_one '*.rpm')" ]; then
  load_toolchain "Linux bundles" '*linux.toolchain.json'
fi
appimage="$(find_one '*.AppImage' || true)"
if [ -n "${appimage:-}" ]; then
  name="pollis-${RELEASE_TAG}-linux.AppImage"
  sha="$(sha_file "$appimage")"
  emit linux x86_64 appimage "$name" payload "$sha" "$sha"
fi
deb="$(find_one '*.deb' || true)"
if [ -n "${deb:-}" ]; then
  name="pollis-${RELEASE_TAG}-linux.deb"
  sha="$(sha_file "$deb")"
  emit linux x86_64 deb "$name" payload "$sha" "$sha"
  # Unpack the package filesystem to reach the installed executable — a running
  # deb install's `current_exe()` IS `/usr/bin/pollis`, so that file's hash is
  # what the app will present.
  need dpkg-deb "unpack the .deb to reach its installed executable"
  ex="$work/deb"; mkdir -p "$ex"
  dpkg-deb --fsys-tarfile "$deb" | tar -xf - -C "$ex"
  emit_exe linux x86_64 deb "$name" "$sha" "$(find_installed_bin "$ex")"
fi
rpm="$(find_one '*.rpm' || true)"
if [ -n "${rpm:-}" ]; then
  name="pollis-${RELEASE_TAG}-linux.rpm"
  sha="$(sha_file "$rpm")"
  emit linux x86_64 rpm "$name" payload "$sha" "$sha"
  # bsdtar (libarchive) reads the .rpm directly. The obvious `rpm2cpio | cpio`
  # was tried first and failed in CI with a bare exit 1 and no diagnostic: cpio
  # was run `--quiet`, and the two-process pipeline under `set -o pipefail` gives
  # no indication of which half died or why. One tool, no pipeline, no cwd
  # juggling, and it handles whatever payload compression the rpm uses.
  need bsdtar "unpack the .rpm to reach its installed executable"
  ex="$work/rpm"; mkdir -p "$ex"
  bsdtar -xf "$rpm" -C "$ex"
  emit_exe linux x86_64 rpm "$name" "$sha" "$(find_installed_bin "$ex")"
fi

# ── Release documents: the SBOM, after the binaries (#1848) ──
#
# The CycloneDX SBOM published next to the installers gets a leaf, so a later,
# quieter SBOM cannot replace the one a release shipped without the swap
# showing in the log. The frozen BinaryRecord carries it unchanged — no new
# Layer variant, which every verifier already deployed would fail to decode —
# told apart by `bundle` (`sbom`), with platform and arch `any` (one document
# covers every platform) and `layer: payload`
# (nothing re-signs a document after it is logged, so artifact == payload).
# verifiable-log-builder/src/binaries.rs :: ReleaseDocument enforces that shape.
#
# The recipe is the sbom job's own (it ran the generator), from its
# `*-sbom.toolchain.json` sidecar — never borrowed from a build job.
#
# RELEASE_DOCUMENTS=required (the default) hard-fails when the SBOM or the
# sidecar is missing: a release must not lose its SBOM leaf quietly.
# `skip` attests the installers only, for backfilling a tag released before
# #1848, which published no sbom recipe sidecar (attest-release.yml).
case "${RELEASE_DOCUMENTS:-required}" in
  required)
    sbom="$(find_one "pollis-${RELEASE_TAG}.cdx.json" || true)"
    if [ -z "${sbom:-}" ]; then
      echo "::error::attest: SBOM missing — want pollis-${RELEASE_TAG}.cdx.json under"
      echo "::error::  ${ARTIFACTS_DIR}. The sbom job in desktop-release.yml publishes it."
      echo "::error::  To backfill a tag released before #1848, set RELEASE_DOCUMENTS=skip."
      exit 1
    fi
    load_toolchain "release documents" '*-sbom.toolchain.json'
    sha="$(sha_file "$sbom")"
    emit any any sbom "$(basename "$sbom")" payload "$sha" "$sha"
    ;;
  skip)
    echo "attest: RELEASE_DOCUMENTS=skip — no SBOM leaf for ${RELEASE_TAG}"
    ;;
  *)
    echo "::error::attest: RELEASE_DOCUMENTS must be 'required' or 'skip', got '${RELEASE_DOCUMENTS}'"
    exit 1
    ;;
esac

count="$(jq 'length' <<<"$records")"
[ "$count" -gt 0 ] || { echo "::error::attest: no artifacts found under ${ARTIFACTS_DIR}"; exit 1; }

jq '.' <<<"$records" > "$OUT"
echo "attest: wrote ${count} BinaryRecord leaf/leaves for ${RELEASE_TAG} -> ${OUT}"
