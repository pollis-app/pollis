# Deployments — what we build, where each directory goes, and how it ships

The single map of **every product and service this repo produces**, which
directories/crates build into each, the GitHub Actions workflow that builds or
deploys it, and where it runs. New here? Start with this file to understand what
the codebase actually *ships*. Keep it updated when a build/deploy pipeline
changes.

There are **6 shipped executables/sites**, **5 running backend services**, and
**2 managed data layers**. The repo's workflows split into build/deploy
pipelines (the outputs above), always-on CI gates (unit tests and smoke/build
checks only, #2022), on-demand E2E and integration runs, and dispatch-only
verification / ops tools. Each is accounted for below — if you are about to
delete a workflow because it "looks unused", check its row first; most of them
are idle **by design**.

The controls that protect these pipelines but live in **GitHub settings** rather than in
this repository — the `main` ruleset, `v*` tag protection, release secrets in
Environments with required reviewers, fork-PR and dispatch restrictions — are
`docs/ci-trust.md`. A workflow can pin its actions and drop its permissions; it cannot
stop someone moving the tag that fires it.

**Cloudflare account.** Every Cloudflare resource (the `pollis.com` zone, DS Workers and Containers, Secrets Store, R2, Pages, archon) lives in the **dan@pollis.com** account `6011b778aed6d55aea9f225f3c8aa110`. Everything moved there from the personal account on 2026-10-31. The `pollis.com` registration is with Cloudflare Registrar in the same account (auto-renew on, DNSSEC on; moved from Vercel in #1656). The account id is part of the client trust config: desktop and mobile builds bake in `R2_S3_ENDPOINT` (`https://<account>.r2.cloudflarestorage.com/...`), and `PresignedUrl::parse` rejects presigned URLs on any other origin. So moving R2 to another account breaks media on every shipped build until a new desktop release and mobile build go out.

---

## Directory → output map

| Directory | What it is | Ships as part of |
|---|---|---|
| `src-tauri/` | Tauri desktop host (the shipping shell): `tauri::Builder`, `invoke_handler`, window/tray/lifecycle | **Desktop app** |
| `frontend/` | React/TS renderer (Vite) — the desktop UI, and the browser dev target | **Desktop app** (+ `pnpm dev:frontend`) |
| `pollis-core/` | Reusable Rust core (auth, MLS, groups/channels/DMs, messages, DB, media) — no shell dependency | **Desktop app, CLI, Mobile** (shared) |
| `pollis-tui/` | Headless terminal client (`pollis` binary, ratatui) on `pollis-core` — no Tauri | **CLI** |
| `pollis-delivery/` | The Delivery Service (DS): axum server, sole writer to Turso, MLS commit serialization; its front-door Worker also serves the mobile OTA updates (`worker/updates.ts`, `api.pollis.com/updates/`, #1250 — holds no key) | **DS** (backend service) + **Update server** |
| `pollis-relay/` | Closed-overlay relay: QUIC-in / allowlisted TCP-dial-out byte pipe, offline device-cert auth, no Turso creds (`pollis-relay` binary) | **Relay pool** (backend service) |
| `pollis-capture-{linux,macos,proto}/` | Screen-capture helpers for the desktop media pipeline | **Desktop app** (media stack) |
| `mobile/` | React Native / Expo app, consumes `pollis-core` via uniffi bindings | **Mobile store builds** (TestFlight + Play internal/closed testing; built and uploaded by hand) + **Android sideload APK** (pollis.com/android) + **Mobile OTA updates** (its JS/assets, `mobile/scripts/ota-publish.ts`) |
| `verifiable-log/` | Core Merkle tree / STH / inclusion-proof crate | **Transparency log** + **pollis-verify** |
| `verifiable-log-builder/` | Builds the commit-log / account-key / **binaries** tenant trees | **Transparency log** (build side) |
| `verifiable-log-serve/` | Static read API + the `pollis-verify` auditor CLI | **Transparency log** (serve) + **pollis-verify** |
| `website/` | Static marketing site (HTML/CSS/JS) | **Website** |
| `livekit/` | LiveKit + nginx compose/ingress config | **LiveKit media stack** (backend service) |
| `assets/`, `readme/` | Icons/assets, README media | packaging/support (not standalone outputs) |
| `e2e/` | WebDriver end-to-end tests (real binary + WebKitGTW) | CI / local only — not shipped |
| `supply-chain/` | cargo-vet audit ledger (`audits.toml`, `config.toml`, `imports.lock`) | CI gate input (not shipped) |
| `scripts/`, `docs/`, `.github/` | build/deploy scripts, docs, CI workflows | tooling |

---

## Products (user-facing — built + distributed)

### 1. Desktop app (Tauri)
- **From:** `src-tauri/` + `frontend/` + `pollis-core/` + `pollis-capture-*`
- **Pipeline:** `.github/workflows/desktop-release.yml` — triggered by a `git tag v*` push (the whole ceremony: version stamp, signed macOS DMG/ZIP, Windows via Azure Trusted Signing, Linux .deb/.rpm/.AppImage + AUR, R2 upload, GitHub release, `latest.json` + Tauri updater manifests, and `apply-migrations` to prod Turso). **Build-job environment = the `option_env!` recipe and nothing else.** The `build-*` jobs write only the public endpoint URLs/keys the client bakes (`R2_S3_ENDPOINT`, `R2_PUBLIC_URL`, `LIVEKIT_URL`, `POLLIS_DELIVERY_URL`, `POLLIS_OVERLAY_DIRECTORY_{URL,KEY}`) to `$GITHUB_ENV`; the account-wide R2 write key and `CLOUDFLARE_ACCOUNT_ID` reach only the `aws s3` steps of the `release`/`provenance` jobs as step-scoped `env:` straight from `secrets.*`, and the LiveKit API key/secret never enter this workflow at all (they used to sit in every build job's environment with no consumer — readable by every `build.rs`, proc-macro, pnpm lifecycle script and third-party action). `scripts/check-build-recipe.py` fails `scripts-check.yml` on any build-job export outside the recipe and on any `secrets.*` export via `$GITHUB_ENV` anywhere in the release workflows; `scripts/test-check-build-recipe.sh` proves it goes red.
- **Ships to:** `cdn.pollis.com/releases/<version>/…` + auto-update manifests. **The manifests go out last (#2315):** the `publish-update-manifests` job waits (up to 90 min, `scripts/wait-for-logged-release.sh`) until `verify.pollis.com` lists every updater artifact of the tag, because the desktop app installs only updates it finds in the binaries transparency log. If `attest-and-log` or `transparency-publish` fails, no manifest moves and clients stay on the previous release; fix the cause, then re-run the workflow run's failed jobs (`attest-and-log` is idempotent). Install: the download cards / `curl … cdn.pollis.com/releases/install.sh | bash` on the site.
- **Release notes (#1916):** `CHANGELOG.md` holds one `## vX.Y.Z — YYYY-MM-DD` entry per release, written before the tag is pushed. The `release` job's "Read this release's CHANGELOG entry" step runs `scripts/changelog-section.mjs <tag>` and the text goes (via the job's `release_notes` output, to `publish-update-manifests`) into the `notes` field of every updater manifest (`update.json`, `update-<bundle type>.json`) and under "What changed" in the GitHub release body. The desktop app reads it from the feed it already checks for updates (`get_latest_release_notes`) and shows it on Software Update. The step is `continue-on-error`, the script always exits 0, and an empty result just omits `notes`: a missing entry or a changed heading gives a release without notes, never a failed release. Mobile is not part of this: the App Store and Google Play deliver and describe mobile updates (`mobile/store/release-notes/`).
- **Per-release evidence published alongside the installers** (#877): a CycloneDX SBOM
  (`pollis-<tag>.cdx.json`, Rust + JS from the lockfiles, generated by the `sbom` job; also
  published under `releases/oss/desktop/`, see "Open-source evidence" below). It is a SLSA
  provenance subject with a cosign signature, so its digest is anchored in Rekor, and since #1848
  it is a leaf in the binaries transparency log, logged by `attest-and-log` after the installers
  (bundle `sbom`, platform `any`; `docs/transparency.md` → "Release documents in the binaries
  tree"). The `sbom` job writes its own recipe sidecar (`pollis-<tag>-sbom.toolchain.json`) for
  that leaf. Plus one build-recipe sidecar
  per platform (`pollis-<tag>-<platform>.toolchain.json`) recording the exact rustc/node/pnpm and
  the dated runner image. The sidecars are what `scripts/attest-binaries.sh` reads to fill each
  transparency leaf's `toolchain` object — it **hard-fails** rather than recording `"unknown"`, so
  a build job that cannot report its toolchain fails the attest instead of publishing a permanent
  false recipe.
- **Both install scripts verify what they download** (#877). `install.sh` hashes the artifact and
  requires it to appear in the transparency log at `verify.pollis.com` — a *different origin* from
  the CDN, which is the whole point, since a hash served by the same host that served the binary
  proves nothing — then runs `cosign verify-blob` when cosign is present; an unreachable log warns
  and continues, or aborts under `POLLIS_REQUIRE_VERIFY=1`. `cli-install.sh` has no binaries-tree
  leaf (the tree covers desktop bundles), which is why `cli-release.yml` gained a `provenance-cli`
  job. Since #1337 it **refuses an unverified binary by default**: cosign when installed (the
  strong path — certificate chain, signature and Rekor inclusion checked locally), otherwise the
  download's SHA-256 is looked up in GitHub's attestation store
  (`api.github.com/repos/pollis-app/pollis/attestations/sha256:<hex>`, also a different origin
  from the CDN, writable only by a workflow in this repo) and must match a SLSA statement naming
  this platform's file name, that digest and `cli-release.yml` run from the tag `v<version>` as the
  builder; the cosign identity is likewise pinned to `…/cli-release.yml@refs/tags/v<version>`, so an
  older genuine release or a branch build cannot pass as the current one. A cosign failure alone
  falls through to the attestation check (Rekor/TUF can be unreachable); a download GitHub's
  attestations contradict aborts and is deleted; one that cannot be checked (no attestation, an
  unreadable answer, GitHub unreachable or rate-limited) aborts unless `POLLIS_SKIP_VERIFY=1`, the
  documented opt-out. Any existing `pollis` is replaced only after verification. This guards against
  a wrong *binary*; the script itself comes from the same CDN, so it is no defence against a
  malicious script. Because the installer now refuses what it cannot verify, `cli-release.yml`
  announces a release (`latest.json` + `cli-install.sh`, job `announce-cli`) only after
  `provenance-cli` has published the attestation and signatures.
  `scripts/test-cli-install-verify.sh` runs the real matcher in CI.
- **R2 retention:** the release job keeps only the **latest 3** `releases/v*/` version directories on R2 — **installers only, since #877**: the prune now retains `*.intoto.jsonl`, `*.sig`, `*.pem`, `*.cdx.json`, `*.toolchain.json` and `*.payload-sha256` forever, because each binary-transparency leaf permanently records a `provenance_uri` under that prefix and deleting it made an append-only record point at nothing. It prunes older versions **at release time** (count-based, not an R2 lifecycle/age rule — an age rule would delete the *current* release if releases went quiet). It never prunes the version it just published, the top-level `install.sh`/`latest.json`/`update-*.json`, the `releases/latest/` alias, or `cli/`. **GitHub Releases remain the permanent archive** of every version's installers, and the transparency log retains every binary hash — so R2 only needs a small rolling window (the updater/install.sh/AUR/website reference only the latest, plus a couple for rollback headroom). The no-JS website download links point at the stable `releases/latest/pollis-latest-*` alias (overwritten each release, never pruned).
- **AUR (`pollis`) is best-effort, and a green release run does not prove it landed.** The AUR step is `continue-on-error` on purpose, so an AUR outage cannot fail a release whose installers are already published. It annotates every failure with `::error::` — check the run page, or just ask the AUR: `curl -s 'https://aur.archlinux.org/rpc/v5/info?arg[]=pollis' | jq -r '.results[0].Version'`. If it lags the latest tag, run `aur-republish.yml` (below); no rebuild needed.
- **The AUR PKGBUILD lives *only* in the `scripts/publish-aur.sh` heredoc** — that script is the sole writer of `aur/pollis.git`, and it regenerates the whole file every release rather than patching what is there. There is deliberately no checked-in `aur/PKGBUILD` to edit: one used to exist, went stale at the Electron-era `1.0.43`, and was pure trap — editing it changed nothing about what the AUR served. Package changes (deps, layout, `package()`) go in the heredoc.
- **`package()` rewrites the `.desktop` `Exec=` to an absolute `/usr/bin/pollis`.** Tauri emits a bare `Exec=pollis`, resolved through `$PATH`, so any earlier `pollis` on the PATH hijacks the menu entry. Two land on Arch routinely: `install.sh`'s AppImage branch writes `~/.local/bin/pollis` (Arch used to always take that branch — it only picks .deb/.rpm when dpkg/dnf exist; **fixed in #821**: `install.sh` now detects `pacman` and points at the AUR package instead of laying down a shadowing AppImage, with `POLLIS_FORCE_APPIMAGE=1` as the escape hatch and a `/usr/bin/pollis` shadow warning on every distro), and the **CLI product's binary is also named `pollis`** (see below), so a dev build shadows the desktop app. The failure is silent when the shadowing binary is a working AppImage — the menu keeps launching a stale version while pacman upgrades the real one underneath. `package()` fails the build if it cannot find an `Exec=` line to pin, rather than shipping a hijackable launcher.

### 2. CLI / terminal client (`pollis`)
- **From:** `pollis-tui/` + `pollis-core/` (headless, no Tauri)
- **Pipeline:** `.github/workflows/cli-release.yml` — a `v*` tag push (in lockstep with the desktop release, #1011) or `workflow_dispatch` (explicit version input — the workspace Cargo.toml version it falls back to is a placeholder). Builds per-platform binaries (Linux glibc-dynamic, macOS aarch64, Windows), each with the release version stamped in by `scripts/bump-version.sh` first so `pollis --version` is true (#1337). The macOS binary is **Developer ID signed (hardened runtime) and notarized** by `scripts/sign-macos-cli.sh` with the same `APPLE_*` secrets the desktop job uses, preflighted for emptiness before the build; a bare Mach-O cannot be stapled, so Gatekeeper fetches the ticket online the first time a quarantined (browser-downloaded) copy runs. Bakes prod service *endpoints* (DS, R2, LiveKit URLs) via `option_env!`; since #987 it bakes **no database credential of any kind** — the client talks only to the Delivery Service. Same containment rule as the desktop pipeline: the three `build-cli-*` jobs export only those endpoints to `$GITHUB_ENV`, and the R2 write key is step-scoped on the `publish-cli`/`provenance-cli` upload steps (checker-enforced, see above).
- **Ships to:** `cdn.pollis.com/releases/cli/<version>/…` + the `https://cdn.pollis.com/releases/cli/latest.json` manifest (which `cli-install.sh` fetches) + `cli-install.sh`. Install: `curl -fsSL https://cdn.pollis.com/releases/cli-install.sh | bash`.

### 3. Marketing website
- **From:** `website/`
- **Pipeline:** `.github/workflows/website-deploy.yml` — `workflow_dispatch` (deploy-button pattern; `main` stays always-deployable). It uploads `website/` with `wrangler pages deploy` (secret `CF_API_TOKEN`) and fails unless the project's canonical deployment is the dispatched commit. The Pages deploy hook stopped working at the #1265 org transfer: the project's git connection stays bound to `actuallydan`, and Cloudflare ignores an API change of the owner. Direct upload is accepted even though the project is git-connected, and it needs no Cloudflare GitHub App.
- **Ships to:** Cloudflare Pages → **pollis.com** / **www.pollis.com**.
- **Redirects:** `website/_redirects` (Cloudflare Pages format, `<from> <to> <status>`), uploaded with the rest of `website/`. When a page is removed or merged, list its old address there, both with and without `.html`, so links already out in the world keep working (the old bot pages: `/bots-developers` → `/bots#build`, `/bots-self-hosting` → `/bots#run`). Check it locally with `pnpm dlx wrangler@4.107.1 pages dev website --compatibility-date=2026-07-01`, which applies the same rules.
- **`/learn` section (Epic #589):** `website/learn.html` + `website/learn.js`. Video artifacts are **on R2**, served from `cdn.pollis.com/learn/media/*` (mp4/webm/poster) — **not** committed to git (#697; they were 77 MB of the clone). The caption tracks (`website/learn/media/<slug>.vtt`) are small text and **are** in git, deployed with the page (#1723): they are generated from the narration scripts by `node scripts/check-learn-sync.mjs --write` (without `--write` it checks the copies agree; `/sweep-claims` runs it). Animation sources + narration scripts live in `learn/manim/`; regenerate with `learn/manim/render.sh <Scene> <slug>` (see `learn/README.md`).
  - **Publishing a re-render:** `learn/manim/publish.sh <dir>` uploads every `.mp4`/`.webm`/`.jpg` in `<dir>` under `learn/media/`, with the content type set explicitly (R2 does not infer it), never overwrites an existing key, and checks the CDN answers 200. Objects are cached `immutable, max-age=1y`, so a changed video needs a new filename (e.g. `<slug>-r1723.mp4`) and a matching `src` in `learn.html`, not an overwrite. Upload before deploying the page.
  - Two traps worth knowing. `R2_S3_ENDPOINT` in Doppler is **path-style and already ends in `/pollis`**, so passing it alongside `--bucket pollis` writes to `pollis/<key>` — the objects land and the CDN 404s them. Use the bare account endpoint, exactly as `desktop-release.yml` builds it from `CLOUDFLARE_ACCOUNT_ID`. And `aws s3 sync` fails against R2 for a prefix that does not exist yet (it lists the destination and gets `NoSuchKey`) — use `cp --recursive`.
  - The `<video>` elements carry `crossorigin="anonymous"` because the media is now cross-origin; without it the browser refuses the `<track>` cue files. `cdn.pollis.com` reflects an `Access-Control-Allow-Origin` for both `pollis.com` and `www.pollis.com`, and www 308s to the apex, so both work.
  - Release retention only prunes `releases/v*/`, so the `learn/` prefix is never touched by it.
- **Trust-signal pages (#877)** — work the project already did and had never published:
  - `assurance.html` + `assurance.js` — per-release **rebuild verdicts**, the Kani/TLA+ results, the
    supply-chain posture, and signing-key custody/rotation. The verdict table renders
    `website/rebuild-ledger.json`.
  - `subprocessors.html` — who sees what, in what form, in which region; plus the honest relay-pool
    roster (first-party AWS only, four US regions, random 24 h placement, opt-in and off by default).
  - `device-security.html` — the lost/stolen-device path: how to revoke, and what a holder of the
    device can still read.
  - `retention.html` — the public retention and deletion policy, derived from
    `docs/metadata-retention-policy.md` (owner sign-off given 2026-08-28), including §6's answer to
    "what happens to the permanent append-only ledger when I delete my account".
  - `legal-requests.html` — the transparency report (legal demands received / complied with),
    updated by hand every six months: bump the coverage dates and the report table.
  - `assurance.html` §5 publishes both security reviews (#1091/#1102, #1161) with per-finding status.
  - `doc-page.css` — the shared long-form page shell these pages use, so the layout lives once.
  - `docs/operational-continuity.md` has no page of its own (`/continuity` was retired in #2459 and
    redirects to the FAQ's "if Pollis shuts down" answer). Its public parts live where a visitor looks
    for them: how to read a stalled log on `transparency.html#stalled-log`, the signing keys on
    `artifacts.html#signing-keys`, the providers on `subprocessors.html`. The handover order stays
    internal.
- **`website/rebuild-ledger.json` is regenerated after every rebuild-verify run — by a bot PR.**
  `scripts/rebuild-ledger.sh` rebuilds it from the public Actions API. `rebuild-ledger.yml` (#1041) runs
  that script when `rebuild-verify.yml` completes and opens (or force-updates) a PR from the fixed
  `bot/rebuild-ledger` branch; merging it is the only human step, and a non-green run's PR body asks for
  the red to be classified in `CLASSIFIED` first. `website-verify.yml` still runs `--check` daily and
  **fails** while that PR sits unmerged. It is a committed file rather than a write from
  `rebuild-verify.yml` itself because that workflow deliberately holds **no** `secrets.*` — that is what
  lets a third party fork and run it — so it must not be given credentials to publish its own verdict;
  the ledger workflow is a separate file with its own token for exactly that reason.
  **This depends on a repository setting**: *Settings → Actions → General → Workflow permissions →
  "Allow GitHub Actions to create and approve pull requests"* must stay **on**. With it off, the
  workflow still pushes `bot/rebuild-ledger` but `gh pr create` fails with a bare
  `GitHub Actions is not permitted to create or approve pull requests`, and the only ongoing symptom is
  `website-verify.yml` going red every day telling you to merge a PR that does not exist. That cost a
  week after v1.11.1. Both sides now name the setting in their error; `main`'s ruleset requires
  **0** approving reviews, so the toggle grants PR *creation* and no review bypass that did not
  already exist.
- **`website/retention.html` is PUBLISHED** (owner sign-off 2026-08-28, #877; it was previously held
  back in `docs/` precisely because Cloudflare Pages serves everything under `website/`, so "unlinked"
  is not "unpublished"). `docs/metadata-retention-policy.md` stays the engineering source of truth —
  every claim there cites its enforcing code — and the public page is derived from it. **Changing a
  retention period means editing the code, then that document, then this page, then deploying the
  site**; a published page that outlives the behaviour it describes is the exact defect the policy was
  written to avoid.
- **Service status is NOT served from this repo.** `status.pollis.com` is a separate property, built
  and deployed from the `archon` repo, and it already publishes service liveness, the running version
  and rolling daily uptime. Nothing under `website/` should grow a second status page: the two would
  disagree the moment one is deployed and the other is not. The two signals `archon` does not cover
  today — a written incident/postmortem record, and an alarm for the transparency publisher going
  quiet (an STH timestamp is frozen per tree size, so an abandoned log and an idle one serve
  byte-identical files, `docs/operational-continuity.md` §4) — belong there too, and are tracked
  separately rather than duplicated here.

### 4. pollis-verify (auditor CLI)
- **From:** `verifiable-log-serve/` (+ `verifiable-log*`)
- **Pipeline:** `.github/workflows/verifier-release.yml` — triggered by a `pollis-verify-v*` tag push (a `workflow_dispatch` builds run artifacts only, no Release). Builds the standalone verifier binaries, each with a per-asset `.sha256` checksum file, with the **pinned log public key** in the release body (ML-DSA-44 since #668, rotated to fresh material in #732). Lets any analyst independently verify the transparency log.
- **Ships to:** GitHub release assets. Subcommands: `remote` / `group` / `account` / `release` (verify the whole log, a conversation's commit chain, a user's key history, or a released version's binaries).
- **Versioning (#670):** this is the one output whose version lives in its own manifest. `verifiable-log-serve/Cargo.toml` carries a concrete `version` — deliberately **not** `version.workspace = true`, which would inherit the frozen `1.1.0` placeholder — so `--version` names the release tag an auditor downloaded. **Bump it in the PR that cuts the tag**; the workflow asserts `pollis-verify-v<version>` matches the manifest and fails the release if they drift. `--version` also prints the build's commit (`POLLIS_VERIFY_GIT_SHA`, set by `verifier-release.yml` and `rebuild-verify.yml`), or `source build` for a plain `cargo build` — so a local build is never mistaken for a release.

### 5. Android sideload APK (pollis.com/android)
- **From:** `mobile/` + `pollis-core/` (uniffi) — the same app as the Play listing, for people who will not use Google Play.
- **Pipeline:** `.github/workflows/mobile-apk-release.yml` — a `mobile-v<version>` tag push (the tag must equal `mobile/package.json` `version`), or `workflow_dispatch` (on a branch: a dry run that builds, runs every check and uploads the APK as a run artifact only; on a `mobile-v*` tag ref: re-publishes). **Independent of the desktop release**: `mobile-v*` cannot match the desktop/CLI `v*` glob, and this workflow triggers on nothing else, so neither ever fires the other; mobile and desktop do not version together. `build` job: release-profile 3-ABI `ubrn build android`, `expo prebuild`, `gradlew :app:assembleRelease` with `POLLIS_OTA=production` (a prod build: it takes signed OTA updates, and fails without the OTA certificate — #1250), `POLLIS_RELEASE_KEY=sideload` (the `withReleaseSigning` plugin's no-fallback key) and `POLLIS_ABI_SPLITS=true` (`withAbiSplits`: one APK per ABI — a universal APK measured ~210-261 MB against ~90 MB for the arm64-v8a split, because native libs ship uncompressed), then refuses to continue unless every APK has exactly its own ABI's native libs and `apksigner` shows one v2 signer whose cert SHA-256 equals `mobile/store/android-sideload-cert.sha256` (also shown on `website/android.html` — the job checks they agree), `aapt2` shows `com.pollis.mobile` at the `package.json` version and the `app.config.js` versionCode and not debuggable, and the raw Hermes bundle bytes name `api.pollis.com` and never `api-dev.pollis.com`, and the embedded `assets/app.config` says `extra.installChannel: "sideload"` (#1443: Account → App → Update opens pollis.com/android), and every APK's baked runtime version (`assets/fingerprint`) equals a Gradle-free `fingerprint:generate` — the OTA job's value — or no OTA would reach it (#1429). The build job then computes the APKs' binaries-tree leaves (`mobile/scripts/apk-attest.ts`, recipe from `scripts/lib/attest-helpers.sh` `write_toolchain_manifest`) and uploads them as the `apk-transparency-records` artifact, so a dry run shows exactly what a release would log. `publish` job (tag only; `contents: write`, `id-token`/`attestations: write` for provenance, `actions: write` to dispatch the log publish; each R2 key step-scoped): checks every `signed` leaf names one of the APKs it holds → SLSA provenance (`actions/attest-build-provenance`) at each leaf's `provenance_uri`, `cdn.pollis.com/releases/android/v<version>/<apk>.intoto.jsonl`, and asserts each resolves → **appends the leaves to the binaries accumulator, conditional on its ETag** (`mobile/scripts/ota-publish.ts log-append`, the OTA path; refused if the tag is already logged with different leaves) → only then uploads the APKs to R2, re-downloads both CDN URLs and `latest.json` and compares hashes → dispatches `transparency-publish.yml` → a GitHub Release (`make_latest: false`, so the repo's "Latest" stays the desktop). A publish that fails after the append is re-run with `gh run rerun <id> --failed`, which reuses the run's APKs; a fresh run rebuilds, and its different bytes are refused at the append.
- **Ships to:** `cdn.pollis.com/releases/android/v<version>/pollis-v<version>-android-<abi>.apk` for `arm64-v8a` / `armeabi-v7a` / `x86_64` (each + `.sha256`, plus `pollis-android-signing-cert.sha256`), stable aliases `releases/android/latest/pollis-latest-android-<abi>.apk`, and the manifest `releases/android/latest.json` (`version`, `version_code`, `signing_cert_sha256`, `pub_date`, `apks.<abi>.{url,sha256,size}`) that `website/android.html` reads. GitHub Releases is the permanent archive. R2, not Pages, because Cloudflare Pages caps a file at 25 MiB. The desktop prune only matches `releases/v[0-9]*/`, so it never touches `releases/android/`; there is no android prune (one APK per mobile release is negligible storage).
- **Signing:** a dedicated sideload key (`pollis-sideload`, RSA-4096), **not** the Play upload key. Doppler `prd_prod` → `prd_ci` → repo Actions secrets: `POLLIS_SIDELOAD_KEYSTORE_B64`, `POLLIS_SIDELOAD_STORE_PASSWORD`, `POLLIS_SIDELOAD_KEY_ALIAS`, `POLLIS_SIDELOAD_KEY_PASSWORD`. Because Play re-signs with Google's key, Play and sideload installs cannot update each other — `website/android.html` says so, along with "updates are manual" (the app has no update check). Details: `mobile/CLAUDE.md` → "Android sideload APK".
- **Transparency (#2470), from 1.0.47.** Release tag `mobile-v<version>`, `platform` `android`, `arch` the ABI (`arm64-v8a` / `armeabi-v7a` / `x86_64`), `bundle` `apk`, two leaves per APK in the desktop installers' shape: a `payload` leaf over the APK with its APK Signing Block removed (`apkPayload` in `mobile/scripts/apk/lib.ts`: the exact zip the signer was given, recomputable by anyone holding the APK; a JAR-signed APK is refused) and a `signed` leaf over the shipped file, bound by `payload_sha256`. The `signed` hash is what `sha256sum` of the download gives: `pollis-verify release https://verify.pollis.com mobile-v<version> --json` lists it, and `website/android.html` / `website/artifacts.html` show the check. Same frozen `BinaryRecord`; nothing in the verifier changed. No cosign signatures or SBOM leaf for the APK (the mobile SBOM is published by `oss-evidence.yml`).
- **Store builds are not logged** (decided in #2470). Apple re-signs (and encrypts) what the App Store delivers; Google Play generates and signs the split APKs it delivers from the uploaded bundle. No digest computed at release time is the file a phone runs, and the parts that do survive (Android code-transparency hashes of DEX and native code, which leave out the app's JS bundle and resources; iOS code-directory hashes, which an unmodified iPhone cannot read) would not let a user check the app they run. What the log covers on every install, store builds included, is the OTA JS (§6).

### 6. Mobile OTA updates (api.pollis.com/updates/)

- **From:** `mobile/` (the JS bundle + assets only; never `pollis-core` or anything native) via `mobile/scripts/ota-publish.ts`, served by the DS front-door Worker (`pollis-delivery/worker/updates.ts`, #1250). Runbook: `mobile/CLAUDE.md` → "OTA updates".
- **Pipeline:** `.github/workflows/mobile-ota-release.yml` — a `mobile-ota-*` tag push on a commit reachable from `main` (publish), or `workflow_dispatch` with `action` = `dry-run` (any ref; build + checks only), `publish` (a `mobile-ota-*` tag ref; re-run), `republish` (main; re-serve an earlier group's bytes under new update ids) or `rollback-to-embedded` (main; signed `rollBackToEmbedded` directives). `mobile-ota-` cannot match the desktop's `v*` or the APK's `mobile-v*`, and neither can match it. Jobs: `build` (expo export with prod `EXPO_PUBLIC_*`, fingerprint runtime versions, the store-build checks — bundle names `api.pollis.com`, never `api-dev`, only the four public `EXPO_PUBLIC_*` reads, no secret value in any file — unsigned manifests; no key, no write credential) → **`sign` in the `ota-signing` environment** (no reviewer — a `mobile-ota-*` tag push publishes unattended; deployment refs limited to `main` and `mobile-ota-*` tags; the only holder of `OTA_CODE_SIGNING_KEY`; bare node, no npm tree; re-derives every hash and the prod-DS check from the bytes before signing) → `publish` (upload bytes + archive to the `ota/` prefix of the release bucket `pollis`, with the existing `R2_ACCESS_KEY_ID` / `R2_SECRET_KEY` → SLSA provenance at each leaf's `provenance_uri` under `cdn.pollis.com/releases/mobile-ota/<tag>/` → **append to the binaries accumulator, conditional on its ETag** → flip the live pointers → re-fetch through `api.pollis.com/updates/` and verify signature + every hash → dispatch `transparency-publish.yml`). Logging happens **before** going live, so no update is served that the log does not hold.
- **Ships to:** phones running a store/sideload build made with `POLLIS_OTA=production` whose native **fingerprint** equals the update's runtime version. `expo-updates` checks on launch in the background and applies on the next cold start. The first such build is **1.0.2**; earlier builds never check.
- **Reach check (#1427):** `build` compares each runtime version with `mobile/store/runtime-versions.json`, the ledger of shipped binaries and their baked fingerprints. A publish that reaches no recorded binary fails; a platform that reaches none is a `::warning::`; a dry run only warns. Every store build adds its entry (`mobile/CLAUDE.md` → "OTA updates"). `build` also uploads `ota-fingerprint-sources` (`fingerprint:generate --debug` per platform) for diffing against a build machine.
- **Runtime-version aliases (#1446):** a ledger entry with `nativeIdenticalTo: <rv>` is a binary whose baked value is stray but whose native code equals the build of the same platform and commit carrying `<rv>` (the sideload APKs 1.0.14–1.0.16, #1429). Every update (and every republish/rollback) for `<rv>` is also issued under the alias as its own manifest — same bytes, own update id, `runtimeVersion` = the alias, **re-signed** (the runtime version is inside the signed body and the client launches only a matching one) — with its own live pointer and transparency leaves. Only aliases of the update's own runtime version count; `sign` re-checks each against its checkout's ledger. The Worker is unchanged: it serves each pointer by the requested runtime version.
- **Signing:** RSA-SHA256 code signing (`codeSigningCertificate` and `keyid` = the newest key in `mobile/store/ota-signing-keys.json`; today `mobile/store/ota-code-signing.pem`, `keyid: main`). Each runtime version is signed with the key its recorded binaries embed, so a key rollover never strands an installed build (#2306; `mobile/CLAUDE.md` → "OTA updates" → "Keys"). The app refuses unsigned or wrongly signed manifests and directives; the Worker never holds the key.
- **Transparency:** per update, three `binaries` leaves (`ota-manifest`, `ota-bundle`, `ota-assets`; `platform` ios/android, `arch` = runtime version, tag `mobile-ota-<group id>`), one `ota-directive` leaf per rollback directive. Same frozen `BinaryRecord`, same accumulator and tree as desktop; `pollis-verify release <base> mobile-ota-<group>` verifies them.
- **R2 retention:** none. Assets are content-addressed and shared across updates; the `ota/updates/` + `ota/groups/` archive is the republish source and is never pruned.

### 7. Mobile store builds (TestFlight / Google Play testing tracks)
- **From:** `mobile/` + `pollis-core/` (uniffi) — the same app and version as the sideload APK. Epics #342 (RN/Expo) + #339.
- **Status:** on **TestFlight** and Play's **internal + closed (`alpha`)** tracks since 1.0.0 (2026-10-02); not on the App Store or Play Store yet. Each version is a `mobile/package.json` bump PR shipped the same way (e.g. #1300, 1.0.6: TestFlight, Play internal + alpha, plus the `mobile-v1.0.6` APK).
- **Pipeline: none — built and uploaded on a workstation**, through the `mobile-release` skill (`mobile/scripts/store-build.sh`, `asc-submit.py`, `play-publish.py promote`), per `mobile/CLAUDE.md` → "Store builds". No CI job builds an `.ipa`/`.aab` or holds an upload credential. Release flow: bump `mobile/package.json` `version` (store build numbers derive from it; `POLLIS_BUILD` for a re-upload of the same version), merge, build both from that commit with `POLLIS_OTA=production`, upload, then tag `mobile-v<version>` for the APK (§5). Then record each binary's baked runtime version (AAB `base/assets/fingerprint`, IPA `Payload/Pollis.app/EXUpdates.bundle/fingerprint`, APK `assets/fingerprint`, also printed by the APK workflow) in `mobile/store/runtime-versions.json`, or the OTA job refuses updates aimed at it (§6).
  - **iOS → TestFlight:** `ubrn build ios --release --no-sim` → `expo prebuild` → `pod install` → archive with `CODE_SIGNING_ALLOWED=NO` → ad-hoc re-sign `PlugIns/PollisNotificationService.appex` with its entitlements, then the app with `Pollis.entitlements` (or push is silently lost; the extension needs the developer-portal App Group + App ID first, `mobile/CLAUDE.md` → "Notification Service Extension", or prebuild with `POLLIS_IOS_NSE=off`) → `xcodebuild -exportArchive` authenticated with the **ASC API key** (`ASC_KEY_ID` / `ASC_ISSUER_ID` in Doppler `prd_prod`; the Xcode Apple ID session silently expires) → `xcrun altool --upload-app`. Mac-only; nothing in CI produces an `.ipa`.
  - **Android → Play:** `gradlew :app:bundleRelease` (AAB, Play **upload** key via `withReleaseSigning`'s default `POLLIS_RELEASE_KEY=upload`) → `mobile/scripts/play-publish.py upload --track <internal|alpha>` (Play Developer API, service account `play-publisher@pollis.iam.gserviceaccount.com`, key in Doppler `PLAY_SERVICE_ACCOUNT_JSON`). Play App Signing re-signs what it serves, which is why Play and sideload installs cannot update each other.
  - **Install channel (#1443):** both store builds embed `extra.installChannel: "store"` (from `POLLIS_OTA=production` with `POLLIS_RELEASE_KEY` unset/`upload` in the native build's env), so Account → App → Update opens the Play listing / the App Store listing (`IOS_APP_STORE_ID` in `mobile/lib/installChannel.ts`). Check: AAB `base/assets/app.config`, IPA `Payload/Pollis.app/EXConstants.bundle/app.config` (`mobile/CLAUDE.md` → "Store builds").
- **OTA:** store builds take signed OTA updates (§6) whose runtime version equals their native **fingerprint**. `mobile/fingerprint.config.js` hashes `pollis-core`, every crate it reaches through `path =` deps, and the workspace `Cargo.toml` / `Cargo.lock` / `rust-toolchain.toml` / `.cargo/config.toml`, so **any `pollis-core` change — a dependency bump included (#1299) — needs a new store build**; an OTA cannot carry it.
- **CI build (#706 / PL-18):** the `android-build` job in `mobile-core-check.yml` is the build gate for PRs that change a native input (the files the native fingerprint hashes, or the Rust core) and for every push to main; a JS-only mobile PR gets a ~1 min Metro bundle export in `expo-doctor` instead; `mobile-apk-release.yml` (above) is the only workflow that publishes one. On a stock `ubuntu-latest` runner it runs the full chain — uniffi binding generation + a 3-ABI (`arm64-v8a` / `armeabi-v7a` / `x86_64`) `cargo-ndk` cross-compile of `pollis-core`, `expo prebuild --platform android`, then `gradlew :app:assembleRelease` — and uploads the APK as the **`pollis-android-apk`** workflow artifact. It uses `expo prebuild` + Gradle **directly, not `eas build`** (there is no EAS account). The APK is signed with the Expo template's throwaway **debug keystore** — installable for internal testing, **not** distribution-signed. No signing secret is read; the job needs none.
- **EAS project (#707):** the app is linked to **`@pollis/mobile`** (`expo.owner: "pollis"`, `expo.extra.eas.projectId`). Before this the field was absent, which made push a guaranteed no-op — `getExpoPushTokenAsync` cannot mint a token without it, so `lib/push` logged "no EAS projectId" and returned `null` on every device, forever.
- **`eas.json` profiles** (`mobile/eas.json`) — `development` / `preview` / `production`. `cli.appVersionSource: "local"` (version lives in `app.json`; no EAS server holds it). **`runtimeVersion.policy: "fingerprint"`** is deliberate: `pollis-core` is a native Rust library reached over uniffi, so a JS-only OTA update is unsafe whenever the core changes. `fingerprint` derives the runtime version from a hash of the native layer, so any native change yields a new runtime version and an incompatible OTA can never reach an old binary — a `sdkVersion`/`appVersion` policy would silently allow exactly that. It lives in **`app.json`, not in the build profiles**: profile-level `runtimeVersion` is not in the eas.json schema and current EAS CLI rejects the whole file with `"build.<profile>.runtimeVersion" is not allowed`, which is what it did until #707.
- **Push credentials (#707) — done, and held by EAS, not by this repo.** **iOS:** APNs key `F443FT7L9N` on the Pollis Inc. team `8JT3WH45NZ`, registered 2026-10-28 with the Expo project's iOS credentials for `com.pollis.ios` through Expo's GraphQL API (the same records `eas credentials -p ios` manages). The `.p8` is also in Doppler `prd_prod` (`APNS_KEY_ID`, `APNS_KEY_P8_BASE64`) so it can be re-registered without a portal download. The old personal team's key `DZB37YSPU7` stays attached to the retired `com.pollis.mobile` iOS credentials and serves nothing. **Android:** an FCM v1 service-account key for Firebase project `pollis-38b6f`, uploaded via `eas credentials -p android`. That JSON is a live credential — it stays out of the repo. Its companion `mobile/google-services.json` **is** committed (public identifiers only) and referenced by `expo.android.googleServicesFile`; without it `getExpoPushTokenAsync` throws on Android, because the Expo token wraps an FCM device token it could not otherwise obtain. A `package_name` that disagrees with `expo.android.package` fails the Google Services Gradle plugin, so `mobile-core-check.yml`'s APK build is already the gate on that.
- **Store builds exist only where they were built.** The signed `.ipa` / `.aab` are local artifacts; the pre-upload checks (signing authority, `aps-environment=production`, build number, the bundle naming `api.pollis.com` and never api-dev) are in `mobile/CLAUDE.md` → "Store builds".
- **iOS minimum is 16.4 (Expo SDK 57).** SDK 56 raised Expo's floor (`ExpoModulesCore.podspec`), so iOS builds from the SDK 55 → 57 upgrade on drop iOS 15.x–16.3 devices; Android is unaffected. Building against the iOS 27 SDK (Xcode 27) also requires the UIScene life cycle, opted into via `expo-build-properties` `ios.enableSceneSupport` — details in `mobile/CLAUDE.md` → "Xcode 27 / iOS 27 SDK".

---

### Open-source evidence — SBOM and licenses for every product (#1832)
- **What:** per product release, a CycloneDX SBOM and a `summary.json`, both from `scripts/oss-inventory.mjs` (scope per product in its `PRODUCTS` table), at `cdn.pollis.com/releases/oss/<product>/<version>/pollis-<product>-<version>.cdx.json` + `summary.json`, with `releases/oss/<product>/latest.json` (no-cache) = the newest summary. `website/open-source.html` renders the four `latest.json`. Never pruned (the desktop prune only touches `releases/v*/`).
- **Who publishes:** desktop-release.yml's `release` job (desktop, version = tag); `oss-evidence.yml` (reusable) called by cli-release.yml (`v<version>`), mobile-apk-release.yml (`v<version>`, on a `mobile-v*` tag) and delivery-deploy-prod.yml (version = the deployed full SHA). `scripts/publish-oss-evidence.sh` uploads, then re-reads the CDN and fails unless `latest.json` names the new version and the files match.
- **By hand:** an iOS-only store release has no `mobile-v*` tag, so dispatch `oss-evidence.yml` (`product=mobile`, `ref=<release commit>`, `version=v<version>`); the same dispatch backfills any release. It always runs today's generator against the tree at `ref`.
- **In the apps:** desktop Account → Open source licenses (`/open-source`) and mobile Account → Open source licenses render the same generator's `--notices` output, built at bundle time (Vite plugin / `metro.config.js`), so OTA updates carry it too.

## Backend services (we run/host)

### Delivery Service (DS) — the API server
- **From:** `pollis-delivery/`
- **Runs on:** [Cloudflare Containers](https://developers.cloudflare.com/containers/) — the existing `pollis-delivery/Dockerfile` runs behind a Worker front-door + Durable Object (`worker/index.ts`, `PollisDelivery` class). The DO gives exactly **1 serialized instance** (sole-writer invariant, #419/#420); the Worker forwards every request to the container on `:8788` (no per-route allowlist) — except `/updates/`, the mobile OTA update server, which the Worker answers itself from R2 (see "Update server" below). `sleepAfter: 10m` = scale-to-zero pre-launch — a **cost decision, not a pending code fix** (see "Cold start / always-on" below).
- **Code deploys:** `.github/workflows/delivery-deploy-{dev,prod}.yml` — both **`workflow_dispatch`-only** (fire at will; a batch of merges doesn't churn CI), with an optional `ref` input. Each run: **apply pending DB migrations first** (migrate-then-ship — `db-apply.sh` against the main DB then the commit-log DB, so the DS never runs code ahead of its schema; the deploy fails if a migration fails), sync secrets Doppler → Wrangler Secrets Store, **build the container image ourselves under a persistent layer cache and push it, then deploy that pre-built image** (see the next bullet), then **verify the new build is live** by polling `/version` for the built SHA (the #509 tripwire; on a genuine stall it dumps `wrangler containers list`/`instances` for diagnosis). Dev and prod are **separate wrangler configs** (`wrangler.dev.jsonc` / `wrangler.prod.jsonc`), so a dev deploy structurally cannot touch prod.
- **Image build & caching (#696) — we build the image, wrangler does NOT:** the deploy `docker buildx build`s the image (`docker/build-push-action`, `--platform linux/amd64`, `--provenance=false`) under a **persistent BuildKit layer cache** (`--cache-from type=gha --cache-to type=gha,mode=max`, scope `pollis-delivery`, shared by dev+prod since both deploy from `main`), `wrangler containers push`es it to the Cloudflare managed registry (`registry.cloudflare.com/<ACCOUNT_ID>/pollis-delivery-{dev,prod}:<SHA>`), then rewrites the wrangler config `image` to that registry reference so **`wrangler deploy` performs no `docker build` of its own**. The `GIT_SHA` (for the `/version` gate) and `BUILD_NONCE` are passed as buildx `--build-arg`s, not `image_vars`. Paired with a **cargo-chef dependency layer** in `pollis-delivery/Dockerfile`: the `cook` stage compiles only third-party deps and is a real image layer the `type=gha` cache restores, so an ordinary code change recompiles only first-party crates (`pollis-delivery` + workspace members like `pollis-core`) — the deploy-time win the ticket was about.
  - **Why the old path could never cache — do not revert to `image: ./Dockerfile`.** `wrangler deploy` built the image **locally with the local Docker daemon** (Cloudflare has no remote/server-side build: [image-management docs](https://developers.cloudflare.com/containers/platform-details/image-management/)) by shelling out to a plain `docker build --load … -f - <ctx>` — **no `--cache-from`, no `--cache-to`, no buildx** (wrangler `packages/containers-shared/src/build.ts`, verified against 4.118.0). Cloudflare's "cached image layers" is **push-time blob dedup** ("only push layers that have changed"), i.e. the registry skips blobs it already holds — **not** build-time caching; `docker build` still runs in full. And both delivery deploy workflows run on `ubuntu-latest` with **no `docker/setup-buildx-action` and no cache restore**, so BuildKit's cache was **empty on every run** (matches cloudflare/workers-sdk #14375, `Reclaimable: 0B` after a wrangler deploy). Adding cargo-chef to the Dockerfile *alone* was therefore worthless (marginally harmful); it only pays off once CI owns the build under a warm cache, so the two ship together. **First-two-deploys check:** on the second deploy after this merges, the `Build image (buildx, cached)` step should show `CACHED` on the `cargo chef cook` stage and finish materially faster than the first (cold) run.
- **Secrets:** Doppler (`dev_personal` / `prd_prod`) stays the single source of truth. The deploy workflow (`.github/scripts/sync-ds-secrets.sh`) upserts each key into the account's Secrets Store namespaced `DS_DEV_` / `DS_PROD_`; the Worker resolves them at container start and injects them as OS env vars. Keys: `TURSO_*`, `LOG_DB_*`, `RESEND_API_KEY`, `LIVEKIT_*`, `POLLIS_PSEUDONYM_*` (see "LiveKit pseudonym key" below), `R2_*` incl. `R2_BUCKET`, dev `DEV_OTP`, `APP_REVIEW_LOGIN` (`<email>:<6 digits>` — the store-review account's fixed sign-in code; see `docs/store-listing.md` §9), and `POLLIS_DS_METRICS_TOKEN` (see below). `PORT`/`POLLIS_DS_REQUIRE_AUTH`/`POLLIS_DS_GC_SWEEP_SECS`/`POLLIS_DS_WATERMARK_STALE_MONTHS`/`POLLIS_DS_SECURITY_EVENT_RETENTION_DAYS` (default 90)/`POLLIS_DS_PUSH_TOKEN_RETENTION_DAYS` (default 180) are non-secret wrangler `vars` (the staleness window is set to **12**; see `docs/metadata-retention-policy.md` §1). The per-IP rate-limit tiers are optional non-secret `vars` too — `RL_{REQUEST_OTP,VERIFY_OTP,WRITE,READ,PROBE,GET,INVITE_REDEEM}_{MAX,WINDOW_SECS}`, forwarded only when set (`TUNABLE_VAR_KEYS` in `worker/index.ts`, `optional_container_vars` in the manifest); unset means the DS default. A `_MAX` of `off` disables that tier. The per-bot budgets (#2387, `BotLimits` in `src/bot_policy.rs`) are optional `vars` the same way (#2394): `RL_BOT_READ_MAX` (default 1200), `RL_BOT_WRITE_MAX` (600) and `RL_BOT_MESSAGE_MAX` (60: sends, edits, deletes and reactions) per `RL_BOT_WINDOW_SECS` (60), each counted per bot across all of its hosts, on top of the per-client tiers. Set one in that environment's `vars` in `pollis-delivery/wrangler.dev.jsonc` / `wrangler.prod.jsonc` (not in Doppler: they are not secrets, and the sync script pushes only secrets), then deploy; it takes a number only (no `off`), and an unset or unparsable value keeps the default. Neither environment sets them today. **Dev only** sets `RL_REQUEST_OTP_MAX=off`: the mobile e2e suites run iPhone, iPad and Android in parallel from one machine — one IP — and every flow signs up a fresh account, which any per-client budget throttles, and dev mails nothing (`DEV_OTP`). Dev keeps verify-otp **limited** (`RL_VERIFY_OTP_MAX=600` per 600 s): `DEV_OTP` is one code for every mailbox, so the per-mailbox lockout is bypassed by rotating addresses and this tier is the only bound on guessing it. Prod sets none, so it keeps the defaults (10 / 30 per 10 min); the limiter stays covered by the DS tests, which set explicit limits. **Dev only** also sets `POLLIS_DS_OPS_LOG=true`, the request-otp ops log (`src/ops_log.rs`). Every request-otp and every 429 is recorded in memory by the limiter's client pseudonym (never an IP), with the truncated user agent, the email domain plus a keyed tag, and the outcome. Read it with `curl -H "Authorization: Bearer $POLLIS_DS_METRICS_TOKEN" https://api-dev.pollis.com/v1/ops/otp-requests`: it gives a per-client summary (busiest first) and the last 1000 events. It is lost on restart or after a 10-minute idle sleep. Prod never sets it (`tests/otp_ops_log.rs`), so prod has no recorder and the route 404s. `GET /v1/config` now also reports `request_otp_max`/`_window_secs`, `verify_otp_*` (`"off"` when disabled) and `ops_log`, so you can check the effective OTP budget directly. Both wrangler configs pin `observability.enabled: false` and `logpush: false` so no request headers (client IP) are recorded by Workers Logs; see `docs/metadata-retention-policy.md` §3. `POLLIS_DS_REQUIRE_AUTH` defaults to **on** in the DS binary since #921 and is an opt-*out* (only `false`/`0`/`no`/`off` disables it; a typo enforces; starting with it off logs at `ERROR`). Both wrangler configs still set it to `"true"` explicitly and `worker/index.ts` still defaults it to `"true"`, so the deployed behaviour is unchanged — the redundancy is deliberate: three layers all have to be wrong before a DS serves writes it cannot attribute. Confirm with an unsigned write: `curl -X POST https://api.pollis.com/v1/profile/update -d '{}'` must answer **401** (`GET /v1/config` itself now requires auth, so it can no longer be read anonymously). (`TURSO_PLATFORM_TOKEN/ORG/DB` were dropped in #987 along with `POST /v1/turso/token`, the client-token mint that was their only consumer.)
- **`GET /v1/config` (#760) — the one-request answer to "did the config actually arrive?"** Same
  operator bearer token as the metrics route, and the same fail-closed shape. Returns the DS's
  *effective* config (the staleness modifier the GC really binds, the sweep interval, whether auth is
  enforced, and whether a metrics token is set — **never** a secret's value). It exists because a DS
  config value crosses five boundaries (Doppler → `sync-ds-secrets.sh` `KEYS` → wrangler binding/`var`
  → the Worker's `SECRET_KEYS`/`envVars` → the process) and #720's two values were silently dropped at
  the fourth, through a fully green deploy. **A 404 here means the config never arrived; a 401 means it
  did and auth rejected** — the prod deploy now asserts that distinction.
- **Failed-request log (#1305).** `curl -H "Authorization: Bearer $POLLIS_DS_METRICS_TOKEN" https://api.pollis.com/v1/ops/errors` (or api-dev) lists the DS's failed requests, newest first: route, status, `error`, the `warn!`/`error!` lines behind a 5xx, and the client's `request_id` — match it to a `[ds] … req=<id>` line in a user's copied diagnostics. Kept 72 h / 500 rows by migration `000035`'s trigger, so check soon after a report. Same token gate as below (404 when unset).
- **DS → LiveKit (#1751).** `curl -H "Authorization: Bearer $POLLIS_DS_METRICS_TOKEN" https://api.pollis.com/v1/ops/livekit` (or api-dev, plus `X-Pollis-Dev-Key`) shows the in-memory outcome counts of every `RoomService` call since the process started: `ok`, `ok_on_retry`, `failures` by phase (`connect` / `timeout` / `transport` / `status`), `failures_last_10m`, `consecutive_failures`, `degraded_since`, `last_ok_at`, `last_failure_at`, `verdict`, `verdict_source` and the newest `check`, plus `api_base_source` (`LIVEKIT_API_URL` or `LIVEKIT_URL`) and `api_host` (hostname only). **Server-side URL:** the DS's own LiveKit calls (every Twirp call, the on-read check, the probe) use the optional DS secret `LIVEKIT_API_URL` (an `https://` base, e.g. a Cloudflare Tunnel hostname) when it is set, else `LIVEKIT_URL` with `wss`→`https`; clients are always handed `LIVEKIT_URL`. It exists because Cloudflare Container egress to the LiveKit box is dropped upstream of the box by the hosting provider's network. Optional in dev and prod: set it in Doppler (`dev_personal` / `prd_prod`) and run the deploy with `force_restart: true`; it is wired like every DS secret (`ds-config-manifest.json`). Add `?probe=1` to time DNS, TCP connect (443 and 80), a fresh HTTPS handshake, `ListRooms` and an empty-room `SendData` from inside the container, all against that server-side base, which tells you which leg is broken. `GET /health/livekit` is the open one-word signal: 503 `degraded` after 5 failures in a row, or, when no real call landed in 10 min, when an on-read check (one fresh `GET /`, cached 60 s) fails; archon's Overview and `status.pollis.com` read it. DS-originated nudges that fail (approval prompts, inbox refreshes) are rows in `/v1/ops/errors` under route `/twirp/livekit.RoomService/SendData`. See `.codesight/wiki/secrets-broker.md`.
- **Push outcomes (#1423).** `curl -H "Authorization: Bearer $POLLIS_DS_METRICS_TOKEN" https://api.pollis.com/v1/ops/push` (or api-dev) answers `{now, pending_receipts, counts}`. `counts` is everything the content-free fan-out learned from Expo since the process started: `messages_sent`; `send_request_failures` plus `send_request_errors` by Expo code (e.g. `PUSH_TOO_MANY_EXPERIENCE_IDS`); `tickets_ok` and `ticket_errors` by class (`DeviceNotRegistered`, `MessageRateExceeded`, `MessageTooBig`, `MismatchSenderId`, `InvalidCredentials`, `Other`); `receipts_ok`, `receipt_errors` by the same classes, and `receipt_request_failures`; `tickets_expired` (no receipt within 24 h); and `tokens_pruned` (`push_token` rows deleted on `DeviceNotRegistered`). Counts only: no token, user, conversation or IP, and the `warn!` lines the fan-out writes carry only the class. `pending_receipts` is the `push_ticket` row count (migration `000037`): accepted tickets the GC sweep has not yet asked Expo about (`POLLIS_DS_GC_SWEEP_SECS`, hourly by default; rows are dropped once answered or after 24 h). The counts live in memory, so they reset on every deploy and every idle sleep; read them soon after a report. Same token gate as the routes around it (404 when unset). A rising `InvalidCredentials` means the FCM/APNs credentials held by EAS are wrong; `DeviceNotRegistered` is routine (uninstalls and token rotations) and prunes itself.
- **`POLLIS_DS_METRICS_TOKEN` (#720) — set it to enable retention metrics.** It gates `GET /v1/retention/metrics` (identity-free `message_envelope` growth snapshot). The endpoint is **default-closed**: **unset → the route 404s and no metrics are served** (fail-closed, because the snapshot is a pollable aggregate activity meter, not health-check-class data); set → the owner's scraper must send `Authorization: Bearer <token>` (`curl -H "Authorization: Bearer $TOKEN" https://api.pollis.com/v1/retention/metrics`). It is a **secret** (an access credential), so it lives in Doppler alongside the other DS secrets, not the wrangler `vars`. Alert *routing* (thresholds/paging) is still the owner's console — the DS only emits the numbers.
- **LiveKit pseudonym key (#2311).** The DS names LiveKit rooms and participants with keyed pseudonyms (#828/#836), so the SFU host never sees a conversation or user id. Their key must be one the SFU host does not have, so it is `POLLIS_PSEUDONYM_KEY`, the DS-only derivation root (despite the name, it also keys the sign-in code limit table `otp_mailbox`, #2338, under its own HKDF label; the name stays because the secret is already provisioned under it), a DS-only secret in Doppler (`dev_personal` and `prd_prod`, **different values**, at least 32 bytes: `openssl rand -base64 32`), wired like every DS secret (`ds-config-manifest.json`) and never rendered onto the LiveKit box. The room key and the participant key are separate HKDF-SHA256 expansions of it (`pollis-delivery/src/pseudonym_key.rs`); `LIVEKIT_API_SECRET` then keys no pseudonym. **Unset, too short, or equal to `LIVEKIT_API_SECRET`, the DS keeps the legacy keying from `LIVEKIT_API_SECRET` exactly**, and its startup log says which keying is in force (`pollis-delivery LiveKit pseudonyms: …`; `WARN` while unset, `ERROR` when refused, never the key). Clients never derive a pseudonym (the room is inside the token the DS mints; identities resolve through `/v1/livekit/identities`), so switching keys is DS-only and needs no client release. What it must not do is split a room: a device stays in the room its token named until it reconnects, so after a switch it would sit in the old-named room while new joiners land in the new one. The DS therefore mints only under the new key but, during an **overlap**, also addresses the old name for everything it does server-side: wakes (`SendData`), evictions, the voice roster, room counts and identity resolution. The old keying is the legacy one on the first switch, or `POLLIS_PSEUDONYM_KEY_PREVIOUS` on a later rotation. `POLLIS_PSEUDONYM_OVERLAP_UNTIL` (unix seconds, also a Doppler value) ends the overlap; unset, it stays open. **Rollout:** (1) set `POLLIS_PSEUDONYM_KEY` and `POLLIS_PSEUDONYM_OVERLAP_UNTIL` = now + 30 days (`echo $(( $(date +%s) + 30*86400 ))`) in Doppler, dev first; (2) deploy the DS with `force_restart: true` and check the startup line; (3) leave LiveKit alone (no restart needed; a restart would drop calls and clients rejoin with their stored token anyway). Devices move to the new names as they reconnect: every pollis-core reconnect re-mints a token, and a device that was disconnected for longer than the token's 15-minute lifetime has to re-mint too. Only a voice call in progress at the switch can be split, if someone joins it afterwards; it reunites when the call is rejoined. After the overlap the DS addresses only the new names; nothing else needs undoing (remove `POLLIS_PSEUDONYM_OVERLAP_UNTIL` only together with step 1 of a later rotation). **Later rotation:** move the current value to `POLLIS_PSEUDONYM_KEY_PREVIOUS`, set a new `POLLIS_PSEUDONYM_KEY` and a new `POLLIS_PSEUDONYM_OVERLAP_UNTIL`, and in one PR wire `POLLIS_PSEUDONYM_KEY_PREVIOUS` back in (`ds-config-manifest.json`, `sync-ds-secrets.sh`, both wrangler configs' `secrets_store_secrets`, `worker/index.ts`), then deploy with `force_restart: true`; after the overlap, unwire it again in a PR and only then delete it from Doppler and the Secrets Store. It is unwired between rotations on purpose: a Secrets Store binding to a secret that does not exist fails the whole Worker deploy (code 10182). **Sign-in code limits (#2338)** follow the same switch: while the overlap is open, the first request or check for an address moves its `otp_mailbox` row from the previous key to the new one, so a throttle, send budget or lockout in progress is neither lost nor reset (rows live at most the 10-minute code window or the 15-minute lockout). Outstanding codes live in DS memory and are dropped by the restart that applies the key, as on any deploy; users just request a new one. Never set the key to the same value in dev and prod: both DS deployments share one LiveKit server, and equal keys give a conversation the same room name in both.
- **Rotating a DS secret** (Turso token, LiveKit key, etc. — no code change): update Doppler, then run the deploy workflow with **`force_restart: true`**. CF Containers do **not** restart on a secret-only change (the running instance keeps the old value until a new *image digest* deploys), so `force_restart` builds with a unique `--build-arg BUILD_NONCE` **and** pushes/deploys under a unique image tag (`<SHA>-r<run_id>`) → new digest + new reference → the container rolls. **A roll alone does not refresh the environment** (#1611): the platform starts the replacement instance with the environment the previous start passed, which is why `POLLIS_CLIENT_POLICY_URL` never reached api-dev's container while every older var did. Since #1611 each start records a SHA-256 fingerprint of the environment it passed (Durable Object storage; never the values), and a freshly deployed Durable Object checks each request until it sees a running container started with the deployed environment, restarting one that was started with another (`worker/container-env.ts`; a check that finds nothing running is repeated on the next request, #1624) — so a new var, a changed var or a rotated secret lands on the next deploy, at the cost of one container restart. Both deploy workflows then run `scripts/verify-client-policy.sh`, whose own requests trigger that restart: it rides out the restart and fails if `GET /v1/client-policy` still answers 404 (the #760 pattern) after a 6-minute window (twice the worst measured container cold start), and `GET /v1/config` reports `client_policy_url`. **The recorded fingerprint says what a start passed, not what the running process has** (#2253: a var change deployed green while the container kept its old environment, because a start call that adopts an already-running container recorded the new fingerprint without restarting it). So a fingerprint is now recorded only by a start that actually started the container, and `GET /version` reports `config_hash`, a SHA-256 of the non-secret container vars the DS started with (`pollis-delivery/src/config_hash.rs`; the keys are the manifest's `container_vars` and `optional_container_vars`, so no secret is in it). The Worker compares it with the vars it forwards and restarts a mismatched container (once per object), and both deploy workflows run `scripts/verify-ds-config-hash.sh`, which compares it with the hash of the deployed wrangler config (`scripts/check-ds-config-chain.py --config-hash dev|prod`) and fails the deploy on a mismatch that outlasts a 10-minute window (on dev, a deployed var change reported the old hash for ~280s before the restarted container reported the new one). A rotated **secret** still relies on the fingerprint, so keep using `force_restart: true` for those. A normal code deploy rolls via the new `<SHA>` tag and needs no flag. (The `BUILD_NONCE` arg in the Dockerfile is a runtime no-op; self-hosters running the image directly ignore it.)
- **Container lifecycle (why deploys are reliable):** the DS traps **SIGTERM** and exits within ~5s (`pollis-delivery/src/main.rs` `shutdown_signal`, with a hard-exit backstop). This matters because with `max_instances: 1` CF does **stop-first / drain-then-replace** — it SIGTERMs the old instance (grace up to 15 min) before starting the new one. The DS runs as **PID 1**, which ignores unhandled signals, so without the handler the old instance would squat the whole grace window and the swap/verify would stall (the original "container won't swap" bug). Stop-first is the correct strategy for a single-writer service — it never runs two writers — and a momentary overlap would be harmless anyway: the commit-log **CAS insert** (`commit.rs`: `INSERT … WHERE epoch = MAX(epoch)+1 … ON CONFLICT DO NOTHING` in an `IMMEDIATE` txn, backed by `UNIQUE(conversation_id, epoch)`) rejects any stale/out-of-order write. The ~1–3s deploy blip is retryable 503s; clients already retry.
- **Required CI config** (per GH environment `delivery-dev` / `delivery-prod`): secrets `CLOUDFLARE_API_TOKEN` (scoped: Workers Scripts\:Edit + Containers + Secrets Store write — **not** the broad R2/DNS token) and `DOPPLER_TOKEN` (service token for that env's config); vars `CLOUDFLARE_ACCOUNT_ID` and `SECRETS_STORE_ID`. (`CLOUDFLARE_ACCOUNT_ID` is a **var**, not a secret — both workflows have always read `vars.CLOUDFLARE_ACCOUNT_ID`; since #696 it is also substituted into the container image reference, so a missing value now fails the `wrangler containers push` step outright.)
- **Header budget — any proxy in front of the DS needs ≥ 8 KiB (#668):** request auth signs with the device's ML-DSA-44 key, so `X-Pollis-Signature` is base64 of a 2420-byte signature — **~3228 characters**, up from 88 in the Ed25519 era. That fits every default on the current path (hyper's 16 KiB per-header limit, Cloudflare's 16 KiB total), so nothing needs changing today — but it is a hard constraint on anything inserted in front of the DS later (an nginx `large_client_header_buffers`, an ALB, a self-hoster's reverse proxy): **configure no header budget below 8 KiB**, or every authenticated write 400s/431s.
- **Runs at:** **api.pollis.com** (prod) / **api-dev.pollis.com** (dev) via Worker custom domains (route change on the CF zone). Health: `/health`; build SHA: `/version`.
- **Dev gate — only our own clients reach api-dev (#1242).** Dev is soft on purpose (`DEV_OTP` signs any mailbox in, request-otp is unlimited, and it mints LiveKit tokens on the SFU prod uses), so every dev client sends `X-Pollis-Dev-Key` and the dev Worker checks it before anything reaches the container (`worker/dev-gate.ts`, run first in `PollisDelivery.fetch`). A refused request gets an empty **404** and never wakes the container. `/health` and `/version` are exempt (the deploy polls `/version`). The mode is the dev-only wrangler var `DEV_GATE_MODE`: `report` (forward everything, count verdicts), `enforce` (404 a missing or wrong key) or `off`; an unknown value is `report`. Prod sets no mode and binds no key, so the code is inert there (`worker-tests/dev-gate.test.ts`, and `check-ds-config-chain.py` fails if prod ever carries either). The key is `POLLIS_DEV_ACCESS_KEY` in Doppler `dev_personal`, synced dev-only (`INCLUDE_DEV_GATE`) to `DS_DEV_POLLIS_DEV_ACCESS_KEY` and bound for the **Worker only** (not in `SECRET_KEYS`; the container never sees it, and the Worker strips the header before forwarding). Clients read it at **runtime** only: desktop `pnpm dev` and the CLI from `.env.development` (`std::env::var`, never `option_env!`, so a release binary cannot bake it in), mobile dev builds from `EXPO_PUBLIC_POLLIS_DEV_ACCESS_KEY` in `mobile/.env`. `pollis-core` attaches it in the three DS request builders (`ds_client.rs` `with_dev_key`) and never to `api.pollis.com`. Store, APK and OTA builds refuse to configure while it is set (`app.config.js`, `mobile-apk-release.yml`, `scripts/ota/lib.ts`). **Read the counts:** `curl -H "Authorization: Bearer $POLLIS_DS_METRICS_TOKEN" https://api-dev.pollis.com/__gate` gives `{mode, key_configured, since, counts}`, where each count is keyed `"<ok|missing|bad> <auth|r2|livekit|ops|api|other> <none|curl|browser|bot|mobile-http|other>"` (no IP, no client bucket, no full user agent; kept in the Durable Object's storage so they survive an idle sleep). Our own clients send no User-Agent, so they show as `ok … none`. **Operator curl** to a gated route adds `-H "X-Pollis-Dev-Key: $(doppler secrets get POLLIS_DEV_ACCESS_KEY -p pollis -c dev_personal --plain)"`. **Rotation:** set the Doppler value to `old,new` (both accepted), deploy dev, move every client to `new`, then set `new` and deploy again; the Worker re-reads the key within 5 minutes. **Rollback:** set `DEV_GATE_MODE` to `report` (or `off`) and deploy dev. The key is not a strong secret: it is inlined in every dev mobile build, so it keeps out people who have only the URL, not holders of a dev build.
- **Dev is much slower than prod and NOBODY KNOWS WHY (#658 — open as a deferred spike).** On identical code and images, measured from the **same** Cloudflare edge (IAD, confirmed via `cf-ray`): prod `/version` ~47 ms vs dev ~280 ms — with **no database involved at all** — and a signed endpoint (one Turso read) ~65 ms vs ~1 400 ms. The dev Turso database answers in **~20 ms** queried directly, so the database is not the cause; the cost is somewhere between the edge and it.
  - **The placement hypothesis was tested and FAILED.** A named Durable Object is placed near whoever first instantiated it, permanently, and `getContainer(binding, name)` passes no hint (it is exactly `idFromName` + `get`) — so placement was never configured. The obvious theory was that dev's container simply landed far from `aws-us-east-1`. #658 tested it end to end: a fresh object created under `locationHint: "enam"`, reached via the staged `max_instances` migration below. **Result: no change at all** — ~280 ms and ~1.4 s afterwards, identical to before. A `locationHint` does **not** appear to govern where a *container-backed* object's container is scheduled, whatever it does for the object itself.
  - **Consequence for prod: its good latency is unexplained and NOT known to be reproducible.** Do not assume a recreated prod object would land as well. That is now the main argument for leaving `DS_SINGLETON_NAME` alone in prod — not that we can steer placement, but that we demonstrably cannot.
  - **dev runs at `max_instances: 2`, and that is not a capacity choice.** The failed experiment left dev with two durable objects — the orphaned original and the live `-enam` one — and the orphan still holds a container instance. A cap of 1 therefore starves the live object and every dev request fails with `Maximum number of running container instances exceeded`; this took dev down **twice** before the cause was understood. The cap is a ceiling, not a reservation, so the idle orphan costs nothing. **Return dev to 1 only after the orphaned object is genuinely deleted** (Cloudflare dashboard/API — wrangler has no delete for a durable object). Lowering it first breaks dev every time. prod is unaffected: one object, cap 1.
  - The hint is retained (`DS_LOCATION_HINT` in `worker/index.ts`) because declaring it is free and correct, **not** because it is a working performance lever. Do not reach for it expecting latency to move. Next steps live on the #658 spike — whether to stay on CF Containers at all, versus ECS/Fargate, persistent EC2, or bare metal.

  - **`DS_SINGLETON_NAME` is a PER-ENVIRONMENT wrangler `var`**, not a shared constant (`wrangler.{dev,prod}.jsonc`; the worker falls back to prod's name if unset). Object name determines identity, identity determines placement — so a name shared across environments would mean dev could not be re-placed without also re-placing **prod** on its next deploy. That coupling is how a routine dev migration turns into a production outage; keep them separate.
  - **Re-placing an EXISTING container needs a staged instance-cap migration — never a bare rename.** Bumping `DS_SINGLETON_NAME` creates a *second* durable object while `max_instances: 1` permits only one container instance, so the incoming object can never start. Tried on 2026-08-06 against dev; the deploy's verify step stalled and every request 500'd with `Failed to start container: Maximum number of running container instances exceeded` until traffic was routed back to the original name (~15 min of dev downtime; prod was not deployed and was unaffected). The DO is stateless — all DS state is in Turso — so the blocker is the cap, not data. The correct sequence, if a re-placement is ever actually wanted:
    1. Deploy with `max_instances: 2` and the **old** name (cap raised, nothing else changes).
    2. Deploy the new `DS_SINGLETON_NAME`. The new object starts alongside the old one; traffic moves to it.
    3. Let the orphaned object idle past `sleepAfter` (10 min) so it scales to zero and releases its instance.
    4. Deploy `max_instances: 1` again.
    Each step is its own deploy — verify `/version` between them.
  - **Rolling back a failed rename is fast:** redeploy the previous commit (`gh workflow run "Deploy Delivery (dev)" --ref <good-sha-branch>`). Routing returns to the surviving object; the orphan sleeps out on its own.
  - **History (#515):** replaced the old GHCR-build + VPS-Watchtower path (which silently no-op'd deploys for 11 days). Cut over 2026-07-08/09. The VPS `delivery`/`delivery-dev`/`watchtower` containers were kept stopped-but-present as a one-week rollback, then **torn down 2026-07-14** (#555): containers removed, local + GHCR delivery images deleted, stale nginx `api`/`api-dev` backups removed. The active nginx there had already dropped the api vhosts at cutover, and `api`/`api-dev.pollis.com` resolve to Cloudflare, so the VPS now runs the LiveKit stack only.
- **Role:** the ONLY party that touches Turso. Sole writer since #419/#420 (structural commit-log integrity); sole reader since #987, which removed the client's database credential entirely — clients now read through `POST /v1/read/…` on the same signed transport as their writes. Also the authorized-secrets broker (`/v1/livekit/*`, `/v1/r2/presign` — #393; `/v1/turso/token` is gone with #987, since there is no client connection left to mint a token for).
- **Cold start / always-on (#515, #695):** `worker/index.ts` sets `sleepAfter = "10m"` — the container scales to zero after 10 min idle and the next request pays a cold boot. This is **not** a bug to "fix": `"10m"` is exactly the `@cloudflare/containers` default, deleting it is a no-op, and the library has **no "never sleep" value** (`parseTimeExpression` accepts only `<n>[smh]` or bare seconds). Always-on isn't expressible via `sleepAfter`; the only lever is a large finite window (e.g. `"24h"`) that costs money to keep an idle container warm. So the owner's call is **re-measure before buying it**.

    Note the earlier claim here — that #694/#717 "removed" the 2–4.5 s per-request Turso lookup — was **too strong, and wrong in exactly this context** (#658). Those changes added a `DeviceKeyCache`, which elides the auth read on a cache **hit**. A cold start begins with an **empty cache**, so the first signed request after the container scales to zero pays the full uncached lookup — the very case this bullet is about. What actually made prod fast is that its container sits ~20 ms from the database (see the placement bullet above), not that the lookup stopped happening.
  - **Measure this after the DS deploy carrying #716 + #717 is live** (`/version` shows that SHA). Quiet the service ≥ 15 min (> `sleepAfter`, so it's scaled to zero), then time a first request against a warm baseline:
    - Cold: `curl -o /dev/null -s -w '%{time_total}\n' https://api.pollis.com/health` — the first hit after the idle window (it triggers the container boot).
    - Warm: run the same curl again immediately (2nd/3rd hit) for the steady-state number.
    - Cold-start penalty = `cold − warm`. Take a few samples of each.
  - **Floor, not just a cost dial (#1142):** `sleepAfter` may be **raised** freely but must never drop **below the OTP lifetime** (`OTP_TTL_SECS`, 600 s). The DS keeps the OTP failed-guess counter and mailbox lockout in memory, so a sleep clears them; that is only harmless because the silence required to trigger it also expires the code under attack. Below the code lifetime, an attacker collects a fresh 5-guess budget against one *live* code every window just by pausing. `pollis-delivery/tests/otp_state_durability.rs` reads `worker/index.ts` and fails if the inequality inverts — but it cannot see an `OTP_TTL_SECS` env override, so raising *that* is the other way to break it.
  - **Decision rule:** if the penalty is roughly ≤ 1 s, leave `sleepAfter = "10m"` — the occasional cold hit is cheaper than a 24/7 container and clients already retry the ~1–3 s deploy blip. If it's persistently multi-second (say ≥ 3 s) *and* it lands on real user traffic (first message after an idle spell), that's the number that justifies widening the window (`sleepAfter = "24h"`) or otherwise paying to keep it warm — a running-cost tradeoff, filed on #515.

### LiveKit + nginx — media SFU (voice / video / screenshare)
- **From:** `livekit/` (compose + nginx ingress; runs **upstream** LiveKit images, not our build)
- **Versions:** `livekit/livekit-server:v1.13.9` + `nginx:1.30-alpine`, digest-pinned in `livekit/docker-compose.yml`; `e2e/scripts/start-livekit.sh` pins the same LiveKit tag so the two-client e2e runs exercise it. Before a bump, `trivy image --severity HIGH,CRITICAL <image>` the candidate (the 2026-10 scan, `docs/security/dependency-scan-2026-10.md`, found 1.10.0 carrying a critical OpenSSL).
- **Pipeline:** `.github/workflows/livekit-deploy.yml` — `workflow_dispatch` (env choice prod/dev). SSH + compose on the VPS. **A deploy restarts `livekit` and drops every live call**; the workflow waits for both compose healthchecks to go green and fails otherwise.
- **Restart (no deploy):** `.github/workflows/livekit-restart.yml` — `workflow_dispatch`, also a button in archon (Overview → voice server). Same SSH key and host vars as the deploy (but no `livekit-prod` environment, so it never records a deployment that `release-impact.sh` would read as live config); runs `docker compose up -d` in `/root/livekit` (starts any stopped container, changes no config, renders no keys), fails unless every service is running, **both healthchecks are green within 120 s**, and `https://rtc.pollis.com/` answers. `restart: true` also runs `docker compose restart` for a hung-but-running container (drops live calls). Use it when voice/video joins fail with "Couldn't reach the voice server" — e.g. 2026-10-17, when nginx exited 255 after a kernel-update reboot and stayed down six days.
- **Self-healing (since the 2026-10-17 outage):** nginx resolves `livekit` per connection (`resolver 127.0.0.11`, variable `proxy_pass`) instead of at config load, so it boots whatever the container order; both services have healthchecks and `restart: always`; nginx `depends_on` a healthy `livekit`. `livekit/DEPLOY.md` → "Self-healing".
- **Monitoring:** `status.pollis.com` (archon) probes `https://rtc.pollis.com/` live on every page load. There is deliberately no cron/uptime probe.
- **Metrics:** LiveKit's Prometheus endpoint is on `127.0.0.1:6789` on the box only (never the public vhost); the Grafana Alloy → Grafana Cloud scrape recipe is in `livekit/DEPLOY.md` → "Metrics".
- **Runs at:** VPS (Hostinger KVM 2, Boston). Frames are E2EE (the SFU forwards ciphertext).
- **Ingress:** everything on **443**, split by TLS SNI in nginx's `stream` block —
  `rtc.pollis.com` → HTTPS/WSS → `livekit:7880`; `turn.pollis.com` → TURNS,
  terminated by nginx → `livekit:5349`. TURN *must* be on 443 (LiveKit hardcodes
  `turns:<domain>:443` in the ICE servers it hands clients, and 443 is what
  restrictive networks let through). TURN over UDP (and the STUN server clients
  are handed) is `31.97.140.76:3478` straight to LiveKit — without it LiveKit
  hands out Google's public STUN, a client-IP disclosure
  (`docs/metadata-retention-policy.md` §3). ICE media ports: 7881/tcp,
  7882-7883/udp (mux), 30000-30999/udp (relay). Host prerequisites the pipeline cannot
  create — a DNS-only A record for `turn.pollis.com`, a cert with that SAN,
  `"userland-proxy": false` in `/etc/docker/daemon.json`, and the ufw rules
  for 3478, 7882-7883 and the relay range — are **preflight-gated**
  in the workflow, which aborts rather than deploying a silently-broken relay.
  Both TLS terminators resume sessions for a day (the app's start-up warmup
  then pays off at join time).
- **Capacity:** bounded by peer connections (≈12 per signed-in user from the per-conversation realtime rooms → ~150 concurrent users on this box), then by the 8 TB/month transfer cap (~25 Mbit/s average ≈ 13 continuous 720p streams); the relay range (1000 ports ≈ 1000 relayed peer connections) comes after. Regional scale-out is a documented runbook (Redis + `regionaware` node selector + per-node ingress + the DS picking the SFU `url` from the Worker's request country): `livekit/DEPLOY.md` → "Capacity" and "Tier 2 — regional nodes".

### Relay pool — closed-overlay first-party relay nodes
- **STATUS: SWITCHED OFF.** `hydra_enabled` defaults to `false` in `infra/relay-hydra/variables.tf`, so the AWS pool runs **no nodes**, has **no ASGs**, and has **no reconciler Lambda or EventBridge schedule**. The signed-directory hosting (S3 + CloudFront + the `relays.pollis.com` ACM cert) and every SSM parameter are deliberately kept — they cost ~$0 and make switching back on a single `terraform apply` instead of a repeat of the ACM/CAA/DNS stand-up. `relays.pollis.com/directory.json` still serves the last directory the reconciler signed; it is **expired**, and every client rejects an expired directory. **Back on:** flip that one variable's default to `true` and `AWS_PROFILE=pollis terraform apply` from `infra/relay-hydra/`. **Client impact:** none — the overlay is opt-in and off by default in every shipped build (no workflow sets `POLLIS_OVERLAY`), `Prefer` falls back to a direct dial, and only a user who explicitly chose **Strict** sees the documented degraded-send behaviour. Everything below describes the pool as it works **when it is on**.
- **From:** `pollis-relay/` (the `pollis-relay` binary; shares the offline device-cert primitive `pollis-device-cert`)
- **Runs on:** **hosts with a public UDP port** — the **VPS/host model, like LiveKit, NOT Cloudflare Workers**: the overlay hop is QUIC (UDP), which a Worker/Container front-door can't terminate, and the relay terminates its *own* outer QUIC (a pinned self-signed identity) directly. Stateless and disposable — a node holds only its own QUIC identity keypair (persisted so restarts keep the same pinned cert; delete to rotate). **No Turso URL/token, no DS creds** — auth is the offline device-cert chain, so the relay is genuinely outside the metadata plane (design §11.1).
- **Image:** `.github/workflows/relay-image.yml` — **`workflow_dispatch`** (optional `ref`; also builds on PRs touching `pollis-relay/**` as a gate). Job 1 runs `cargo test -p pollis-relay -p pollis-device-cert`; Job 2 builds `pollis-relay/Dockerfile` (repo-root context, `GIT_SHA` baked) and publishes to **GHCR** `ghcr.io/pollis-app/pollis-relay` (multi-arch amd64+arm64). GHCR (not CF Containers, where the DS moved in #515) is deliberate: the relay is the VPS/host model, so a plain pullable image is the right shape. GHCR must be public (or the nodes given a pull secret).
  - **An image roll reaches the hydra fleet automatically (#703, resolves #677).** Nodes launch an **immutable, recorded** build (a digest pin), never `:latest` — a mutable tag never updates a running node (Docker caches by content hash; `--restart=always` never re-pulls), which used to split-brain the pool across two relay generations (and, because the relay bumps its ALPN with `PROTOCOL_VERSION`, clients that reached a wrong-generation node just failed QUIC ALPN). The intended build is recorded in the hydra's `intended-image` SSM param; after publishing, a final workflow job records it there via a **short-lived GitHub OIDC token** (role in `infra/relay-hydra/ci-oidc.tf`; **no standing AWS creds in CI**). The always-running reconciler (while the pool is switched on — see STATUS above) then converges the fleet on its schedule: it **excludes wrong-protocol nodes from the signed directory immediately** and **cycles wrong-build nodes at a bounded rate** (details in `infra/relay-hydra/README.md`). **Half-roll safety:** if the record step fails/skips, the param is unchanged, so the whole fleet stays on the previous build — nothing is half-rolled. Operator-provisioned (non-hydra) hosts are still a manual `docker run` + roll.
  - **Required GHCR config:** the workflow pushes with the built-in `GITHUB_TOKEN` + `packages: write`. If the org restricts package writes, an admin must allow this repo's token to publish (Org → Packages), else Job 2's push fails while the tests/build still pass.
- **Runs at:** either operator-provisioned hosts (≥2 unrelated providers) **or** the automated AWS pool — **the hydra**, currently switched off (see STATUS above) (`infra/relay-hydra/`, #616): Terraform stands up a per-region mixed-instances ASG of `t4g.nano` Spot nodes (placement drawn at random every `rotation_interval_hours` from the four allowed US regions — `us-east-1`, `us-east-2`, `us-west-1`, `us-west-2` — with the US-state jurisdiction denylist currently EMPTY; only the CONTROL PLANE is pinned to `primary_region` = us-west-2. "us-west-2 only" was true before multi-region placement landed and is not true now) + S3/CloudFront-hosted signed directory + a reconciler Lambda that scales the pool, health-checks `/version`, and re-signs the directory each cycle. Hands-off after apply (edit an SSM desired-state param to scale), < $20/mo. Health/version: `GET /health` / `GET /version` on the configured `health_bind` TCP port; the QUIC relay listens on `bind` (`0.0.0.0:9444/udp` default). Turnkey (VPS) runbook: `docs/relay-operations.md`; automated AWS runbook: `infra/relay-hydra/README.md`.
- **Role:** the first-party fallback relay pool (design §7) that makes "messages must work" real with zero volunteer peers; hides the client source IP from Turso/DS/R2 (breach/subpoena defense, §11.1). Never part of the E2EE proof; only ever forwards sealed TLS bytes to a pinned first-party host.

### Update server — `api.pollis.com/updates/` (mobile OTA)
- **From:** `pollis-delivery/worker/updates.ts`, wired into the DS front-door Worker (`worker/index.ts`). Not a separate Worker, domain or bucket: R2 binding `UPDATES` → the public release bucket `pollis`, every read confined to its `ota/` prefix; `OTA_CHANNEL=production`. **Prod config only** — `wrangler.dev.jsonc` binds no bucket (it carries `OTA_CHANNEL` too, which the DS config manifest requires of every worker var, inert without the bucket), so api-dev's `/updates/` answers `404` (no dev build enables updates, and a dev deploy must not hold a handle on prod's bucket, #515).
- **Role:** the Expo Updates protocol v1, read-only: `GET /updates/api/manifest` (multipart/mixed, routed on `expo-platform` + `expo-runtime-version` + channel `production`; `204` when nothing is published; signed manifest *or* directive part, `expo-signature` passed through byte-for-byte) and `GET /updates/assets/<sha256>` (immutable). Answered **in the Worker, never forwarded to the container**: update checks and bundle downloads neither wake the single DS instance nor queue behind it. It never builds or re-serializes a manifest and holds **no secret**: compromise lets it withhold or replay, never forge. The objects are also readable at `cdn.pollis.com/ota/…` (the bucket is public); nothing there is secret.
- **Deploy:** ships with the DS — `delivery-deploy-prod.yml`. Publishing an update is R2 writes, not a deploy.
- **Privacy:** the DS configs' `observability.enabled: false` + `logpush: false` cover it; the module logs nothing and reads no client-identifying header, and never passes through the DO's client-IP bucketing (it reads no IP at all) — `pollis-delivery/worker-tests/updates-no-client-ip.test.ts`, alongside `tests/no_client_ip_exposure.rs` for the rest of the Worker. Same rule as the DS (`docs/metadata-retention-policy.md` §3).
- **Tests:** `node --test pollis-delivery/worker-tests/*.test.ts` (in `mobile-core-check.yml`'s cheap job) + `mobile/tests/ota-worker.test.ts` (sign → serve → verify end to end; the pipeline, prod config and workflow agree on bucket, prefix and URL).

### Discord relay — `discord-relay.pollis.com` (`pollis-discord-relay/`, #1180)

A Cloudflare Worker with four SQLite-backed Durable Objects (`Move`, `Guild`, `DiscordApi`, `Gateway`), separate from the DS: own configs (`wrangler.dev.jsonc` = `pollis-discord-relay-dev` on `discord-relay-dev.pollis.com`; `wrangler.prod.jsonc` = `pollis-discord-relay` on `discord-relay.pollis.com`), no Turso or R2 binding, Workers Logs and Logpush off, no client IP or header recorded. It moves a Discord server's history into a Pollis group: it seals every message to the group's ingest public key and writes it through the DS (`DS_URL`) as the group's ingest writer, and can read nothing it wrote (`docs/discord-move.md`). It holds the official Discord application's bot token, OAuth secret, the claim key and the move ticket key. A cron (`*/5 * * * *`) keeps the Gateway connection up. Deploy with `.github/workflows/discord-relay-deploy.yml` (`workflow_dispatch`, target `dev` or `prod`; it uses the `delivery-{dev,prod}` environments): it typechecks and tests, copies the four secrets (dev: five) from Doppler into the Secrets Store, runs `wrangler deploy`, and waits for `/v1/health` to answer 200. Deploy the DS first: the relay registers its writer there. Setting up an environment:

1. Dan creates the Discord application for the environment: bot permissions `2251800082213904` (View Channels, Send Messages, Manage Messages, Embed Links, Read Message History, Manage Channels, Manage Roles, Pin Messages), Message Content intent on, Server Members off, Public Bot on, Requires OAuth2 Code Grant on, redirect URL `https://discord-relay[-dev].pollis.com/oauth/callback`.
2. Doppler: the bot token and client secret, in the config the environment's `DOPPLER_TOKEN` reads: `dev_personal` as `DISCORD_RELAY_DEV_BOT_TOKEN` / `DISCORD_RELAY_DEV_CLIENT_SECRET`, `prd_prod` as `DISCORD_RELAY_PROD_BOT_TOKEN` / `DISCORD_RELAY_PROD_CLIENT_SECRET`, plus the claim key (#2465) `DISCORD_RELAY_{DEV,PROD}_CLAIM_KEY` (Ed25519, PKCS#8 DER in base64; its public half goes into `CLAIM_KEYS` in `pollis-api/src/discord_claim.rs` under the `DISCORD_CLAIM_KID` the config names, and a rotation ships the new public key in the apps and the DS before the relay signs with it), and the move ticket key `DISCORD_RELAY_{DEV,PROD}_MOVE_KEY` (the DS's `POLLIS_DS_DISCORD_MOVE_KEY`, the same value). Dev only: `DISCORD_RELAY_DEV_DS_KEY`, the dev DS's access key (in `dev_personal` a reference to `POLLIS_DEV_ACCESS_KEY`), which the relay sends as `x-pollis-dev-key` on every DS call, because the dev gate answers 404 without it; prod has none and never binds it. **Not** in `prd_ci` (no workflow reads them from GitHub). The workflow copies them into the account Secrets Store under the same names.
3. Dispatch the workflow (`gh workflow run discord-relay-deploy.yml -f target=dev`); the deploy applies the Durable Object migrations (`v2` replaces the bridge App's `Installation` with `Move`) and attaches the custom domain.
4. Verify: `GET https://discord-relay-dev.pollis.com/v1/health` answers 200 (until it does, the apps leave Discord out of Bring in history), `POST …/v1/moves/begin` without a ticket answers 401, and the Gateway object reports phase `ready`.
5. Prod: the same with the prod application and `-f target=prod`.

The dev config also sets `TEST_SIGNIN=1`: test servers and sign-in pages that stand in for Discord on a device (`docs/discord-move.md` → "Testing on a device"). Prod never sets it.

Rollback: `wrangler rollback -c <config>`. Never delete the `Move` or `Guild` classes: that drops every running move. Tests: `cd pollis-discord-relay && pnpm test` (mocked Discord and DS, offline).

### Transparency log — Key Transparency read API
- **From:** `verifiable-log*` (built + signed in CI, served as **static files** — no server on the trust path)
- **Pipeline:** `.github/workflows/transparency-publish.yml` — **daily cron** (06:47 UTC). Rebuilds the commit-log + account-key trees from the DB and the **binaries** tenant tree (#453) from the accumulating BinaryRecord JSON on R2 that `desktop-release.yml`'s `attest-and-log` job appends to at release time; signs STHs in CI, syncs to R2, self-audits + tripwire. The binaries tree is live at `https://verify.pollis.com/v1/binaries/sth/latest.json`, with per-tag reports under `verify/release/<tag>` (verifiable via `pollis-verify release`).
- **Runs at:** static files on Cloudflare R2 → **verify.pollis.com**.

---

## Secrets: where each one lives

Doppler project `pollis` is the source of truth. Nothing is edited anywhere else; every other place below is a copy or a reference.

| Where | What reads it | How it gets there |
|---|---|---|
| Doppler `prd_prod` (prod), `dev_personal` (dev) | Everything, ultimately. Local scripts: `doppler run -p pollis -c prd_prod -- …` or `doppler secrets get NAME -p pollis -c prd_prod --plain` | Added by hand (Dan) |
| Doppler `prd_ci` | Nothing directly; it is the config Doppler syncs to GitHub | One entry per secret a workflow reads as `secrets.NAME`, each a reference `${pollis.prd_prod.NAME}`, so the value lives in `prd_prod` only. Branch of `prd`, so it also inherits the few keys set on the `prd` root |
| GitHub **repo** secrets | Workflows, `${{ secrets.NAME }}` | Doppler's GitHub sync from `prd_ci` (it was `prd_prod` until 2026-12-06, which hit GitHub's 100-secret limit) |
| GitHub **environment** secrets (`delivery-prod`, `delivery-dev`, `ota-signing`, `npm-publish`, …) | Jobs that declare `environment:` | Set by hand in the repo settings. Includes `DOPPLER_TOKEN` (a service token scoped to `prd_prod` / the dev config) and `CLOUDFLARE_API_TOKEN` |
| Cloudflare Secrets Store (Pollis account) | Workers: the DS (`DS_PROD_*` / `DS_DEV_*`), the Discord relay (`DISCORD_RELAY_*`) | The DS deploy copies its keys from Doppler with `sync-ds-secrets.sh`, using the environment's `DOPPLER_TOKEN` |

Adding a secret:
- **A workflow reads it as `secrets.NAME`:** add it to `prd_prod`, then add `NAME` = `${pollis.prd_prod.NAME}` to `prd_ci`. Without the `prd_ci` entry it never reaches GitHub.
- **A DS deploy job reads it from Doppler:** add it to `prd_prod` (and the dev config) and to `KEYS` in `.github/scripts/sync-ds-secrets.sh`. Not in `prd_ci`.
- **Local scripts or EAS only:** `prd_prod` only.

GitHub allows 100 repo secrets; `prd_ci` holds about 45. Check before adding many: `gh secret list | wc -l`.

**The Discord move keys (#1180).** One generated value per environment (base64 of 32 random bytes) under two names, because the DS and the relay share it: the DS signs move tickets with it and the relay checks them.

| Doppler (`dev_personal` / `prd_prod`) | Copied by | Secrets Store name | Read as |
|---|---|---|---|
| `POLLIS_DS_DISCORD_MOVE_KEY` | `sync-ds-secrets.sh` (DS deploy) | `DS_{DEV,PROD}_POLLIS_DS_DISCORD_MOVE_KEY` | the DS's `POLLIS_DS_DISCORD_MOVE_KEY` |
| `DISCORD_RELAY_{DEV,PROD}_MOVE_KEY` (the same value) | `discord-relay-deploy.yml` | the same name | the relay's `MOVE_TICKET_KEY` |
| `DISCORD_RELAY_DEV_DS_KEY` (dev only; references `POLLIS_DEV_ACCESS_KEY`) | `discord-relay-deploy.yml` (target `dev`) | the same name | the dev relay's `DS_DEV_KEY`, sent as `x-pollis-dev-key` |
| `DISCORD_RELAY_{DEV,PROD}_CLAIM_KEY` | `discord-relay-deploy.yml` | the same name | the relay's `DISCORD_CLAIM_KEY`: signs claims and every imported record (no separate record key) |

Not in `prd_ci`. `POLLIS_DS_DISCORD_CLAIMS` is not a secret: `wrangler.dev.jsonc` sets it to `dev` (the dev DS accepts the dev claim keys); prod leaves it unset, which means prod keys only. Without the move key the DS answers every move ticket with 503, so no move can start. The prod DS's config binds `DS_PROD_POLLIS_DS_DISCORD_MOVE_KEY`, so it must exist in the store before the first prod DS deploy from this change.

## Managed data / storage

- **Turso** (libSQL) — two databases: the **main** DB (users, groups, membership, public keys, encrypted envelopes) and the **commit-log** DB (`mls_commit_log` / `mls_group_info` / `mls_welcome`). Schema is applied **migrate-then-ship** by whichever deploy touches prod first: the `apply-migrations` job in `desktop-release.yml` (client releases) **and** the `delivery-deploy-{dev,prod}.yml` deploys (DS releases) both run `db-apply.sh` before shipping. It's idempotent (tracks `schema_migrations`), so overlap is harmless, and additive-only migrations make early application safe for the still-running old code. Nobody applies to prod by hand. Numbered migrations in `pollis-schema/migrations/`; dev also auto-applies on merge via `db-migrate-dev.yml`.
- **Cloudflare R2** — object storage behind **cdn.pollis.com**: desktop + CLI releases, the Android sideload APK (`releases/android/`), OTA provenance (`releases/mobile-ota/`), the mobile OTA update store under **`ota/`** (content-addressed `ota/assets/`, live `ota/current/` pointers, the `ota/updates/` + `ota/groups/` archive — served to phones by the DS Worker at `api.pollis.com/updates/`), install scripts, and the transparency-log static tree.
- **Client minimum-version policy (#1611)** — `cdn.pollis.com/client-policy.json` (prod builds) and `cdn.pollis.com/dev/client-policy.json` (builds pointed at a non-prod DS), next to `releases/latest.json` in the same `pollis` bucket. Every client fetches it at launch, before unlock, and shows a full-screen "update Pollis" page when its version is below `minimum[platform]`; the DS mirrors it and answers requests from a known-too-old build with **426**. Format, rule and client behaviour: `.codesight/wiki/client-policy.md`. Runbook below ("Client minimum version").
- **Who holds all of the above, and what breaks in what order if they stop:** `docs/operational-continuity.md` (#877). It carries the singly-held asset register (every account and signing key in this file), the degradation ladder, and §4 on the failure mode specific to this design — a stalled transparency log being indistinguishable from a withheld one. The legal half (ownership, succession, escrow) is deferred to #723 and marked as such rather than answered.

---

## CI gates (always-on: run themselves on PR/push — never deployed)

Automatic CI runs **unit tests and smoke/build checks only** (#2022). E2E and
integration suites — the Playwright browser specs, the `flows` integration
harness, the marathon soak, the WebDriver scenarios and Maestro — never run on a
PR, push or schedule; they are on demand (next section) and run locally or
on-device before merge.

| Workflow | Gates |
|---|---|
| `mls-tests.yml` | Remote schema + migration ordering (`pollis-schema`, #924), the DS write-API contract (`pollis-api`), DS serializer, MLS crypto/state-machine unit tests, the pollis-tui smokes, the Windows SQLCipher crypto provider's known-answer + at-rest tests (`pollis-sqlcipher`, #992 — its C builds on every target so this runs here rather than only on Windows), and the workspace **clippy** gate (`-D warnings`, #912 — the pinned toolchain ships the component). The multi-client integration **flows harness and the marathon soak are not here**: they are integration suites, on demand in `mls-flows.yml` (#2022, see "On-demand E2E" below). On `main`, `tests` still *builds* the flows binary (no run) so the `tests` cache it alone writes carries the Tauri/test-harness half of the graph for those dispatched jobs. A second heavy job, `macos-at-rest` (#998), runs the `db::local` at-rest tests on `macos-latest` — `cargo test -p pollis-core --lib --no-default-features -- db::local::tests::`, greping for the four load-bearing test names the way `windows-link.yml` does. It is the only macOS job in the repo that executes a test, and it exists because macOS is the one desktop platform whose SQLCipher crypto provider is CommonCrypto (selected by `libsqlite3-sys`'s build script, flippable to OpenSSL by an `OPENSSL_DIR` on the runner). All the heavy jobs run on any Rust/workspace change; frontend/website/docs/markdown/workflow/scripts/e2e/`mobile/**`/root-JS-manifest (`package.json`, `pnpm-lock.yaml`, `pnpm-workspace.yaml`) -only PRs are exempt, except `docs/ds-operator-endpoints.md` and `scripts/emoji-shortcodes.json`, which Rust `include_str!`s (decided by a seconds-cheap `changes` job, not `paths-ignore`, so the workflow always runs). It also runs on Rust-touching pushes to `main`, which re-checks the merge and rewrites the `tests` cache the PR jobs restore. Every rust-cache here (and in `windows-link` / `mobile-core-check`) sets `add-rust-environment-hash-key: false`: the runner image's own `stable` used to be hashed into the key and split it between images, so most PRs missed `main`'s cache and built cold (~28 min vs ~8). Test steps run under cargo-nextest, each followed by `cargo test --doc` for the doctests nextest skips (#2511; `.config/nextest.toml`). The Linux work runs as four parallel jobs (#2508): `tests` (pollis-core, pollis-sqlcipher, the flows build on `main`), `ds-tests` (schema, wire contract, PQ vectors, DS), `client-tests` (TUI, bot) and `clippy`; only `tests` writes a cache, the others restore it read-only. A final `gate` job (`needs:` every job above, `if: always()`) reports green on pass-or-exempt and red on failure/cancel (fail-closed) — `gate` is **intended** to be the merge-blocking required check (#698) — but the `main` ruleset carries no `required_status_checks` rule at all, so every check in this table is advisory and a red PR can merge. There is no nightly any more: the scheduled marathon run (and `mls-nightly-triage.yml`, which reported it) went with #2022. |
| `windows-link.yml` | The **Windows compile+link gate** (#991). Builds `pollis-core` for `x86_64-pc-windows-msvc` on every Rust-touching PR and links the `cdylib` — plus runs, natively on the target, the tests that prove the local database is genuinely encrypted there (#992): the crypto provider's known-answer vectors, and `db::local` writing a message through `LocalDb::open_for_user` and reading the file back as raw bytes. It exists because `build-windows` lived only in the tag-triggered `desktop-release.yml`: a fully-green PR shipped v1.10.0 with a Windows link that could not resolve at all, and nothing in PR CI could have seen it. A `cargo check` would not have caught it either — duplicate symbols and CRT mismatches only appear when `link.exe` runs. Same three-job shape as `mls-tests.yml` (`changes` → `link` → `windows-gate`); **`windows-gate` is the check to mark required**, not `link`. ~22 min on a cold cache, ~5 warm. Its `changes` job is an **allow-list** (unlike `mls-tests.yml`'s ignore-list), because the job builds exactly `pollis-core` and `pollis-sqlcipher`: it runs when the PR touches `pollis-core` or a crate it reaches by `path =`, the workspace `Cargo.toml` / `Cargo.lock` / `patches/**` / `.cargo/**` / `rust-toolchain.toml`, this workflow or `desktop-release.yml`, and `main` pushes use the same list. A `pollis-delivery`-, `pollis-tui`- or `src-tauri`-only PR skips it (`src-tauri`'s own Windows link is still only proven by the release). |
| `kani.yml` | Kani bounded-model-checking proofs on `pollis-core` + `pollis-delivery` pure fns (watermark no-skip, recovery gate, canonicalization, gap/head arithmetic). Path-filtered, on PRs and on pushes to `main` alike, to `pollis-core/**`, `pollis-delivery/src/**` + its `Cargo.toml` (21 of the 39 harnesses live in `pollis-delivery/src/commit.rs`; `cargo kani --lib` compiles nothing else of that crate), every crate either reaches by `path =`, the workspace `Cargo.toml` / `Cargo.lock` / `patches/**` / `.cargo/**` / `rust-toolchain.toml`, the inventory and apt-retry scripts and the workflow file. `main` used to run it on every push as a backstop for paths the PR list missed (#877); with the closure complete it no longer re-proves unchanged inputs. |
| `fuzz.yml` | Track-B cargo-fuzz targets (#481) over the same pure-fn surface Kani proves, on a **weekly schedule** (Mon 06:23 UTC): unlimited-runs soak (10 min/target) plus the mutant "teeth" pass, on a pinned nightly toolchain. PRs touching `fuzz/**`, `scripts/fuzz-check.sh`, or the workflow get a short smoke. Exists because the fuzz crate ran nowhere from #481 until #1042 and silently stopped building when the openmls pin drifted; `fuzz-check.sh` now asserts the detached workspace's pin matches the root's. Crashing inputs upload as `fuzz-crash-artifacts`. |
| `openmls-upstream.yml` | Monthly (3rd, 07:41 UTC) and on dispatch, report-only (#2307): `scripts/openmls-upstream-check.mjs` compares the in-tree OpenMLS copies (`patches/openmls-rust-crypto`, `patches/openmls-basic-credential`, and `patches/openmls`, which carries backported upstream fixes) with upstream at the pinned rev against the reviewed baseline (`patches/openmls-upstream-baseline.json`), lists upstream commits since the pin (flagging security-looking ones unless `patches/openmls` carries them or the baseline's `reviewedCommits` records why it does not), openmls advisories published after the pin, and the IANA / draft status of the post-quantum suite. Goes red when something needs review; the job prints only a count, and the full report comes from running the script locally. Never on a PR or push; gates nothing. |
| `supply-chain.yml` | cargo-deny (advisories/licenses/bans/sources) + cargo-vet (dependency review provenance), plus (#1832) a `js-licenses` job (`check-licenses`: the npm packages the desktop renderer, mobile app and DS Worker ship carry a license on deny.toml's allow-list or `supply-chain/js-licenses.json`). On PRs/pushes touching the Rust or npm manifests/lockfiles or `supply-chain/**`, and weekly. |
| `sdk-publish.yml` | Publishes the `pollis-app` crate to crates.io, then `@pollis-inc/app`, `@pollis-inc/cli` and `pollis` to npm, on an `sdk-v<version>` tag after the `app-sdk.yml` tests pass. Both use trusted publishing in the `npm-publish` environment (deployment refs limited to `sdk-v*` tags): no npm or crates.io token is stored, and every npm version carries build provenance. The crate goes first because a new Rust App asks for it at the CLI's major.minor. A version already published is skipped, so a failed run can be re-run. To release: set the same version in the three `sdk/ts/*/package.json` files and `sdk/rust/pollis-app/Cargo.toml`, merge, then tag. |
| `verifiable-log-tests.yml` | `cargo test` on the three `verifiable-log*` crates (transparency infra + `pollis-verify`). Pure Rust, no system deps. Path-filtered (PRs and `main`) to those three crates and the workflow only: a workspace lockfile/manifest bump or a path-dependency change doesn't trigger it (dispatch it when one matters to the log). The tests take about 10 s; the job's time is the compile. |
| `tla.yml` | TLC exhaustively model-checks both TLA+ specs — Spec A CommitLog (invariants I1+I2) + Spec B Delivery (I3+I4) — plus a "teeth" check that each broken variant still produces a counterexample. JVM-only, no Rust build. Path-filtered (PRs and `main`) to `specs/tla/**`, `scripts/tlc-check.sh`, `scripts/tlc-summary.sh` and the workflow. |
| `mobile-core-check.yml` | Two cross-compile gates (`android-check` / `ios-check`) build `pollis-core` for Android + iOS (aarch64, `--no-default-features`, matching the ubrn build) so mobile `#[cfg]` gate rot becomes red CI instead of a latent defect on the next mobile build. `ios-check` runs `cargo build`, not `cargo check`, because mobile links a bundled SQLCipher and link-stage breakage is invisible to `check`; it then asserts that SQLCipher imports CommonCrypto and no OpenSSL is linked (#2305), and the built artifact's minimum iOS version matches the `IPHONEOS_DEPLOYMENT_TARGET` pin in `mobile/modules/pollis-native/ubrn.config.yaml` (16.4, in lockstep with `expo.ios.deploymentTarget` in `app.json`). That assertion is the one with teeth: a rustc/cc-rs deployment-target mismatch shipped once and blew up the release link on `___chkstk_darwin`, but the *debug* link survives it, so only reading the min-version back off the binary catches it without paying for a release build. Android gets link coverage from `android-build`; iOS has no artifact job, so it has to come from the gate. Plus (#706) an `android-build` job that assembles a real installable **APK** end to end (uniffi gen → 3-ABI `cargo-ndk` cross-compile → `expo prebuild` → Gradle release for **arm64-v8a only** — the per-ABI CMake builds of the RN native modules were most of its ~24 min, and `mobile-apk-release.yml` still builds all three ABIs), uploaded as the `pollis-android-apk` artifact, and an `expo-doctor` config-health job (which also runs `mobile/tests` and the OTA worker tests). **Scoped per job** by a seconds-cheap `changes` job, with an always-reporting **`mobile-gate`** (the check to mark required, as with `gate` / `windows-gate`): the two cross-compiles run only when the **native** surface changed (pollis-core and every crate it reaches by `path =` — the closure `mobile/fingerprint.config.js` hashes, held equal by `mobile/tests/ci-paths.test.ts` — plus the workspace manifests, `patches/**`, `.cargo/**`, `rust-toolchain.toml`, `mobile/modules/pollis-native/**` and the workflow); `android-build` on native **or** the app (`mobile/**`, and `frontend/src/i18n/locales/**`, which Metro bundles); `expo-doctor` on any of those or on a file outside `mobile/` that the mobile tests read (`frontend/src/**` mirrors, `website/android.html`, the i18n scripts, the DS Worker's update routes and wrangler configs, the two mobile release workflows). A mobile-JS-only PR therefore no longer pays the macOS `ios-check` (10x minutes). It also runs on **pushes to `main`** under the union of those paths, purely so `main` writes the Rust caches (`save-if: main`) every PR restores: caches are ref-scoped, so PR-saved copies were visible to that PR alone, every new PR started cold, and the duplicates (~2.2 GiB per PR) kept the repo over its 10 GiB cache budget (#759). `relay-image.yml` and `verifiable-log-tests.yml` got the same `save-if`. The APK is debug-keystore-signed only (Play upload signing is blocked, PL-18). |
| `frontend-check.yml` | Renderer typecheck on every PR to `main`: filtered pnpm install of `frontend/` only, then plain `tsc` (noEmit — no vite build, no artifacts), plus the renderer's pure-helper unit tests (`frontend/tests/`, Node's built-in runner). A frontend change can no longer merge without a typecheck. |
| `dead-code.yml` | **Gate** (since #1763) on PRs touching `frontend/`, `mobile/`, `pollis-core/`, `pollis-tui/` or any `Cargo.toml`: Knip over the renderer and the mobile app, `scripts/dead-commands.mjs --strict` (commands registered for a client that nothing in it calls), and `cargo machete` each fail the PR on a finding; output also goes to the job summary. A fourth job, `cargo-udeps`, runs on `workflow_dispatch` only (nightly, full compile) and stays advisory. See `docs/dead-code.md`. |
| `scripts-check.yml` | Shell/config consistency gate over `scripts/**`, the DS worker + wrangler configs, and the workflows themselves. Notably it pins `scripts/test-rebuild-verdict.sh` (both directions of the #944 rebuild verdict) and the `ds-config-manifest.json` ↔ `sync-ds-secrets.sh` ↔ wrangler-vars agreement that #760 exists to catch. It also runs `scripts/check-action-pins.py`: every `uses:` in `.github/workflows/**` and `.github/actions/**` must be a full commit SHA with its version as a trailing comment (a tag is a mutable pointer — whoever moves it runs code in the release jobs, holding the signing identities and the `cdn.pollis.com` write key), and `.github/dependabot.yml` must still declare the `github-actions` ecosystem so the pins get bumped rather than rotting. `scripts/test-check-action-pins.sh` re-creates each mutable shape and asserts the gate names it. What pinning **cannot** cover — rulesets, tag protection, release environments, dispatch and fork-PR settings — is `docs/ci-trust.md`. The public-copy drift sweeps (facts #1722, published commands and installer env vars #1721) deliberately do **not** run here; they are by-hand pre-release checks (`.claude/skills/pre-release-sweeps`). Path-filtered, and the paths include `.github/workflows/**`, `.github/actions/**` and `.github/dependabot.yml` — so editing any of them runs it. |

### On-demand E2E and integration (all `workflow_dispatch`-only — idle is the design, not decay)

**Before merging a change, its author runs the suites that cover it** — locally
or on-device — and states the results in the PR (which specs/flows ran, pass or
fail):

- **Playwright browser specs** for a renderer change: `pnpm --filter @pollis/e2e e2e:ui`
  (a single file: append its path), or dispatch `e2e-browser.yml`.
- **The `flows` integration suite** for a `pollis-core` / DS / MLS change:
  `cargo nextest run --features test-harness --test flows` (from `src-tauri/`), or
  dispatch `mls-flows.yml`.
- **Maestro flows** for a mobile-reachable change: `mobile/scripts/maestro-run.sh area origin/main`
  (the flows the change reaches, on all three devices at once; `gate`, `all` or
  named flows too; `mobile/.maestro/README.md` → "Run"). Maestro has no CI
  workflow.
- **The `discord_move` and `discord_claim` flows** for a change to the relay
  (`pollis-discord-relay/`), the move's ingest path in `pollis-core`
  (`commands/discord_move/`, `commands/discord_claim.rs`, `commands/messages/origin.rs`)
  or `pollis-delivery/src/ingest.rs`. They never run in CI. Install the relay's
  dependencies once (`pnpm install --filter pollis-discord-relay`), then run
  `cargo nextest run --features test-harness --test flows -E 'test(discord_move) | test(discord_claim)'`
  from the repo root (needs `node` 22+): the relay's own code runs over a mocked
  Discord against the in-process DS.
- **WebDriver scenarios** (`e2e/*.js`) for a change to MLS delivery, DMs, the
  DS or media: `pnpm --filter @pollis/e2e e2e <scenario>` locally, or dispatch
  the matching `e2e-*.yml` from the Actions tab.

| Workflow | Runs |
|---|---|
| `e2e-browser.yml` | The **Playwright UI tier** (#1059): every `e2e/*.spec.{js,ts}` against the browser build with the Tauri IPC mocked (`VITE_PLAYWRIGHT=true`). No backend, no secrets. **Sharded four ways across runners** (`playwright (N/4)`, Playwright `--shard=N/4`, split by spec file), each with its own vite server, one headless Chromium and `workers: 1` — the composer specs are keystroke-driven, so more machines rather than more workers cuts the ~11 min serial run. Failure artifacts upload per shard as `playwright-artifacts-N`. Ran on every renderer PR from #1059 until #2022. Spec inventory: `.codesight/wiki/testing.md` → "Playwright UI specs". |
| `mls-flows.yml` | The multi-client integration **flows harness** (`src-tauri/tests/flows`) and the **marathon soak** (`model_marathon_convergence`), each a job toggled by a boolean input. `flows` is **sharded four ways**: each shard asks the built binary for its test list and runs a disjoint slice with `--exact` — shard 0 the `model::` module (its property test alone is ~9 min), shards 1-3 the rest round-robin — so a new test lands in a shard automatically. Isolation holds because the harness's shared world (in-process DS, libsql files, fault slot) is per process. `marathon` takes `marathon_ops` / `marathon_actors` (300/6 defaults) and uploads the failing op sequence as `marathon-failing-op-sequence` on failure (promotion runbook: `docs/machine-checked-correctness-design.md` §5.4). Both restore `mls-tests.yml`'s `tests` cache and never save it. Ran on every Rust PR (flows) and nightly (marathon) until #2022. |

The **13** WebDriver E2E workflows below drive the real Tauri binary (and, for
the two-client ones, two isolated instances against one real `pollis-delivery`
+ libsql backend stood up in the job). A zero-run count here is **not**
evidence a workflow is dead; the scenario it runs is listed in
`e2e/README.md` / `e2e/SCENARIOS.md` and the workflow is the only CI path to it.

| Workflow | Scenario | Extra fixtures |
|---|---|---|
| `e2e-smoke.yml` | `e2e/smoke.js` — app launches, login screen renders; `e2e/taskbar-icon-linux.js` — the unread red dot on the Linux window icon (X11), harmless on Wayland (#2262) | none (no DS, no DB) |
| `e2e-full.yml` | `e2e/e2e.js` + `e2e/invalid-otp.js` — full signup, and wrong-OTP rejection | backend (libsql + real DS) |
| `e2e-restart-persistence.yml` | `restart-persistence.js` — account survives a full app restart | backend |
| `e2e-two-client.yml` | `two-client.js` — A's message converges into B's UI | backend |
| `e2e-two-client-dm-reply.yml` | `two-client-dm-reply.js` — the reverse leg, B replies and A sees it | backend |
| `e2e-two-client-delete.yml` | `two-client-delete.js` — delete-for-everyone flips B's delivered copy | backend |
| `e2e-two-client-link-preview.yml` | `two-client-link-preview.js` — link-preview cards (#1987): send, edit to another link, delete-for-everyone, seen in both windows, both directions | backend + network to example.com/.org/.net |
| `e2e-two-client-channel.yml` | `two-client-channel.js` — group + text channel, invite, accept, post, receive | backend |
| `e2e-two-client-voice-channel.yml` | `two-client-voice-channel.js` — both join a voice channel, one leaves | backend + LiveKit + audio |
| `e2e-two-client-voice-channel.yml` (second step) | `voice-removal-frame-keys.js` — a member removed mid-call holds no current frame key and decrypts nothing after re-entering (app built with `--features pollis/e2e-hooks`) | backend + LiveKit + audio |
| `e2e-two-client-call.yml` | `two-client-call.js` — place + accept a real 1:1 call | backend + LiveKit + audio |
| `e2e-two-client-camera.yml` | `two-client-camera.js` — B sees A's remote camera tile | backend + LiveKit + audio + virtual camera |
| `e2e-two-client-screenshare.yml` | `two-client-screenshare.js` — B sees A's remote screenshare tile | backend + LiveKit + audio (X11/Xvfb capture) |
| `e2e-voice-channel-no-mic.yml` | `voice-channel-no-mic.js` — no capture device degrades to listen-only (S-NOMIC), forced with `POLLIS_DISABLE_MIC=1` | backend + LiveKit + audio |

### Dispatch-only verification & ops tooling (`workflow_dispatch`; several take a released tag)

| Workflow | Does |
|---|---|
| `attest-release.yml` | Backfills the binary-transparency attest step for an **already-published tag** — no rebuild (~2 min vs a ~40 min release). Deliberately duplicates `desktop-release.yml`'s built-in `attest-and-log` job: same `scripts/attest-binaries.sh`, the tag's commit timestamp, the published release assets (installers, sidecars and SBOM). Idempotent — a tag already in the accumulator is a no-op. Untick `documents` only for a tag released before #1848, which has no sbom recipe sidecar to log its SBOM with. |
| `aur-republish.yml` | Pushes an **already-published version** to the AUR — no rebuild (~1 min vs a ~40 min release): `gh workflow run aur-republish.yml -f version=1.8.5`. Hashes the `.deb` already on `cdn.pollis.com` and hands it to the same `scripts/publish-aur.sh` the release uses, so the PKGBUILD is identical to the one that release would have pushed. **Needed because the AUR's ssh gateway goes into maintenance for days at a time** and `desktop-release.yml`'s AUR step is `continue-on-error` (the installers are already on R2/GitHub by then, so an unreachable AUR must not fail a good release). One such window, ~2026-07-30 → 2026-08-11, silently left the AUR on v1.8.2 across three releases. Idempotent — republishing a version the AUR already has is a no-op. |
| `rebuild-verify.yml` | The **third-party reproducer** (#484): rebuilds a released tag's Linux AppImage from public source with **no Pollis secrets** — runnable from a fork — and asserts the payload hash against the transparency log, trusting only the pinned log key. Log inclusion is verified in its own job (`verify-log-inclusion`), independent of the rebuild. **#877 fixed a false-red in that job**: `pollis-verify release` exits **0** for a tag that is not in the tree (`chain_valid` is vacuously true over an empty artifact set, with `found: false`), so the wait-for-log loop tested the exit code, broke on attempt 1, never waited, and then failed the ~40-minute rebuild against an empty report — v1.9.5 reproduced **byte-identically** and still went red. The loop now gates on `.found`, and the three outcomes (not published / log does not verify / did not reproduce) each fail with a distinct message. **#944 then split that last outcome three ways**, because "did not reproduce" was being published as an accusation in cases where the comparison's own precondition had failed. An AppImage vendors the app's system libraries off the build runner, and GitHub re-images the `ubuntu-22.04` label gradually, so a rebuild can land on a different image than the release and legitimately produce different bytes — which is exactly what happened to v1.9.3. The verdict step now reads `toolchain.runner_image` from the tag's own transparency leaf (surfaced by `pollis-verify release --json` since #944) and compares it against the image the rebuild ran on, reporting `did_not_reproduce` (same image, real finding), `environment_drift` (images differ, inconclusive) or `recipe_unrecorded` (the leaf predates #939 and records `unknown`). **All three still fail the run** — an inconclusive rebuild is not a passing one — and `scripts/test-rebuild-verdict.sh` (gated by `scripts-check.yml`) pins both directions, in particular that a same-image divergence still reports as the real finding. Bit-for-bit **reproduction** additionally needs the published build recipe supplied as non-secret repo `vars` (since #506 the only secret-shaped `option_env!` value left is the optional `LOG_DB_TOKEN` — see `docs/reproducible-builds-residuals.md`). |
| `db-audit.yml` | Read-only audit of the conversation-id namespace (#880 / #948) against a **live** database, run where the credentials already live (the `delivery-prod` / `delivery-dev` GitHub environment's `DOPPLER_TOKEN`) rather than materializing them on a laptop. Two `SELECT`s, both of which must return zero rows: an id present in more than one of `groups`/`channels`/`dm_channel` (a **security incident** — `is_member` has been answering for the wrong conversation), and a row in any of the three whose id the `conversation` registry does not hold. It is the precondition check before 000017's guard triggers go live in an environment, and the standing verification after. |
| `rebuild-ledger.yml` | Refreshes `website/rebuild-ledger.json` after every `rebuild-verify.yml` completion (#1041): `workflow_run`-triggered, runs `scripts/rebuild-ledger.sh`, and — only when the content (ignoring `generated_at`) changed — commits to the fixed `bot/rebuild-ledger` branch, force-pushes, and opens or updates the PR against `main` with `github.token` (`main`'s ruleset allows PRs only). **A green verdict then auto-merges and dispatches `website-deploy.yml`**, so neither the ledger nor the public page waits on a person; a non-green one still waits, because that is when a `CLASSIFIED` entry has to be hand-written and an unexplained red is worse than no update. The "one human glance" the original design asked for was wrong in the green case — a green entry carries `classification: null`, the file is script-generated, and `website-verify.yml` re-derives it daily, so the glance bought nothing and produced a queue: the v1.13.0 ledger PR sat four days with its checks stuck on `action_required`, turning `website-verify.yml` red daily while the assurance page advertised a stale verdict. Deliberately a **separate workflow** from `rebuild-verify.yml`, which must stay secret-free and write-nothing to remain a forkable trust domain. Before this, the ledger rotted whenever nobody remembered the script (#1034 was the last hand-fix) and `website-verify.yml` went red daily for it. **Requires the repo setting "Allow GitHub Actions to create and approve pull requests"** — see the trust-signal notes above; without it the branch is pushed but no PR opens, which reproduces the exact rot it was written to end. |
| `website-verify.yml` | Asserts **pollis.com is serving what `main` says** (#761) — content, not availability. Runs daily on a schedule *and* on dispatch, because Pages auto-deploy is off and `website-deploy.yml` is manual, so the site can silently lag `main` — and the pages that lag are the ones making cryptographic claims (#732 served a retired Ed25519 constant and showed every visitor a red tamper alarm; #720/#753/#757 had the Learn page contradicting itself in public). Public numbers and published commands on the deployed pages are checked by hand before a full release instead (`.claude/skills/pre-release-sweeps`, #1722/#1721). It also runs `scripts/rebuild-ledger.sh --check` and **fails when `rebuild-verify.yml` has run since `website/rebuild-ledger.json` was last published** — so a red run here usually means "merge the open `bot/rebuild-ledger` PR", not "the site is down". The check now looks up whether that PR actually exists and says so either way, because for a week it told us to merge a PR `rebuild-ledger.yml` had never managed to open. |

---

## Quick "what do I deploy when I change X?"

| You changed… | Redeploy / re-release |
|---|---|
| `website/` | `website-deploy.yml` |
| `pollis-delivery/` (or `pollis-core` DS paths) | `delivery-deploy-dev.yml` → verify → `delivery-deploy-prod.yml` |
| `pollis-relay/` (or `pollis-device-cert`) | `relay-image.yml` (build + publish the GHCR image); then an operator rolls the pool nodes per `docs/relay-operations.md` — no auto-deploy |
| `livekit/` config | `livekit-deploy.yml` |
| nothing — voice server down (stopped/hung container) | `livekit-restart.yml` |
| `pollis-core` / `src-tauri` / `frontend` (desktop-facing, user-visible) | write the `CHANGELOG.md` entry, then tag a new `v*` → `desktop-release.yml` (also releases the DB migrations) |
| `pollis-tui` / `pollis-core` (CLI-facing) | `cli-release.yml` |
| `mobile/` / `pollis-core` (mobile-facing, user-visible) | bump `mobile/package.json` `version`, merge; build + upload the store builds by hand (TestFlight; Play internal + `alpha` — `mobile/CLAUDE.md` → "Store builds"); tag `mobile-v<version>` → `mobile-apk-release.yml`. Required for any `pollis-core` / native change: the fingerprint keeps it out of OTA |
| `mobile/` JS only (no native change: no pollis-core, native module, plugin or `app.json` native field) | tag `mobile-ota-<date>-<n>` on the merged commit → `mobile-ota-release.yml` (approve the `ota-signing` job). Reaches every OTA-capable build whose fingerprint matches; a native change instead needs a store build first |
| a DB migration in `pollis-schema/migrations/` | applied by whichever runs first: a DS deploy (`delivery-deploy-{dev,prod}.yml`) or `desktop-release.yml` (`apply-migrations`) — both migrate-then-ship, idempotent; dev also auto-applies on merge via `db-migrate-dev.yml` |
| `verifiable-log*` (published-tree behavior) | `transparency-publish.yml` (also runs daily) |
| `verifiable-log-serve` (`pollis-verify` CLI) | `verifier-release.yml` |
| nothing — retire old client builds (raise or clear a platform's minimum) | `scripts/client-policy.mjs` (dry run → diff → `--apply`); see "Client minimum version" below. Never hand-edit the file in R2 |

---

## Client minimum version — retiring old builds (#1611)

**What it is.** One static JSON file per environment, written only by `scripts/client-policy.mjs`:

```json
{ "v": 1,
  "minimum": { "ios": "1.0.21", "android-play": "1.0.21", "android-sideload": "1.0.21",
               "macos": "1.17.0", "windows": "1.17.0", "linux": "1.17.0", "cli": "1.17.0" },
  "message": null }
```

A build is blocked iff its version is below its platform's minimum (semver); a missing key means no
minimum. `message` replaces the built-in body text on the blocked screen (≤ 500 characters, one
language — leave it `null` unless there is something specific to say). Mobile compares the store
binary's native version, never the OTA bundle. The parser and the rule are
`pollis-api/src/client_policy.rs`, shared by every client (through `pollis-core`), the DS and the
script, which runs it as `cargo run -p pollis-api --example client-policy`.

**Changing it.**

```bash
node scripts/client-policy.mjs --env prod                                  # what is published
node scripts/client-policy.mjs --env prod --set macos=1.18.0 --set windows=1.18.0 --set linux=1.18.0
doppler run -p pollis -c prd_prod -- \
  node scripts/client-policy.mjs --env prod --set macos=1.18.0 --apply    # asks you to type "prod"
```

The default is a dry run: it validates with the strict parser (unknown platform keys and fields are
refused — a typo would otherwise set no minimum), prints a per-platform diff against what is
published, and refuses a minimum above the latest published release of that platform
(`releases/latest.json`, `releases/cli/latest.json`, `releases/android/latest.json`; `--force`
overrides). iOS and Play are checked against the sideload APK's version; confirm that store build
is live and approved first. `--apply` uploads with `aws s3 cp` to `s3://pollis/client-policy.json` (or `dev/…`),
`--content-type application/json --cache-control no-cache` — the exact mechanism of
`desktop-release.yml`'s "Publish latest.json to R2" — then re-fetches the CDN URL and compares.
`--unset <platform>` removes a minimum; `--clear-message` restores the built-in text.
`scripts/test-client-policy.sh` tests the script offline (fake CDN, stub `aws`).

**Where it takes effect.** Launch, foreground/focus (re-checked at most every 5 minutes) and the
Retry button fetch the file directly. The DS re-reads it (`POLLIS_CLIENT_POLICY_URL`, set per
environment in `wrangler.{dev,prod}.jsonc`) lazily, at most once a minute, triggered by traffic,
and 426s requests whose `X-Pollis-Client-{Platform,Version}` headers name a blocked build;
`GET /v1/client-policy` shows what it is enforcing. So a publish reaches every running client
within about five minutes, sooner on the next request.

**Dev builds.** Unstamped desktop and CLI builds report the workspace placeholder `1.1.0` (only
CI's `bump-version.sh` stamps a real version) and read the **dev** file, so any dev minimum above
`1.1.0` for `macos` / `windows` / `linux` / `cli` blocks every dev build — the script warns. Mobile
dev builds carry the real `mobile/package.json` version.

**Guards that fail closed.** A release manifest that can't be read, a minimum above the latest
release, and an invalid published file are all refused unless `--force`. `ios` and `android-play`
are bounded by the sideload APK's version (one `mobile/package.json` version ships everywhere); it
still can't see store review, so confirm the build is live first.

**Rollout rules.**

1. **Ship clients with no minimums first.** The check only exists in builds that contain it (desktop
   and CLI from the release after #1611, mobile from the store build after it). Older builds never
   fetch the file and send no version header, so the DS lets them through and they can never show
   the blocked page.
2. **Only raise a minimum to a version that has this feature**, and only once that version is
   what you want to require. A build older than the feature that is below the minimum is not
   blocked at all (no header, no check); if it ever did meet a 426, it would surface as an ordinary
   error.
3. **Store builds lag.** Raise `ios` / `android-play` only after the build is live in the store (not
   just uploaded), and expect review delays; raise the desktop platforms only after the release is
   on the CDN and the updater manifests point at it. Keep `android-play` and `android-sideload`
   separate: they ship through different channels and cannot update each other.
4. **Undo is the same command.** `--unset`, or a lower version, takes effect on the next check;
   clients that cached the block unblock as soon as they fetch the new file.

---

## Compact tree writer (#2158) — release gate

The Tree row's compact encoding ships in two releases. The reader (#2208) reads both encodings
and writes JSON; the writer (#2209) writes compact. A build older than the reader reads a compact
row as an unreadable group and holds it, so before the writer reaches users:

1. The reader is released on every platform: desktop (macOS, Windows, Linux) and the CLI from
   `v1.19.24` on the CDN, and mobile from `mobile-v1.0.45`: the iOS and Play builds **live** in the
   stores (not just uploaded), plus the sideload APK.
2. Raise the client-policy minimum to the reader's versions on every platform (dry run first; the
   script refuses a minimum above the latest release):
   ```bash
   node scripts/client-policy.mjs --env prod --set macos=1.19.24 --set windows=1.19.24 \
     --set linux=1.19.24 --set cli=1.19.24 --set ios=1.0.45 --set android-play=1.0.45 \
     --set android-sideload=1.0.45
   ```
   then the same with `--apply` under Doppler (see "Client minimum version" above).
3. Only then merge and release the writer. `LOCAL_SCHEMA_VERSION` does not change.

After that, downgrading a device below the reader is unsafe (as after a migration): say so in the
writer release's notes.

---

## Post-merge release checklist — did anything downstream go stale?

**Automated half (#1347):** `scripts/release-impact.sh` reads what is live for
every target below and lists what main has that it lacks (`--pr <N>` for one
PR's blast radius, `--brief` for stale targets only).
`node scripts/feature-parity.mjs [--since <ref>]` lists core commands one client
uses and another doesn't, minus the documented exemptions and known debt in
`scripts/feature-parity.json`. In Claude Code, `/release-check`
(`.claude/skills/release-check/`) runs both and walks the decisions. A project
hook (`.claude/hooks/release-check.sh`) adds the result as context after
`gh pr merge` and before any deploy dispatch or release-tag push. All of it is
advisory: nothing blocks. The tables below remain the policy.

**Run this after every merge that lands a real feature or fix — not just the ones
you plan to deploy.** The failure mode this prevents: you fix something in a
shared crate, ship *one* consumer (say the desktop app), and leave the DS, the
CLI, the verifier, or the transparency log running the old code for days without
noticing (this is literally what happened in #515 — the DS silently ran stale for
11 days). You do **not** rebuild everything on every merge. You **do** consciously
walk the outputs, decide deploy-or-not for each, and — for the ones you deploy —
**confirm the new build is actually live**, not merely that a workflow was fired.

### Step 1 — map the change to its blast radius

Most merges touch a **shared crate**, and the fan-out is wider than the directory
you edited. Use this, not intuition:

| You touched… | Consumers that can now be stale |
|---|---|
| `pollis-core/` | **Desktop** (`src-tauri`+`frontend`), **CLI** (`pollis-tui`), **Mobile** (uniffi) — store builds + sideload APK only, never OTA: `pollis-core`, its `path =` crates and the workspace `Cargo.toml`/`Cargo.lock` are in the mobile fingerprint, so even a dependency bump needs a new store build (#1299). If you changed a **wire contract** — canonical signing, `livekit_jwt`, `r2` presign, DS request/response shapes, MLS envelope encoding — **also the DS**: `pollis-delivery` re-implements that scheme **by hand** and does *not* compile against `pollis-core`, so the compiler will **not** catch drift. Mirror the change into `pollis-delivery` and redeploy it. |
| `verifiable-log*` | `pollis-core` depends on `verifiable-log-serve`, so the change ripples into **every client** (desktop/CLI/mobile) **and** the **`pollis-verify` CLI** (`verifier-release.yml`) **and** the published **transparency tree** (`transparency-publish.yml`). |
| `pollis-delivery/` | **DS** only (dev → verify → prod). |
| `pollis-relay/` / `pollis-device-cert/` | **Relay pool**: rebuild the GHCR image (`relay-image.yml`), then roll the pool nodes. **Also every client and `pollis-verify`**: `pollis-core` and `verifiable-log-serve` both depend on `pollis-relay`, so a relay change reaches desktop, CLI and the mobile store builds too. `pollis-device-cert` is shared with `pollis-core` (it mints the certs the relay verifies), so a change there also fans out to every **client** — keep the mint/verify halves in lockstep (golden vector). |
| `frontend/` / `src-tauri/` | **Desktop** only. |
| `pollis-tui/` | **CLI** only. |
| a DB migration in `pollis-schema/migrations/` | Applied by whichever prod deploy runs first (a DS deploy **or** `desktop-release.yml`) — migrate-then-ship, idempotent. If the merge ships **neither** a client release nor a DS deploy, prod has **not** run the migration yet; note it as pending. Dev auto-applies via `db-migrate-dev.yml`. |
| `website/` / `livekit/` | **Website** / **LiveKit stack** only. |
| `mobile/` (JS/assets only) | **Mobile OTA** (an update for every OTA-capable binary) as well as the **sideload APK** / **store builds** (TestFlight, Play internal + `alpha`). Anything native — `pollis-core` included — changes the runtime version: it reaches phones only through a new store build (and APK), and only updates published after that build target it. |
| `pollis-delivery/worker/updates.ts` | **Update server** — ships with a DS deploy (`delivery-deploy-prod.yml`). Keep it protocol-compatible with every OTA-capable build in the field. |

### Step 2 — for each output in the blast radius, decide and record

For every affected output below, pick one: **`— redeploy` / `— defer (reason)` / `— N/A`**. Deferring is fine; *silently forgetting* is the bug. Record the decision in the PR description or merge comment so the next person can see nothing was dropped.

- [ ] **Desktop app** — user-visible change? tag a new `v*` → `desktop-release.yml` (also applies pending migrations). **Before pushing the tag, write the release's `CHANGELOG.md` entry** (`## vX.Y.Z — YYYY-MM-DD`, on `main`, in the tagged commit): the release publishes it as the updater feeds' `notes`, which the app's Software Update page shows, and as the top of the GitHub release (#1916). Check it reads back with `node scripts/changelog-section.mjs vX.Y.Z`. A tag without an entry still releases, with no notes.
- [ ] **CLI (`pollis`)** — behavior a terminal user sees? `cli-release.yml` (`workflow_dispatch`). Easy to forget after a `pollis-core` change.
- [ ] **DS** — DS code *or* a mirrored wire-contract change? `delivery-deploy-dev.yml` → verify → `delivery-deploy-prod.yml`.
  - **Ordering (sealed sender / client-side edit-delete authz, #607):** the DS
    authz change (drop the edit/delete author checks; keep membership + admin
    gates) **must be live in prod BEFORE any client that seals** ships. A sealing
    client posts `sealed = 1` with the sentinel `sender_id`; an old DS still
    running the author-equality check compares the sentinel to the real editor and
    **403s every edit and self-delete**. The order is manageable because DS deploys
    are `workflow_dispatch` while client sealing rides a desktop release — but it is
    **not automatic**: deploy the DS, confirm `/version` shows the merged SHA, and
    only then cut the client release. There is **no data migration** for this
    cutover — sealing was never previously on, so there are no unsealed rows to
    convert; new sends simply start sealing.
  - **Ordering (post-quantum authentication, #668): the DS, the relay pool and
    the client ship in the *same* cycle — DS first, relay pool before the
    client.** Four things move together. (1) Migration
    `000011_device_pq_signature_pub.sql` adds the nullable
    `user_device.mls_signature_pub_pq` column — migrate-then-ship means whichever
    prod deploy runs first applies it, and it must be applied before either side
    is live. (2) `POST /v1/auth/publish-device-cert` now takes
    `mls_signature_pub_pq` and re-derives the **v2** cert payload over *both* leaf
    keys, so an old DS rejects a new client's cert and an old client's body is
    missing a field the new DS requires. (3) DS request auth verifies
    `X-Pollis-Signature` as ML-DSA-44 against `mls_signature_pub_pq`, so a new
    client's writes are unauthenticatable by an old DS and an old client's
    Ed25519-signed writes are unauthenticatable by a new one. (4) **The relay
    handshake is a fourth moving part, and it is easy to miss because it is not
    the DS.** The frame swapped its fixed-width Ed25519 slots for ML-DSA-44 ones
    (`[32]`/`[64]` → `[1312]`/`[2420]`), so `PROTOCOL_VERSION` went 2 → 3, ALPN
    `pollis-relay/2` → `/3`, and `HANDSHAKE_DOMAIN` `pollis-relay-v2` → `-v3`.
    Because ALPN is negotiated before a single handshake byte is written, a
    version straddle fails *closed and fast* rather than hanging — but it still
    means a post-#668 client cannot use a pre-#668 node **at all**. Roll every
    pool node onto the new image and confirm each `GET /version` before cutting
    the client release. On the hydra pool (post-#703) a node runs the **recorded
    intended build**, not `:latest`, and the reconciler cycles wrong-build nodes
    automatically once CI records the new image — but a wire-breaking bump ALSO
    needs `expected_relay_protocol` set to the new ALPN so wrong-generation nodes
    are excluded from the directory: publish + converge the fleet onto the new
    image first, then bump the expected protocol (`infra/relay-hydra/README.md` →
    "Roll the relay image"). Deploy the DS (dev → verify → prod, confirm `/version`), roll the relays,
    then cut the client release — and do not leave the versions straddling a
    release cycle. The PQ MLS suite's code point also moved **in place**
    (`0x004D` → `0x0052`), so a pre-#668 client cannot read a post-#668 group's
    traffic at all.
  - **Ordering (classic suite retirement, #669): DS first, then the client, same
    cycle.** There is **no migration** — no column added, none dropped;
    `user_device.pq_capable` is retired in place and `mls_key_package.ciphersuite`
    keeps its SQL default of `1`, because migrations must stay additive. What
    changes on the wire is the DS's fallback: a publish or claim that omits the
    `ciphersuite` field now defaults to `CIPHERSUITE_PQ` (`0x0052`) instead of the
    classic `1`. Post-#669 clients always send the field explicitly, so the
    fallback only bites requests from an older client, which would land its classic
    pool in the PQ bucket. Deploy the DS (dev → verify → prod, confirm `/version`),
    then cut the client release. This was a hard cutover rather than a fleet-turnover
    wait because the deployment has no active users; on a fleet with real users the
    #454 capability gates would still be required.
  - **Ordering (client remote reads behind the DS, #987): the DS MUST be live in
    prod before any client release that contains this change.** The client no
    longer has a database connection at all — `pollis-core` does not link
    `libsql`, and `TURSO_URL` / `TURSO_TOKEN` / `LOG_DB_URL` / `LOG_DB_TOKEN` are
    no longer baked into the binary — so a new client against an old DS has NO
    fallback path: every read 404s on a route that does not exist yet, which
    presents as a client that signs in and then appears to have no groups, no
    messages and no devices. There is no partial degradation to reason about and
    no data migration; ~22 new `POST /v1/read/…` routes simply have to exist.
    Deploy the DS (dev → verify → prod, **confirm `/version` shows the merged
    SHA**), and only then tag the client release.
    The reverse straddle is harmless: an OLD client against the NEW DS keeps
    working, because none of its endpoints were removed except
    `POST /v1/turso/token` — and a client that fails to mint a short-TTL token
    already falls back to its baked read-only one (#393), which still exists in
    its binary. That asymmetry is what makes DS-first the safe order rather than
    merely the tidy one.
    **Secrets:** do NOT remove `TURSO_URL` / `TURSO_TOKEN` / `TURSO_ADMIN_TOKEN` /
    `LOG_DB_*` from Doppler. They are the DS's own data-plane connection and the
    migration runner's credential; only the CLIENT build stopped reading them.
    `TURSO_PLATFORM_TOKEN` / `TURSO_ORG` / `TURSO_DB` **can** go — they existed
    solely to mint client tokens at `/v1/turso/token`, which this change deletes.
  - **Ordering (encrypted read-cursor sync, #844): the DS ships before the
    client, same cycle.** Three things move together and the first two are the
    ordering constraint. (1) Migration
    `000018_read_cursor_sync.sql` adds the `read_cursor_sync` table — additive,
    one new table, nothing existing touched — and migrate-then-ship means
    whichever prod deploy runs first applies it. It must be applied before either
    endpoint is live, or both 500 on a missing table. (2) Two new routes,
    `POST /v1/read-cursors/save` and `POST /v1/read/read-cursors`. A new client
    against an old DS gets 404 on both. (3) The client wiring, which rides a
    desktop release.
    **The straddle is soft in both directions, which is why this is a "deploy the
    DS first" note rather than a coordinated cutover.** A new client against an
    old DS keeps working on its own local cursor: badges are correct on the
    device you are using and simply do not follow you to a second one — the pull
    and the push both fail, are both logged and swallowed, and the next launch
    retries. An old client against the new DS never calls either endpoint and is
    unaffected; the table sits empty for that account. Nothing is lost either
    way, because the cursor's source of truth is the LOCAL `read_cursor` table
    and the remote blob is a convergence aid, not storage.
    Deploy the DS (dev → verify → prod, **confirm `/version` shows the merged
    SHA**), then cut the client release.
    **No key material or secret changes.** The blob is sealed client-side under a
    key derived from the account identity key, which the DS has never held and
    gains no access to here — there is nothing to add to Doppler, and nothing an
    operator can do to read the column.
  - **Ordering (attachment file key ring, #1382): the DS ships before the client.**
    Migration `000036_file_keystate.sql` (one new table) and two new routes,
    `POST /v1/file-keys/keystate` and `POST /v1/read/file-keystate`. A new client
    against an old DS cannot mint or read a ring, so every channel/DM upload and
    download fails — deploy the DS (dev → verify → prod, **confirm `/version`**)
    first. **This is a wire break between client versions, not a soft straddle:**
    new clients refuse attachments sealed under the retired convergent scheme (a
    reference with no `kv`), and older clients cannot open ring-sealed ones, so
    attachments only work between clients that both carry #1382 — desktop and the
    mobile store builds must ship together. Pre-#1382 `media/` objects are to be
    deleted (they were decryptable by anyone holding the bucket and DS database).
  - **Ordering (shared attachment objects, #2109): the DS ships before the client.**
    Migration `000057_attachment_dedup.sql` (two tables, two triggers) and the new
    `POST /v1/attachments/claim` route; the DS's reference count reads
    `attachment_lease`, so the DS must never run ahead of that migration — the
    deploy's migrate-then-ship step applies it first. A new client against an old
    DS answers the client's `POST /v1/attachments/format` with 404, which the client
    reads as "v1", so no ordering breaks uploads; deploy the DS first anyway.
    **Uploads stay v1 until the switch is flipped.** `POLLIS_DS_SHARED_ATTACHMENTS`
    (an optional wrangler var, unset = off) decides; every build in the stores opens
    v1. Turning it on is #2112, in this order: (1) desktop and mobile
    builds carrying #2109 (they read v2) are in every store; (2) raise the
    client-policy minimum (#1611) to those builds; (3) set
    `POLLIS_DS_SHARED_ATTACHMENTS = "on"` in `wrangler.dev.jsonc`, verify, then
    `wrangler.prod.jsonc`, and deploy. Turning it off again is safe: clients go back
    to v1 on their next upload, and v2 files keep opening.
    **Operator removal of a stored file** is `scripts/remove-stored-file.sh` (the DS's
    own config through Doppler; `docs/ds-operator-endpoints.md`), not a route.
- [ ] **Relay pool** — **the hydra pool is currently SWITCHED OFF** (`hydra_enabled = false`), so there is no fleet to converge: an image roll publishes to GHCR and stops there, and the `intended-image` record step skips with the CI OIDC role gone. Rebuild the image if the code changed, then mark this N/A until the pool is switched back on. When it IS on: `pollis-relay` / `pollis-device-cert` change? rebuild the GHCR image (`relay-image.yml`). On the **hydra pool** (post-#703) that workflow also records the new immutable build into the `intended-image` SSM param (GitHub OIDC, no standing creds) and the reconciler converges the fleet on its schedule — verify each `GET /version` reports the new `sha` and the CloudWatch `StaleBuildNodes` metric returns to 0. Operator-provisioned (non-hydra) hosts are still a manual roll per `docs/relay-operations.md`. A wire-breaking protocol bump additionally needs `expected_relay_protocol` bumped (coordinated release — see above).
- [ ] **Mobile (store builds + sideload APK)** — user-visible mobile change, or **any `pollis-core` / native change** (the fingerprint means OTA cannot carry it)? Bump `mobile/package.json` `version` and merge; build and upload the **store builds** by hand from that commit — iOS → TestFlight, Android AAB → Play `internal` + `alpha` via `scripts/play-publish.py` (`mobile/CLAUDE.md` → "Store builds"); then tag `mobile-v<version>` → `mobile-apk-release.yml` for the **sideload APK** (never a `v*` tag — that is the desktop). A core change reaches phones only through that store build, so say so in the PR. Note too if a `pollis-core` change needs a `#[cfg]`/uniffi follow-up. `mobile-core-check.yml` gates both `#[cfg]` gate-rot (cross-compile) **and** the full Android build (`android-build` assembles the APK) — a `pollis-core` change that breaks the uniffi surface, the prebuild, or the Gradle assembly now shows up as red CI, not on the next workstation build. iOS has no artifact job; `ios-check` links (`cargo build`) and asserts the artifact's iOS min-version, but the `.ipa` itself is only ever built by hand on a Mac.
- [ ] **Mobile OTA** — JS-only mobile change that should reach phones before the next store build? Tag `mobile-ota-<date>-<n>` on the merged commit → `mobile-ota-release.yml`, approve the `ota-signing` job after reading the build summary (platforms, runtime versions, bundle hashes). It lands only on binaries whose fingerprint matches — a merge that also touched `pollis-core` or anything native has no OTA-capable target until a store build ships. Bad update? `republish` an earlier group or `rollback-to-embedded` (`mobile/CLAUDE.md` → "OTA updates").
- [ ] **Update server** — touched `pollis-delivery/worker/updates.ts` (or the `UPDATES` binding)? It ships with the DS prod deploy; confirm below.
- [ ] **pollis-verify CLI** — `verifiable-log*` change affecting verification? Bump `version` in `verifiable-log-serve/Cargo.toml`, then tag `pollis-verify-v<that version>` to fire `verifier-release.yml`. The workflow refuses to release if the two disagree (#670).
- [ ] **Transparency log** — tree/STH behavior changed? it rebuilds daily, but force `transparency-publish.yml` if correctness depends on it now.
- [ ] **DB migration** — pending on prod until a client release or DS deploy runs? Note it, or trigger one.
- [ ] **Website / LiveKit** — only if you touched `website/` / `livekit/`.

### Step 3 — verify the deploy actually landed (don't trust "workflow started")

A green workflow is **not** proof the new bits are serving traffic. For anything you did deploy:

- **DS** — poll `/version` for the merged git SHA (the #509 tripwire the deploy already does; check it). `/health` alone is not enough.
- **Desktop / CLI** — the new version appears under `cdn.pollis.com/releases/<version>/…` and in the `latest.json` / `cli/latest.json` manifest.
- **Android sideload APK** — `curl -s https://cdn.pollis.com/releases/android/latest.json | jq '.version, .apks[].sha256'` names the new version (the publish job already re-downloads and hash-checks every APK; this confirms from outside). `pollis.com/android` reads that manifest, so no site deploy is needed for a new APK — only for a change to the page or the pinned fingerprint. Once `transparency-publish` has run, `pollis-verify release https://verify.pollis.com mobile-v<version>` passes and lists six leaves (a `payload` and a `signed` per ABI), and the artifacts page's "Android APK proofs" card shows them included.
- **Mobile store builds** — the build shows as processed under TestFlight in App Store Connect; `play-publish.py upload` prints the track and release it committed (check it in the Play Console too).
- **Mobile OTA** — the publish job already re-fetches through the Worker and verifies; confirm from outside with `cd mobile && node scripts/ota-publish.ts verify --platform <ios|android> --runtime-version <rv>` (prints the update id and manifest sha256) and `pollis-verify release https://verify.pollis.com mobile-ota-<group>` once `transparency-publish` has run.
- **Update server** — a `curl -s -o /dev/null -w '%{http_code}' -H 'expo-protocol-version: 1' -H 'expo-platform: ios' -H 'expo-runtime-version: 0' -H 'expo-channel-name: production' https://api.pollis.com/updates/api/manifest` answers `204` (no update for an unknown runtime version) — and the OTA `verify` above passes.
- **Website** — the change is live on **pollis.com** (Cloudflare Pages deploy is a manual button; `main` being green ≠ deployed).
- **Transparency log** — `verify.pollis.com` STH advanced; `pollis-verify` still passes.
- **Provenance (`provenance` job) — check it explicitly, every release.** It is the *second*,
  independent sigstore anchor, it runs `continue-on-error`-adjacent to everything else, and it has
  now failed twice for two unrelated reasons (v1.9.0: a stale key digest in `cosign-installer@v3`;
  v1.9.1: `@v4` is not a real tag, so the job died in "Set up job"). **Both times every other part
  of the release was perfectly healthy**, which is exactly why it needs its own line here. Verify
  the artifact it is supposed to publish actually exists rather than reading the job status:
  ```bash
  curl -sIo /dev/null -w '%{http_code}\n' \
    "https://cdn.pollis.com/releases/<tag>/pollis-<tag>-linux.deb.intoto.jsonl"   # want 200
  ```
  A 404 means every BinaryRecord leaf for that tag carries a `provenance_uri` that resolves to
  nothing. **It is not repairable in place** — re-runs use the workflow from the tagged commit, and
  `attest-release.yml` backfills the transparency log only, with no cosign/provenance path. So the
  choice is a fresh tag or a release that ships with the primary anchor alone; decide deliberately
  rather than discovering it later.

  **Since #877 this can no longer happen silently.** `attest-and-log` now `needs: [provenance]`
  *and* asserts every `provenance_uri` in the leaves it computed actually resolves before merging
  them into the accumulator. A failed provenance job therefore leaves the tag **unattested**
  (recoverable: re-run provenance, then `attest-release.yml`) instead of writing a permanent leaf
  pointing at a 404. Provenance is still **not** a gate on the release itself — the installers are
  out by then, by design.

  The other half of that defect was the **R2 retention prune**, which deleted whole
  `releases/<tag>/` prefixes and so guaranteed every leaf's `provenance_uri` would 404 three
  releases after it was written. The prune now keeps the evidence files
  (`*.intoto.jsonl`, `*.sig`, `*.pem`, `*.cdx.json`, `*.toolchain.json`, `*.payload-sha256`) and
  deletes only the installers — the evidence is a few hundred KB per release against 100MB+ of
  installers, so retaining it forever is free.
- **Migration** — confirm it's recorded in prod `schema_migrations` after the deploy that was supposed to apply it.

If a target is deferred, it is now **known-stale** — say so, and make sure the eventual deploy that ships it is on someone's radar.

### Step 4 — clean up the `deferred` label

For each issue the merged PR closes, remove the `deferred` label. The label means "we still plan to do this":

| Issue is… | Keep `deferred`? |
|---|---|
| Open | Keep |
| Closed, work never merged | Keep |
| Closed, work merged | Remove |
| Closed as not planned / won't fix | Remove |
| Closed as duplicate | Remove |

Closing an issue as not planned or duplicate outside a merge removes the label at the same time.
