# Overview

## Stack

**Tauri 2** desktop app: a React/TypeScript renderer running in the OS WebView (WebKitGTK on Linux, WKWebView on macOS, WebView2 on Windows), with the Rust backend compiled into the Tauri host process. The renderer reaches the backend through the shell-agnostic bridge `frontend/src/bridge`, which routes to Tauri's `invoke`.

On Windows the shell turns off WebView2's form autofill and password saving at start and clears what they hold (`src-tauri/src/webview_form_data.rs`), so text typed into the app is not kept by the WebView outside the encrypted local database. WebKit on macOS and Linux keeps no form history.

- **One backend: the Delivery Service.** The Rust core (compiled into the Tauri host process) reaches remote data only through typed `POST /v1/...` calls to `pollis-delivery`; since #987 it holds no database credential and does not depend on `libsql`. All client logic runs in `pollis-core`; the renderer invokes commands via `invoke(cmd, args)` through the bridge.
- **Media stays in Rust.** Voice and screenshare run inside `pollis-core` via the `livekit` + `libwebrtc` crates, not in the renderer. Two reasons: (a) cross-platform parity — the same Rust pipeline is consumed by mobile through uniffi bindings; (b) predictable allocation — multi-MB media buffers passed through a JS heap produce visible GC stutter, while Rust's manual allocation does not. This also sidesteps WebKitGTK's lack of WebRTC on Linux — the Rust path is the only one that works on every target. (That wall is why an Electron shell was once tried, then reverted by #386/#389; CEF/`cef-rs`, a native video-hole overlay, a forked WebKitGTK and moving voice to `livekit-client` were all evaluated and rejected at the time.)

## Data Flow

```
React component
  → invoke("command_name", { args })            // from frontend/src/bridge
    → @tauri-apps/api/core invoke(...)          // bridge routes to Tauri
      → #[tauri::command] shim                   // src-tauri/src/commands/*.rs
        → pollis_core::commands::*              // pollis-core/src/commands/*.rs
          → Delivery Service (remote, via ds_client) or SQLCipher (local)
        ← Result<T>
      ← Result<T>
    ← Result<T>
  ← React Query cache
```

The `#[tauri::command]` shims in `src-tauri/src/commands/<module>.rs` are mechanical — each is registered in `src-tauri/src/lib.rs`'s `invoke_handler!` and forwards the JSON-shaped call to the corresponding `pollis_core::commands::…` function. Real logic lives in the `pollis-core` workspace crate so other front-ends — a CLI, a TUI, mobile via uniffi — can consume it without any shell-runtime dependency. **Edit `pollis-core`, not the shims.**

**React Query** is the source of truth for remote data. **MobX** holds only UI state (current user ref, transient session data).

## Frontend Routing

**TanStack Router** with **memory history** (no browser URL bar in a desktop app). Routes defined in `frontend/src/router.tsx`. `AppShell` is the root route component (sidebar + `<Outlet />`).

Key routes:
- `/` — Root (home)
- `/groups/$groupId` — Group landing
- `/groups/$groupId/channels/$channelId` — A channel's messages (every channel, #2557)
- `/groups/$groupId/voice/$channelId` — The channel's call stage (desktop; reached only by Start / Join, never by opening the channel)
- `/groups/$groupId/members`, `/groups/$groupId/invite`, `/groups/$groupId/leave` — Group management
- `/dms/$conversationId` — DM conversation
- `/preferences`, `/settings`, `/security` — User settings
- `/invites`, `/join-requests` — Pending invites and join requests
- `/search` — Global search

Navigation uses `useNavigate()` from TanStack Router. Pages use `useParams()` for route params (`$groupId`, `$channelId`, etc.).

## Project Structure

```
pollis-core/src/
  commands/          # Real command implementations (auth, groups, messages, mls, voice, ...)
  db/                # Local SQLCipher DB (local_schema.sql); remote migrations live in pollis-schema/
  config.rs          # Env var config
  keystore.rs        # Device keystore: OS keychain, else encrypted file
  state.rs           # AppState shared across commands
  realtime.rs        # LiveKit room manager + event dispatch
  sink.rs            # EventSink trait (frontend-channel abstraction)
  signal/            # MLS storage backend
  util.rs            # Crate-wide primitives with no better home (now_unix, b64, mask_email)
  lib.rs             # uniffi exports for mobile bindings

src-tauri/src/       # Tauri desktop host — the shipping shell
  commands/          # Thin #[tauri::command] shims forwarding to pollis_core
  sink.rs            # ChannelSink adapter (Tauri's ipc::Channel → EventSink)
  test_harness.rs    # Multi-client integration harness (feature = "test-harness")
  single_instance.rs # One running app per (binary path, OS user, data dir) — see below
  lib.rs             # tauri::Builder, plugin setup, invoke_handler!, lifecycle
  main.rs            # Binary entry

frontend/src/
  bridge/            # Runtime-host bridge — invoke/Channel/window/dialog/fs/shell/app/updater route through Tauri's invoke
  components/        # React components (Auth/, Layout/, Message/, ui/, Voice/, ...)
  hooks/queries/     # React Query hooks (useGroups, useMessages, usePreferences, ...)
  pages/             # Route pages
  services/          # api.ts (invoke wrappers), r2-upload.ts
  stores/            # MobX class singletons (appStore.ts)
  types/             # TypeScript types

mobile/              # Standalone Expo/RN app (NOT a pnpm workspace member) —
                     #   consumes pollis-core via uniffi (modules/pollis-native)
  eas.json           # EAS build profiles (dev/preview/production). Linked to the
                     #   @pollis/mobile EAS project (projectId in app.json), which
                     #   is what lets a device mint a push token at all (#707).
                     #   fingerprint runtimeVersion lives in app.json, NOT here —
                     #   a profile carrying it makes EAS CLI reject the whole file
  modules/pollis-native/  # uniffi-bindgen-react-native turbo module (JSI bridge)

website/             # Static marketing site (Cloudflare Pages, not part of the app).
                     #   Also the public trust record: /retention (derived from
                     #   docs/metadata-retention-policy.md) and /assurance.
                     #   Service status is NOT here — status.pollis.com is a
                     #   separate property built from the `archon` repo
```

**Mobile build (#706):** CI builds a real Android APK on every PR that changes a
native input (what the native fingerprint hashes, or the Rust core) and on every
push to main; a JS-only mobile PR gets a Metro bundle export instead. The `android-build` job in `.github/workflows/mobile-core-check.yml` runs the
full chain on `ubuntu-latest` — uniffi binding gen + a 3-ABI `cargo-ndk`
cross-compile of `pollis-core`, `expo prebuild`, then
`gradlew :app:assembleRelease` for arm64-v8a — and uploads the APK artifact. It uses
`expo prebuild` + Gradle directly (never `eas build`, so the job needs no
account, token or queue) and signs with the throwaway debug keystore.

**Android sideload APK (pollis.com/android):** the one mobile *binary* a workflow
publishes (JS-only OTA updates go out via `mobile-ota-release.yml`). `.github/workflows/mobile-apk-release.yml` fires on a `mobile-v*`
tag (never on the desktop's `v*`), runs the same chain with `--release`, emits
one APK per ABI (`POLLIS_ABI_SPLITS=true` → `mobile/plugins/withAbiSplits.js`;
a universal APK is >2x the size), signs each with the dedicated **sideload** key (`POLLIS_RELEASE_KEY=sideload` selects it in
`mobile/plugins/withReleaseSigning.js`; it has no debug fallback), and refuses to
publish unless the signing cert matches `mobile/store/android-sideload-cert.sha256`
and the Hermes bundle names `api.pollis.com` and not api-dev. Before the APKs go
live it appends their binaries-tree leaves (#2470: per ABI a `payload` leaf over
the APK minus its signing block and a `signed` leaf over the shipped file, tag
`mobile-v<version>`; `mobile/scripts/apk/lib.ts`), the way OTA updates are logged.
Ships to `cdn.pollis.com/releases/android/` + a GitHub Release. Store builds are
not logged: Apple and Google re-sign (Play also regenerates) what phones run. Store builds (iOS →
TestFlight; Android → Play internal + closed `alpha`, with the Play upload key)
are built and uploaded by hand on a workstation. See `docs/deployments.md` and
`mobile/CLAUDE.md`.

**Shared Rust primitives.** `pollis-core/src/util.rs` and
`pollis-delivery/src/util.rs` hold the crate-wide odds and ends: `now_unix()`
(whole seconds since the epoch, `u64`; callers whose downstream arithmetic is
signed cast at the boundary), `b64()` (standard padded base64, the encoding every
`pollis-api` wire field uses — its decoding half is
`commands::ds_reads::decode_b64`, which stays there because it takes a field name
for its error message), and `mask_email()`. Put a helper there rather than
re-deriving it in a module: before #875 the DS carried six copies of that clock
in two return types and pollis-core three under two names, and `b64` had four
identical copies before the pollis-core sweep. Lowercase hex is
`hex::encode` — every crate that needs it already depends on `hex`, and the four
hand-rolled `hex_lower` loops are gone. The two `util` modules are separate
because `pollis-core` and `pollis-delivery` deliberately do not depend on each
other; a genuinely shared home needs a crate below both, which does not exist yet.

### Single instance (desktop, #1923)

The first thing `run()` does is `single_instance::claim()`. A second launch of the
**same binary** by the **same OS user** with the **same data dir** sends its
arguments (`argv[1..]`) to the running instance and exits before any window, local
DB, keystore or LiveKit connection exists; the running instance shows, unminimises
and focuses its main window (`tray::show_main_window`), which may be hidden to the
tray. The key is `sha256("pollis-single-instance-v1", canonical binary path, uid
(Windows: `DOMAIN\user`), dirs_path())`, truncated to 32 hex chars, so a copy at
another path (a second install, `pnpm dev`'s `target/debug/pollis`, a test build),
another OS user, or another `POLLIS_DATA_DIR` (the two-client e2e runs) gets its own
instance. On Linux an AppImage is keyed on `$APPIMAGE` — its payload mounts at a
fresh path every run.

Mechanism: an exclusive OS file lock (`flock` / `LockFileEx`) on `pollis-<key>.lock` in a
per-user dir (`$XDG_RUNTIME_DIR` on Linux, else the temp dir) picks the primary; the
kernel drops it if the process dies, so a crash leaves nothing stale. The primary
listens on a Unix socket `pollis-<key>.sock` beside it (0600) or the named pipe
`\\.\pipe\pollis-<key>` on Windows; a secondary connects (briefly retrying while
the primary finishes opening its listener), writes, and exits. The guard lives in the
app's resources table, so `cleanup_before_exit` releases it before an updater relaunch
starts the new process. Every failure fails open — the app starts normally.
`tauri-plugin-single-instance` was not used: it keys on the bundle identifier, so a
dev build and the installed app would block each other. The app takes no launch
arguments or deep links today; forwarded arguments are received and ignored.

## Storage Model

| Store | Contents | Never stores |
|-------|----------|--------------|
| **Turso** (remote) | Users, groups, channels, membership, public keys, encrypted message envelopes, MLS commit log, MLS welcomes, GroupInfo | Message plaintext, private keys |
| **SQLite** (local, per-user, encrypted) | Decrypted messages, MLS group state (`mls_kv`), preferences cache | User profiles, groups, channels (fetched from remote) |
| **Device keystore** | ML-DSA-44 account identity key pair (private half is its 32-byte seed, so the wrapped blob is the same size it was under Ed25519), session token, device ID, DB encryption key, the account's login email (`login_email_{uid}`, #997) | Anything in plaintext — see below |
| **`accounts.json`** (local, unencrypted, guarded by file permissions alone) | Per account: opaque `user_id` ULID, `username`, `avatar_url`, `last_seen`; plus `last_active_user`. The only store readable pre-unlock | Any secret, and any PII — the login email moved to the keystore in #997 (`docs/security-whitepaper.md` §1.1.1) |

### The device keystore has two backends (#882)

`keystore.rs` picks one **at runtime**, once per process, and never switches
mid-session (a store split across two backends is worse than either):

| Backend | Used when | What guards the bytes |
|---|---|---|
| **OS keychain** | A credential store answers a read probe — macOS Keychain, Windows Credential Manager, Linux Secret Service. Preferred always. | The OS |
| **Encrypted file** | No credential store answers (a server over SSH), or a debug build (no dev-loop prompts), or mobile | AES-256-GCM under a machine-bound KEK (desktop) / an OS-held key (Android Keystore, iOS Keychain) |

**Windows entry limit.** Credential Manager holds at most 1280 characters per
entry, and the account's ML-DSA-44 public key is 1752 in base64. On Windows
the keychain backend writes any value over 1024 characters as numbered parts
(`<key>#part1`, …) plus a `pollis-parts:<n>` header under the key itself
(`keystore.rs` → `entry_parts`). Parts are written before the header, and a
shorter rewrite or a delete removes them. Before this, a Windows device could not
record the account identity key, so every new-device enrollment there failed.
Other keychains keep one entry per value. `windows-link.yml` runs the round trip
against the real Credential Manager.

There is no third backend. `BackendKind` has exactly two variants and neither
writes plaintext; before #882 the file backend was plaintext JSON and reachable
by turning one Cargo feature off.

**Desktop KEK:** `HKDF-SHA256(ikm = platform machine ID, salt = fresh 16 B per
write)`. The machine ID is `/etc/machine-id` (Linux), IOPlatformUUID (macOS) or
MachineGuid (Windows) — a 128-bit host value that lives *outside* the data
directory. `POLLIS_KEYSTORE_MACHINE_ID` overrides it for hosts that have none;
with no source at all the keystore **errors** rather than degrading.

**What that buys, precisely.** It defeats the file *leaving the machine*: a
home-dir backup, an `scp` of the data dir, a synced folder, a resold disk read
on other hardware. It does **not** defend against a local attacker running as
the same UID (they can derive the same KEK), nor against a full-disk image or
VM snapshot (`/etc/machine-id` is on the same disk and world-readable), nor
against forensic recovery of the pre-migration plaintext blocks.

It is one of **two** layers. The secrets in that file — `db_key_wrapped_{uid}`,
`account_id_key_wrapped_{uid}` — are already Argon2id + XChaCha20-Poly1305
ciphertext under a PIN-derived KEK (`commands/pin.rs`). The PIN is *not* mixed
into the file KEK: the file is read before the PIN exists (boot reads
`pin_meta_{uid}` to decide which screen to show), and the PIN's own layer is
already inside. Each layer covers the other's gap — a 4-digit PIN alone is
~40 minutes of offline sweep at the tuned Argon2id cost once the file is
copied, and machine binding alone stops nothing local.

A TPM/Secure Enclave would improve this (a sealed key is in no backup and no
disk image). Deliberately not integrated: `tss-esapi` is a heavy C dependency,
needs a TPM *and* a reachable resource manager, and needs three platform
integrations — a half-integration with a silent fallback would look stronger
than it is.

**Migration.** A pre-#882 plaintext file is still readable, and the next read or
write replaces it with ciphertext through the existing tempfile + fsync +
rename. Every interruption leaves either the complete old file or the complete
new one. A file that cannot be decrypted is **never** rewritten or backed away —
those bytes are someone's identity key.

## Security Model

**Trusted:** User's device, local database, the signed Tauri application binary (Tauri host + WebView renderer + `pollis-core`) at the installed version, and the device keystore — the OS keychain where one exists, otherwise the machine-bound encrypted file at the reduced strength described above.
**Untrusted:** Network, Turso, server operators.

## Client IPs (DS, relay, LiveKit)

No plain client IP is readable anywhere we run — admins included. Policy and
full detail: `docs/metadata-retention-policy.md` §3.

- **DS.** The Worker's Durable Object (`pollis-delivery/worker/index.ts`)
  deletes every IP-bearing header (`CLIENT_IP_HEADERS`) and forwards only
  `X-Pollis-Client-Bucket` = HMAC-SHA256(ip) under a random non-extractable
  per-instance key (enough because every request goes through that one
  object). The container never sees an IP. `ratelimit.rs`
  `RateLimiter::client_key(tier, headers)` hashes the bucket (or, without the
  Worker, the IP) again under a per-process CSPRNG key into a `ClientKey` =
  `{tier}:{hex(HMAC[..16])}`; `check` accepts only a `ClientKey`, whose sole
  constructor hashes. `tests/no_client_ip_exposure.rs` fails if DS source names
  an IP header outside `ratelimit.rs`, logs headers, adopts
  `ConnectInfo`/`peer_addr`/`TraceLayer`, if the Worker stops stripping a header
  or logs, or if either wrangler config stops pinning `observability.enabled:
  false` / `logpush: false`.
- **DS ops log (dev only).** `ops_log.rs`, gated by `POLLIS_DS_OPS_LOG` (set
  only in `wrangler.dev.jsonc`; `AppState::ops_log` is `None` otherwise). It
  records each `request-otp` and each 429 by the limiter's existing client
  pseudonym (`ClientKey::pseudonym`), the truncated, IP-redacted user agent, an
  optional `X-Pollis-Client-Version`, the email's domain plus a keyed tag
  (`RateLimiter::email_tag`), and the outcome. It is held in memory only and served on
  `GET /v1/ops/otp-requests` (operator token, 404 when off).
  `tests/otp_ops_log.rs` proves that every response is the same with the log on,
  that no IP or address is in the view, and that prod never sets the gate.
- **Open-source inventory (#1832).** `scripts/oss-inventory.mjs` is the one
  generator for what each product ships (`PRODUCTS`: desktop = src-tauri + the
  capture helpers + the renderer's prod npm tree; mobile = pollis-core
  `--no-default-features` + `mobile/`'s tree; cli = pollis-tui; ds =
  pollis-delivery + its Worker). Rust is `cargo tree -e normal,no-proc-macro`
  per release target triple, JS is Node resolution over the installed
  `dependencies`, so build scripts, proc-macros and dev deps are out. It writes
  (1) the apps' license notices — desktop through the `virtual:oss-notices` Vite
  plugin (`frontend/vite-plugin-oss-notices.ts`; a release build fails without
  it, the Playwright build gets `src/__mocks__/oss-notices.json`), mobile through
  `metro.config.js` into the gitignored `mobile/generated/` — shown on desktop
  `/open-source` and mobile Account → Open source licenses; (2) per release, a
  CycloneDX SBOM and `summary.json`, published to
  `cdn.pollis.com/releases/oss/<product>/<version>/` (+ `latest.json`) by
  `scripts/publish-oss-evidence.sh`, from desktop-release.yml directly and from
  `oss-evidence.yml` for cli/mobile/ds; `website/open-source.html` renders the
  four `latest.json`. `supply-chain.yml` gates the shipped npm trees' licenses against
  deny.toml's allow-list plus `supply-chain/js-licenses.json`
  (`check-licenses`). A package with no license file gets the SPDX text from
  `supply-chain/license-texts/`. Output is deterministic (timestamp = commit
  time, `SOURCE_DATE_EPOCH` wins), so the rebuilt desktop bundle still matches.
- **Diagnostics (#1305).** Two halves, matched by a random per-request id the
  client sends as `X-Pollis-Request-Id` (`pollis_api::redact::REQUEST_ID_HEADER`,
  minted per call in `ds_client.rs` `send_ds`, never derived from the user or
  device). **Client:** `pollis-core/src/diag.rs` — every core log line is a
  `diag!` (no `eprintln!`; `tests/diag_discipline.rs`), written to stderr and,
  once the host calls `diag::init` (src-tauri setup, mobile `init_pollis`), to
  `<data dir>/logs/pollis.log` (owner-only, rotated at 512 KB to `.1`), scrubbed
  at write time (home dir, email local parts, IPs, 40+ char token runs). A failed
  DS call logs its path, status and request id. Nothing leaves the device; the
  `get_diagnostics` command feeds Diagnostics (desktop `/diagnostics`, mobile
  Account → Diagnostics) and the "Copy diagnostics" button under sign-in errors.
  The log reaches ~1 MB, more than a screen or a clipboard holds, so the preview
  and Copy carry only the newest ~48 KB (`recentReport`, `frontend/src/utils/` and
  its copy in `mobile/lib/diagnosticsReport.ts`) and say they show only the most
  recent entries; **Download** (side by side with **Copy**) writes the whole report
  as a `.txt` (desktop: the save panel + `save_diagnostics`; mobile: the share
  sheet from the cache dir).
  **DS:** `error_log.rs`, a route layer recording every matched 4xx/5xx (not
  the limiter's 429s) to `ds_error_log` with the response's `error` and the
  request's own `warn!`/`error!` lines (captured by `error_log::CaptureLayer`,
  installed in `main.rs`) — the cause behind a bare "internal error". Bounded by
  the table's trigger (72 h / 500 rows) and a 30-writes-a-minute budget; read
  with `curl -H "Authorization: Bearer $POLLIS_DS_METRICS_TOKEN"
  https://api.pollis.com/v1/ops/errors` (404 without a token configured).
  Push fan-out failures happen after the send has answered, so they never
  reach that table; `push.rs` counts them instead (Expo ticket and receipt
  error classes, pruned tokens; no token, user or conversation) and serves the
  counts on `GET /v1/ops/push` behind the same token (#1423).
- **Relay.** `pollis-relay/src/ratelimit.rs` `IpKey::of(ip)` (HMAC under a
  per-boot key) is computed in the accept loop; the per-IP connection and
  circuit maps hold only `IpKey`s.
- **LiveKit.** Needs the IP to route media; keeps no logs (`livekit/DEPLOY.md`
  → "No client IPs in logs"). The STUN/TURN servers it hands clients are its
  own (`turn.udp_port` + `turn.domain` in `livekit/livekit.yml`); with no
  TURN/UDP listener LiveKit would hand out Google's public STUN instead.
- **LiveKit client info (#1320).** Every join carries a `ClientInfo`: SDK
  (`rust`) and version, protocol numbers, SDK capability flags, OS name and OS
  version (`os_info`), and — new in livekit 0.9 — a device model (the SMBIOS
  product name, e.g. a motherboard model). The SDK has no switch for the model,
  so the workspace `[patch.crates-io]`s the crate it reads it from with
  `patches/device-info`, a stand-in that reports nothing (it never reads the
  hostname either); the field goes out empty, which protobuf drops.
  `pollis-core/tests/livekit_join_sends_no_device_model.rs` runs a real
  `Room::connect` against a loopback fake SFU and decodes both join forms
  (`/rtc/v1` protobuf and the `/rtc` v0 query string). Bump the stand-in's
  version with any livekit upgrade that moves `device-info`, or the patch stops
  applying (the test then fails). Mobile's JS SDK (`livekit-client`) sends only
  SDK, protocol and OS name — no model.
- **Device names.** Clients register `util::device_label()` ("macOS desktop"),
  not the hostname; the DS redacts IP-shaped tokens in device names and
  security-event notes (`util::redact_ip_literals`); migration 000034 scrubbed
  old rows.

Cloudflare's edge still sees the IP in transit and in its security dashboards;
`wrangler tail` can stream live request metadata to an account member.

The per-IP tiers are tunable per environment via `RL_{TIER}_{MAX,WINDOW_SECS}`
wrangler `vars`, forwarded by `TUNABLE_VAR_KEYS` in `worker/index.ts` and
declared under `optional_container_vars` in `ds-config-manifest.json`. Only dev
sets any: `request-otp` 200 and `verify-otp` 600 per 10 min, because the mobile
e2e suites run iPhone, iPad and Android in parallel from one machine (one IP) and
every flow signs up a fresh account. Prod keeps the defaults (10 / 30 per 10 min).

## Network egress & the closed-overlay relay

Every outbound connection goes to a fixed, small set of first-party hosts: the Delivery Service, Cloudflare R2, and LiveKit. (Turso used to be on that list; since #987 only the DS dials it — the client holds no database credential and does not link `libsql`.) The optional **closed-overlay relay** (`pollis-relay` crate; design `docs/relay-overlay-design.md` §14) can route the metadata-sensitive **control plane** through a first-party relay so the services see a relay's IP instead of the user's. It is **off by default** and inert unless `POLLIS_OVERLAY` selects a non-off mode at runtime.

- **Config** (`config.rs`): `POLLIS_OVERLAY` = `off` (default) | `prefer` | `strict`; `POLLIS_OVERLAY_RELAY` = the relay endpoint. Unknown/empty → `off`.
- **Wiring** (`pollis-core/src/net/overlay.rs`): when a non-off mode is set, `AppState::new` starts a loopback SOCKS5 shim (`pollis_relay::OverlayShim`) once and stores the `OverlayHandle` on `AppState.overlay`. The routing policy sends DS/R2 **and LiveKit signaling** (#813 Phase E1) through the overlay; **LiveKit media stays direct** (§6.4). Signaling and media share a hostname, so that split is enforced by the *transport*, not by a host list: the shim is a SOCKS5 CONNECT (TCP-only) proxy that callers opt into, while RTP/ICE is UDP emitted by the Rust media stack's own sockets, which never dial it. Overlaid signaling hides the signaling connection's address from the SFU — it does **not** make a call IP-private, because ICE hands the SFU the client's address by design.
- **Seams:** control-plane HTTP goes through `net::overlay::http_client(state.overlay.as_ref())` (a `socks5h://` reqwest client) instead of `reqwest::Client::new()`; the inner TLS still terminates at the real service, so the relay only forwards opaque bytes. That is now the ONLY seam: #987 deleted `overlay_connector` and its `tower::Service<hyper::Uri>` wrapper, which existed for exactly one caller — libsql — and took `pollis-core`'s direct `hyper` 0.14 / `hyper-rustls` 0.25 / `tower-service` dependencies with them. **`http_client` caches and clones; nothing builds its own.** It speaks HTTP/2 (#2162: reqwest's `http2` in `pollis-core` and `pollis-relay`), so concurrent DS calls share one multiplexed connection to the front door instead of one TLS connection each (8 parallel calls: 8 connections → 1), and it falls back to HTTP/1.1 where a server offers nothing else (`pollis_relay::http::alpn_tests`, overlay: `tests/proof.rs` `t1b`). There is no h2 PING keepalive (no periodic polling); a dead connection fails the requests on it and the next request dials anew. `reqwest::Client` is `Arc`-backed, so cloning shares the connection pool, but a freshly-built one starts with an EMPTY pool and silently pays a full DNS+TCP+TLS handshake per request — measured at 3-4.5s per DS POST on a mobile dev build. There are exactly three sanctioned factories (`pollis_relay::http` for the client, `pollis_delivery::util` for the server, and `net::overlay`'s re-export), and `no_crate_builds_its_own_reqwest_client_outside_the_seam` fails the build for anything else (#875 found four live sites in the DS and three in `pollis-core`). On the DS side the factory itself (`util::http_client`) is **private** since #913 — callers go through `util::http_post(Upstream, url)`, which cannot be called without naming an upstream and therefore a request timeout, so an outbound call with no deadline is not expressible. LiveKit has its own resettable client in the same file (`util::livekit_post` / `reset_livekit_client`, #1751), so a failed call can drop that pool without touching the other upstreams; see `secrets-broker.md`.
- **HTTP/3 first, TCP as the fallback (#2357, `pollis-core/src/net/quic/`).** Every DS request (`ds_client::send_ds`, so every `ds_post*`) and every media GET (`r2::r2_get_url`) goes through `net::quic::Transport::execute`, which takes the built `reqwest::Request` and carries it over HTTP/3 (hyperium `h3` on the quinn already linked for the relay) or, exactly as before, over the shared reqwest client; callers get a `reqwest::Response` either way. **Where:** the DS has prior knowledge (api / api-dev advertise `h3`); any other origin only after it sends `Alt-Svc: h3=":<same port>"` (learned from any https answer, `clear` honoured), so the media host moves by itself if the edge ever serves h3 there — today the presigned R2 S3 host and the `cdn*` custom domains refuse it. `http://` never tries. **TLS:** `pollis-tls`'s provider (X25519MLKEM768 first), TLS 1.3, the same Mozilla roots as reqwest. **Race:** a request waits a head start (400 ms on a network QUIC has not been seen on; ~3 RTT where it has) for the origin's QUIC connection, else goes over TCP while QUIC keeps connecting for the next one; a request is never sent twice to race. The outcome is remembered per network in `net-paths.json` in the data dir (network = keyed HMAC of the local route address, key random per install; no address is stored or logged), so a UDP-blocking network pays the head start once and is retried with backoff (5 min doubling to 24 h) on a later request, never by a timer. **0-RTT** only for `DsRequest::READ` endpoints (the `read` flag in `pollis-api`'s endpoint table: pure reads, no audit row or budget charge) and media GETs; writes wait for the handshake even on a connection a read opened with 0-RTT; a `425 Too Early` or rejected early data re-sends the read after the handshake. Cloudflare only takes early data with the zone's 0-RTT setting on. **Migration:** one UDP socket per family; when the route's local address changes (noticed on the next request) the socket is rebound and live connections migrate, so an in-flight request survives a Wi-Fi/cellular switch with no new handshake. **Overlay on ⇒ no QUIC**: the shim is TCP-only, so nothing bypasses it. A request QUIC never sent goes over TCP silently; one that may have reached the server is a connection failure and `send_ds_resending`'s one-resend-if-idempotent rule applies. **Dead connections:** one unused for 25 s by the wall clock is replaced, not reused (the idle timer's clock stops while a phone sleeps, so it cannot tell), and one that acknowledges nothing within 3 s of a request is closed and counts as a connection failure. `POLLIS_HTTP3=0` keeps a process on TCP. With perf marks on, each request writes a local-only `[net]` line (time to headers, transport, session counts of handshakes / 0-RTT / fallbacks / resends / migrations).
- **Fleet-wide schedules jitter (#875, `pollis_relay::backoff`).** Anything a whole fleet runs on a repeating tick spreads itself, or every device hits the same host on the same instant. `jittered` is symmetric ±12.5% and is used for failure backoffs; `jittered_down` only ever shortens and is used where the CEILING is a safety margin rather than a sanity clamp — `net::peer::reachability` must refresh before the revocation evidence it forwards on goes stale, so overshooting spends a margin that was calculated. The two scheduled refresh loops (`net::overlay`'s directory refresh, `net::peer::reachability`) previously slept a value derived from the signed artifact's `expires_at` — **the same timestamp for every client** — so the fleet was permanently in lockstep, not just during outage recovery.
- **Off = unchanged:** with `POLLIS_OVERLAY` unset, `overlay` is `None` and `http_client(None)` is a plain client — byte-for-byte the pre-overlay behavior.
- **Left direct:** nothing on the client, since #987 moved push fan-out server-side (`pollis-delivery/src/push.rs`). Expo is a non-first-party host the overlay's allowlist could not carry, so this was a documented residual leak (§14.4) for as long as clients POSTed to `exp.host` themselves; the DS does it now, which also took `push_token` out of client visibility. The `ureq` transparency verifier is **no longer** direct: `build_agent` takes an optional SOCKS5 proxy and `transparency.rs` passes `socks5://<shim>` to the `verify_*_via` entry points, so the verify path routes through the overlay when on (§14.4 residual closed).
- **Modes:** `prefer` falls back to a direct dial if the overlay is unreachable; `strict` surfaces a degraded error rather than silently going direct (messages-must-work).
- **Relay auth (offline, no metadata-plane query).** The relay authenticates a connecting device with an **offline device-certificate chain** — no Turso query, no network call per connection — which is what keeps a relay node out of the metadata plane (design §11.1; `docs/relay-operations.md`). The client presents **both** device leaf signing keys — Ed25519 (`mls_signature_pub`) and ML-DSA-44 (`mls_signature_pub_pq`), since the v2 cert binds both — plus the cert chain (`account_id_pub`, `device_cert`, `identity_version`, `issued_at`); the relay verifies possession (handshake signature, ML-DSA-44 under the PQ leaf key) + membership (`verify_device_cert`) locally. The cert primitive lives in the shared **`pollis-device-cert`** crate (deps: `ml-dsa` + std), which `pollis-core` mints with and re-exports, and `pollis-relay` verifies with — one frozen format, no crate cycle. A device with no cert yet (pre-enrollment/OTP bootstrap) can't cert-auth and stays direct.
- **Deployable node** (`pollis-relay` bin): TOML config file (bind / allowlist / persisted QUIC identity / rate limits / `allow_extend` / `directory_url` + `directory_key_b64` / `extend_dial_timeout_secs`), generate-and-persist self-signed QUIC identity, graceful shutdown (drain on SIGTERM/SIGINT), and in-memory per-account / per-IP rate + concurrency limits (`Rejected(RateLimited)`). The **unauthenticated surface** is bounded separately: every connection is QUIC-Retry address-validated, the global connection cap counts completed handshakes only (half-open ones have their own bound), connections are capped per source IP (`max_connections_per_ip`, default 32), a stream must finish negotiating within `first_frame_timeout_secs` (10) or is refused and its circuit slot freed, and a connection may hold at most 4 bi-streams. Per-IP limits key on the QUIC peer address for **every** stream — including one that opens with `Layer`, which is unauthenticated and would otherwise be a one-frame bypass (there is no account-only admission path in `ratelimit.rs`; the volunteer peer engine keeps the per-IP limits **finite but non-discriminating** — everything reaches it over the loopback bridge, so they are sized above what its global connection cap can produce rather than lifted to `u32::MAX`, which is not a bound at all). The egress allowlist matches **`host:port`**: a bare entry means 443 only, `host:*` opts a host into every port, and a malformed entry aborts startup (`pollis-relay/tests/limits.rs`). Stateless, disposable, rotatable; holds no Turso/DS credentials. `GET /version` reports the node's **build** identity (`sha`) and **protocol** identity (`protocol` = the newest ALPN it speaks, `pollis-relay/4`); the automated AWS pool's reconciler uses protocol identity for signed-directory membership (a wrong-generation node is excluded so no client can fail ALPN against it) and build identity to cycle nodes off a stale image, so an image roll converges the fleet without a mutable `:latest` tag (#703). See `docs/relay-operations.md` and `infra/relay-hydra/README.md`. **The AWS pool itself is currently SWITCHED OFF** (`hydra_enabled = false` in `infra/relay-hydra/variables.tf`): no nodes, no ASGs, no reconciler, no schedule — the directory hosting and SSM params are kept so one `terraform apply` brings it back. Everything described here is how the pool behaves when on; with it off, `Off`/`Prefer` clients dial direct and only `Strict` degrades.
- **TLS key exchange is hybrid post-quantum (#2310).** Every rustls config in the workspace uses `pollis-tls`'s provider: ring with `X25519MLKEM768` (ML-KEM-768 from the RustCrypto `ml-kem` crate + ring's X25519) offered first and X25519/P-256/P-384 as fallback, in the same ClientHello so a classical server costs no retry. Configs are built with `pollis_tls::{client,server}_config_builder*()`; reqwest and LiveKit's websocket read the process default, which `AppState::new_with_parts`, the notification host, the DS and relay mains and every reqwest factory install via `pollis_tls::install_default()`; ureq agents take `pollis_tls::webpki_client_config()`. `pollis-tls/tests/no_classical_provider.rs` fails the build on a config that names the classical-only provider or none; `pollis-tls/tests/live.rs` (ignored, network) reports the group each production endpoint negotiates. Pinned relay verifiers are unchanged (they only check certs/signatures).
- **Multi-hop onion (wire v4, #813 Phase A, design §6.2).** A `Circuit` is an ordered `Vec<Hop>`; `n = 1` is the shipped v0 path, `n > 1` telescopes. Against each hop the client sends its device handshake plus `Extend(next)`; that relay QUIC-dials the next one (pinning the 32-byte cert fingerprint the frame carries), announces itself with a `Layer` frame, and splices — after which the client runs **one nested TLS 1.3 session per hop** (`pollis_relay::onion`, pinning that hop's leaf cert) straight through it. So each relay peels exactly one layer: hop 1 sees the client's address and hop 2's, a middle hop sees only its neighbours, and the **last hop** — always first-party — sees the destination and its predecessor, never the client. The destination allowlist is enforced wherever the `Connect` lands, which is by construction the last hop, so the closed-overlay guarantee holds at every path length. **`Extend` is bounded too** (`pollis-relay/src/nexthop.rs`): the frame carries a client-chosen `SocketAddr`, and the pinned fingerprint bounds who may *answer*, not who gets *dialled* — so a node dials a next hop only if the currently verified **signed directory** lists that exact `host:port` (its `peers[].parked_at` included), the address is public unicast (never loopback/RFC1918/CGNAT/link-local/unique-local/multicast/broadcast), and it is not this node's own entry; the leg is opened under a 5s deadline. Fail-closed like revocation — no pinned key, no directory yet, or an expired one and the node extends to nothing — and a parked peer is exempt because nothing is dialled (the fingerprint selects a connection that peer already opened). The volunteer peer engine gets the same store from `net::peer::reachability`, which already verifies that directory to decide where to park, and turns `allow_extend` **off** outright when it has none, so a consenting device is never an open dialer inside its owner's network. Versions negotiate purely in ALPN (a v4 relay still offers `pollis-relay/3`, so v4 clients and the shipped v3 fleet interoperate single-hop); `Extend`/`Layer` are refused below v4, so a v3 stream can't request forwarding. **What this does NOT hide:** every hop still verifies the device cert, so each learns *which account* built the circuit — the property delivered is network-address unlinkability, not anonymity.
- **Path & guard selection (#813 Phase B, `pollis-core/src/net/path.rs`, design §4.4/§6.2).** Which relays a circuit is made of is client policy. Target length is **2 hops** (a pinned guard + a first-party exit — three is Tor's answer to an *untrusted* exit, which we do not have), capped at 3, and the selector always **leaves a spare**: a pool of `n` builds at most `n-1` hops, so a 2-node pool stays single-hop rather than losing failover. **The last hop is first-party by construction** — `RelayPath`'s terminal field is a `FirstPartyEndpoint`, a newtype whose only constructor rejects a peer relay, so a path exiting through a peer does not typecheck; peer relays (Phase D1) are middle-hops-only. A path never repeats a node, and guard ≠ exit within a circuit. **Guards:** 2 pinned entry relays persisted in `overlay-guards.json`, 30-day lifetime, replaced when they leave the directory / are revoked / expire — **never** for being unreachable (evicting on failure is the guard-discovery attack).
- **Peer relays in the signed directory (#813 wave 3, `pollis-core/src/net/{directory,path,overlay}.rs` + `infra/relay-hydra/reconciler/peers.mjs`).** Consenting devices carry traffic as **middle hops**, and the signed directory is the only channel they may arrive through (an unsigned one would be a way to feed a target a hand-picked set of relays). The reconciler asks each node it advertises for the peers parked with it (`GET /peers` on the health port), aggregates them pool-wide, drops any the revocation list covers, and publishes a **second additive optional** field — `peers: [{cert_b64, parked_at[]}]`, `version` still `1`, key omitted when empty, so a peerless pool publishes pre-#813 bytes. Client side: a peer entry becomes a `RelayTier::Peer` endpoint whose address is a **rendezvous** (a first-party relay holding its parked link — a peer accepts no inbound connections), it is dropped if unpinnable or parked at no advertised relay, and it is re-checked against revocation at dial time. Selection: **at most one peer per path**, never the guard or the exit, and a peer *lengthens* a path (2 → 3 hops) rather than filling a first-party slot — the spare rule counts first-party relays only, so volunteers can never inflate the pool into losing failover.
- **One key, two artifacts — the cross-artifact guard (#875).** `POLLIS_OVERLAY_DIRECTORY_KEY` signs BOTH the directory and `revocations.json` (a second key would be a second thing to rotate), so a valid signature proves only *who signed*, never *which artifact* — an on-path attacker can serve one where the other is expected and both signatures check out. Each payload therefore names itself: `type: "pollis-relay-directory"` (`net::directory::DIRECTORY_TYPE`) and `type: "pollis-relay-revocations"` (`pollis_relay::REVOCATION_TYPE`), and each verifier rejects the other's name. The revocation verifier **requires** its `type`; the directory verifier is deliberately one-sided — it rejects a present-and-wrong `type` but ACCEPTS an absent one, which is what today's reconciler publishes. Making it required would couple a client release to a reconciler release with no safe ordering (a fleet-wide outage waiting on a deploy race) and buy nothing: absence is already unambiguous, because every other artifact this key signs does carry a `type`. What the guard buys is that the rejection is a decision rather than a side effect of which required fields the other artifacts happen to lack — one `#[serde(default)]` away from disappearing. `version` stays `1` on both, as with every other additive field. The JS mirror is `infra/relay-hydra/lib/directory-verify.mjs`.
- **Client-side revocation (#813 Phase B/C, `pollis-core/src/net/revocation.rs`).** The directory carries an additive `revocation: {seq, path, count}` anchor (`version` stays `1`); the client fetches the short-lived signed `revocations.json` on the same refresh tick and verifies it with `pollis_relay::verify_revocations`. **Fail-closed:** no list, a list expired *at use time*, a list whose `seq` is below the anchor, or any verification error all yield an **empty** relay pool — never the unfiltered one — so `Prefer` dials direct and `Strict` degrades. One carve-out for deploy order: while the anchor is absent or says `count == 0`, an unreachable list means "no revocations known"; a held revocation is always honoured regardless.

## Realtime

LiveKit rooms carry realtime events (new_message, membership_changed, voice_joined, etc.). The Rust event loop in `livekit.rs` receives data events and pushes them through the `EventSink` trait; `src-tauri/src/sink.rs`'s `ChannelSink` wraps a `tauri::ipc::Channel<E>` so the event rides Tauri's IPC channel to the renderer, which subscribes through the bridge's `channelOn(id, handler)`. MLS operations (process commits, poll welcomes) fire as needed.

Events are a **convenience for speed**, not a correctness requirement. All MLS state is also read from the DB on every message send/receive, so offline devices catch up when they next interact.

**A missed wake-up must be caught up by the client, not waited out.** A LiveKit wake-up published while a device is disconnected is gone, and the typical one is a message the user sent from their OTHER device — the DS never pushes a sender's own message to their own account (`push.rs` `conversation_recipients`), so nothing else ever arrives for it. Hence:

- desktop: the Rust room loop turns the SDK's own `RoomEvent::Reconnected` (a resume that never closes the event stream — a laptop waking) into the same `realtime_reconnected` a full reconnect emits; the renderer's handler runs `process_pending_commits` (an interleaved catch-up, which ingests) and then invalidates `messages` / `last-message` / receipts, so the open conversation and the sidebar show what arrived;
- mobile: `useInboxRealtime` re-ingests every listed conversation (one ingest per group, one per DM — `catchUpTargets`) when the app returns to the foreground, and `lib/realtime/client` forwards LiveKit's `Reconnected` as a local `realtime_reconnected` that re-ingests that room.

A message from the user's other device is otherwise handled exactly like anyone else's: same wake-up, same ingest; only the alert/badge is suppressed (see `notifications.md`). `flows/messages.rs` `a_users_own_message_reaches_their_other_device_live` pins the receive path for channels (both enrollment orders) and DMs.

## Voice

Voice channels run entirely in Rust by design — cross-platform parity with mobile (same uniffi-exposed `pollis-core`) and predictable allocation under heavy media buffers. The capture pipeline is `cpal mic → optional RNNoise → WebRTC APM (AGC2 + NS + HPF + AEC) → LiveKit publish`; remote playback is `NativeAudioStream → per-track buffers → mixer task (10 ms tick) → single cpal output stream`, which is also where the AEC render reference is tapped. Settings (mic boost, AGC target, NS level, AEC, click suppression) live in user preferences and apply mid-call via `set_voice_audio_processing` without rejoining. See [audio-processing.md](./audio-processing.md) for the full pipeline, framing constraints, and tuning surface.

Voice is end-to-end encrypted: each frame is AES-GCM-encrypted by libwebrtc's `FrameCryptor` post-Opus, keyed by a 32-byte secret derived from the channel's MLS group (`MlsGroup::export_secret("pollis/voice/v1", epoch, 32)`). The LiveKit SFU forwards ciphertext only; the key rotates automatically on every MLS epoch advance. See `pollis-core/src/commands/voice_e2ee.rs` and the "End-to-end encryption" section of [audio-processing.md](./audio-processing.md#end-to-end-encryption).

---
_Back to [index.md](./index.md)_
