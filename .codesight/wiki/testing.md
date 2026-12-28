# Testing

Pollis has four tiers of automated tests:

1. **Unit tests** (in-crate `#[cfg(test)]` modules) — pure logic, in-memory rusqlite schemas, no I/O.
2. **Integration harness** (`src-tauri/tests/flows.rs`) — drives the real `pollis-core` commands end-to-end through an in-process Delivery Service backed by process-local libsql files (no Turso, no configuration — see below). Most of this document covers the harness.
3. **WebDriver E2E tests** (`e2e/*.js`) — drives the real shipped Tauri app (native WebKitGTK WebView, real Rust core) via `tauri-driver`. See [WebDriver E2E tests](#webdriver-e2e-tests-e2e) below.
4. **Playwright UI specs** (`e2e/*.spec.js`) — front-end interaction only, against the browser build with `VITE_PLAYWRIGHT=true` (Tauri IPC mocked in `frontend/src/__mocks__/`). No backend, seconds to run. See [Playwright UI specs](#playwright-ui-specs-e2especjs) below.
5. **Renderer unit tests** (`frontend/tests/*.test.ts`, `pnpm --filter frontend test`) — plain `node --test` over the renderer's pure functions, plus the source-scan guards. Milliseconds, no browser, no build step; Node's type stripping runs the TypeScript directly, so imports need the `.ts` extension.

**What CI runs (#2022).** Automatic CI runs unit tests (tiers 1 and 5, `mobile/`'s `pnpm test`) and smoke/build checks only. Tiers 2-4 and the Maestro mobile flows are on demand: their workflows (`mls-flows.yml`, `e2e-*.yml`, `e2e-browser.yml`) are `workflow_dispatch`-only, and before merging a change its author runs the suites that cover it — the relevant Playwright specs, `cargo test --features test-harness --test flows`, and the Maestro flows (`mobile/scripts/maestro-run.sh`) — locally or on-device, and states the results in the PR. See `docs/deployments.md` → "On-demand E2E and integration".

**Maestro tiers (#2029).** `mobile/scripts/maestro-run.sh <tier> [ios] [ipad] [android]`, devices concurrently (all three by default; `device-headroom.sh` gates each boot). `gate` = the flows tagged `gate` (the mobile-release gate: `auth`, `sign-in-device`, `messaging`, `dms`, `groups`, `reply`, `outbox`, `composer-attachments`, `media-viewer`, `notification-content`, `app-update`, `locale-smoke`, and `ipad-two-pane` on the iPad); `area <base-ref | path…>` = the flows `mobile/.maestro/areas.txt` maps the change to (what a PR runs); `all`; or named flows. Each device runs its flows in ONE `maestro test` (one iOS driver start): the `fresh-account` flows first, then `setup/setup.yaml` signs up the run's shared account once and every other flow reuses it through `subflows/home.yaml` (relaunch + PIN, no `clearState`). Each failed flow is retried once; the run reports pass / flake (passed on the retry) / fail per device. Details and which flows keep their own account: `mobile/.maestro/README.md` → "Run".

### Source-scan guards, and when one is honest

Several of the renderer's tests read source files instead of driving the app.
That is the right shape when the thing being asserted is a rule **about the
code** rather than about what the code renders — where the symptom is invisible
to any behavioural test, or where the offending call sits somewhere no test can
reach:

| guard | the rule |
|---|---|
| `no-periodic-polling.test.ts` | no `setInterval` outside a reasoned allowlist (#874) |
| `query-store-boundary.test.ts` | no `queryFn` writes to a MobX store; the exports #929 deleted stay deleted |
| `message-window.test.ts` | no px load-more constant in `MessageList` (#934) |
| `message-sharing.test.ts` | no cache writer assigns a field of a cached message in place (#2167); development builds also freeze cached rows, so one that slips through throws |
| `lazy-locales.test.ts` | nothing but `languageLoader.ts` calls `changeLanguage`, and `main.tsx` renders on `i18nReady.finally` (#2186) |
| `ui-inventory.test.ts` | `.codesight/wiki/ui.md`'s inventory is regenerated, not hand-patched (#933) |
| `commands::r2::tests` (Rust) | the media-cache sweep never returns to window focus (#930); a wipe or eviction never deletes outside the cache root, whatever `user_id` it is handed |
| `commands::auth::server_user_id_is_not_a_path` (Rust) | a DS-minted `user_id` that is not one plain path component ends the sign-in before anything is persisted |
| `no-plaintext-temp-files.test.ts` | the renderer never writes a user's file to a temp dir; `writeFile` is only ever aimed at a save-dialog path; a queued attachment's bytes are a user file **or** staged, never a path this app invented (#1000) |
| `media_server::tests::serve_media_never_builds_a_response_body_itself` (Rust) | every response carrying decrypted media goes through the one builder that attaches `Cache-Control: no-store` (#1000) |

A guard is a poor substitute for a behavioural test and a good complement to
one. Each of the above is paired with something that exercises the real
behaviour — the rem threshold's arithmetic, the cap's actual eviction, the
inventory's round-trip, the staging registry's own lifecycle tests, a real HTTP
`GET` against a real spawned media server — so a guard passing on broken code is
not enough to make the suite green.

> The harness is built on top of Tauri's test machinery (`tauri::test::get_ipc_response` + `MockRuntime`). Tauri is the shipping shell, so the harness drives the real command logic through the same dispatch path the app uses, headlessly — `pollis-core` is the unit under test, reached through the `#[tauri::command]` shims exactly as at runtime.

## Integration harness — goals

The harness is the single source of truth for multi-client behavior that can't be unit-tested: invite acceptance, join-request approval, DM request flow, member removal, block enforcement, and full MLS encrypt/decrypt round-trips.

Design constraints:

- **Real command paths.** Tests go through `tauri::test::get_ipc_response` against a `MockRuntime` app, exactly as the React frontend does in production — no `_inner` shims, no mocked DB layer.
- **Per-client isolation.** Each `TestClient` owns its own `App<MockRuntime>`, its own `InMemoryKeystore`, and its own `AppState`. Two clients in one test cannot share keys or local state.
- **Shared remote.** All clients in a test round-trip through the same in-process DS and its process-local libsql databases, so read-after-write between clients exercises the same pipeline as two real users.
- **No timing, no websockets.** Tests drive the pipeline by explicit calls (`poll_mls_welcomes`, `process_pending_commits`) rather than waiting for LiveKit events.

## Running

```bash
cargo nextest run --features test-harness --test flows   # parallel: one process per test
cargo test --features test-harness --test flows          # the same suite, one test at a time
```

The `test-harness` feature:
- Exposes `Config::for_test()` (reads nothing from the environment; stubs R2/LiveKit/Resend).
- Exposes `InMemoryKeystore` + the `test_harness` module.
- Pulls in `tauri/test` so `MockRuntime` is available.

It is **not** enabled in release builds.

The shell's `e2e-hooks` feature (#1850) is its desktop-e2e sibling: it turns on
`pollis-core/test-harness` in the REAL app and registers the `e2e_voice_*`
commands (`pollis-core/src/commands/voice/e2e_hooks.rs`: ring fingerprints,
frame-cryptor verdicts, an adversary re-entry with the last join's token and
keys) that `e2e/voice-removal-frame-keys.js` drives over IPC. `src-tauri/src/lib.rs`
has a `compile_error!` for `e2e-hooks` without `debug_assertions`, so it cannot
reach a release build.

Third-party crates (OpenMLS, the PQ crypto, libsql) build optimized under
`cargo test` — `[profile.test.package."*"] opt-level = 2` in the workspace
`Cargo.toml` — while our own crates stay at opt-level 0 with debug assertions.
At opt-level 0 the crypto is slow enough that real interleavings never happen in
tests: the DM epoch-0 race (#1220) lost a message on every real-speed run and
passed on every unoptimized one. Races a test depends on are still forced with
`mls::rendezvous` points, so they are exercised at any build speed; the profile
makes sure the rest of the suite runs at the speed devices do.

### Running headless (no desktop environment)

```bash
cargo test -p pollis --no-default-features --features test-harness --test flows
```

The `pollis` crate's default features are the shipping desktop config —
`native-shell` (wry + webkit2gtk), `media` (LiveKit + libwebrtc + cpal/rodio),
and `os-keystore` (keyring/dbus). `--no-default-features` drops all three, so
the harness compiles and runs on `MockRuntime` on a machine with no display
server, no ALSA, and no dbus — a bare CI runner or headless box. The harness
never touches the shell or media surface, so coverage is identical; the
`[[bin]]` is `required-features = ["native-shell"]` and simply isn't built.
`pollis-core` has the matching `media`/`os-keystore` features (headless builds
use the file-backed keystore automatically — encrypted at rest since #882, never
plaintext).

**Keystore guard tests (#882).** Three of them, and they are guards, not
coverage:
- `keystore::file_backend::tests::guard_written_bytes_are_never_plaintext` — the
  bytes written to the store file must not contain the slot name or the value,
  and must not parse as the plaintext JSON store.
- `keystore::tests::guard_selected_backend_is_never_plaintext` /
  `guard_backend_choice_is_stable_within_a_process` — the runtime backend choice
  is one of two encrypting backends and is frozen per process.
- `pollis_tui::auth::tests::guard_cli_keeps_the_os_keychain_backend` — fails the
  TUI's own test run if `os-keystore` is dropped from its `pollis-core`
  dependency, which is exactly the #879 regression.

`pollis-core/tests/keystore_at_rest.rs` drives the shipped `OsKeystore` against a
real data directory and inspects the resulting file. It is its own test binary
because pointing the process at a directory is a whole-process act (see [the
data-dir section](#the-process-wide-data-dir--never-set_var)).

### cargo-nextest (#2511)

`cargo nextest run` is the test runner for the Rust suites, locally and in CI
(`mls-tests.yml`, the `mls-flows.yml` shards). Install it once with
`cargo install cargo-nextest --locked` (or `brew install cargo-nextest`); its
config is `.config/nextest.toml`. Where `cargo test` runs a crate's test binaries
one after another, each with its tests on threads in one process, nextest runs
every test as its own process, in parallel across all binaries. That is a large
win wherever the wall time is many binaries or tests that wait:
`-p pollis-delivery` (~90 binaries) and the flows harness, whose tests share a
per-process world and are `#[serial]` under `cargo test`, but under nextest each
gets its own world and they run side by side. Measured on an 18-core Mac, median
of 3: pollis-delivery 116 s → 27 s, flows 762 s → 279 s; on CI's Linux runners pollis-delivery went from ~2 min to ~1 min.

What to know:

- **Doctests don't run under nextest.** CI runs `cargo test --doc -p <crate>`
  after each nextest step; pollis-api's `compile_fail` doctests are its
  wire-contract guarantee. Locally, add `cargo test --doc` when you touch docs
  with examples.
- **Every test starts with empty process-wide state.** A test that only passed
  because an earlier test in the same binary had set something up (a
  `OnceLock`, `set_data_dir`) fails under nextest. Fix the test; don't group it.
  Two `db::local` at-rest tests were like this and wrote into the real data dir
  when run alone (fixed in #2511).
- **No retries** (`retries = 0`): a pass on a second try is a bug report, not a
  green run. Tests still running after 60 s are reported as SLOW, never killed.
- **`--test-threads=1`, `--ignored`, `--nocapture`** become nextest flags:
  `-j 1`, `--run-ignored only`, `--no-capture`. The marathon soak and the
  ignored perf/sqld runs stay on `cargo test`, which needs no change.
- **On a Mac, run pollis-core with `cargo test`.** Its unit-test binary
  (~1,600 tests) links the macOS media frameworks, and on macOS each start of
  it costs seconds, which nextest pays once per test: 40 s under `cargo test`,
  170-330 s under nextest. Its tests already run threaded in one process, so
  `cargo test -p pollis-core` loses nothing there.

### `cargo test --workspace` (#2213)

A workspace test build compiles every member's dev-dependencies into one feature
resolution, so a feature one member turns on for a shared crate reaches every
other member's copy of it. Two such paths used to link libsql's sqlite3 into
pollis-core's own test binary beside SQLCipher. The first was
`verifiable-log-serve`'s default `live` feature, now off by default (#2233). The
second was `pollis-schema`'s `libsql` feature, which `pollis-delivery`'s tests
enabled; the runner it gated is now `pollis_delivery::db::apply_schema` (#2213).
With two sqlite3s in one binary, rust-lld failed the link on duplicate symbols,
and ld64 linked a mix of the two in which every `db::local` at-rest test failed.
`cargo test --workspace` now links and runs, the same as the per-package
commands CI uses. If a new dev-dependency feature brings libsql back,
`db::local::tests::sqlcipher_is_the_sqlite_we_actually_linked` fails in that
build and names the cause. The flows binary is not part of it: it needs
`--features test-harness`, and it links libsql on purpose (see below).

### What `mls-tests.yml` runs, in order

Each `cargo test -p <crate>` below runs in CI as `cargo nextest run --profile ci -p <crate>` followed by `cargo test --doc -p <crate>` (see [cargo-nextest](#cargo-nextest-2511)).

1. `cargo test -p pollis-schema` — the remote schema itself (#924). Seconds-cheap, no system deps, and it is the definition every other job stamps its databases from: it is the only automatic check that every migration file on disk is *listed*, that versions are unique and ascending, and that `single_db_scripts()` keeps main-then-log order (what a single-DB deploy depends on).
2. `cargo test -p pollis-api` — the client/server wire contract (#875, #922), whose `compile_fail` doctests are the guarantee that a mistyped request **or response** body cannot compile.
3. `cargo test -p pollis-pq-kat` — known-answer vectors for the post-quantum primitives (#2321): NIST ACVP (ML-DSA-44 keyGen / sigGen deterministic and hedged / sigVer; ML-KEM-768 keyGen / encaps / decaps / key checks), Wycheproof (ML-DSA-44 verify + sign-from-seed, ML-KEM-768 decaps + encaps incl. modulus-overflow keys, X25519 edge cases through both x25519-dalek versions) and the X-Wing draft-06 vectors, through the MLS provider, credential and HPKE backend the apps use. The vectors are a pinned subset in `pollis-pq-kat/vectors/` whose `sources.json` records upstream commit, sha256 and license; `refresh.mjs` rebuilds them and `tests/integrity.rs` refuses a hand edit or a second locked version of `ml-dsa` / `ml-kem` / `x-wing`. pollis-core's history-transfer tests run the same ML-KEM / ML-DSA files through its own wrapper.
4. `cargo test -p pollis-delivery` — DS serializer + route coverage.
5. `cargo test -p pollis-core` — MLS unit tests, and the local-database at-rest tests (#992): `the_local_database_file_is_encrypted_at_rest` writes a message through `LocalDb::open_for_user` and then reads the file's raw bytes back, and `the_crypto_provider_is_the_one_this_platform_documents` (#998) asks `PRAGMA cipher_provider` whether the build got the provider `docs/security-whitepaper.md` §7.0 documents for this platform.
6. `cargo test -p pollis-sqlcipher` — the SQLCipher crypto provider the **Windows** build links (#992): known-answer vectors (RFC 6070, RFC 4231/2202, NIST SP 800-38A) plus a real encrypted database driven straight through the vendored amalgamation. It only ships on Windows, but its C is compiled on every target precisely so this runs here — a provider mistake fails in seconds on Linux rather than 25 minutes later in `windows-link.yml`.

   **What a round trip cannot check (#1002).** Writing with this provider and reading it back does not distinguish correct SQLCipher from self-consistent nonsense: a provider that derives the wrong key derives the *same* wrong key on both sides, so the data comes back and the file still is not SQLCipher 4. Three separately-built broken providers — a counter PRNG, a PRNG filling half the buffer it reports, and a PBKDF2 mishandling `dkLen` ≠ `hLen` — passed all 14 tests this crate had, `a_multi_page_database_round_trips` included. Two things close that, and both are worth preserving if you touch `src/abi.rs`:

   - **KDF vectors on both sides of `hLen`.** Every original PBKDF2 vector derived exactly one hash block (`dkLen == hLen`), so `T_2` was never computed and the truncation path never taken. `pbkdf2_derives_lengths_that_are_not_one_hash_block` covers SHA-1 at 16 and 25 bytes and SHA-512 at 32 and 100. `dkLen < hLen` is not academic: SQLCipher derives the HMAC subkey as 32 bytes out of SHA-512 on **every** connection, raw-keyed ones included.
   - **Cross-provider fixtures.** `tests/fixtures/*.db` are SQLCipher databases written by `pollis-core`'s OpenSSL/CommonCrypto-backed SQLCipher and read back here by the RustCrypto provider. This is the only check in the crate whose writer and reader are different implementations. Regenerate only deliberately, and never on Windows — see `tests/fixtures/README.md`, since a fixture this crate generated would silently be a round trip again.

   PRNG assertions get the same treatment: `fortuna_writes_every_byte_it_reports` pre-fills a sentinel and proves every reported byte was written (a partial fill leaves a non-zero prefix that carries the older, weaker assertions), and `fortuna_does_not_merely_count` scores each byte *position* across 64 reads, because a counter varies only in its low-order bytes.
7. `cargo test -p pollis-tui` — see below.
   - `cd mobile && pnpm test` — Node's own runner over the pure modules in the Expo app (`mobile/tests/`). Mobile is a standalone project, not a workspace member, so it is its own command; it runs in CI inside `mobile-core-check.yml`'s cheap `expo-doctor` job rather than behind the 3-ABI `android-build`, on any PR touching `mobile/**`, the native closure, or a file outside `mobile/` the tests read (`tests/ci-paths.test.ts` fails when a test starts reading one the workflow's `changes` filters miss). Today it covers `applyReactionToggle`, the optimistic reaction reducer — whose whole job is to predict what `useConversationReactions` will report, so the cases that matter are the ones where the two could disagree (pill ordering, a message dropping out of the map, `count` tracking `user_ids`, an already-true toggle).
8. `cargo test --features test-harness --test flows` — the integration harness. **Not in this workflow:** it is on demand in `mls-flows.yml` (#2022), sharded four ways across runners, each running `cargo nextest run --partition slice:N/4` (four disjoint slices of the built binary's own test list, so the union is the whole suite by construction). Sharding and nextest's process-per-test parallelism are both sound because the harness's shared world is per process. `tests` still builds (does not run) the flows binary on `main`, as the single writer of the cache those dispatched jobs restore. Run it locally before merging a change it covers.
9. `cargo clippy --workspace --all-targets --features pollis/import,pollis-tui/import-peer,pollis/vault-soak -- -D warnings` — the Rust lint gate (#912). `pollis/vault-soak` (which implies `test-harness`) is there so the flows harness and the vault soak, both behind `required-features`, are linted as well (#2214). Runs in its own `clippy` job, in parallel with the tests (#2508). `rust-toolchain.toml` lists `components = ["clippy"]`, so `cargo clippy` works on a dev box with no extra step; the job pins `dtolnay/rust-toolchain@1.97.0` (the action exports `RUSTUP_TOOLCHAIN` and would otherwise override the pin) so a new stable's new lints cannot turn an untouched PR red.

Every step after the first carries `if: ${{ !cancelled() }}`, so one failure still lets the rest report.

**The steps run in four parallel Linux jobs (#2508), not in order on one runner.** `tests` runs 5-6 (and the flows build on `main`), `ds-tests` runs 1-4, `client-tests` runs 7 and the bot tests, and `clippy` runs 9. They used to share one runner, where a cold run took ~35 min, nearly all of it compile, and the ~16 min flows build pushed the `main` run past its 50 min limit, so it was cancelled and never saved the cache PRs restore. Sharing the runner bought little: the DS crates, the media-less TUI/bot build of `pollis-core`, the `test-harness` build and clippy's `dev`-profile check each compile a different set of artifacts. Only `tests` writes a cache (`main` only, as before); the others restore it read-only, so the repo's cache footprint does not grow.

**Only runs whose cache a later run can restore save one (#2512).** A run restores caches from its own ref and from `main` only, so a cache saved on a tag is readable only by a re-run of that tag, and one saved on a PR only by that PR. Every release workflow (`desktop-release`, `cli-release`, `verifier-release`, `mobile-apk-release`, `mobile-ota-release`) sets `save-if` to skip tag refs and still restores `main`'s caches; `desktop-release`'s macOS and Windows jobs set no pnpm store cache, because no `main` job writes one for them to restore; and `dead-code`'s cargo-machete job, which never runs on `main` and builds nothing, has no rust-cache. The repo's budget is 10 GiB; past it GitHub evicts the least recently used caches, including the `main` ones PRs depend on.

**Where the PR wall-clock actually goes (measured Oct 2026, last ~30 PRs, when
the flows harness still ran on PRs).** Not in test execution: the whole flows harness runs in ~3 min of test time (the
longest test is `model_based_convergence_is_bulletproof` at ~56 s), the DS suite
in ~2 s, and every other Rust step is compile. A warm `tests` job is ~8 min, a
cold one ~28 — and 22 of 27 PR runs were cold, because rust-cache hashed every
installed toolchain into its key, including the runner image's own `stable`,
which differs between images mid-rollout, so a PR on a different image than
the one `main` saved on got "No cache found". Every Rust PR-gate cache
(`mls-tests`, `windows-link`, `mobile-core-check`) now sets
`add-rust-environment-hash-key: false` (the pinned toolchain is in
`rust-toolchain.toml`, which is already in the lockfile hash), and `mls-tests`
also runs on Rust pushes to `main` so its cache is rewritten on merge. The other fixed sinks: the unconditional "Free disk space" step
(2-6 min per Linux job; `scripts/ci-free-disk.sh` now cleans only below 40 GB
free, and the runners have ~90 GB), stalled apt mirror fetches (33 min on one
flows shard; `scripts/ci-apt-retries.sh` sets a 30 s timeout with retries) and
trickling ones (39 min on a 2026-11-06 run at 10-40 KB/s, which no
timeout catches; `scripts/ci-apt-install.sh` bounds the download at 5 min and
then moves the job's apt sources to `archive.ubuntu.com`, #1803), and
PRs that cannot affect a suite running it anyway — `mobile/**`, the root
`package.json` / `pnpm-lock.yaml` / `pnpm-workspace.yaml` are now exempt from
`mls-tests` and `windows-link` (nothing Rust builds or reads lives there), while
`docs/ds-operator-endpoints.md` and `scripts/emoji-shortcodes.json` are
*un*-exempted, because `pollis-api` and `pollis-tui` `include_str!` them.

The workflow has a second heavy job, `macos-at-rest` (#998), gated on the same
`changes` decision and reported by the same `gate`. It runs
`cargo test -p pollis-core --lib --no-default-features -- db::local::tests::` on
`macos-latest` and greps the log for the four load-bearing test names, exactly
as `windows-link.yml` does. It exists because until #998 **no macOS runner in
this repo executed a single test** — the only macOS jobs were
`mobile-core-check`'s iOS cross-compile `cargo check` and the tag-triggered
release builds (desktop, CLI, verifier), none of which runs a test — while macOS
is the one desktop platform whose SQLCipher crypto
provider is CommonCrypto, chosen by `libsqlite3-sys`'s build script and
flippable to OpenSSL by an `OPENSSL_DIR` on the runner. `--no-default-features`
drops `media` and `os-keystore`, neither of which the at-rest path touches;
`cargo tree -i libsqlite3-sys` is identical with and without `media`, so the
"which sqlite3 won the symbols" question is unchanged, and the job stays minutes
long on a runner billed at 10x.

### What `windows-link.yml` runs (#991, #992)

Everything above is Linux. `.github/workflows/windows-link.yml` is the only gate
that meets the **MSVC linker** before a release does: it builds `pollis-core`
for `x86_64-pc-windows-msvc` and links the `cdylib`, then runs — natively on the
target — `cargo test -p pollis-sqlcipher` and the whole `db::local::tests::`
module. That second half is #992's evidence and is a *runtime* question no link
can answer: `sqlcipher_is_the_sqlite_we_actually_linked` (SQLCipher is present),
`the_local_database_file_is_encrypted_at_rest` (a message written through
`LocalDb::open_for_user` does not appear in the file's bytes, the file does not
begin with the plaintext SQLite header, and neither an unkeyed nor a
wrongly-keyed connection can read it), and
`a_plaintext_database_is_destroyed_not_opened`, plus
`the_crypto_provider_is_the_one_this_platform_documents` (#998). The step greps
for each of those four names, because libtest exits 0 when a filter matches
nothing and a rename would otherwise turn the whole check into a silent no-op.

It exists because `build-windows` used to live only in the tag-triggered
`desktop-release.yml`. v1.10.0 was cut from a fully-green PR whose Windows link
could not resolve at all — 1,253 duplicate symbols between SQLCipher's OpenSSL
and libwebrtc's BoringSSL, plus two unresolved C-runtime imports — and no PR
check could have seen it. A `cargo check` would not have caught it either:
**this entire failure class only exists at link time.** Same three-job shape as
`mls-tests.yml`; `windows-gate` is the always-reporting check, `link` is the
heavy job. It also runs on pushes to `main`, which is the only trigger allowed to
write the Windows rust-cache.

### What the flows harness's local database is (#992)

The flows binary runs the Delivery Service **in-process**, so it links `libsql`
— and therefore a second sqlite3 amalgamation — beside `pollis-core`'s
SQLCipher. The linker gives `libsql`'s the `sqlite3_*` symbols, SQLCipher's
object is never pulled, and `PRAGMA key` is an unknown pragma there, which
SQLite ignores silently. **Every client in the flows suite runs on an
unencrypted local database.**

That is a property of the harness, not of the product: `pollis-core`,
`pollis-tui` and the desktop binary contain exactly one sqlite3 (#987/#988 took
`libsql` out of the client for this among other reasons), and
`db::local::tests::the_local_database_file_is_encrypted_at_rest` is what proves
the shipped file is ciphertext. A green flows run is not evidence either way,
which is why `tests/flows/linked_sqlite.rs` asserts the harness's state in both
directions rather than leaving it to be rediscovered — if `libsql` ever leaves
this binary those two tests fail, and the right response is to delete them.

It also matters to `db::local::destroy_plaintext_database`, which disposes of
legacy plaintext databases (#992). That step is gated on
`sqlcipher_is_linked()`: destroying a plaintext file is an upgrade when the
replacement will be encrypted and pure data loss when it will not, and in this
binary it would loop forever — zeroing, on every open, the one
`pollis_{user_id}.db` that two simulated devices of the same user share, out
from under whichever of them still has it open.

Outside these harnesses an unencrypted local database is refused outright
(#2233). `db::local::require_sqlcipher()` runs at the top of every local open
and at desktop, CLI and mobile startup, and it fails when the linked sqlite3
answers no `PRAGMA cipher_version`. As a result, a mislinked client exits with
an error before it creates any file. The in-process-DS harnesses (`flows`,
`vault_soak`, `pollis-tui/tests`) opt out with
`allow_unencrypted_local_db_for_test_harness(true)`, which exists only under
pollis-core's `test-harness` feature, and
`linked_sqlite::a_binary_without_sqlcipher_refuses_to_create_a_local_database`
proves the refusal by switching the opt-out off in this mislinked process.

The same mislink once reached a real client binary through feature
unification. If `verifiable-log-serve` or `verifiable-log-builder` was built in
the same cargo command as `pollis-tui`, their default database-reader features
switched on for pollis-core's copy too. Those features (`live`, `db-source`)
are now off by default, and pollis-core fails to compile if they are on
(`verifiable_log_serve::READS_A_DATABASE`). Build the operator binaries with
`--features verifiable-log-serve/live,verifiable-log-builder/db-source`, in a
command of their own.

### pollis-tui in CI (#487)

`.github/workflows/mls-tests.yml` also runs `cargo test -p pollis-tui` — the
terminal client's unit tests plus its headless in-process-DS **smoke rig**. The
TUI drives `pollis-core`'s sync path directly (no Tauri/IPC), so a change to that
path could regress it unnoticed; gating it in CI catches that. The smoke rig
applies the same `POST_BASELINE_LOG_MIGRATIONS` (the post-baseline commit-log-DB
migrations) as the app, so it exercises the current log-DB schema rather than a
stale baseline. See [pollis-tui.md](./pollis-tui.md).

## No `.env.test`, and no database to point it at (#987)

The suite needs no configuration. `Config::for_test` reads nothing from the
environment and the harness backs "remote Turso" with two process-local libsql
files it creates in a tempdir — which it has done since #420; what #987 removed
is the last reason a *credential* had to be present at all. `TURSO_URL` /
`TURSO_TOKEN` used to be required fields of `Config`, so CI provisioned an
`.env.test` containing `libsql://placeholder.invalid` and the literal string
`placeholder` to satisfy them. Both fields are gone, so both the file and the CI
step that wrote it are gone with them.

`cargo test --features test-harness --test flows` therefore runs green with every
`TURSO_*` and `LOG_DB_*` variable unset — which is the property #987 claims, and
now a structural one rather than a convention.

The harness wipes all tables at the start of each test (see `wipe_remote` in
`src-tauri/src/test_harness.rs`), and tests serialize on a process-wide mutex
(`serial_test`) because that wipe would race otherwise.

## Architecture

### `TestWorld`

Lazy, process-wide singleton (`tokio::sync::OnceCell`) that owns:

- Two `Arc<pollis_delivery::db::Db>` handles — the main DB and the commit-log DB,
  two genuinely separate local libsql files. They belong to the in-process DS;
  since #987 a client has none of its own, so tests that must construct
  server-side state reach them through `harness::writable_remote()` /
  `writable_log()`.
- `Config` — built by `Config::for_test`, which reads NOTHING from the
  environment since #987 (it used to require `TURSO_URL`/`TURSO_TOKEN` out of a
  CI-provisioned `.env.test`; there is no such field to fill any more).
- A data dir for the per-user database files and both libsql files, installed with `db::local::set_data_dir` (`harness::data_dir()`, `$TMPDIR/pollis-flows-<pid>-*`; a full run puts ~2.6 GB in it). It is removed when the process exits, failed and panicked tests included (an `atexit` handler); a run killed outside libtest's control (SIGKILL, Ctrl-C) leaves its dir, and the next run deletes every such dir whose pid is gone (#2215). The TUI harness's `World` removes its dir on drop.

### `TestClient`

One simulated device for one user. Owns:

- `App<MockRuntime>` + `WebviewWindow<MockRuntime>` — the headless Tauri runtime.
- `Arc<AppState>` — wired with an `InMemoryKeystore`. No database handle: `pollis-core` does not link `libsql` (#987), so every read this client performs is a signed POST to the in-process DS.
- `profile: Option<UserProfile>` — populated after `sign_up`.

**Each device has its own local state (#1524).** Every `TestClient` gets its own
local directory (`device-<n>`), so a second device built by `enroll_second_device`
(or `enroll_another_device` for a third, fourth…) holds its own SQLCipher file, its
own MLS state and its own leaf. Only `accounts.json` is shared. (An earlier note here
said siblings shared one file; that has not been true since #1524.)

### `invoke<T>`

Wraps `tauri::test::get_ipc_response` in `spawn_blocking` (it uses `std::sync::mpsc` internally so it cannot run on the async runtime directly). Takes a webview, command name, and JSON args; returns the command's `Result<T, String>`.

### Schema bootstrap

The harness embeds `remote_schema.sql` + every numbered migration via `include_str!` and applies them idempotently at first use (tracked via the `schema_migrations` table). There is no dependency on `pnpm db:push` — a fresh Turso database works out of the box.

Known prod schema drift is applied in `apply_drift_fixups` (currently: `group_invite.status` column). Keep this list short; drift should be fixed in a real migration, not codified here.

## The dev DS gate (#1242)

`api-dev.pollis.com` serves only clients that send `X-Pollis-Dev-Key` (`pollis-delivery/worker/dev-gate.ts`). Desktop `pnpm dev` and the CLI read `POLLIS_DEV_ACCESS_KEY` from `.env.development`; mobile dev builds read `EXPO_PUBLIC_POLLIS_DEV_ACCESS_KEY` from `mobile/.env` (Doppler `dev_personal`). Every Maestro and Release sim/emulator build against dev needs it; `build-release-sims.sh` warns when it is missing. The in-process DS the flows, TUI and Playwright suites run has no gate, so they need nothing. While dev is in `report` mode a missing key changes nothing; under `enforce` it is a bare 404 on every route but `/health` and `/version`. Details, the `/__gate` counts and rotation: `docs/deployments.md` → "Dev gate".

## DEV_OTP

`DEV_OTP` is the fixed code `000000`: `verify_otp` short-circuits the email send and accepts it, so no real emails are sent and no OTP storage round-trips through Resend.

It is passed **explicitly**, never through the environment (#923): the in-process DS is constructed with `OtpConfig { dev_otp: Some(DEV_OTP), .. }` and every client posts the constant to verify-otp. The harnesses used to also `set_var("DEV_OTP", ..)`, which changed no behaviour (the client-side default is the same code) and only added a `setenv` race.

## The process-wide data dir — never `set_var`

Everything a device keeps on disk (the local SQLCipher DB, `accounts.json`, the file keystore, the overlay guard book) hangs off one directory, resolved by `pollis_core::db::local::dirs_path()`.

Test rigs need to point that somewhere disposable, and a multi-device rig needs to *swap* it between simulated devices. Do it with **`pollis_core::db::local::set_data_dir(dir)`**, never `std::env::set_var("POLLIS_DATA_DIR", ..)`:

- `setenv` mutates a process-global array that any other thread's `getenv` may be reading at that instant. That is a data race — the reason Rust 2024 made `set_var` `unsafe` — and these rigs always have other threads live (the in-process DS, background sync loops, `spawn_blocking` keystore work). It fails rarely, under load, with nothing broken (#923).
- `set_data_dir` is a locked write behind an `RwLock`, so a reader always sees one whole path.

`POLLIS_DATA_DIR` still works and is still what a second dev instance and the Android bridge use; the override just takes precedence. Production never sets it. iOS sets neither: `dirs_path()` resolves to `Library/Application Support/pollis` in the app container (`ios_storage`), which `init_pollis` creates and excludes from backup. Never the sandbox `tmp/`, which iOS may purge (#1306).

## Writing a scenario

```rust
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn my_scenario() {
    wipe().await;

    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;

    let alice_profile = alice.sign_up("alice@test.local").await;
    let bob_profile = bob.sign_up("bob@test.local").await;

    // Drive commands via helpers on TestClient, or use invoke_json directly
    // for commands without helpers.
    let group_id = alice.create_group("My Group").await;
    alice.invite(&group_id, &bob_profile.username).await;

    // Accept, poll MLS welcomes, then assert.
    let invite_id = bob.first_pending_invite().await.unwrap()["id"]
        .as_str().unwrap().to_string();
    bob.accept_invite(&invite_id).await;
    bob.poll().await;

    assert!(alice.group_member_ids(&group_id).await.contains(&bob_profile.id));

    drop(alice);
    drop(bob);
}
```

Rules of thumb:

- Every scenario starts with `wipe().await` — tests assume a clean remote.
- Always `#[serial]` — the wipe races otherwise.
- Always `flavor = "multi_thread"` — single-threaded tokio deadlocks because `spawn_blocking` needs worker threads.
- `drop(client)` at the end forces the borrow checker to keep the client alive through the final assertions; without it, a client may be dropped early in some builds, closing its local DB mid-assertion.

## libsql local DBs cannot go in pollis-core's `--lib` tests

libsql's local backend calls `sqlite3_config` on first use, which returns
`SQLITE_MISUSE` (21) once rusqlite/SQLCipher — what `LocalDb` uses — has already run
`sqlite3_initialize` in the same process. A lib test that opens a local libsql DB
therefore **passes under a filter and panics in the full suite**, depending only on
whether it shares its binary with a test that touched the local DB.

This shaped where `pollis-core`'s remote-query tests lived: in `tests/`, since an
integration binary gets its own process and never loads rusqlite.

**Since #987 the question does not arise for `pollis-core` at all** — it does not
depend on `libsql`, so no test of its can open a local libsql DB by accident, and
`tests/no_client_side_remote_reads.rs` fails the build if the dependency ever
returns. The remote-query tests moved to `pollis-delivery` with the queries
themselves (`tests/registered_devices.rs` is the #679 suite), and the constraint
still applies THERE — but harmlessly, because that crate never links rusqlite.

## `pollis-delivery` DB fixtures — use `common::TempDb` (#942)

Every DS integration test that needs a real database gets it from
`pollis-delivery/tests/common/mod.rs`:

```rust
mod common;

async fn fresh() -> common::TempDb {
    let db = common::TempDb::open("db.db").await;
    pollis_delivery::db::apply_schema::single_db(&db.conn().await.unwrap()).await.expect("schema");
    db
}
```

`TempDb` owns the database **and** the temp directory, and derefs to `Arc<Db>`, so
`db.conn()`, `Arc::clone(&db)` and `&db` where a `&Db` is wanted all work
unchanged. The one rule is to **hold it for the whole test** rather than let it
drop early — which binding it to a `let` already does. Where a fixture hands back
something that borrows the DB (a `Router`, a `Connection`), return the guard
alongside it so the caller keeps it alive.

Do **not** reach for `std::mem::forget(dir)`. Twenty-one fixtures used to, because
a `TempDir` deletes its directory on drop and dropping it at the end of the
builder pulled the ground out from under a database the test had not started using
yet. Leaking was the shortest fix and a permanent one: every test binary left a
directory in `/tmp` on every run, and nothing ever removed them. Ownership solves
the same problem without the leak. `pollis-delivery/tests/fixtures.rs` asserts the
directory really is removed on drop, so a regression to leaking fails a test rather
than quietly filling the disk.

## `pollis-delivery` over the remote hrana path (#2178, #2179)

`TempDb` is local libsql, which never reaches the hrana client code the DS runs
against Turso (`patches/libsql`'s `hrana/`). Two kinds of test cover that path:

- **Against the hrana double** (`tests/support/hrana_double.rs`, in CI):
  `conn_pool.rs`, `conn_pool_faults.rs`, `remote_round_trips.rs`. The double
  logs every request with the client socket it came on, streams its
  `/v3/cursor` answers like sqld, and can fail the next request with a status,
  so they count round trips (one read = one `/v3/cursor`), streams (did a
  request carry a baton) and sockets (`connections()`, `Served::peer`).
- **Against a real sqld** (`tests/remote_sqld.rs`, `#[ignore]`, not in CI):
  main and log on separate servers as in production, each behind a TCP proxy
  (`tests/support/sqld.rs`) that counts requests and sockets and can cut a
  connection after a request was applied but before its answer arrives. Run
  before merging any change to `patches/libsql`, the DS's SQL, or the schema:

  ```bash
  POLLIS_SQLD=~/.turso/sqld cargo test -p pollis-delivery --test remote_sqld -- --ignored --test-threads=1
  ```

  (`POLLIS_SQLD` defaults to `~/.turso/sqld`; any sqld 0.24.) Unlike Turso, sqld
  enforces foreign keys, so a fixture there must insert parents first.
- **The whole DS suite over sqld** (#2216, by hand, not in CI):

  ```bash
  POLLIS_DS_TESTS_OVER_SQLD=1 POLLIS_SQLD=$(command -v sqld) cargo test -p pollis-delivery -- --test-threads=4
  ```

  Every `common::TempDb` becomes a fresh sqld reached over hrana instead of a
  local file. Two things differ from the local path, both test-only. First, hrana
  refuses `PRAGMA busy_timeout`, so the tests that set one skip it when
  `TempDb::is_remote()` (the server serializes writers itself). Second, sqld
  enforces the foreign keys every deployment leaves off, and a per-connection
  `PRAGMA foreign_keys=OFF` does not survive over hrana (each autocommit
  statement gets a fresh stream). So this mode applies the schema without its
  `REFERENCES` clauses (`db::apply_schema::without_foreign_keys`). The production
  DS never applies the schema, and nothing outside this mode changes. Keep the
  thread count modest: every test starts its own sqld.

## Contract tests that fail at COMPILE time

Three of this repo's invariants are checked by code that must *fail to build*
rather than by an assertion, which makes them cheap and impossible to skip.

- **`pollis-api` `compile_fail` doctests (#875, #922).** A request body missing a
  field is `E0063`; a misspelled one is `E0560`; a response field the server does
  not send is `E0609`; answering an endpoint with another endpoint's body is
  `E0308`; posting an operator-only endpoint from `pollis-core` is `E0277`.
  Each has a matching *positive* doctest next to it — a `compile_fail` test whose
  code could never compile for an unrelated reason proves nothing.
- **`pollis-delivery`'s `ok_response` doctest (#922).** The same `E0308`, on the
  real server-side helper rather than a stand-in.
- **`pollis-core/tests/no_client_side_remote_writes.rs` (#910).** Not a compile
  failure, but the same spirit: it parses the remote table list out of
  `pollis-schema` and fails if any non-test code in `pollis-core` writes one.
  `CLAUDE.md`'s "never add a client-side remote INSERT/UPDATE/DELETE" had one
  live counter-example until #910; this is what keeps the count at zero.

## Measuring memory, not guessing (#915)

`pollis-core/tests/attachment_memory.rs` installs a counting `#[global_allocator]`
and asserts what caching costs: sealing a cache file allocates one chunk, reading a 1 MiB
range of a 64 MiB file allocates the range plus a chunk, and a first-view open allocates no
second copy of the object (#2164). It needs its
own process — which an integration test binary already is — so the allocator does
not perturb anything else.

Assertions are in multiples of the payload, never absolute bytes, so they keep
meaning something as constants change. The pre-#915 implementation allocated two
full payloads on the tight-buffer path and three on the real one; both are pinned.

## Performance guards (#875)

Four tests pin the SHAPE of hot paths rather than their wall clock, because a
statement count is identical on every machine and a timing is not. All four are
**guards, not proofs**: they cannot tell a fast path from a slow one, only that
the structure that made it slow has not come back.

| Guard | Where | What it forbids |
|---|---|---|
| `a_run_of_envelopes_loads_the_group_once` | `mls/tests.rs` | Reloading the whole MLS group per decrypted envelope (was 12 `mls_kv` SELECTs + 1 UPDATE per message; now 12 for the run). Also asserts the per-message secret-tree UPDATE is still there — that write IS forward secrecy. |
| `no_crate_builds_its_own_reqwest_client_outside_the_seam` | `pollis-relay/src/http.rs` | Any crate calling `reqwest::Client::new()`/`::builder()` outside the three sanctioned factories. A fresh client has an empty connection pool, so each call re-handshakes. |
| `no_lock_guard_in_a_scrutinee_spans_an_await` | `pollis-core/src/state.rs` | The edition-2021 footgun where a guard taken in an `if let`/`match` scrutinee stays alive for the whole body, so `.clone()` only *looks* like it released the lock. |
| `an_idle_catch_up_decodes_the_tree_four_times` | `flows/stored_group.rs` | Full `MlsGroup::load`s creeping back into the catch-up pass where the head read (#2158) answers: counted by `counters::tree_reads_all_threads` (one Tree read per full load). |
| `envelope_fetch_sql_tests` | `messages/ingest.rs` | The batched envelope fetch degenerating back to one query per conversation, and the per-conversation watermark correlation being lost. |

`MlsStore` counts its own statements under `test-harness`
(`signal::mls_storage::counters`). The counters are **thread-local**, not
process-global: `cargo test` runs tests concurrently in one process, so a global
counter would have every test's storage traffic bleeding into every other test's
measurement. That means a measured section must not contain an `.await` that can
hop threads — every MLS storage call site is a synchronous block, which is what
makes the numbers reproducible.

`measure_decrypt_statement_count` prints (rather than asserts) the before/after
figures behind the wiki's MLS numbers:

```bash
cargo test -p pollis-core --no-default-features --features test-harness \
  --lib measure_decrypt -- --nocapture
```

## HTTP/3 transport tests, benchmark and live checks (#2357)

The flows suite's in-process DS is plain `http://`, which never tries QUIC, so the HTTP/3 path is covered in `pollis-core/src/net/quic/tests.rs` against local servers from `net/quic/testing.rs`: an h3 server (quinn, 0-RTT on, logs whether each request arrived as early data and which key-exchange group each handshake used), an HTTPS server speaking HTTP/2 like the Cloudflare front door, a UDP proxy that delays (in order), drops or blackholes datagrams and counts QUIC 0-RTT packets on the wire, and a TCP proxy that charges the handshake, slow start and loss recovery TCP would (`tc netem` needs root; the model is in the module doc). They cover: the hybrid group offered first and negotiated (classical fallback too), reads riding 0-RTT and writes never (alone, and racing a read on one 0-RTT connection), `425 Too Early`, UDP blocked → TCP with the network remembered (and retried on another network), an in-flight request surviving a network switch with one handshake total (the reconnect budget), the relay overlay keeping everything on TCP, `Alt-Svc` on/off, and h3 bodies reading like TCP ones, including that dropping an unread body panics nothing (`body::PUMP_PANICS`; upstream h3-quinn 0.0.10 panicked there, which aborts a release build, hence `patches/h3-quinn`), and `Transport::execute`.s future staying a small box (inline it was 3 KB in every DS call.s future and overflowed a TUI test.s stack).

Two traps the suite hit: every test UDP socket binds the wildcard (a loopback-bound socket can share a port number with the client's wildcard-bound one on BSD and steal its packets), and the test h3 server waits for the ClientHello before building its h3 connection (a 0.5-RTT stream open before quinn applies the client's transport parameters waits forever).

By hand (`TMPDIR` on the external drive as usual):

```bash
cargo test -p pollis-core --release --lib net::quic::tests::bench -- --ignored --nocapture   # session replay, TCP vs HTTP/3, 5 network profiles (BENCH_RUNS=7)
cargo test -p pollis-core --release --lib net::quic::tests::live -- --ignored --nocapture    # dev DS: h3 + X25519MLKEM768 via /cdn-cgi/trace, UDP-blocked fallback, migration, latency
cargo test -p pollis-core --lib stale_connection -- --ignored --nocapture                    # a connection the server forgot: after a sleep, silently, and a merely slow server
```

Run the last one after any change to networking. It takes about 6 s and needs no account or network. It covers the launch stall where a phone woke, reused a connection the server had already dropped, and waited 30 s at the PIN screen.

## Extending the harness

- **Add a helper to `TestClient`** when a command is used from more than one scenario, so assertions stay readable.
- **Register new commands in `build_client_app`.** The `tauri::generate_handler![...]` macro call in `src-tauri/src/test_harness.rs` must include every command invoked by a test.
- **Add FK-safe wipes.** If you introduce a new table referenced by tests, add it to `wipe_remote` in the correct order (child tables before parent).

## The in-process Delivery Service — the REAL router (#918)

`spawn_in_process_delivery` (in `harness.rs`) boots **`pollis_delivery::
build_router_with_state`** — the production router, verbatim — on a loopback port,
against the harness's own libsql handles. Every DS call a flows test makes lands
on the shipped handler.

It did not always. The harness used to re-declare the route table and wrap all ~60
handlers itself, because its DB handle was a `pollis-core` `RemoteDb` and the DS
wanted a `pollis_delivery::db::Db`. #925 bridged the two with
`RemoteDb::shared_database()` + `Db::from_shared()` so both wrapped the SAME
libsql `Database`; #987 removed the bridge along with `RemoteDb` itself, and the
world now simply owns `Db` handles and hands them to the DS. Opening a second
`Builder::new_local` on one file is still NOT equivalent: two independent handles
do not share WAL writes promptly, and a test reading rows the DS "already wrote"
is exactly the ghost failure this suite exists to rule out.

`pollis-tui/tests/common` made the same move in #987, for a sharper reason: with
every client READ now a DS endpoint, a hand-rolled double would have had to grow
twenty more handlers whose only job was to agree with the originals. It mounts
`build_router_with_state` too, and ~900 lines of second implementation went.

The copy was not free while it lasted. It silently omitted ten routes:
`/v1/invite-links/redeem` 404'd under test while working in production, and
custom emoji (#848) had no integration coverage at all. Two tests keep the mirror
from coming back — `flows/ds_surface.rs::every_declared_endpoint_is_reachable`
and `pollis-delivery/tests/endpoint_coverage.rs::every_declared_endpoint_is_routed`
— both walking `pollis_api::ENDPOINTS`, the single table the client and both
routers are built from.

**Auth is ENFORCED** in the harness DS (`require_auth = true`), so the suite drives
the signed write path end to end. Per-IP rate limits are raised (every request in
the run comes from 127.0.0.1, which the production limits read as one abusive
client); `ratelimit.rs`'s own unit tests pin the real numbers and that limiter keys
are keyed hashes, never the IP. `pollis-delivery/tests/no_client_ip_exposure.rs`
reads the DS and Worker source plus both wrangler configs and fails if a client
IP could be logged, traced or recorded (see `overview.md` → Client IPs).
`tests/ip_shaped_device_names.rs` pins migration 000034's scrub and the DS's
write-time redaction of IP-shaped device names.

## Producing a lost message for real (#1312)

`pollis_core::commands::messages::test_hooks::corrupt_next_send()` (only in a
`test-harness` build) flips one bit of the next outgoing envelope's AEAD tag:
the header still parses and the DS still accepts it, but no recipient can open
it. `flows/lost_messages.rs` uses it, and a bare
`process_pending_commits_inner` call to strand a device, to assert each loss
shows as exactly one placeholder and that pre-join history and a device's own
control frames show none. On mobile, `pollis-tui/examples/lost_message_peer.rs`
uses the same hook against the dev DS for the Maestro flow
(`mobile/scripts/maestro-lost-message.sh`). Desktop rendering in both skins is
`e2e/lost-messages.spec.ts`.

The removal boundary (#1772) has its own four: a member that falls behind,
gets a message sealed one epoch above where it stopped, is removed and then
re-added by Welcome, into the same lineage or into a successor after a suite
migration. With the log kept for it, the message opens and the time out is
silent (`a_lagging_member_re_added_reads_…`,
`a_lagging_member_re_added_into_a_successor_reads_…`). With the log pruned or
the old lineage retired past it (`harness::prune_commits_below`,
`harness::retire_generations_below`), both unread messages show
(`a_re_add_over_a_pruned_log_shows_…`,
`a_re_add_into_a_successor_over_a_retired_lineage_shows_…`). The DS side is
`pollis-delivery/tests/retention.rs` (`a_removed_device_*`).

## Zero message loss (#1524)

A placeholder proves a loss is *visible*; the suites also prove there is none.

- **Every flow.** `TestClient`'s `Drop` (`harness::assert_no_unexpected_loss`)
  fails the test if the device's local DB holds any `undecryptable` row or the
  process logged any `[loss]` line since `wipe()` — the line catches a lost edit,
  which leaves no row. The pre-join pass (accepted loss 1) is not counted
  (`pollis_core::diag::loss_tap`, `test-harness` only). A test that loses a
  message on purpose calls `harness::expect_losses()` (the forced losses in
  `lost_messages.rs`, and the Tier-2 prune in `adversarial.rs`);
  `zero_loss::an_unexpected_loss_fails_the_test` proves the check bites.
- **One local DB per device.** Each `TestClient` gets its own data directory
  (`AppState::local_dir`, `test-harness` only). Before #1524 two devices of one
  account opened the same `pollis_{user_id}.db`, so a sibling device shared its
  twin's history and MLS store and could never lose a message on its own.
- **Message-path faults** (`DsFault`, below) and two more kill points:
  `Crash::AfterSeal` (sealed, not posted — the sender's ratchet already past it)
  and `Crash::AfterDecrypt` (a receiver's `process_message` spent the key, the row
  is not written). The latter sits in the replay's epoch hook, which has no error
  path, so it unwinds (`test_hooks::die`); tests run that ingest in a
  `tokio::spawn` and expect a panic. It found a real loss: the spent key was
  persisted while the row was not, and the next pass hit `SecretReuse`. Each
  envelope's decrypt and row now share one savepoint (`ingest::OneEnvelope`).
- **`flows/batched_ingest.rs`** (#2174): the chunked store's failure path.
  `test_hooks::end_ingest_transaction(user, RunSite, TxnEnd, skip, times)` ends a
  chunk's transaction under it (inside an envelope, between two, or at `COMMIT`)
  the way SQLite does on a full disk (`end_ingest_transaction_at` arms several
  sites at once); `set_ingest_chunk` shrinks the chunk so a
  short test crosses boundaries. The tests cover a re-run mid-chunk, a failed DM
  commit (one delivered receipt each), an epoch that cannot store (it holds: no
  merge, no cursor move), a failure at epoch N with the commit to N+1 waiting, a
  real `SQLITE_FULL` (`PRAGMA max_page_count`), a kill mid-chunk (autocommit
  afterwards, the next write survives a relaunch), and a failing pre-merge sweep
  (the won commit stays staged), then a rotation, a reconcile and a migration; and
  a fault lasting through the sweep and the next replay (the held pass keeps the
  won commit staged: adopted afterwards, no external join); and a hold on a pass
  that skips its commit fetch (#2160), whose carried cursor never passes the held
  envelopes.
- **`flows/round_trips.rs`** (#2160): a steady receive and open read once (no Welcome drain,
  no commit read, no cursor post) and owe their cursor, which the next read carries and which
  survives a lock; a Welcome pending for a just-added device is drained before its first seal;
  removed, re-added, then send; a blocked DM is never sealed or posted, either side; only a
  text that names someone reads the roster; an older DS (`harness::DsPredates2160`, which strips
  the new answer fields) gets the full path; the retention report goes out only when it moves
  and again after an unlock.
- **`flows/zero_loss.rs`**: each fault and kill point, then
  `zero_loss_soak_multi_device_multi_channel` — two users, three devices (one
  account on a desktop and a phone that is away for long stretches and catches up
  in bursts), three channels in one group, sends / edits / reactions /
  self-updates / drains with the faults and sender kills armed at random; every
  device must end with every message once, at its final text, every reaction,
  and no placeholder. 240 ops by default (~8 s);
  `POLLIS_ZERO_LOSS_SOAK_OPS` lengthens it, `POLLIS_ZERO_LOSS_SOAK_SEED` replays
  the printed seed. `cross_channel_ingest::the_senders_own_phone_catches_up_through_a_faulty_resume`
  is the 2026-10-27 shape on the sender's own sibling device through a faulty resume.
- **Desktop UI** (`e2e/lib/zero-loss.ts`): every Playwright spec imports `test`
  from there; an automatic fixture fails a test whose page ends showing a
  `[data-undecryptable]` row unless it called `expectLosses()`. The mock IPC runs
  no MLS, so this only stops a spec rendering a loss it did not mean to.
- **Mobile** (`mobile/.maestro/subflows/assert-no-loss.yaml`): no
  `text-undecryptable-*` row on screen, at the end of `messaging`, `dms` and
  `long-history`.

## Killing a send part-way (#1335)

`test_hooks::crash_next_send(Crash::AfterEnqueue | Crash::AfterPost)` (only in a
`test-harness` build) ends the next send at that point WITHOUT marking anything
— exactly what a dead process leaves behind: after the outbox row is written but
before any network work, or after the DS took the envelope but before this
device recorded it. `flows/outbox.rs` uses it with `lock` + `unlock` as the
restart to prove a message the user saw accepted is delivered after the next
unlock (a thread reply included; an attachment send killed BEFORE its upload,
through the flows world's in-process R2). The flows world has an in-process R2
(`flows/fake_r2.rs`, #2109; it replaced the `stub_attachment_uploads` hook): the DS's broker and
the clients point at it, it honours the shared-object PUT's `If-None-Match: *`
and `x-amz-checksum-sha256`, and `wipe()` empties it, so attachments run their
real presign / PUT / register / GET path (`flows/attachment_dedup.rs`), that a re-post after a landed envelope is answered as a
replay and arrives exactly once with the sender's `sent_at` matching the
recipient's, that a failed send is kept as `failed` until Retry delivers it or
Discard removes it, that Discarding a send that reached the DS withdraws it from
the recipient too, that an overlapping drain is coalesced into a rerun rather
than overlapping or being dropped (`test_hooks::delivery_attempts`, the
`EnvelopeBeforePost` rendezvous), that a non-member's send is `rejected` and
left alone by the drain while an explicit Retry still tries, that a sealed
`rejected` message whose sender was removed can still be discarded, and that a
message queued offline lands with the time it went out.
Unit coverage: `commands::messages::outbox::tests` (the row and its attachment
bytes are stored before anything else, idempotent per id, never demoted once
delivered, drained oldest first, the finished envelope matches the renderers',
bytes are stored before the row and read back one at a time, orphan bytes are
swept, permanent vs transient refusals, a remote
delete settles an unsent row, discard knows whether a row was sealed),
`db::local::tests::send_state_admits_only_unsent_real_messages` /
`eviction_spares_unsent_messages`, and the DS's `epoch_gate_tests`
(`a_replayed_envelope_is_success_and_stores_nothing_new`,
`a_replay_is_bound_to_its_conversation_and_its_author`,
`a_replay_settles_even_after_the_author_was_removed`,
`a_retry_waits_for_the_first_post_to_settle`). The
renderer halves are `frontend/tests/pending-messages.test.ts` and
`mobile/tests/pending-messages.test.ts`; the UI is `e2e/outbox.spec.ts` (desktop)
and `mobile/.maestro/flows/outbox.yaml` (mobile: a real `stopApp` mid-send, and
on Android an airplane-mode send that fails and is retried). Rapid sends
(#1636): the core invariant is in `flows/outbox.rs` (a concurrent burst is
delivered once each in stored order; a burst killed mid-delivery is all stored
before any post, never has two messages out at once, and after a restart is
delivered once each, in order; a failed message does not block the next) and
`commands::messages::outbox::tests`. `mobile/tests/rapid-send.test.ts` pins
that the composer never waits. `e2e/rapid-send.spec.ts` holds the first
`send_message` in flight and checks a burst is shown at once, reaches the core
at once in order, is delivered once each, and fails per message. On mobile
the proof is `mobile/scripts/maestro-rapid-send.sh` (Android emulator booted
through `mobile/scripts/slow-proxy.py`, which slows the network on demand):
setup, a burst on a slowed network, delivery, a second burst killed and
relaunched while slowed, delivery. The shared burst subflow asserts message 1
is still "sending" (the row's spoken label) before Send is tapped for message
2, so the run fails instead of passing when the race was not reproduced. It
failed at that second send on the pre-#1636 build and passed on the fix.
`.maestro/flows/rapid-send.yaml` is the iOS path, the same steps on the same
proxy (#2220): `maestro-run.sh` routes the simulator through it with
`HTTPS_PROXY` in the simulator's launchd environment (the `slow-network` tag),
plus `POLLIS_HTTP3=0`, because HTTP/3 is UDP and would go past the proxy,
and the flow slows and restores it itself (`.maestro/scripts/slow-network.js`).
A fresh group's first send is no longer slow enough to hold the race.
One draft, one send (#2099): the core half is
`one_message_id_handed_over_concurrently_is_delivered_once` in `flows/outbox.rs`
(one id handed to two sends, a Retry and a drain at once: one envelope, one
row each side). The composer half: `e2e/composer-double-submit.spec.ts` (Enter,
Enter and a click in one task send once; a double click sends once; an input
method's Enter never sends; the pre-fix build sent three times),
`mobile/tests/composer-submit.test.ts` (the gate in `mobile/lib/composerSubmit.ts`)
and `mobile/.maestro/flows/composer-double-send.yaml` (a double tap on Send, one
row, empty composer).

### Killing an edit part-way (#1555)

`Crash::EditAfterEnqueue` ends an edit with it stored in the edit outbox and
nothing posted — where, before #1555, the sender's row had already changed —
and `Crash::EditAfterPost` ends it after the DS took the envelope and before the
device recorded that. `flows/zero_loss.rs`
(`an_editor_killed_between_storing_and_posting_converges`,
`an_editor_killed_after_the_post_converges_without_a_fork`,
`an_edit_that_times_out_unlanded_is_delivered_by_the_drain`) asserts that the
other members keep the original until the post lands, the editor's read shows
the edit with `edit_state`, and after `lock` + `unlock` and a drain every
member's copy matches with nothing left pending. The soak arms all three kill
points at random and requires, at the end, the final text and no `edit_state`
on every device. Unit coverage: `commands::messages::edit_outbox::tests`; the
desktop UI: `e2e/outbox.spec.ts` (an edit that cannot go is labelled, then
delivered by the `online` drain).

## The `DsFault` seam — injecting DS-side faults

`/v1/commits` is the ONE path the harness serves itself, mounted on an outer
router whose `fallback_service` is the real one — so the override is an
*addition*, not a re-declaration, and every other endpoint (today's and
tomorrow's) reaches production code with no edit to the harness. That seam is the
only place a fault can be injected *without* touching production code:
the client's `SubmitResult` is lossy (it discards the DS's `Rejected` detail) and
`http_submit` is hardwired, so there is no client-side network seam to mock. All
faults therefore live **DS/harness-side**, and the real client code path runs
untouched against a DS that behaves exactly like prod plus one perturbation.

`harness::DsFault` is a **one-shot, atomically-consumed** fault menu (a
`Mutex<Option<DsFault>>`, `NEXT_DS_FAULT`). Arm it with `arm_ds_fault(fault)`
immediately before the operation whose commit submit you want to perturb; it
fires exactly once and disarms, so it is safe even though every `#[serial]` test
shares the single in-process DS. Assert it fired with `!ds_fault_armed()`.

| Fault | What the DS does | Client must |
|---|---|---|
| `DropResponse` | commit + GroupInfo + Welcomes **land**, then the success response is turned into a 500 (the #411 shape) | adopt its own canonical commit (`our_commit_is_canonical`), not wedge |
| `Fail500PostWrite` | same as above — persists, then 500s | adopt (generalized #411, e.g. on a *removal* commit) |
| `Fail500PreWrite` | returns 500 **without persisting** — the clean, retryable failure | roll the staged commit back cleanly; never adopt a phantom epoch |
| `DropWelcome` | commit + GroupInfo land, but the add's Welcomes are **never persisted** (cleared off the body before `submit_commit`) | recover the new member via external-join |
| `SendLandsThenTimesOut` | a message send or edit **lands**, then the client gets a 504 | a send retries in place (#2055) and its re-post is a replay, never reading `failed`; an edit is marked failed and the drain's re-post is the replay; everyone holds it once |
| `SendTimesOutUnlanded` | a send or edit gets a 504 and nothing is stored | a send's in-place retry (#2055), an edit's drain, delivers it, re-sealed if the epoch moved |
| `CatchUpTimesOutMidway` | the commit fetch after a catch-up's envelope list gets a 504 | keep what it decrypted; the next pass finishes |
| `WatermarkTimesOut` | the cursor report after a catch-up gets a 504 and is not stored | re-fetched envelopes are never counted as losses |

The four message-path faults are applied by the `inject_message_fault` middleware
in front of the real handlers (a 504 stands in for a timeout: the client sets no
request timeout of its own). `DsFault::MESSAGE_PATH` lists them for random drivers.

The gap-creating fault is **not** a `DsFault` variant. A live submit-path deletion
of the *head* commit row only lowers the head (the next committer refills it), so
it never leaves a durable interior gap. Instead, `harness::drop_commit_row(conv,
epoch)` deletes one interior row **post-hoc** on the LOG DB (the handle the DS
itself writes through) after higher epochs have already been appended — the
`… N-1, [gap], N+1 …` shape that trips `process_pending_commits`'s append-only-log
gap detector. It asserts loudly that exactly one row was removed. `conv` is the
**MLS group id** — for a group channel that is the `group_id`, not the channel id
(`process_pending_commits` resolves channel→group). `harness::ds_head_epoch(conv)`
reads `MAX(epoch)+1` from the log via `pollis_delivery::commit::head_epoch` for
convergence assertions.

**Production `pollis-delivery` semantics are never modified** by any of this — the
faults are pure harness-layer perturbations (`delivery_submit` consumes them; the
gap helper writes directly to the shared LOG handle).

## The concurrent launch sweep (`flows/concurrent_sweep.rs`, #2161)

The sweep catches up to 8 conversations up at once. The tests pin what the serial loop gave for free: with ten conversations exactly eight replays are in flight together (parked at `Point::ReplayStarted`) and the command does not return while one is still parked (fails on the serial sweep); the migration (2) and self-update (3) budgets are spent exactly across two sweeps; only the trees whose roster rows were dropped are reconciled; a re-add Welcome that lands while the sweep is replaying its group waits behind that replay and loses nothing; a Welcome for a group the sweep is joining by external commit (branch stored, unconfirmed, so it replays nothing) waits on the group's MLS lock and nothing else (fails with that lock removed from the drain's apply); catch-ups that end together each owe a Welcome poll but fetch once (fails without `AppState::owed_welcome_drain`); and two groups re-joined while the sweep and two membership wakes run together finish under a timeout (no lock cycle). `flows/sweep_bench.rs` is the bench (`--ignored`): `DsLatency::set(ms)` in the harness delays every DS request and reports the serial depth, and a probe measures the longest `local_db` wait during the sweep.

## The adversarial recovery suite (`flows/adversarial.rs`)

These scenarios follow the backend-core doctrine: each tries to *create* an
invalid / lossy state and proves the group either refuses it or converges out of
it (never happy-path replay). Convergence is asserted through the real command
pipeline — a fork, wedge, or squatted duplicate leaf fails the decrypt checks.

- **`fail500_post_write_commit_is_adopted_not_wedged`** — generalized #411 on a
  **removal** commit. `Fail500PostWrite` makes the DS persist alice's carol-removal
  + GroupInfo then 500; alice must observe her commit is canonical and adopt it.
  Proves: fault fires once; roster converged (carol gone, alice+bob remain);
  alice not wedged (bob decrypts her post-adopt message); evicted carol can't read it.
- **`fail500_pre_write_persists_nothing_and_does_not_wedge`** — the contrast case.
  A pre-write 500 must persist nothing, so the commit-log head is **unchanged**
  and alice rolls back cleanly (no phantom epoch): she still round-trips with bob
  at her real epoch. This is the "pre-write ≠ lost-response" distinction.
- **`epoch_gap_recovers_via_external_join`** (#430-P2 / F1, and the #4
  strand-through-rebuild repro) — bob is offline while
  the group churns through several epochs, then one interior commit row is dropped
  (`drop_commit_row`). On return bob retains the message at his join epoch AND the
  one sealed at a mid-replay epoch he only reaches by applying a commit (both
  decrypted by the interleave hook *before* the gap — #440/#441 on the recovery
  seam; this absorbed the former `continuous_member_keeps_mid_replay_message_through_rebuild`,
  which ran the identical sequence), trips the gap detector,
  forgets his stale group, and external-joins onto the head; he then decrypts
  post-recovery traffic and the group agrees on the head epoch. **Accepted loss
  (documented, not fought):** messages sealed at the epochs the gap forces bob to
  jump over are unrecoverable for bob — that is the injected F1 gap's direct
  consequence, and exactly what the I1 DB triggers exist to prevent upstream. The
  test proves the client *recovers*, not that the gap is lossless.
- **`dropped_welcome_recovers_via_external_join`** (F5) — bob's add commit +
  GroupInfo land but `DropWelcome` strips his Welcome. With no Welcome to drain,
  bob's catch-up finds no local group and external-joins from GroupInfo, creating a
  *second* leaf; the staying member must prune the duplicate. Proves both-direction
  decrypt (a fork would break one) and a roster listing bob exactly once. The
  GroupInfo-**and**-Welcome-both-dropped case is accepted as unrecoverable and is
  not attempted here.
- **`eviction_then_readd_has_provable_blackout`** — bob reads a pre-removal
  message (cached locally), is removed while offline, and two messages are sent
  while he is out; he is then re-added (`apply_welcome` deletes his stale group and
  rejoins him at the new epoch). He decrypts the cached pre-removal message and
  post-re-add traffic but **provably cannot** decrypt the two evicted-window
  messages (sealed at epochs he was not a member of). Note bob stays passive during
  the blackout — a merely-*removed* (non-revoked) device that processed its removal
  would external-join back in; keeping bob offline is what makes the blackout real.
- **`revoked_device_locked_out_of_every_recovery_path`** — bob's `user_device` row
  is tombstoned (`revoked_at`) and he is removed, then he drives **every** client
  recovery entry point (`process_pending_commits`, `get_channel_messages`). The
  `local_device_registered` gate keeps him out of external-join; the load-bearing
  checks are the *observable* lockout (he can't decrypt any post-removal message,
  and is absent from the roster) plus the group staying live for carol — a silent
  gate no-op is never accepted as a pass, and a wedge would fail carol's check.
  **Scope note:** it revokes *and* removes, so the leaf is pruned by the explicit
  `remove_member` — it proves recovery paths stay shut, not that revocation itself
  prunes anything. That is its sibling below.
- **`revoking_one_device_prunes_its_leaf_with_no_roster_change`** (#679) — the
  no-roster-change half. Bob is asserted to be a genuinely decrypting member first,
  then his `user_device` row is tombstoned with **no `remove_member`** — that single
  omission is the whole test, since any roster change prunes the leaf by removal and
  never exercises revocation. Alice sweeps (the reconcile backstop, whose
  `local_tree_has_stale_leaf` pre-check and `desired` set both read
  `registered_devices`), and bob must stop decrypting while carol, untouched, still
  can. A final check asserts bob is **still a roster member**, so the eviction was
  device-scoped rather than a removal in disguise. Uses three distinct users on
  purpose — see the shared-local-state warning under `TestClient`.
- **`cross_channel_sibling_message_is_not_stranded`** — regression for the
  cross-channel epoch strand. Carol is a continuous member of a group with two text
  channels A and B. Alice sends `mB0` on B (carol hasn't fetched B), then adds bob
  (a commit advancing the *shared* MLS group). Carol opens A first — a per-channel
  catch-up would advance the shared group past `mB0`'s epoch and drop it
  (`max_past_epochs = 0`). The group-level `catch_up_mls_group_interleaved` instead
  catches up **every** sibling channel when A is opened, so `mB0` is decrypted at its
  epoch and visible when carol later opens B. Proves the group-level catch-up closes
  the strand that a bare per-channel/commit-only replay leaves open.
- **`committer_does_not_strand_inbound_message`** — regression for the *committer
  strand* (#440), the commit-INITIATION variant. Carol sends `m0` while alice (a
  member) hasn't fetched it, then alice adds bob. Advancing her own epoch by merging
  the add commit would discard `m0`'s keys (`max_past_epochs = 0`) before she ingests
  it. The fix makes the pre-op paths (send / edit / invite / remove) run the
  interleaved ingesting catch-up **before** advancing their own epoch, so alice
  decrypts `m0` before the add. Proves the group-level catch-up (fetch/sweep/realtime)
  and the pre-op ingest (commit-initiation) together leave no path that strands a
  current member's in-window message.

## The model-based proptest fuzz layer (`flows/model.rs`)

Where `adversarial.rs` proves *hand-picked* recovery orderings, `model.rs` is the
"beyond reasonable doubt" complement: it **generates random op/fault/offline
sequences**, forces the group to converge, and asserts the bulletproof-membership
invariant for *every* generated sequence. It is model-based (not blind fuzzing)
because it maintains a plain-Rust **shadow oracle** alongside execution and checks
reality against it.

### The shadow oracle

Over a fixed pool of 4 pre-signed-up clients (`alice` = the owner/committer, plus
`bob`/`carol`/`dave`) and one group channel, it tracks:

- the **current membership set**, and each current member's **continuous-stint
  join clock** (`joined_at`), and
- for every Send, `(body, membership_snapshot, sent_at_clock)`.

After convergence it asserts, for each actor `X` and message `M(snapshot S,
clock t_M)`:

1. **Positive delivery** — if `X` is a current member AND has been a member
   *continuously* since `M` (its stint's join clock ≤ `t_M`), `X` MUST decrypt `M`.
2. **Negative / forward secrecy** — `X ∉ S` ⟹ `X` must NOT decrypt `M`. This
   encodes *exactly* the two accepted losses (before-join; sent-while-removed) and
   nothing weaker.
3. **No wedge** — every current member decrypts a final alice-authored probe
   (per-client proof they all reached the head; stronger than reading the
   server-side `ds_head_epoch` integer, which is also sanity-checked).
4. **Roster consistency** — every current member's `group_member_ids` equals the
   shadow model's current set.

Deliberately **not** asserted (to be neither too strong nor too weak): a removed
member's *cached* history (`X ∈ S` but not current), and messages sent during a
stint `X` was later removed-and-re-added from (`X ∈ S` but current join clock >
`t_M`) — removal forgets MLS state and re-add gives a fresh leaf, so an unfetched
pre-removal message is cryptographically gone and there is no key backup
(Megolm-style backup is forbidden). The *cached* flip side is covered
deterministically by `eviction_then_readd_has_provable_blackout`.

### Ops → real commands (no invented seams)

Each op maps to a method already used by the green suite; there is no
rotate/self-update op because the MODEL has no such op — `self_update` itself does exist (`pollis-core/src/commands/mls/self_update.rs`, #666); the gap is in the fuzzer model, not the codebase. Ops that
are ill-formed against the shadow model (Send from a non-member, Remove of an
absent actor, Add of a present one) are **skipped in execution and not recorded**.

| Op | Backing command(s) |
|---|---|
| `Add(t)` | `join_member`: `send_group_invite` → `accept_group_invite` → `poll_mls_welcomes` → `process_pending_commits` |
| `Remove(t)` | `remove_member_from_group` + committer `process_pending_commits` |
| `Send(a)` | sender syncs (`poll_mls_welcomes` + `process_pending_commits`), then `send_message` |
| `Sync(a)` | `poll_mls_welcomes` + `process_pending_commits` + `get_channel_messages` (models "come back online") |
| `Fault(v)` | `arm_ds_fault` before the next commit-producing op |

`process_pending_commits` and `get_channel_messages` both route through the
group-level `catch_up_mls_group_interleaved`, so a returning member decrypts every
message sealed at an epoch it advances past — not a bare commit-only replay. This
is what makes the "member continuous since `M` was sent must decrypt `M`" assertion
pass under offline-churn: without the interleave, `process_pending_commits` would
jump the shared group to head and strand `M` (`max_past_epochs = 0`).

The alice-committer ops (`Add`/`Remove`) also strand `M` on the **commit-initiation**
side if alice commits while holding an un-ingested inbound `M` at the current epoch
(the committer strand, #440): `send_group_invite` / `remove_member_from_group` run
the interleaved catch-up **before** entering `reconcile_group_mls_impl` (which holds
the `mls_group_lock` for its whole body — so the catch-up is hoisted above the lock
to avoid a re-entrant deadlock), and `send_message` swaps its commit-only catch-up
for the interleaved one. This is why the fuzzer, which previously surfaced this class
and was `#[ignore]`d, is now re-enabled and green.

The fuzzer's fault set is the three **landing** faults — `Fail500PostWrite`,
`DropResponse`, `DropWelcome` — all of which leave the commit durable and drive the
client through a recovery path (adopt-own-canonical / external-join / duplicate-leaf
prune) while the command still returns `Ok`, so the shadow model applies the
membership change normally. `Fail500PreWrite` (clean no-op rollback, surfaces a
client error) and the `drop_commit_row` interior gap are left to their deterministic
scenarios (`fail500_pre_write_persists_nothing_and_does_not_wedge`,
`epoch_gap_recovers_via_external_join`).

### The hard parts (how they're handled)

- **Async/proptest bridge** — proptest closures are sync; the harness is async.
  One process-wide multi-thread `tokio::runtime::Runtime` `block_on`s the case body
  inside the closure. The whole test is `#[serial]` (shared `WORLD` / in-process DS
  / `NEXT_DS_FAULT`); every case starts with `wipe()` + `clear_ds_fault()` so cases
  can't bleed. `clear_ds_fault()` is a harness helper added for exactly this.
- **Determinism / shrinking** — MLS key generation uses the OS RNG and is **not
  seedable** from the harness, so replays aren't bitwise-identical and shrinking is
  best-effort (we do **not** claim deterministic shrinking). Failure persistence is
  disabled (`failure_persistence = None`) so no misleading "regression" seed is
  written; every failure message embeds the full **op sequence**, which is the repro
  of record.
- **CI time budget** — each case spins real MLS crypto + a real DS, so CI runs a
  **modest** count (`DEFAULT_CASES = 32`, sequences of 4–12 ops, 4 actors) — a couple
  of minutes. This is documented, not silent under-coverage. Deep fuzzing is a local
  soak: `PROPTEST_CASES=2000 cargo test --features test-harness --test flows model`.
- **The oracle must read like production** — the delivery assertions fetch each
  member's view through the same paginated `get_channel_messages` the app uses,
  and the harness pages through the **full** history (`fetch_channel_messages`
  follows `next_cursor` to the end). A single-page read looks correct until a
  run sends more than one page (50) of messages, then falsely reports the
  *oldest* messages as lost for a member who has been present since the start —
  they're simply below the first page. That artifact burned real time as a
  suspected production loss bug (#442) before being traced to the oracle.

### The marathon soak (`model_marathon_convergence`)

One long randomized sequence instead of many short ones — the shape that
surfaces slow-burn divergence (deep epoch churn, long offline stints, fault
pile-ups) that 4–12-op cases can't reach. It is `#[ignore]`d (multi-minute);
run it explicitly:

```bash
MARATHON_OPS=500 MARATHON_ACTORS=8 cargo test --features test-harness \
  --test flows -- --ignored --nocapture model_marathon_convergence
```

Knobs: `MARATHON_OPS` (default 300), `MARATHON_ACTORS` (default 6). Composes
with the headless build above, so the soak runs on any headless Linux box.
MLS keygen uses the OS RNG and is not seedable — on failure the printed **op
sequence** is the repro of record, not a proptest seed.

**In CI, on demand (#452 M3, #2022).** The `marathon` job of
`.github/workflows/mls-flows.yml` runs the soak on `workflow_dispatch`
(`marathon_ops` / `marathon_actors` inputs; 500/8 is the size the old nightly
used). On failure it distils the failing op sequence out of the teed log into
`marathon-failing-op-sequence.txt` and uploads it as an artifact — the op sequence
being the only repro of record for a non-seedable run. A failure raised outside
`run_case` (the zero-loss check on client drop) prints no `op sequence` line, so
the step falls back to proptest's `minimal failing input` block, the same Op
vector. It ran nightly from `mls-tests.yml` (with `mls-nightly-triage.yml`
filing red runs) until #2022 made automatic CI unit and smoke checks only.

## Vault media soak (#1491)

An **ad-hoc** suite, never part of a CI test run, that uses the Vault's media
mode as a file store and proves, file by file, that each one is encrypted
everywhere it goes except while it is being viewed, comes back byte-identical,
and is really gone after a delete. `src-tauri/tests/vault_soak.rs` (+
`tests/vault_soak/`), behind its own `vault-soak` feature (so no ordinary
`cargo test` even compiles it) and `#[ignore]`.

```bash
scripts/vault-soak.sh            # local: in-process DS + SeaweedFS in docker
scripts/vault-soak.sh dev        # api-dev + dev R2 (secrets from .env.development)
POLLIS_SOAK_SIZES=1M,50M,600M,2G scripts/vault-soak.sh
```

Or Actions → **Vault soak** (`.github/workflows/vault-soak.yml`,
`workflow_dispatch` only, inputs target / count / min_size / max_size; the
report is the run's artifact; the dev job reads Doppler through the
`delivery-dev` environment). Knobs (all env, documented at the top of the
script): `POLLIS_SOAK_COUNT` (default 20 local, 4 dev), `POLLIS_SOAK_MIN_SIZE`
/ `POLLIS_SOAK_MAX_SIZE` (1M / 2G local, 256K / 8M dev; sizes log-spaced
between them), `POLLIS_SOAK_SIZES` (explicit list), `POLLIS_SOAK_MEDIA_DIR`
(real files; default: the repo's README images and a WAV, plus a generated
H.264 clip and JPEG when `ffmpeg` is installed), `POLLIS_SOAK_SEED`,
`POLLIS_SOAK_KEEP=1`. The report lands at `<workdir>/report.md` (default
`target/vault-soak/<timestamp>-<target>/`): per file the size, upload / view /
save / delete timings, throughput and every proof with its evidence, then the
global proofs. The script builds our own crates at opt-level 2 (the AES-GCM
generics are instantiated in pollis-core, so an opt-level-0 build runs them an
order of magnitude slower than shipped code); `POLLIS_SOAK_OPT=0` skips that.

**The two worlds.** *Local*: the real DS router in-process (auth on), its R2
broker pointed at SeaweedFS (Apache-2.0; MinIO deliberately avoided) with
throwaway credentials, and the client reaching both through **recording
reverse proxies** (`tap.rs`) — every request and response body on the DS and
object-storage hops is inspected. The S3 tap keeps the `Host` header the URL
was signed for. *Dev*: api-dev through a local DS tap; R2 is reached directly
(its TLS endpoint is the origin the DS signs for, so that hop has no tap and
the at-rest object stands in for the PUT body); DS rows are read from dev
Turso when `TURSO_URL` / `TURSO_TOKEN` are set, and both throwaway accounts are
deleted at the end. The script refuses the production DS.

**Needles.** Each corpus file contributes plaintext windows (prefix, suffix,
six interior 64-byte samples — walked forward to a distinctive window in
low-entropy media), its filename (which carries a random token), and its
plaintext SHA-256 (hex and raw — the digest lives only inside the encrypted
entry). Secrets are added in raw, hex, HEX, base64 and base64url: the account
identity key seed, the Vault file root, the device's local-DB key, and each
file's AES key and nonce (`commands::vault::test_hooks::vault_file_secrets`,
test-harness only). One Aho–Corasick automaton searches every hop for all of
them.

| Proof | How |
|---|---|
| **in transit** | the S3 PUT body: needle-free, high entropy, no file magic, sealed length, byte-identical to the stored object; every S3 GET response likewise; every DS request/response body re-scanned at the end with every needle, including keys learned after the request went out |
| **at rest (storage)** | the raw object fetched with the bucket's own credentials (an operator's view): needle-free, entropy above the random-data floor, no magic, ≠ plaintext digest; it opens with the real file key and the plaintext digest matches, while HKDF of the file id, a convergent HKDF(sha256(plaintext)) key and a random key are all refused; an exact duplicate shares neither file id nor ciphertext (#1382); Shared objects (#2109) are proved by the flows until #2112 switches the DS to v2 uploads and moves this soak to them |
| **DS rows** | `attachment_object` holds the random file id (≠ any digest of the content) and the object key only; `vault_attachment_ref` and `vault_message` exist; every cell needle-free; after deletion a full scan of every table in both DS databases (local) |
| **local cache / DB** | the media-cache entry is ciphertext that opens with the device DB key and not a wrong one; the whole app data dir (SQLCipher DB, WAL, cache, `accounts.json`, logs) is needle-free; the DB has no plaintext header, a wrong key cannot open it, and the right key finds every entry — so "no needle on disk" is not vacuous |
| **transient plaintext** | the loopback view returns the plaintext with `Cache-Control: no-store`; the system temp dir holds no new decrypted copy; locking turns every loopback URL into 403; the next unlock empties the cache; ending the session (logout, or account deletion on dev) leaves the user's cache dir empty — a stored, viewed sentinel proves it had something to wipe |
| **round trip** | `save_media_to_path` (download, decrypt, verify, write) and SHA-256 of the saved file |
| **delete** | operator GET → 404; `attachment_object`, `vault_attachment_ref`, `vault_message` rows gone; the cache entry gone; the owner's own `download_media` fails; the entry is gone after a re-sync; a brand-new device and account minting its own presigned GET gets 404 |

**Over-cap files are part of the run.** A Vault file is at most
`R2_MEDIA_MAX_BYTES` (104 MiB; the DS refuses to sign a larger PUT) and is
sealed and fetched whole in memory (4 MiB AEAD chunks, but no streaming), so
anything larger cannot be stored. Sizes above the cap stay in the corpus on
purpose: the soak proves each is refused in milliseconds with no request on
either tap. The per-file cache cap equals the upload cap since #2166, so every
file a Vault upload can make is viewed through the cache.

**What the first run found** (fixed in the same PR): deleting a Vault entry
released its DS references but nothing ever collected the files — the object
and its `attachment_object` row stayed in storage for the life of the account
(and an edit that dropped a file did the same). `delete_vault_message` /
`edit_vault_message` now collect them (see `commands.md` → vault). And
`upload_media` read the whole file before applying the size cap, so picking a
2 GB video buffered 2 GB to be told no; it now refuses from the file's
metadata.

### Mobile

Mobile's transient plaintext lives in JS, not core: `get_media_path` decrypts a
viewed Vault file to `<cacheDirectory>/pollis-media/<file id>` (plus a named
copy under `pollis-media/named/` for the viewer) and `mobile/lib/media/cache.ts`
unlinks the named copy on its last release; the base file is kept among the 32
most recently released until the app is locked or goes to the background
(`media-server.md` → "Mobile: no loopback server"). The core soak cannot reach
that, so it is a manual check: run `mobile/.maestro/manual/vault-transient-media.yaml` (outside
`flows/`, so never part of `maestro-run.sh all`) against a Release build, send
the app to the background (or lock it), then list the directory — it must be
empty:

```bash
# iOS simulator
ls "$(xcrun simctl get_app_container booted com.pollis.ios data)/Library/Caches/pollis-media"
# Android emulator (google_apis image; `adb root` is refused on Play images)
adb root && adb shell ls /data/data/com.pollis.mobile/cache/pollis-media
```

Run the same listing while the viewer is still open to see the check has
teeth (the decrypted file and its named copy are there).

## Machine-checked proofs (Kani, #452)

Beyond the tests, the **pure** correctness cores of the MLS/DS state machine are
proven exhaustively with the [Kani](https://model-checking.github.io/kani/)
model checker (CBMC backend). Each proof is lifted to a side-effect-free function
(no `Vec`/`String` on the hot path, no async, no DB) so CBMC reasons over the whole
input space, and each is **paired with a deliberately-broken mutant** harness
(`#[kani::should_panic]`) that Kani must refute — a proof that never fails is
worthless, so the mutant guarantees the property has teeth. Proven functions:

| Property | Function | File |
|---|---|---|
| **Watermark advance** never skips an un-handled envelope; is monotone (P2) and live (P3) | `advance_to` / `EnvelopeKind` | `messages/watermark.rs` |
| **Gap classification** never applies a commit across a gap (a missing bridging commit while a higher epoch is present → recover, never replay) | `classify` | `mls/invariants.rs` |
| **Own-commit resolution** — adopt IFF the log's bytes at this epoch are byte-for-byte ours (no phantom epoch/fork; never discard a landed own commit → no wedge); the #411 core | adopt/rollback decision | `mls/invariants.rs` |
| **Revoked/removed-device gate** — the only input that admits an external-join rebuild is `(registered ∧ member)`; a revoked or removed device can never climb back (fuzzer-finding #2) | `may_rejoin` conjunction | `mls/invariants.rs` |
| **DS head arithmetic + accept decision** — head never underflows/wraps; at any head exactly one epoch is accepted (no fork), stale/forward submits rejected (I1) | `head_epoch_of` / `accepts` | `pollis-delivery/src/commit.rs` |
| **Retention floor** (I4) — floor is non-negative (P1); Tier 1 never prunes past the slowest current member except the documented Tier-2 cap (P2 = code-level `NoLossForCurrentMember`); an unreported roster disables Tier 1 (P3) | `prune_floor` | `pollis-delivery/src/commit.rs` |

The proofs are the pure *model of record*: e.g. `accepts` is NOT wired into the
real `submit_commit` (the race-free decision must stay inside the single
conditional INSERT), it is proved alongside as the specification the SQL
implements.

## TLA+ design models (#481)

Kani proves the *code* (pure fns) correct; TLA+ proves the *design* (the abstract
state machine) correct — the complement. The specs live in `specs/tla/` and are
checked exhaustively by TLC over a small configuration (a JRE + `tla2tools.jar`;
`scripts/tlc-check.sh` fetches the pinned jar). They read as math a third party
can re-check with the public TLA+ tools.

| Spec | Models | Invariants | Status |
|---|---|---|---|
| `Delivery.tla` (**Spec B**, I3+I4) | the delivery-watermark + retention-floor machine: `Advance` abstracts `next_watermark`, `GC` the retention floor | `NoLossForCurrentMember` (retention never drops a message a current member-device still needs), `CursorMonotone`, `AcceptedLossesOnly` (the two accepted losses, nothing weaker) | ✅ authored + TLC-checked |
| `CommitLog.tla` (**Spec A**, I1/I2) | the DS `submit_commit` epoch machine under N-client concurrency: `Submit` (conditional-insert-at-head), `Apply`, `ExternalJoin`, plus the #454 P4 suite-generation migration (`MigratePrepare`/`MigrateCommit`/`MigrateAbandon`, `AdoptGeneration`) | `OnePerEpoch ∧ Gapless ∧ LineageMonotone ∧ OpeningClosesTheHead ∧ NoForeignAdopt` | ✅ authored + TLC-checked |

Each spec ships with **teeth** configs that must FAIL, so a spec can't rot into a
vacuous pass: `DeliveryBroken.cfg` guards the floor by the *fastest* member
instead of the slowest → a concrete `NoLossForCurrentMember` counterexample;
`CommitLogBroken.cfg` drops the conditional-insert guard → an `OnePerEpoch` fork;
`CommitLogMigrateBroken.cfg` drops the migration compare-and-swap → an
`OpeningClosesTheHead` counterexample where a racing commit is orphaned on the
lineage a migration is retiring. The `.github/workflows/tla.yml` gate runs both the sound pass and
the teeth-refutation on every PR touching the spec surface. Spec B was authored
**before** the #539 retention-floor code, per the "model the floor before you
ship it" rule.

## Track-B fuzzing (`fuzz/`, #481)

The same load-bearing pure fns the Kani harnesses prove also carry `cargo-fuzz`
targets in the `fuzz/` crate — continuous, coverage-guided sampling that
complements Kani's bounded exhaustive proof and makes the fns OSS-Fuzz-eligible
(they're seedable; a seed `corpus/` ships per target). One target per fn
(`next_watermark`, `classify`, `resolve`, `may_rejoin`, `prune_floor`), each
asserting the SAME property its Kani harness proves (P1/P2/P3
no-skip·monotone·liveness; no-gap-apply; no-foreign-adopt / no-own-rollback; the
recovery-gate biconditional; the retention floor's non-negative · no-loss ·
unreported-disables-Tier-1) — a violation is a fuzzer crash.

Since #1537 six stateful and untrusted-input targets sit beside them
(`mls_delivery`, `decrypt_untrusted`, `framing`, `ds_bodies`, `sealing_order`,
`outbox`; table in `fuzz/README.md`; later `history_transfer_chunk`, and
`seed_handover` for the hybrid account-seed handover, #2314). They reach pollis-core through the
`fuzzing` feature's `commands::{messages,mls}::fuzz_surface`, which wraps the
production functions without copying them. `mls_delivery` is the model-based one: real openmls
groups on pollis-core's provider and decryptor, a model DS with the epoch gate,
fuzzed sends / commits / adds / removes / absences / kills, and #1524's
zero-loss invariant as the property.

Two differential targets (#2321), `pq_mldsa_diff` and `pq_mlkem_diff`, run
RustCrypto `ml-dsa` / `ml-kem` (pinned to the root lockfile's versions; the
script checks) against libcrux on the same inputs: keys, signatures,
encapsulations and the accept/reject verdict on fuzz-edited signatures, keys
and ciphertexts must all match.

**Detached on purpose.** `cargo-fuzz` needs nightly, but this repo pins Rust
1.97.0 stable for reproducible release builds, so `fuzz/` has its own
`[workspace]` and sits in the root `Cargo.toml`'s `workspace.exclude` — it never
affects `cargo build` or the release path, and runs out of band (OSS-Fuzz-style).
`scripts/fuzz-check.sh` builds + short-runs every target on nightly;
`FUZZ_MUTANT=1 scripts/fuzz-check.sh` builds each target's `--cfg fuzz_mutant`
variant and asserts the fuzzer trips it fast (teeth — a mutant that doesn't crash
is itself a failure). Each mutant runs, with no run cap, until its first crash or
its time floor (`teeth_floor` in the script: 60 s, 120 s for the stateful
`outbox`, `mls_delivery` and `history_transfer_chunk`; `FUZZ_TEETH_FLOOR`
overrides it), so a slow target cannot pass the step by running out of time
(#2229). The stateful targets keep their per-input setup cheap too: `outbox`
builds one `fuzz_surface::Outbox` per thread and `reset()`s it per input, which
`fuzz_surface::tests::a_reset_outbox_is_a_fresh_one` pins equal to a fresh build.

**Being detached has a cost the pin-drift check now pays for** (#1042): the fuzz
workspace does not inherit the root's `[patch.crates-io]` openmls git pin, so it
carries its own copy in `fuzz/Cargo.toml` — without it, resolution falls back to
registry openmls, which lacks the PQ-ciphersuites feature and the crate does not
build. `fuzz-check.sh` refuses to run if the two revs differ, or if either stops patching
`openmls` to the in-tree copy `patches/openmls` (#2337); bump both together.

**Scheduled since #1042** (`fuzz.yml`): weekly Monday soak — unlimited runs,
10 min per target, then the `FUZZ_MUTANT=1` teeth pass — on a pinned nightly, with
a short smoke on PRs touching `fuzz/**`/`scripts/fuzz-check.sh`/the workflow, and
crashing inputs uploaded as the `fuzz-crash-artifacts` artifact.

Honest scope + roadmap: `docs/machine-checked-correctness-design.md`.

## Behaviors the scenarios exercise

- **`edit_message_across_membership_changes`** covers edits across add and remove. Worth knowing when reading the assertions: `get_channel_messages` applies edit envelopes with `UPDATE message SET content = ?` only — if the recipient has no local row for the edited message (e.g. they joined after the original was sent), the edit does not populate a new row for them. The scenario asserts convergence on members that had the original cached; for late joiners it asserts only that stale plaintext never leaks.
- **`envelope_cleanup_is_watermark_gated_and_never_ttl_gated`** proves the `message_envelope` cleanup gate in `get_channel_messages` is the all-member-devices-caught-up watermark and *only* that. Its third leg is the **F3 regression test**: an envelope backdated 400 days while a member device has not collected it must SURVIVE (the deleted 30-day TTL arm destroyed such rows outright — see [database.md](./database.md#conversation_watermark)), and is reclaimed only once that device catches up. It uses two free functions in the tests file (`backdate_envelopes`, `clear_watermarks`) that poke the shared remote DB directly via `harness::writable_remote()` — the DS's OWN handle, since #987 removed the client's (`TestClient.state.remote_db` no longer exists). That is the cleanest way to construct states (old envelopes, missing watermark rows) that can't be produced by production commands alone, and it stands in for server-side effects (envelope GC), never for a client write. Do not add Tauri commands just to enable these manipulations.
- Server-side, the same invariant is pinned twice in `pollis-delivery` without needing Turso: the `messages::gc_sql_tests` unit module drives the raw `CLEANUP_*` SQL, and `tests/envelope_retention.rs` (Part E) drives `apply_envelope_gc`. Both encode "an envelope a member device has not collected survives regardless of age", plus the conservative empty-roster / never-reported edges and the positive leg proving GC still deletes once everyone has collected.
- **`messages::roster_parity_tests`** (`pollis-delivery`, #722) guards the *other* half of that invariant: the member-device roster is implemented three times — inside `CLEANUP_CHANNEL_ENVELOPES`, inside `CLEANUP_DM_ENVELOPES`, and in `commit::current_member_devices` — and they must resolve the same set (I5). Because a DELETE's roster cannot be read back, the join chain is factored into a macro that the DELETE `concat!`s in and the test SELECTs from, so there is exactly one copy of the roster SQL in the crate rather than a hand-written "equivalent" that could drift unnoticed; `the_extraction_did_not_change_the_cleanup_sql` pins the executed statements byte-for-byte, and `the_roster_is_what_the_delete_actually_gates_on` shows the DELETE's outcome pivots on exactly the devices the fragment reports. The fixture covers a plain single-device member, a member with a revoked device alongside live ones, an all-revoked member, a member device with no watermark row, a non-member (with a stray watermark row), a sibling conversation, and both the channel and DM shapes. Expected rosters are also spelled out literally, so a change applied symmetrically to both implementations still fails instead of silently redefining the rule.
- **DS tests run against the SHIPPED schema** (#875). `pollis-delivery` does not depend on `pollis-core`, and until #875 it paid for that with 22 hand-rolled `const SCHEMA` blocks (111 `CREATE TABLE` statements, 27 tables, 60 distinct definitions of them — 7 different `message_envelope`s, 6 different `group_member`s, 4 different `user_device`s). They had drifted past cosmetics: `tests/retention.rs` and `tests/envelope_retention.rs` declared `group_member` with **no primary key**, so the fixture could hold the same member twice and the Tier-1 floor's "MIN over member devices" was proved over a roster production forbids; `tests/key_packages.rs` keyed `user_device` on `(user_id, device_id)` where the baseline keys it on `device_id` alone; `tests/auth.rs` gave `mls_key_package` a `claimed_at` column that does not exist (the shipped column is `claimed INTEGER`); `tests/reset_session.rs` gave `mls_key_package` and `mls_welcome` INTEGER `id` primary keys where both ship as TEXT, and `dm_channel_member` an `accepted` column (the shipped one is `accepted_at`). Every fixture now calls `pollis_delivery::db::apply_schema::{main_db, log_db, single_db}`, and `tests/schema_is_not_reinvented.rs` fails the build if any DS source grows a `CREATE TABLE` again. Two things this immediately caught: `serialize.rs::welcome_failure_rolls_back_commit_and_group_info` was rolling back because its hand-rolled replacement `mls_welcome` had no `generation` column, not because of the poison CHECK it claims to inject (it now installs a trigger instead of replacing the table); and `attachment_refs.rs` seeded envelopes with `INSERT OR IGNORE INTO message_envelope (id)`, which against the real NOT NULL columns inserts nothing at all. `retention.rs`'s `a_duplicate_membership_row_is_rejected` / `a_device_id_cannot_belong_to_two_users` / `a_device_cannot_report_two_high_waters_for_one_conversation` pin the constraints the old fixtures lacked.
  - Note for fixture authors: libsql's LOCAL backend enables `PRAGMA foreign_keys` by default, while production (Turso) does not. Every `Db` now stamps its per-connection PRAGMAs on *every* checkout (#919, `db.rs` `PerConnPragmas`), and as of the teardown work the local pragma set (`LOCAL_PRAGMAS`) says `foreign_keys=OFF` — as did `SHARED_LOCAL_PRAGMAS` and `RemoteDb::conn`, both deleted in #987 when the client stopped having a database handle at all. So a fixture inherits production semantics by default and must **seed the parent rows**; it can no longer lean on a cascade that no deploy has. `flows` used to be the exception (FKs ON), which is precisely why it never caught account/group deletion leaving rows behind — see `pollis-delivery/src/teardown.rs`.
  - `tests/teardown.rs` is the enumerated deletion suite: it reads the live schema and fails if any table naming a user or a conversation is neither purged nor carried in a documented exemption list, so a new migration cannot silently add a table that account deletion forgets.
- **`tests/envelope_query_plan.rs`** (`pollis-delivery`, #1049) is the repo's first **cost** test, and it exists because cost is invisible to every other kind. `fetch_envelopes` was correct before and after the regression it guards: #875 batched N per-channel fetches into one and turned a bound `?1` watermark into a subquery correlated on `message_envelope.conversation_id`. Correlating strips the planner's ability to bound `sent_at`, so "is there anything new?" began reading every retained envelope in the conversation and discarding it — 36 ms and ~200k billed Turso rows for a caught-up device returning nothing, growing with history, on the path every client takes on every channel open and every realtime hint. **Rows returned were identical and every test passed.** The assertion is therefore on `EXPLAIN QUERY PLAN`, the only artefact that separates the two forms: the fixed query must contain `sent_at>?` and must not contain `CORRELATED`. A second test keeps the *old* query as a negative control — if SQLite ever learns to bound `sent_at` through a correlation, the first test has stopped discriminating and must be rewritten rather than passing for the wrong reason. Both run against the real schema via `pollis_delivery::db::apply_schema::single_db`, because the plan is a property of the indexes and a fixture missing one would prove nothing.
- **`tests/conversation_namespace.rs`** (`pollis-delivery`, #880) pins "one id names exactly one kind of conversation" and is deliberately split into two classes of test, because the two are proved by different things. **Guard tests** assert the clean `Forbidden` that `conversation_id_taken` produces — remove the guard and exactly these fail. **Registry tests** assert only that *no row was written*, which holds whether the guard refused the write or the `conversation` primary key did; they are what makes the invariant a property of the schema rather than of anyone's memory, and they still pass with the guard deleted. Two of them can only be proved this way: an id whose conversation no longer exists (the registry is append-only, so the three-table guard query cannot see it) and one request naming the same id twice (nothing exists yet, so no lookup can catch it). The backfill half stamps a database at the PREVIOUS schema version, seeds the row shapes production actually has (a group with channels, a group with none, a DM), runs the real migration SQL out of `POST_BASELINE_MIGRATIONS` rather than a paraphrase, and asserts exactly one registry row per conversation — including the pre-existing-collision case, where the migration must not fail and the id must go to whichever conversation had it first.
- **`tests/conn_pool.rs`** (`pollis-delivery`, #777) is the only DS test that runs the **remote** (hrana/HTTP) path — every other one uses `Db::connect_local` and never speaks hrana at all, which is why the per-request-`hyper::Client` defect went unnoticed and why a connection-reuse change could not be landed on faith. It stands up a hrana-speaking test double (an axum `/v3/pipeline` route built on the `libsql-hrana` wire types, tracking batons → streams and per-stream autocommit so `transaction()` behaves) and points `Db::connect_remote` at it. Because each libsql `Connection` owns its own `hyper::Client` and therefore its own TCP pool, *distinct client socket addresses* is an exact count of connections built — i.e. of TLS handshakes in prod. Asserted: 20 sequential requests use ONE connection (was 20); 8 concurrent holders get 8 distinct connections and 8 distinct hrana streams, then release them for reuse (exclusive checkout — the pool can never hand one connection to two callers); a connection parked past the idle window is discarded rather than reused (so a server-expired stream can't surface as a failed request later); and 6 concurrent transactions each own a stream carrying exactly their `BEGIN`/`INSERT`/`COMMIT` and nothing else. The first three fail against the old per-request-connect code; the last one guards the property reuse must not break.
- **`messages::admin_delete_visibility_tests`** (`pollis-delivery`, #693/#661 WS1) isolates the flaky `sealed_admin_delete_of_other_member_works` and RULES OUT candidate 1 (a read-after-write visibility gap between the DS write and the recipient read). Driving the real DS `apply_send_message` / `apply_advance_watermark` / `apply_delete_message` across TWO connections of one shared libsql `Database` (the faithful model of the flows harness, whose clients read through the in-process DS over one shared handle), it proves the admin tombstone is ALWAYS written and ALWAYS returned by the recipient's next `seq > last_seq` fetch. Since #1087 it keeps the adversarial `sent_at` shapes — a whole-second stamp, a clock-ahead stamp, and a message stamped years BELOW the tombstone — and asserts delivery anyway: ordering is a sequence now, so those stamps are decoration and the test says so by construction. Its fetch helper calls the PRODUCTION query (`directory::envelopes_for_device`) rather than a copy of the predicate, which is what let it silently stop testing delivery when the cursor changed. `read_your_writes_holds_across_connections_of_one_shared_database` pins the underlying primitive. Conclusion: #661's residual flake is NOT delivery — it lives in the client's *application* of the fetched tombstone (candidate 2). The flows test itself now carries a read-only `diagnose_admin_delete_failure` that, on a live failure, classifies it as tombstone-never-written / never-fetched / fetched-but-not-applied.
- **`tests/cursor_poisoning.rs`** + **`messages::cursor_stamp_tests`** (`pollis-delivery`) pin the stamp bound that closed the blackout attack: a client-chosen `sent_at` (send AND edit) or `last_fetched_at` is admitted only as a canonical UTC RFC 3339 stamp within the signature window of the DS clock (`check_cursor_stamp`), and `/v1/watermarks/advance` is refused for a non-member and for a `device_id` other than the signing device. They fail against the verbatim-store code, where one `9999-…` stamp blacked out a conversation for every member and the next GC sweep collected it. **Since #1087 the stamp is no longer the cursor**, so these now guard a display value and the membership gate rather than delivery itself; the `TOMBSTONE_FLOOR` half is gone with the floor.
- **`messages::delivery_sequence_tests`** + **`delivery_sequence_backfill_tests`** (`pollis-delivery`, #1087) pin the cursor that replaced it. Sequences increase, are scoped per conversation, and cover every envelope kind; the load-bearing one is `a_sequence_is_never_reused_after_gc_empties_the_conversation`, which fails against the naive `MAX(seq)+1` — GC deletes rows, so a counter derived from them resets and hands out a position every device has already passed. The backfill tests run the REAL `000028` SQL against a pre-migration database and assert it preserves `sent_at` order, seeds the counter above what it assigned, and maps each existing cursor so nothing is re-delivered or skipped.
- **`admin_delete_redacts_the_authors_own_copy`** (#790, flows harness — `src-tauri/tests/flows/messages.rs`, not the `pollis-delivery` `messages` module its neighbours refer to) closes the last hole in the delete matrix: every other delete test re-reads a THIRD PARTY, so nothing pinned what the message's own author sees after somebody else removes it — the case a real user notices first, since their post is gone for everyone else and they are the only one still looking at it. It is a distinct path from a self-delete: the author neither initiates the delete nor authors the tombstone, so they must apply a redaction authored by someone else to a row they wrote themselves. That is the same *application* half that #693/#661 identified as the defect-prone one (delivery was ruled out), which is why it gets its own test rather than another assertion bolted onto the flaky `sealed_admin_delete_of_other_member_works`. Proven non-vacuous by mutation: making the ingest redaction `UPDATE` skip rows the applying device authored fails it with the author still holding plaintext.
- **`watermark::delete_consumption_tests`** + **`ingest::delete_resolution_tests`** (`pollis-core`, #693) pin candidate 2 AND its fix. The asymmetry: an undecryptable `message` is held back and re-fetched to success, whereas a `delete` tombstone used to be `is_handled == true` UNCONDITIONALLY — `ingest.rs` classified EVERY tombstone as handled regardless of whether its fire-and-forget redaction `UPDATE` landed, so a redaction matching zero rows or hitting a transient local-DB error was consumed-and-lost, never retried (the deleted message stayed readable forever). The fix: ingest now resolves each tombstone's fate from the redaction's OUTCOME (`resolve_delete`) and re-classifies a not-yet-applied-but-still-applicable one to `EnvKind::DeletePending` (`is_handled == false`), so the watermark stops strictly below it and the next fetch re-applies it — mirroring the undecryptable-message retry path. `delete_resolution_tests` pins the edge matrix: applied / already-redacted / transient-error(retry) / target-absent-but-awaiting-ingest(retry) / target-absent-pre-join(terminal, does not spin). `delete_consumption_tests` pins the watermark half (an applied `Delete` is consumed; a `DeletePending` is retried). The DS cursor/delivery is not the culprit (proven by `admin_delete_visibility_tests`); the drop was an *application* failure, now closed.
- **`dm_multi_device_round_trip`** drives the device-enrollment command chain via the `enroll_second_device` helper and proves the MLS tree in a DM expands to every enrolled device of every member. Alice and Bob each run two devices; the DM's `dm_channel_member` row is still keyed per user, but reconcile populates one MLS leaf per device, so a message sent from any of the four devices decrypts on the other three. A non-member (carol) cannot decrypt any of the messages.
- **`dm_invite_reject_removes_from_tree_then_re_invite_converges`** — phase 1 covers the reject path: bob runs two devices, both are in the MLS tree at create time, bob_d1 calls `leave_dm_channel` on the pending request, and reconcile removes BOTH bob devices' leaves. The `dm_channel_member` row (keyed per user) goes to zero, and neither bob device may decrypt a subsequent alice-authored message; the DM also disappears from both bob devices' `list_dm_channels` / `list_dm_requests`.
- Phases 2-5 of the same test prove that after a reject, alice can open a fresh DM with bob (new `dm_channel.id`), bob accepts on one device, and both bob devices re-enter the MLS tree — alice→bob and bob→alice round-trips both decrypt. Alice's side may still hold a ghost row for the rejected DM (leave_dm_channel only tears the channel down when zero members remain), but bob's side shows no trace, and the rejected id never carries fresh-DM plaintext.
- **Channel push + per-channel mute (#1431)** is pinned at three tiers. `pollis-delivery` `push::tests::a_muted_member_is_pushed_only_when_mentioned_by_name` runs the REAL fan-out (`notify_new_message_at`) against a fake Expo and reads back which tokens it was sent: a muted member gets nothing for chatter or `@all` and is woken by a direct `@username`; `an_old_client_send_keeps_its_meaning` pins the pre-#1431 wire (`None` chatter, bare `push_to` mentions); `a_mention_cannot_reach_outside_the_channel` that `push_mentions` cannot widen the audience. `tests/channel_mute.rs` pins the endpoint (own channel only — not a DM, a group or someone else's account; idempotent; leaving/removal drops the rows; the read ignores a stranded row), and `tests/teardown.rs` seeds a `channel_mute` row for account and group deletion. The flows suite (`flows/channel_mute.rs`) drives the real `send_message` → in-process DS path: the harness records each `/v1/messages/send` body's `push_to`/`push_mentions` (`sent_push_audience`), and the test asks the DS's own `push_recipients` who that wakes — so core's half and the DS's half are tested together — plus cross-device sync (a second device reads the mute), the `user_mention`-inside-`@all` inbox ping, and the authz refusals.
- **`user_block_lifecycle`** walks block → unblock across a DM: pre-block `search_user_by_username` resolves; `block_user` inserts a `user_block` row and hides the DM from the blocker's `list_dm_channels`/`list_dm_requests` but NOT from the blocked side (dm.rs:169-173 privacy property); `create_dm_channel` fails with BLOCK_ERR while the block is active; `unblock_user` drops the row and the DM resurfaces on alice's side; a subsequent `create_dm_channel` to a fresh peer succeeds.

## Diagnostics guards (#1305)

- `pollis-core/tests/diag_discipline.rs` — source scan: no `eprintln!` in
  `pollis-core/src` outside `diag.rs` (it would skip the on-device log and its
  scrubber), and no `diag!` interpolating a content/secret-named value
  (`filename`, `username`, `token`, `email`, …). It refuses to pass if it finds
  fewer than 300 call sites, so a broken scanner cannot pass everything.
- `pollis-api/src/redact.rs` unit tests — the shared scrubber (emails, IPs,
  token-shaped runs) both logs use.
- `pollis-delivery/tests/error_log.rs` — the table's trigger keeps ≤ 500 rows
  and drops > 72 h; its CHECKs refuse identifying/unbounded values; the real
  router records a failure with its request id and serves it only behind the
  operator token; a 5xx row carries the handler's scrubbed `error!` line.
- `frontend/tests/error-message.test.ts` and `e2e/diagnostics.spec.ts` — a
  Tauri string rejection is shown as itself, not as the "Invalid code"
  fallback; the Tauri mock's `verify_otp` rejects with strings for codes
  `111111` (wrong) and `500500` (accepted, then a later step failed).
- `mobile/.maestro/flows/diagnostics.yaml` — on a real build: the copy button
  under a sign-in error, and Account → Diagnostics showing the core's own masked
  `verify_otp` line (proof the file log is written on the device).

## Known flakes

- The basic invite → accept → send → decrypt round trip is `commit_welcome_groupinfo_land_atomically_via_delivery_service` (it absorbed the former `channel_message_round_trip`, a strict subset). That round trip once flaked with "stream not found" during `send_group_invite`'s MLS reconcile — a libsql hrana stream timeout, sensitive to connection state accumulation. If it flakes again, the first suspect is stream lifetime, not test logic.

### Rules the fixed flakes left behind

- **Never assert an exact count over a real dial/round trip.** `net::overlay`'s latency-ordering tests seeded latencies and then asserted "6 of 6 dials took the fast relay" *through real loopback QUIC connections* — but a successful dial folds its own elapsed time into the latency EWMA and a failed one marks the endpoint dead, so on a loaded runner the pool legitimately re-ordered itself and the test went red with nothing broken (#953, and #812/#813 before it). They now inject a `PathDialer` (`RealRelayFactory::with_dialer`) that records which endpoint each `connect` chose and dials nothing, so the ordering is asserted exactly and the clock is out of the loop. If a selection test needs a socket, assert the property, not the tally.
- **No process-global mutation from a rig with live threads** — see the data-dir section above.

## WebDriver E2E tests (`e2e/`)

The only tier that drives the **actual shipped app** — the real WebKitGTK
WebView inside the Tauri shell, real Rust core, real Tauri IPC — rather than
`MockRuntime` or a browser build of the frontend. **Sixteen scenario scripts**
under `e2e/` (plus `run.js`, the single entry point), sharing
`e2e/lib/harness.js` for the `tauri-driver`/WebKitWebDriver plumbing
(raw `webdriverio` `remote()` calls, not the wdio test runner — the runner
intermittently stalls the first WebView command against this webkit2gtk
build):

| script | proves | needs delivery service / Turso? |
|---|---|---|
| `smoke.js` | app launches, login screen renders | no |
| `e2e.js` | full signup: email → OTP → secret key → PIN → app-ready | yes (writable test Turso) |
| `invalid-otp.js` | wrong OTP code is rejected, doesn't advance past code entry | yes (writable test Turso) |
| `restart-persistence.js` | sign up, kill the app, relaunch on the same data dir → session and data survive | yes |
| `two-client.js` | DM request → accept → message, across two real app instances | yes |
| `two-client-dm-reply.js` | the reverse direction: B replies, A sees it | yes |
| `two-client-channel.js` | group + channel convergence: create, invite, accept, post, receive | yes |
| `two-client-delete.js` | delete convergence — the peer sees the tombstone | yes |
| `two-client-link-preview.js` | link-preview cards (#1987): send, edit to another link and delete-for-everyone, each seen in both windows, both directions | yes |
| `two-client-call.js` | 1:1 call place + accept (B answers from the #1639 takeover, hovering Accept first), both sides see each other | yes (+ LiveKit) |
| `two-client-camera.js` | camera on → the peer renders the remote tile | yes (+ LiveKit) |
| `two-client-screenshare.js` | screenshare → the peer renders the remote tile | yes (+ LiveKit) |
| `two-client-voice-channel.js` | voice channel join/leave, participant counts converge; then an immediate rejoin after leaving (the old room closes in the background) converges too | yes (+ LiveKit) |
| `voice-removal-frame-keys.js` | three clients; A removes C mid-call. A and B send under the removal epoch's key, C's ring (its join's provider) holds no current key, and C re-entering with its join-time token and keys (eviction out of the picture, #1097) gets only `MissingKey`/`DecryptionFailed`, never `Ok`. Positive controls first: C decrypts both peers and holds A's live key before the removal. State comes from the test-only `e2e_voice_*` commands (`pollis-core/src/commands/voice/e2e_hooks.rs`, shell feature `e2e-hooks`, debug builds only) | yes (+ LiveKit) |
| `voice-reconnect.js` | both in a voice channel, the SFU container is stopped for longer than the SDK's own retry window (75 s): neither client drops to the join CTA, and both see each other again after it restarts (in-session re-mint + reconnect) | yes (+ LiveKit, Docker) |
| `voice-channel-no-mic.js` | joining a voice channel with no microphone degrades instead of failing | yes (+ LiveKit) |

Scenario coverage against the full intended matrix — including what is **not** yet
automated — is tracked in [`e2e/SCENARIOS.md`](../../e2e/SCENARIOS.md), which ranks
candidates by value × (1 − confidence). Each two-client scenario also has its own
dispatch-only workflow (`.github/workflows/e2e-*.yml`); they are deliberately not
merge-blocking, since they need real LiveKit and a writable Turso.

Every scenario runs through one entry point — `pnpm e2e <scenario>` (one
package.json script, not one per test; the scenario list is the `e2e/*.js`
files on disk). `pnpm e2e` with no argument lists them.

```bash
pnpm --filter @pollis/e2e e2e smoke        # fast, no external deps
pnpm --filter @pollis/e2e e2e e2e          # full signup flow
pnpm --filter @pollis/e2e e2e invalid-otp
```

`smoke.js` is the fast, backend-free one: the logged-out path
(`checkStoredSession()` in `frontend/src/App.tsx`) resolves entirely from
local Tauri commands, so it never calls out to the delivery service or
Turso. `.github/workflows/e2e-smoke.yml` runs it on `workflow_dispatch`, followed by
`taskbar-icon-linux.js` (#2262: the unread red dot on the Linux window icon under X11,
and the same calls under a headless Weston). Every
other scenario needs a writable test Turso with the schema applied plus a running
delivery service — all stood up automatically by
`e2e/scripts/start-backend.sh` (a libsql server + `scripts/db-apply.sh` +
the real `pollis-delivery` binary; issue #570, M1). `.github/workflows/e2e-full.yml`
runs them on `workflow_dispatch` behind that script; locally,
`eval "$(e2e/scripts/start-backend.sh)"` then run the scripts (see
`e2e/README.md`).

Full details — how the stack is stood up, `.env.test` schema bootstrap,
`data-testid` conventions, and the WebKitWebDriver quirks (native `.click()`
doesn't fire React handlers, IPv6-only Vite loopback, orphan-process
reaping) — live in `e2e/README.md`, not duplicated here.

## Playwright UI specs (`e2e/*.spec.js`)

For behaviour that lives entirely in the renderer — composer interaction,
per-skin branching, how a message body renders — the native stack costs minutes
and proves nothing extra. These specs drive the **browser** build with
`VITE_PLAYWRIGHT=true`, which vite-aliases `@tauri-apps/api/*` to
`frontend/src/__mocks__/`. Real React tree, real CSS tokens, real `useSkin()`
branching; no MLS, no delivery service, no Turso.

```bash
pnpm --filter @pollis/e2e exec playwright install chromium webkit   # once (WebKit runs only the specs its project names)
pnpm --filter @pollis/e2e e2e:ui                             # all specs
pnpm --filter @pollis/e2e e2e:ui bookmarks                   # one file (substring match)
```

**CI:** `.github/workflows/e2e-browser.yml` runs the whole tier on
`workflow_dispatch` only (#2022); before merging a renderer change, run the
specs it touches locally with the commands above and state the result in the
PR. The workflow is sharded four ways across runners (`--shard=N/4`, by spec
file), each runner keeping the config's `workers: 1`. Failure screenshots +
traces upload per shard as the `playwright-artifacts-N` workflow artifacts. It
ran on every renderer PR from #1059 until #2022.

| spec | what it proves |
|---|---|
| `mentions.spec.js` | `@username` autocomplete + rendering in BOTH skins (#843) |
| `bookmarks.spec.ts` | Saved messages + permalinks, and what an unresolvable permalink refuses to say, in BOTH skins (#854). Also pins the copy-link row's three states on **resolved paint**, not class strings — the row keeps focus after the click, so a copied row must show the accent text over the selected-row tint and a failed one the danger inversion (#1059) |
| `emoji-coverage.spec.ts` | The full Emoji 16.0 set (#2094): 🫡 in People without searching, reacting with 🫡 and with a toned ZWJ sequence (one pill each), ❤️‍🔥 by `:shortcode:` and 🫡 from the picker into the composer |
| `emoji.spec.ts` | The custom-emoji picker (full standard set, search, caret-accurate insertion) and `<:name:hash>` rendering, in BOTH skins (#848) |
| `invite-links.spec.ts` | Invite-link create / one-time copy / revoke, in BOTH skins (#847) |
| `undecryptable-copy.spec.ts` | Nothing says "[encrypted]": a message this device could not read says it could not be decrypted, a quote of one says "Couldn't decrypt", and a quote of a group message sent before the viewer joined (its ULID predates their `joined_at`) says "Sent before you joined" |
| `accent-sync.spec.ts` | One colour preference for desktop and mobile (`design/theme.ts`): a mobile-only `accent_hex` paints the desktop, `accent_color` wins over it, `background_color` syncs, a preset saves `accent_color` + the legacy `accent_hex` mirror, and an account with no colours gets the shared defaults (Modern on mobile's palette, the one red) |
| `login-prompt.spec.ts` | The sign-in heading follows the step: "Enter your email to continue", then "Enter the code we emailed you" on the code step |
| `first-run-appearance.spec.ts` | First-run Terminal / Modern step (#1924): a new account or first enrollment with no saved skin is asked before the app opens, Modern preselected and saved as `refined`, Terminal applies live, busy and failed saves; an account that already chose, a known install and a returning sign-in are not asked |
| `voice-resolution.spec.ts` | In-call resolution (#1902): the Resolution panel appears only while the user sends a share or camera, a pick calls `set_screen_share_max_height` / `set_camera_max_height` with the new ceiling and never restarts the stream, it is the same preference as Voice & Video settings (both ways), and a camera started from the picker carries the stored ceiling |
| `resize-no-select.spec.ts` | Dragging the left sidebar's or right panel's resize edge selects nothing (#2128) in BOTH skins: the selection is empty mid-drag and after release, after a release outside the window, and after the window loses focus mid-drag, and a double-click selects text again afterwards. Runs on Chromium **and WebKit** (the config's `webkit` project): WebKit ignores unprefixed `user-select`, so Chromium alone passed on the broken code |
| `voice-controls.spec.ts` | Push-to-talk, deafen and the input-mode toggle — the four mic states drawn distinctly — in BOTH skins (#849). The persistent strips' copy of these controls is `voice-sidebar-parity.spec.ts` |
| `autolock.spec.ts` | Idle auto-lock: the window is chosen, reaches the backend and survives a restart; the shell reports activity; a backend lock drops to the PIN gate **and empties the query cache**, in BOTH skins (#851) |
| `i18n.spec.ts` | The language selector, switching, per-device persistence, OS-locale default and the English fallback — driven through a synthetic locale so it survives the real language list changing, in BOTH skins (#855). Also pins that the sidebar's settings rows are reached by `sidebar-row-*` testid and not by their translated label, under a locale that renames every one of them (#932) |
| `ipc-efficiency.spec.ts` | IPC/query-layer COUNTS (#874): one batched preview call per list instead of one per row, zero refetches on window focus, a closed Cmd+K panel costing zero member queries, `membership_changed` touching only the named group's roster, join requests keyed per group id, own-profile vs public-profile not colliding. Skin-agnostic except the two tests that also assert something renders |
| `rtl.spec.ts` | Right-to-left layout, asserted as **measured geometry** (`getBoundingClientRect`, a `Range` over the text, the painted physical border edge) rather than a `dir` attribute — which passes on unmirrored code. Drives the real `ar` locale and pins the LTR case in the same body, in BOTH skins (#855) |
| `receipts.spec.ts` | The desktop DM status line (#2140): "Delivered", then "Read <time>", "Read by n of m" in a larger DM, only under the viewer's newest acknowledged own message (#1637), none in group channels or the terminal skin; moving it keeps the log height and scroll position at the bottom and scrolled up, a state change cross-fades at a fixed height, and reduced motion makes both instant |
| `chat-latency.spec.ts` | Send, reply, edit, delete, pin and react (#2141) under an injected IPC latency (`__tauriSetLatency`, mock `invokeLatencyMs`): tap → visible must not wait on the reply, plus rows re-rendered and invokes per action; prints `[perf] desktop {...}` lines (p50/p95). Reply, edit and delete on a still-sending row. Mobile's twin is `mobile/.maestro/flows/chat-perf.yaml` (tag `perf`, a build made with `EXPO_PUBLIC_PERF_MARKS=1`; `maestro-run.sh` runs it only by name) and the core's DS request counts are `src-tauri/tests/flows/chat_latency.rs` |
| `render-cost.spec.ts` | Regression guards on message-log render cost in BOTH skins — typing in the edit bar, opening the reply bar and arrow-key navigation must re-render **zero** rows; a shell re-render must not re-render the sidebar; paired with the other half (skin flip restructures rows, an edit updates its row) so a memo cannot pass by freezing the UI (#874). The long-log group (#2167) serves a 60-message channel as the core's sliding 50-row page: an arrival re-renders only the new row, and a send that turns failed repaints its row with Retry (and a retry repaints it again). Day dividers through the memoised row path are `message-window.spec.ts`'s "day dividers come from the whole timeline" |
| `backdrop-idle.spec.ts` | The pre-app backdrop (#2169): on the sign-in and lock screens `DotMatrix` animates, then runs no more frames after `ANIMATE_FOR_MS` and still has a painted canvas; a resize repaints the held frame without restarting the loop; under reduced motion it never animates and is still painted. Frames counted through the render probe (`DotMatrixFrame`) |
| `message-window.spec.ts` | The virtualised log: only the visible slice is in the DOM, and every DOM-locating path still reaches a row outside the window, in BOTH skins (#874). Plus the load-more seam (#934) — a `MutationObserver` proves some DOM batch carries the prepended rows while the log still reports fetching, which a poll could never catch |
| `linkify.spec.ts` | URL detection in message bodies in BOTH skins — every body keeps the link it *starts* with, the media unfurl agrees with the linkifier about which URLs exist, and a bare `www.` link gets a protocol. Guards the pattern shared by `LinkifiedText` and `MediaLinkUnfurl` (#874) |
| `thread-panel.spec.ts` | The thread panel's timestamps in BOTH skins — a seconds-precision `created_at` must render the real date rather than 1970, a millisecond one must be left alone, and the thread must agree with the channel about when a message was sent (#874) |
| `message-nav.spec.ts` | The DOM half of arrow-key log navigation in BOTH skins: the composer hands ArrowUp off at the right caret positions, logical focus projects onto real element focus (rows, then action-bar buttons), and the exits (down past newest, Escape, Tab) land back in the composer. The pure state machine is `frontend/tests/message-nav.test.ts` |
| `incoming-call-takeover.spec.ts` | Incoming-call takeover (#1639) in BOTH skins: a ringing DM call replaces the screen (status-bar alert kept), the invite itself fires `prepare_voice_connection` for the real call room (hovering Accept mints nothing more) and accepting joins it, Decline / the caller's `call_canceled` / the status-bar decline return the user with their composer draft intact, leaving the takeover never drags them back, and the Notifications toggle (synced `incoming_call_takeover`) turns it off with every other indicator unchanged |
| `reaction-notifications.spec.ts` | Reaction notifications (#2531) in BOTH skins: someone's reaction to my DM message pings, raises "bob" / "Reacted ❤️ to “good job”" and the status-bar alert, which opens the DM at the message; Preferences → Notifications's "Reactions to my messages" is a vertical radio list (Off / Direct messages only, the default / Direct messages and channels) saved to the synced `reaction_notifications`; a channel reaction is silent by default and says "bob in #general" with all; a muted channel, Off, my own reaction, someone else's message and the conversation I am reading are silent; a message not held says "your message"; toggling emoji on one message notifies once |
| `search.spec.ts` | On-device message search (#850), the user-visible flow in BOTH skins: type a query, ranked results with real names, structured snippet highlights, pagination, click through to the message |
| `right-panel-persistence.spec.ts` | The right-hand panel's open/closed state is per user, per device, and survives navigation and a skin flip (#904), in BOTH skins; the content follows the route: a group page lists that group's online members, a page about no conversation your online DM contacts, and someone going offline leaves the list |
| `vault-search-style.spec.ts` | Vault + search + chrome style regressions in BOTH skins, every one asserted on a computed style or rendered node rather than a class string |
| `voice-sidebar-parity.spec.ts` | The persistent voice strip (terminal `VoiceBar`, Modern `SidebarProfilePanel` row 2) draws the same four mic states and offers a way out of deafen in BOTH skins (#849, #891) |
| `media-spotlight.spec.ts` | The image/video spotlight's carousel (#1788) in BOTH skins: prev/next and ← / → walk one message's images and videos (a PDF in between is skipped), the `n / total` position follows, both ends wrap, a single picture draws neither arrows nor position, and the keys act only while a spotlight is open. Its roll is pinned against mobile's `collectViewerItems` by `frontend/tests/media-roll.test.ts`. `SPOTLIGHT_SHOTS=<dir>` writes a review screenshot per skin |
| `voice-member-ring.spec.ts` | The speaking ring on a sidebar voice member's avatar (#1789) in BOTH skins, measured on **rendered pixels**: the ring's colour is read from its computed `box-shadow`, its bounding box is found in a 2x screenshot crop, and it must sit 2px outside the avatar on every side. A block wrapper took the row's line height and drew the ring 2.5–4px below and above a 16px avatar. `RING_SHOTS=<dir>` writes the review crops |
| `voice-bar-alignment.spec.ts` | The voice stage's tray (`.vs-foot`) and the right panel's Details row are one height, and their top borders are one line, in BOTH skins at 13/15/18px font sizes (#1790). The borders are found in the screenshot pixels, not read off the DOM. The tray had been `--bar-h` − 1px, while the bordered bottom bars are `--composer-flush-h`, 2px apart at every size. `VOICE_BAR_SHOTS=<dir>` writes the review crops |
| `non-admin-identity.spec.ts` | Group/channel identity for someone who cannot edit it, in BOTH skins (#1281): a member gets no rename entry point; an admin's form keeps its empty editable Description; a rename page open across a demotion turns read-only — name as text, description only when there is one, no Save. The demotion is driven by flipping the mock's role, jumping `page.clock` past the 60 s group-list staleness and firing a reconnect. Mobile's half is `join-request/5-peer-settings.yaml` |
| `long-handles.spec.ts` | Long handles (#1971) in BOTH skins at 1280 and 900px: a 40-character handle in the sidebar DM row, Members (beside the admin's role switch and Kick), the DMs hub and Message requests stays inside its row, the page never scrolls sideways, and every row control stays fully on screen. Seeds requests through the mock's `dmRequests` preload. `POLLIS_E2E_SHOTS=<dir>` saves a screenshot per page. Mobile twin: `mobile/scripts/maestro-long-handles.sh` |
| `finished-forms-history.spec.ts` | A finished form leaves history (#2129) in BOTH skins: after Create group / Create channel, Back skips the form and Forward returns to the result, not the form; Rename group steps back to the group page with nothing ahead and no twin entry; Cancel on Change PIN drops the form; Back from a form still open works as before. Mobile twin: Maestro `flows/finished-forms-back.yaml` |
| `sidebar-sticky-group-headers.spec.ts` | Sticky group headers (#2132) in BOTH skins: four groups of 14 channels in a 640px window; mid-group the header sits exactly under the Groups header at its natural height, is opaque (hit-testing its centre lands on it, background alpha 1), the previous group's header has left; at the hand-off the next header pushes it out edge to edge; none is left over DMs. A pinned header's "+" menu opens on screen under it, its chevron collapses the group and the row opens it. `POLLIS_E2E_SHOTS=<dir>` saves sidebar shots. Mobile twin: Maestro `group-header-pinned` |
| `message-motion.spec.ts` | The motion pass (#2125), Modern skin (no skin branch): a live arrival at the bottom rises in (`motion-rise`, `data-arrival="live"`) and is followed, while the initial load never moves; scrolled up, `scrollTop` and an anchor row hold still, "2 new messages" shows, a click reaches the newest and clears it, and scrolling down by hand clears it too; under `emulateMedia({ reducedMotion: "reduce" })` an arrival only fades and `scroll-behavior` is `auto`; the message menu rises from its control and only fades under reduced motion; pills present at first paint hold still, a tap bumps (and a second restarts it under `motion-bump-again`) and rolls the count, a pill added from the picker pops; collapsing a group turns its chevron and folds the channels (`data-fold` closing, `inert`, then unmounted) while the header stays sticky (#2132), and under reduced motion nothing moves; an unread badge that turns up pops, one there at first paint does not. Unit half: `frontend/tests/live-append.test.ts`, `frontend/tests/motion-tokens.test.ts`. Mobile twin: `mobile/scripts/maestro-new-messages.sh` (`two-client/new-messages/`) |
| `open-source.spec.ts` | Account → Open source licenses (#1832): the hub row and the Cmd+K page result open the list, each row shows its license, the filter matches a name or a license, and a row opens every license text the package ships. Runs on `frontend/src/__mocks__/oss-notices.json`, which the Vite plugin serves under `VITE_PLAYWRIGHT` instead of the generated list. Mobile twin: Maestro `flows/open-source.yaml` |

`.spec.ts` is as welcome as `.spec.js`; one config matches both.

**"In BOTH skins" means the per-skin loop, not every test in it.** A test whose
code path has no skin branch and whose assertions are behavioural (invoke
arguments and counts, mock state, routes, text) registers through
`skinAgnosticTest(skin)` from `e2e/lib/skins.ts` and runs in the terminal skin
only — the Modern run repeated identical work. Anything that measures paint or
geometry, saves a per-skin screenshot, reaches its target through markup that
differs per skin (BreadcrumbNav, Sidebar rows, `MessageItem`'s two row variants,
`ChatInput`'s ghost-vs-list suggestions, the invite components) or counts renders
or invokes of a skin-dependent tree stays a plain `test` and runs in both.

Five things to know before writing one:

- **Fixtures go in `window.__POLLIS_PRELOAD__`** via `page.addInitScript`, read
  once by the mock on load. Extend `MockStore` in `frontend/src/__mocks__/tauri-core.ts`
  to add a new fixture slice.
- **Navigate through the UI, not the URL.** The router uses
  `createMemoryHistory` (`frontend/src/router.tsx`), so `page.goto('/groups/…')`
  changes the address bar and renders Root anyway. Click
  `menu-item-groups` → `group-option-<id>` → `channel-option-<id>`.
- **A fixture slice nobody seeds is a coverage hole, not a saving.** `read_thread_messages`
  and `list_thread_summaries` returned a hard-coded `[]` for as long as threads have
  existed, so no spec ever rendered a thread row — and a timestamp bug in it survived a
  wholesale rewrite of that component (#874). They read `threadMessages` (keyed by root
  message id) and `threadSummaries` (keyed by conversation id) now.
- **The mock is a real surface — keep it current.** An unhandled command returns
  `null`, and `null` is not `undefined`, so `const { data = [] }` defaults do NOT
  catch it and the page dies in an error boundary. When a Rust command is renamed
  (`get_channel_messages` → `read_channel_messages`) the mock silently rots until
  someone runs these specs.
- **Invoke counts are assertable (#874).** The mock tallies every command in
  `window.__tauriInvokeCounts` and exposes `window.__resetTauriInvokeCounts()` to
  scope a count to one interaction. That is what makes an IPC-efficiency claim a
  number rather than an impression — `ipc-efficiency.spec.ts` pins how many calls
  a screen or a focus round is allowed. Counting lives in the shared mock, not in
  a per-spec wrapper, because every spec imports the same module.
- **Replies can be held open (#1040).** `window.__tauriHold(cmd)` parks every
  reply for `cmd` (the command still runs; only its answer waits) and
  `window.__tauriRelease(cmd)` lets them through in order. The mock answers on
  the microtask queue, so any race the app can only lose while a reply is in
  flight is unreachable without this — `screenshare-picker.spec.ts` uses it to
  flip the share-sound switch before the stored default lands. The last
  arguments each command was called with are in `window.__tauriLastArgs`, for
  asserting what the app eventually asked the backend for.
- **Realtime events are drivable too (#874).** Every `Channel` the app opens is
  registered, and `window.__emitRealtimeEvent(event)` pushes one through the live
  subscription (the most recently created channel — StrictMode double-invokes
  effects, so older ones are dead). Once `refetchOnWindowFocus` is off, realtime
  IS the freshness mechanism, so "this event invalidates exactly these caches"
  has to be testable.
- **Backend-pushed events are drivable.** `frontend/src/__mocks__/tauri-event.ts`
  keeps a listener registry and exposes `window.__tauriEmit(name, payload)`, so a
  spec can stand in for the shell's `AppHandle::emit` (`autolock.spec.ts` fires
  `auto-lock` this way). It used to drop every handler on the floor, which made
  that whole class of behaviour untestable in this tier. `bridge/invoke.ts`
  unwraps `e.payload`, so the registry delivers `{ payload }`, as real Tauri does.
- **Render cost is measurable here.** `frontend/src/utils/renderProbe.ts` exposes
  `probeRender(name)`, called at the top of a component body; under
  `VITE_PLAYWRIGHT=true` it counts render-function entries into
  `window.__pollisRenders`. A `React.memo` bail-out means the body never runs, so
  the counter is exactly the signal — no stopwatch, no flake. It compiles to
  nothing in a real build (`import.meta.env.VITE_PLAYWRIGHT` is statically
  replaced, so Rollup drops the body).
  Two rules when asserting on it: counts are **relative only** — StrictMode
  double-invokes render in dev, so absolute numbers are 2x and must never be
  hard-coded — and every "must not re-render" assertion needs a companion "must
  still re-render" case, or a component that has stopped updating entirely will
  sail through. Assert the probe is non-zero first, or the whole file can pass
  vacuously against a counter that was never wired up.

## Release impact and client parity (#1347)

Not tests, but the same kind of guard, and advisory only:

- `scripts/release-impact.sh`: per deploy target, the live version (DS `/version`, release manifests on cdn.pollis.com, tags, last green run, deployment records) diffed against main over the paths that feed it. Rows read `current`, `STALE` (commits listed), `DEPS?` (only `Cargo.lock` moved) or `UNKNOWN`. It also reports pending prod migrations and the last `website-verify.yml` result. `--pr <N>` gives one PR's blast radius.
- `scripts/feature-parity.mjs`: the core commands each client calls. Desktop is registered handlers referenced in `frontend/src`; mobile is `bridge.rs` arms referenced in mobile JS; the CLI is `pollis_core::commands` calls in `pollis-tui/src`. It reports differences that aren't exempt (`scripts/feature-parity.json`: reasons, regex families, `known_debt` baseline from 2026-10-16). `--since <ref>` shows only gaps new since that ref, which is the "shipped on one client only" detector.
- `/release-check` skill and `.claude/hooks/release-check.sh` (PostToolUse after `gh pr merge`, PreToolUse before deploy dispatches and release-tag pushes) put both in front of Claude Code. See `docs/deployments.md` → "Post-merge release checklist".
- `scripts/dead-commands.mjs` and `.github/workflows/dead-code.yml`: commands registered for a client that nothing in it calls, plus Knip (renderer and mobile) and `cargo machete` for unused files, exports and dependencies. Same string-literal matching as `feature-parity.mjs`, exemptions in `scripts/dead-commands.json`. Unlike the parity report it is a CI gate (since #1763): a new finding fails the PR. How to run each tool, and which of their findings are known false positives, is `docs/dead-code.md`.

## History transfer (#1735)
- **DS:** `pollis-delivery/tests/history_transfer.rs` — party binding and the uniform 404 (stranger, uninvolved sibling, wrong role), window, idempotent re-put / 409 rewrite, ack ordering, size caps and the route body limit, budget, expiry with injected `now`, purges on revocation/logout/reset/teardown, and raw-SQL attempts against every DB constraint and trigger.
- **Core unit:** `history_transfer::{crypto,wire,store}::tests`, `messages::pending_change::tests`, `notify::fetch::tests::a_transferred_row_is_never_previewed`, `livekit::tests::history_transfer_is_honoured_only_from_the_ds`.
- **Flows:** `src-tauri/tests/flows/history_transfer.rs` — exact copy (field by field, no duplicates, receipts), PIN/decline/one-tap link (v1 and v2), backfill healing placeholders without touching real rows, edits/deletes racing the copy, retention, left conversations, every kill point (`Crash::Transfer*`) on both sides with lock/unlock resume, a tampering DS (bit-flip, truncate, swapped order, substituted acceptance/request, redirected receiver, replay), expiry, unread convergence, and a seeded soak with traffic and kills. Run with `ht::transfer_hooks::set_idle_limit` short; tests that impersonate a malicious operator drop `history_transfer_chunk_immutable` and must restore it (the world DB outlives the test).
- **Fuzz:** `fuzz/fuzz_targets/history_transfer_chunk.rs` (mutant: believes the chunk's own chain hash).

