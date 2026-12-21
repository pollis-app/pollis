# pollis — Documentation Tree

Start here. Navigate to the article you need.

## Articles

- [Overview](./overview.md) — Architecture, stack, project structure
- [Database](./database.md) — Remote (Turso) and local (SQLite) schemas with all columns
- [MLS](./mls.md) — Message Layer Security: encryption, group membership, multi-device
- [Backend Commands](./commands.md) — Rust backend command reference
- [UI Components](./ui.md) — React component inventory. The design language (looks, tokens, colour rules, copy) is [`docs/design/README.md`](../../docs/design/README.md); colours come from `design/theme.ts`
- [Libraries](./libraries.md) — Frontend hooks, services, utilities
- [Testing](./testing.md) — Integration harness for multi-client end-to-end tests
- [Drift sweeps](./sweeps.md) — Checks that keep published docs, commands and facts true to the code (epic #1720): CLI invocations (#1721), the facts registry `scripts/facts.json` (#1722), the public-claims ledger `scripts/claims.json` + `/sweep-claims` (#1723), the surface registry `scripts/surfaces.json`, the `scripts/sweep.mjs` engine + ledger and the platform coverage matrix (#1728), the clone ratchet `scripts/check-clones.mjs` + `/reuse-check` (#1731), i18n coverage: `scripts/i18n-surfaces.json` + `i18n-check.mjs --report` (#1724)
- [Code boundaries](./code-boundaries.md) — Where code may be shared and where it deliberately is not: frontend/ vs mobile/ (features, not code; the sanctioned shared channels and parity twins), the Rust crate graph, the no-build website (#1731)
- [Group tags](./tags.md) — Admin-managed named subsets of a group's members (#294): `@tag` mentions resolved on the sender's device, picking a tag's members for a secret channel, no permissions; seeded from Discord roles by a move
- [Bots](./bots.md) — Group-scoped bot users and their hosts: schema invariants, pairing, host approval relay, trigger claims, DS refusals (#1182). User and developer docs: [`docs/bots/`](../../docs/bots/README.md)
- [Safety & Verification](./safety.md) — Signal-style safety numbers, TOFU pinning, group MITM defence (refs #277)
- [Windows Signing](./windows-signing.md) — Azure Artifact Signing setup for Windows installer signing
- [Windows Dev VM](./windows-vm.md) — `scripts/windows-vm.sh`: local Windows 11 ARM64 VM in Docker (colima nested virt + dockur/windows-arm) for fast Windows testing
- [Sharing into Pollis](./share.md) — Other apps' share sheets → up to 5 chats (DMs, channels, the Vault): the iOS share extension (unlocks and sends in place), the Android intake, the one `share_targets` query, streamed outbox files, the Vault's durable queue (#2100)
- [PIN Design](./pin-design.md) — Local PIN unlock: KDF/AEAD choices, blob format, lifecycle, threat model
- [Notifications](./notifications.md) — Sound, OS notification, badge, and alert dispatcher (`notify()` + category table)
- [Audio Processing](./audio-processing.md) — Mic-side AGC + NS + AEC pipeline (WebRTC APM), playback mixer, AEC render reference, build deps
- [Loopback Media Server](./media-server.md) — Token-gated loopback HTTP/WS server for cached media bytes + zero-copy screenshare frame fan-out (#480); video posters (`pv`, #1837)
- [Screen-Capture Helper Split](./capture-split.md) — Per-platform capture subprocess + shared socket protocol; Linux two-backend session-type routing (#281), macOS SCK isolation (#283)
- [Authorized-Secrets Broker](./secrets-broker.md) — Server-side LiveKit token minting + R2 SigV4 presign so API secrets never ship in the client bundle (#393)
- [Media Permissions](./media-permissions.md) — OS camera/mic/screen access: live status, revoke-on-quit, manual revoke; honest per-OS behavior (#443)
- [Message Search](./search.md) — On-device FTS5 index, ranking, Slack-style filters, and why server-side search is impossible (#850)
- [Localization (i18n)](./i18n.md) — i18next setup, namespace/key conventions, device-local language preference, adding a locale (#855), hardcoded-copy ratchet, native strings and the coverage report (#1724)
- [Terminal Client (pollis-tui)](./pollis-tui.md) — Headless ratatui/crossterm client on `pollis-core` (no Tauri/IPC): architecture, run headless, the auth-order gotcha
- [Self-Hosted Servers](./self-host.md) — Running your own Pollis server (#1451): the `GET /v1/deployment` document and, as they land, runtime server choice, trust, join links, version skew, the container
- [Client Minimum Version](./client-policy.md) — Retiring old builds: the published policy, the launch check on every client, the blocked page, the DS 426 (#1611)
- [Mobile OTA Updates](./ota-updates.md) — Signed over-the-air JS updates: app config, fingerprint runtime version, publish pipeline, update Worker, transparency leaves (#1250)
- [Importing from Discord, Slack, Telegram and Matrix](./import.md) — `pollis-import` (a Slack workspace export ZIP + a workspace snapshot, a Telegram Desktop JSON export, or Element room exports → a dry-run plan, `pollis-import plan [--slack | --telegram | --matrix] <export>...`), the apply step in `pollis-core` (`import_preview` / `import_apply`, idempotent, Slack email invites) behind the `import` feature, on in the desktop app only, with one import page (`/groups/import`, pick the source) and one history poster for every source (`import_channel_history`: unclaimed messages with an origin, #1179, #2416, #2417); a Discord server moves through the relay instead (`docs/discord-move.md`); the shortcode collision policy (#1180, #1179)

## Quick Reference

| Layer | Tech | Location |
|-------|------|----------|
| Frontend | React, TypeScript, Vite, TailwindCSS | `frontend/src/` |
| Desktop shell | Tauri 2 (Rust host + system WebView renderer) | `src-tauri/src/` |
| Backend (logic) | Rust workspace crate `pollis-core` | `pollis-core/src/` |
| Backend (host binding) | Tauri host — `#[tauri::command]` shims, plugins, `invoke_handler!`, lifecycle | `src-tauri/src/` |
| Remote DB | Turso (libSQL) | `pollis-schema/migrations/000000_baseline.sql` + `000*.sql` |
| DS write API | One typed struct per `POST /v1/…`, shared by client and server | `pollis-api/src/` |
| Local DB | SQLCipher (rusqlite), encrypted at rest | `pollis-core/src/db/local_schema.sql` |
| Encryption | OpenMLS (RFC 9420) | `pollis-core/src/commands/mls/` |
| Media | LiveKit (Rust crate) | `pollis-core/src/commands/voice/`, `livekit/` |
| Storage | Cloudflare R2 | `pollis-core/src/commands/r2.rs` |
| Auth | Email OTP + device keystore (OS keychain, else machine-bound encrypted file) | `pollis-core/src/commands/auth.rs`, `pollis-core/src/keystore.rs` |
| Secrets | Doppler `prd_prod` → `prd_ci` → GitHub Actions (see `docs/deployments.md` → "Secrets: where each one lives") | `.env.development` for local dev |
