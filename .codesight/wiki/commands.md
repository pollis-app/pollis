# Backend Commands

All backend calls from the frontend use `invoke("command_name", { args })` (imported from `frontend/src/bridge`, which routes to Tauri's `invoke`). Dispatch happens in `src-tauri/src/commands/`: a thin `#[tauri::command]` shim per command — registered in `src-tauri/src/lib.rs`'s `invoke_handler!` — forwards the JSON-shaped call into `pollis-core/src/commands/`. The implementations live in `pollis-core` so a CLI / TUI / mobile binding (uniffi) can call them without any shell-runtime dependency. Edit `pollis-core`, not the shims.

The path in each section header below points at the implementation in `pollis-core`. The `#[tauri::command]` shim under `src-tauri/src/commands/` with the same module name re-exports the types and forwards each command verbatim.

> ### ⚠️ This is a PARTIAL listing — read this before trusting it
>
> **Last verified: 2026-08-03 (#714), against `src-tauri/src/lib.rs` at `77abb2b`.**
>
> At that point the app registered **167** commands in `tauri::generate_handler![…]`. The prose sections below describe roughly **half** of them; the rest (voice calls/ringing, camera, screenshare, tray, terminal, reactions, safety numbers, retention/eviction, media permissions, transparency self-audit, sound effects, update gating, clipboard, and several groups/messages commands) have **no prose here at all**. Nothing below has been re-verified line by line beyond the corrections noted in this pass, so treat an entry's *arguments and return shape* as a hint, not a contract.
>
> A **complete index of all 167 registered names** is now appended at the bottom of this
> file, so nothing is invisible — but the *prose* coverage is still partial, and the
> arguments/return shapes below remain a hint rather than a contract.
>
> **The authoritative list is the code, not this file.** To get it:
>
> ```bash
> # every registered command name, in module order
> sed -n '/generate_handler!\[/,/^\s*\]) *$/p' src-tauri/src/lib.rs
> ```
>
> Commands added *after* that verification date are appended to the inventories below as they land, so the inventories run slightly ahead of the **167** figure above; the figure is left pinned to the commit it was actually counted at.
>
> Appendix A at the bottom of this page is a mechanically extracted snapshot of that list as of the date above — names only, no invented descriptions. If a command appears there but not in the prose, read its `pollis-core` implementation; do not assume this page's silence means it does not exist.
>
> When you add or change a command, update the relevant section here **and** Appendix A in the same PR (per `CLAUDE.md`: update the wiki alongside the code).

### The client holds no database credential (#987)

Until #987 the split was "writes through the Delivery Service, reads direct to
Turso": every shipped binary carried a whole-database read token, and 102 call
sites across 34 files opened `state.remote_db` to run their own `SELECT`.
That is gone. **Every remote read is now a `POST /v1/…` on `pollis-delivery`**,
exactly like the writes, and neither `pollis-core` nor the shipping `pollis`
binary links `libsql` at all — so a client-side query is not a policy violation
any more, it is a compile error. (`pollis` keeps it optional behind
`test-harness`, for the flows harness's process-local "remote"; both graphs are
walked by `pollis-core/tests/no_client_side_remote_reads.rs`.)

Where the client half lives:

| module | covers |
| --- | --- |
| `pollis-core/src/commands/ds_reads.rs` | directory, groups, DMs, messages, accounts, devices, key packages, enrollment, security events, objects |
| `pollis-core/src/commands/mls/ds_reads.rs` | the MLS control plane — GroupInfo, Welcomes, commit batches, membership gates |
| `pollis-api/src/{reads,directory,account_reads}.rs` | the wire types, shared verbatim with the DS |

Four properties are load-bearing and easy to lose in a refactor:

1. **Reads are POST, not GET.** The canonical signing message covers
   `{METHOD}\n{PATH}\n{TIMESTAMP}\n{hex sha256(body)}` and the PATH excludes the
   query string, so a signed `GET …?user_id=…&device_id=…` would carry
   *unauthenticated* parameters — which is exactly the #681 hole. Putting the
   query in a JSON body makes the signature cover it.
2. **`POST /v1/read/conversation-state` answers from ONE read transaction.**
   GroupInfo, the pending-Welcome flag, the lineage heads, the commit batch and
   the two membership gates come back together because the DS read them
   together. Split across two requests, a device can see a GroupInfo without the
   Welcome written atomically beside it, external-join into its own inbound
   Welcome, and be stranded. Do not add a round trip between them.
3. **Commit batches are contiguous or refused.** `head`, `head_generation` and
   the commits are read inside that same transaction, and
   `pollis_api::reads::check_contiguous` rejects a hole server-side. A hole
   reaching the client makes it delete its MLS crypto state; a genuine retention
   prune is reported as `pruned_below` instead, which is a different thing and
   handled differently.
4. **Failure biases stay at the call sites.** `is_member` and
   `device_registered` are `Option<bool>` on the wire and fail **CLOSED**;
   `welcome_pending` fails **OPEN**. They are seven lines apart in
   `mls/group_state.rs`. Collapsing them into one "false on error" helper
   silently inverts one of them — and HTTP makes those failures common where a
   libsql read failure was rare.

Four reads can run with no device signature, because the caller provably has no
credential at that moment (#987 §6.5):

| endpoint | credential | why |
| --- | --- | --- |
| `POST /v1/auth/account-probe` | none (IP rate-limited, tightest tier) | runs pre-PIN at every launch: local DB closed, no signer, no `device_id`, no OTP session. Answers `{ exists, has_identity }` for a 128-bit ULID the caller read out of its own `accounts.json`. |
| `POST /v1/read/enrollment` | possession of `request_id` | the enrolling device has no key (that is what it is enrolling for) and its OTP session is *guaranteed* expired — both TTLs are 600s and the session is minted at `verify-otp`, strictly before the request exists. The payload is sealed to ephemeral keys (X25519 + ML-KEM-768 since #2314), so the id confers a status and an unopenable blob. Asking for the approval columns (`verification_code`) requires a full device signature. |
| `POST /v1/read/recovery-blob` | OTP session | the caller is recovering an account on a device with nothing. Every fetch writes a `recovery_blob_fetched` security event. |
| `POST /v1/read/account-status` | device signature **or** OTP session (#1616) | normally device-signed; a fresh device's soft reset (`reset_identity_and_recover`) reads its own row with the OTP session before it can sign. A request carrying a signature header stands on that signature; a device-link session is refused; a body naming another account is a 403. |

### Every DS write body must NAME ITS ACTOR (#875)

`pollis-delivery` resolves the acting user for every `POST /v1/…` write through one
helper, `writes::resolve_actor`:

| DS `require_auth` | actor comes from | body's actor field |
| --- | --- | --- |
| **on** (the default, and production) | the device-signed `X-Pollis-User` | must EQUAL the signer, else `403` |
| **off** (explicit opt-out only) | the body's actor field | **required** — missing/empty is `403` |

`require_auth` defaults to **ON** since #921: `POLLIS_DS_REQUIRE_AUTH` is an
opt-*out*, only `false`/`0`/`no`/`off` disables it, an unrecognised value (a typo
like `ture`) enforces, and starting with it off logs at `ERROR`. It used to
default off, which was survivable only because the twenty missing actor fields
below made the unsigned path `403` on its own — fixing those in #875 turned "auth
off" into a deployment that genuinely works and trusts whatever actor a caller
names, so the default had to move.

So a client body that omits the field works perfectly against a signed deployment
and hard-`403`s against an unsigned one. The field's NAME varies per endpoint —
`actor_id`, `user_id`, `sender_id`, `requester_id`, `created_by`, `owner_id`,
`approver_id`, `blocker_id`, `inviter_id` — so there is no single global check;
the rule is per call site. Sending it is never a privilege escalation (auth-on
binds it to the signer), and omitting it is always a latent outage.

`current_user_id` (`commands/mls/ds_client.rs`) is the value to send when the
command has no `user_id` parameter of its own — it is the same identity `ds_post`
signs as, so the two cannot disagree.

**You can no longer omit it by accident.** Each body is now a Rust struct in
`pollis-api`, the crate `pollis-delivery` parses the request into, and a struct
literal must name every field — so a forgotten actor is a compile error rather
than an absent JSON key. What the type still cannot check is the *value*: writing
`user_id: None` compiles fine and reintroduces the same outage, so `None` on an
actor field needs a comment saying why.

## The DS write API is one declaration (`pollis-api`)

`pollis-api` holds one `#[derive(Serialize, Deserialize)]` struct per
`POST /v1/…` endpoint plus the path it is addressed at, and BOTH ends are built
from it:

- `pollis-core`'s `ds_post(&state, &body)` takes **no path argument** — the path is
  `DsRequest::PATH`, a property of the body type, so a body cannot be sent to the
  wrong endpoint and a route cannot be misspelled.
- `pollis-delivery` re-exports each module (`pollis_delivery::messages::
  SendMessageBody` still resolves) and routes on `<Body as DsRequest>::PATH`.
- `pollis_api::ENDPOINTS` is the table both route-coverage tests walk
  (`pollis-delivery/tests/endpoint_coverage.rs`, `flows/ds_surface.rs`), so a
  declared endpoint that no router serves fails the build rather than 404ing at
  runtime.

**Adding an endpoint:** add the struct to the matching `pollis-api` module, add one
line to the `endpoints!` table in `pollis-api/src/lib.rs`, bump the count in
`endpoint_coverage.rs::the_endpoint_table_covers_the_whole_write_surface`, and
route it in `pollis-delivery` as `.route(<Body as DsRequest>::PATH, post(handler))`.
The flows harness needs no edit — it mounts the real router.

**What the contract does not cover:** response bodies (callers still derive their
own local structs), field *values*, and version skew against an
already-deployed DS — additive/optional/defaulted wire rules still apply.

The `pollis-api` crate is dependency-light (serde only) on purpose, mirroring
`pollis-schema` and `pollis-device-cert`: sharing it does not make the DS depend
on `pollis-core`.

## auth (`commands/auth.rs`)
- `initialize_identity(user_id)` — ensure MLS credentials + KPs, poll welcomes. Requires the local DB to be open (post-`set_pin` / `unlock`). Returns once pending Welcomes are applied, acknowledged and their pin/file keys adopted; the post-join self-updates, the KeyPackage top-up and re-joins of failed Welcomes run on in `AppState::spawn_background` (#1959: on a phone they were most of a 25 s unlock). Every other welcome poll (`poll_mls_welcomes`, the send/ingest paths) still runs them inline. The full KeyPackage rotation (`ensure_mls_key_package`) runs on every login (#2185, `mls::KeyPackageRotation`): before the drain when the account's local DB opened with no MLS state in this process (`AppState::fresh_local_dbs`: the pool's private keys may be gone), the DB still owes a rotation, or no unlocked DB is open; otherwise in that background follow-up, scheduled whatever the drain found (even when it failed or had nothing), in place of the count-driven top-up, after the post-join self-updates and re-joins, waiting for (never skipped by) the `key_package_refill` lock and scoped to the DB open it was scheduled for. An open that finds no MLS state also writes `key_package_rotation_owed` to the local `kv` table; while it is set the rotation stays inline, in any process, and only a rotation that landed from that DB clears it.
- `request_otp(email, lang?)` — send OTP code to email; `lang` (the app's `activeLocale()`) picks the email's language on the DS (#2327), English without it. `request_email_change_otp(user_id, new_email, lang?)` and `verify_email_change(…, current_code, lang?)` take it the same way.
- Failures a user reads are `UserError`s and cross as `core_error:<code>: <English>` (#2340): a wrong or expired code, too many attempts, an address taken, a change not requested from this account; their other DS failures are `DsRefused`, carrying the DS's refusal code (#2331).
- `verify_otp(email, code)` → `AuthResult` — verify OTP, register the device. Does **not** open the local DB; `set_pin` (signup) or `unlock` (resume) does.
  - **The device id it sends is the one the OTP session gets bound to**, and it has to be chosen before the DS has said anything, so it is picked locally: a fresh ULID normally, or — for a returning device that is not yet enrolled — its existing stable id, looked up from the typed address by `auth::stable_device_id_for_reenrollment` (an unenrolled device cannot restart its enrollment otherwise; the enrollment-request write is session-gated).
  - That lookup goes through the local accounts index, which can be stale about the address (an email change made on another device leaves the old one in the keystore). When it misses, the session is bound to a fresh candidate while the keystore still holds an older id — and a session-credentialed `rotate-identity` keeps exactly the session's device (`account::reset_recover_in_tx`, read from the server-side session record, never the request body), so the soft reset used to delete the signing-in device's own row and strand it (#1099).
  - So a **not-yet-enrolled** device with a mismatch **adopts the session's id** — persisting it to the keystore and registering it under the session. An already-enrolled device also sees a mismatch by design (its stable lookup returns `None`) and keeps its stored id; holding the account key is what separates the two cases.
- `get_session()` → `AuthResult | null` — rebuild profile from `accounts.json`. Does not open the local DB.
- `get_device_id()` → `string | null` — this device's stable `device_id` (or null pre-registration). Used to build the per-device voice identity (`voice-{user_id}:{device_id}`) so a client can tell which voice participant is itself (#140). Registered on desktop since #1298 (before that `invoke("get_device_id")` failed, the renderer fell back to `voice-{user_id}` and never matched its own device-suffixed events — e.g. the listen-only `mic_availability`).
- `logout(delete_data)` — clear session, optionally delete local data. First releases this install's push token on the DS (#2259, `POST /v1/push-tokens/release`, best-effort, 5 s bound; `wipe_local_data` does the same for a live session). See `database.md` → `push_token` → "Release".
- `delete_account(user_id)` — delete account from Turso + local (user DB, keystore, that user's media cache, media-server token, staged attachments)
- `wipe_local_data()` — delete all local databases and keystore entries

## diagnostics (`commands/diagnostics.rs`, #1305)
- `get_diagnostics(appVersion?)` → `string` — the on-device log (`pollis-core/src/diag.rs`, `<data dir>/logs/pollis.log` + the rotated `.1`) under a short header (app/core version, OS, time). Local only; the desktop shim passes the bundle version, mobile passes `appVersion` from `expo-constants`. Empty log when no host called `diag::init` (tests, CLI, TUI).
- `save_diagnostics(path)` → `()` — desktop only, implemented in the `src-tauri` shim (a pollis-core change would move the mobile OTA fingerprint): writes the same report to `path`, which must come from the save panel (`pathscope`). Mobile writes the file in JS (`mobile/lib/diagnostics.ts`) and hands it to the share sheet.

## pin (`commands/pin.rs`)
PIN is cryptographically load-bearing — see `pin-design.md`.
- `set_pin(old_pin?, new_pin)` — initial-set sources from `AppState.unlock` (canonical) or the legacy plaintext keystore slots (upgrade fallback). Wraps both keys, deletes the legacy slots, opens the local DB via `load_user_db_with_key`, publishes the device cert.
- `unlock(user_id, pin)` → `UnlockOutcome` — verify PIN, populate `AppState.unlock`, open the local DB, migrate away any #195-vintage legacy slots, publish the device cert and re-sign stale sibling certs (every unlock; in steady state behind the unlock, see below).
- `lock()` — drop `AppState.unlock` and close the local DB. Until the next `unlock`, every DB-touching command fails with "Not signed in".
- `get_unlock_state()` → `{ last_active_user, is_unlocked, pin_set, device_unlock }` — frontend uses this to route between pin-entry, pin-create, and the main app. `device_unlock` (#1685) is true only with `pin_set` and confirmed biometric slots.

Every unlock, whichever factor unwrapped the keys, ends in `pin::finish_unlock`: it sets `AppState.unlock`, opens the DB, refreshes the notification escrow (#1599) and starts the same background work. The device-cert heal (`mls::cert_heal`, #2185) — `ensure_device_cert`, the Welcome reset on a DB with no MLS state, then `resign_stale_device_certs` — runs on every unlock. It runs inline unless the `device_cert_published` marker in the local `kv` table (a hash of account, device, both leaf keys and the account identity key, plus the published identity key on record, written by every successful publish) matches what the device holds now, no bootstrap session is pending and the DB held MLS state; then it runs as one background task whose handle is `AppState::unlock_heal`. Reconcile, the external join and the suite migration wait for it; a Welcome check or a replay snapshots it (`cert_heal::pending`) before reading cross-signing material, and if it was running then, a refusal or an uncertified-leaf flag is decided again after it on material read after it; `settle_background` waits for it. It is scoped to the local-DB open it was started for (`AppState::local_db_epoch`, moved under the `local_db` lock on every open and close), checked before each DS step and under the DB lock before any local read or write, so a lock, re-unlock or account switch stands it down (a PIN change while unlocked rewraps the same `db_key` and keeps the open DB, so it does not); an inline heal first waits for any earlier one, and a background one is chained after it under one hold of the slot. The `unlock` write and the local DB open or close change together under `AppState::unlock_session` (#2225), held by `finish_unlock`, `set_pin`, `pin::lock`, logout, account deletion, `wipe_local_data` and the mobile resume reopen; a DB that fails to open drops the unlock it was opened for, so the session is always fully locked or fully unlocked. Only the PIN paths (`unlock`, `set_pin`) record the short-lived PIN proof (`AppState.pin_proof`, 5 minutes, one use, cleared on lock/logout).

## device_unlock (`commands/device_unlock.rs`) — mobile only (#1685)
Face ID / Touch ID / a Class 3 fingerprint stands in for **typing the PIN at unlock**, nothing else. Bridge arms only; desktop has a parity exemption (`scripts/feature-parity.json`: the `keyring` apple-native backend cannot attach biometric access control, Linux/Windows have no equivalent), and the Tauri shims exist only in the test harness. Design and rules: `pin-design.md` → "Biometric unlock".
- `device_unlock_begin(pin?)` → device key (base64) — unlocked user only. `pin` is verified (a wrong one counts); without it the PIN proof from a PIN unlock is spent. New random 32-byte key, `duk_meta` (unconfirmed) written first, then `db_key_duk` / `account_id_key_duk`, then read back.
- `device_unlock_confirm(device_key)` — the app stored the key (iOS also read it back): check it against the slots and the unlocked keys, mark `duk_meta` confirmed, read the flag back.
- `unlock_with_device_key(user_id, device_key)` → `UnlockOutcome` — PIN gate first (no PIN or locked out: refused, lockout nukes), confirmed slots only, then `finish_unlock`. Never reads or writes the PIN attempt counter, and leaves no PIN proof.
- `disable_device_unlock()` — delete the three slots. No PIN needed.

`create_device_link`, `accept_device_offer`, `approve_history_transfer` and `set_pin(old, new)` keep calling `verify_pin`; the device key is never accepted for them (flows: `device_link::biometric_unlock_never_stands_in_for_the_pin_when_linking`, `history_transfer::biometric_unlock_never_approves_a_history_copy`).

## autolock (`commands/autolock.rs`)
Idle auto-lock (#851) — the timer that was missing from `pin::lock`. Rust owns the deadline **and** the timer; the renderer only reports activity and reacts to the resulting event.
- `set_auto_lock_timeout(minutes?)` — install this device's idle window, or `null` for Off (the default). Rejects anything outside `AUTO_LOCK_OPTIONS_MINUTES` (`1, 5, 15, 60`), so a window the UI could never produce is unrepresentable. Resets the deadline and re-arms; changing the setting counts as activity.
- `report_user_activity()` — "a human touched this machine". One lock + one field write; the renderer throttles to at most one call per 15s.

**Why the deadline is not in the renderer.** A WebView throttles (and on some platforms suspends) its own timers once the window is hidden or minimized — exactly when an auto-lock most needs to fire, so a JS `setTimeout` would be reliable only in the case that doesn't matter.

**Not polling.** One task sleeps until the current deadline and re-evaluates on wake; reported activity moves the deadline rather than starting a new timer. A generation counter retires the previous task on every reconfigure, so two timers can never race. `Off` spawns nothing at all.

**An active voice session suppresses it** (`VoiceState.room.is_some() || joining`): `pin::lock` closes the local DB, so locking mid-call would leave the call UI unable to read anything while audio kept flowing. The call is treated as continuous activity and the idle clock resumes when it ends.

**Frontend surface:** Security → "Auto-lock" (`SecurityPage.tsx`), next to PIN because it is the same gate reached without pressing anything. The choice is **device-local** (`localStorage`, keyed by user id — see `frontend/src/utils/autoLock.ts`), like font size and the call ringtone: it describes where a machine physically sits, so syncing it would force one answer onto every device. `useAutoLock` (mounted in `AppShell`) pushes the stored value on mount, feeds throttled activity, and disarms on unmount, so the timer is live exactly while there is decrypted content to protect. On expiry Rust locks, then emits the global `auto-lock` event; `App.tsx` routes it through the **same** `handleLock` Cmd/Ctrl+L uses. That handler's transition into `pin-entry` also calls `queryClient.clear()` — without it every message body the user had read would stay decrypted in the module-level React Query cache, which outlives the unmounted shell.

## user (`commands/user.rs`)
- `get_user_profile(user_id)` → `User`. Also the `profile_changed` handler's re-read (#2084): every profile read (`get_user_profile` / `get_user_profiles`) refreshes this device's copies of the name (`user_cache`, the LiveKit identity names behind typing and voice, and for the signed-in user the accounts index `get_session` restores the handle from) before the UI redraws.
- **`profile_changed` (#2084).** After an accepted `POST /v1/profile/update` that touches the handle, display name or picture, the DS sends a content-free `{"type":"profile_changed","user_id":…}` to the user's `inbox-<user>` and to every group and DM room (accepted or pending) they are in (`profile::profile_change_rooms`). DS-originated only: `dispatch_data` and mobile's `isTrustedOrigin` drop a participant copy. Desktop (`onProfileChanged` in `useUserProfile.ts`) and mobile (`onProfileChanged`, `hooks/useInboxRealtime.ts`) call `get_user_profile`, then invalidate every query that names people (profiles, message pages, previews, DM and group lists, members, requests, pins, search); mobile also moves the typing names it resolved (`renameParticipant`) and its own session handle. A missed nudge is caught by the cache rules above and, on mobile, by re-reading the own profile on landing and every resume. Old clients ignore the unknown type.
- `get_user_profiles(user_ids)` → `UserProfile[]` — mobile bridge and, since #1684, a Tauri command too. Many profiles in ONE `POST /v1/directory/users` (unknown ids left out). Mobile's avatar store batches every user a render pass does not know the picture of into one call (`mobile/lib/avatarStore.ts`); both apps' who-reacted views (`useUserProfiles`) name every reactor of a message with one call.
- `update_user_profile(user_id, username?, preferred_name?, phone?, avatar_url?)` — the DS update is a COALESCE, so `None` leaves a field as it is. **An empty `avatar_url` clears the picture**: every client reads `""` as none (desktop's `useAvatarBlobUrl` is disabled for it, mobile's `avatarHash` returns null).
- `search_user_by_username(query)` → `User | null` — a username OR an email, resolved by the DS's `directory::user_by_identifier` (`POST /v1/directory/users`): an identifier containing `@` matches `email` only, anything else matches `username` only, exact. Never `username OR email` — that predicate's first row was won by an account whose username was the target's email address (see `database.md` → users).
- `get_preferences(user_id)` → JSON string
- `save_preferences(user_id, preferences_json)` — a top-level merge on the DS, not a replacement (#1650): keys the JSON leaves out are kept, a key set to `null` is deleted. See `database.md` → user_preferences. The DS itself reads one key from the blob: `reaction_notifications` (`off` / `dms` / `all`, absent = `dms`, #2531), to decide whom a reaction notifies.
- **Profile pictures (`commands/avatar.rs`).** Desktop sets one with `upload_public_file(prefix = avatars/<uid>)` + `update_user_profile(avatar_url = key)` and draws it through `get_public_file_url` (loopback, encrypted at rest). Mobile has no loopback server and uses four **mobile bridge only** arms instead: `upload_avatar(user_id, path, px, dest_dir?)` → `{ key, uri }` (decodes under limits, applies EXIF orientation, crops the centred square, scales to ≤ 1024, re-encodes JPEG — PNG when transparent — which drops every EXIF tag, uploads under the same content-addressed key, saves it on the profile, and writes the new picture's renditions under `dest_dir` so it shows without a download); `get_avatar_path(user_id, key, px, dest_dir)` → `file://` (two `stat`s when the rendition is on disk; else a device-signed presign GET, the sha256 checked against the key, ONE decode cut into every rendition `AVATAR_RENDITIONS` = 128/256/512 px, written atomically as `<uid>_<sha256>_<px>.<jpg|png>`; a user's other pictures stay, since a main picture and per-group alias pictures (#2003) are drawn side by side and the app's store `mobile/lib/avatarStore.ts`, keyed by hash, deletes a main picture it replaced); `remove_avatar(user_id)` (writes the empty key); and `upload_avatar_image(user_id, path, px, dest_dir?)` (#2003: `upload_avatar` without saving the profile, for a group alias picture). Only `avatars/<uid>/<hex64>.<png|jpg|jpeg|gif|webp>` is accepted; a legacy mutable `avatars/<uid>` key draws the letter avatar on mobile.
- ~~`upload_avatar(user_id, file_data, file_name, content_type)`~~ / ~~`get_avatar_url(user_id)`~~ — the 2026-08 inventory's guesses; **neither shape exists** (the mobile `upload_avatar` above is a different, path-based arm) anywhere in `pollis-core` or `src-tauri` as of 2026-08-03 (#714). Struck out rather than replaced with a guess: `avatar_url` is a field on the user profile returned by `get_user_profile`; whatever writes it is not one of these two commands. Trace it from `frontend/src/hooks/queries/useUserProfile.ts` before documenting a replacement.

## groups (`commands/groups/`)
- `list_user_groups(user_id)` → `Group[]`
- `list_user_groups_with_channels(user_id)` → `GroupWithChannels[]`
- `list_muted_channels(user_id)` → `string[]` — **#1431.** The channel ids this account muted and is still a member of (`POST /v1/read/channel-mutes`). Account state on the DS, so every device reads the same list; the DS sends `channel_mutes_changed` to the owner's inbox after each change, and both clients refetch on it.
- `get_notification_content()` / `set_notification_content(mode)` — **#1599, mobile bridge only.** What a rich push may show: `full` (default), `name`, `none`. Device-local (`ui_state`). Setting it also writes or deletes the mobile DB-key escrow (`notify/escrow.rs`, whitepaper §3.8). The headless fetch itself is the C function `pollis_notify_fetch`, not a command; see `notifications.md` → "Rich push".
- `list_group_aliases(group_id, requester_id)` → `GroupAlias[]` — **#2003.** Every per-group alias in the group, members past and present (`POST /v1/read/group-aliases`). Empty for a non-member, so every surface falls back to main profiles. Each read also refreshes the local `group_alias_cache` that a push for the group names the sender from. `GroupAlias { group_id, user_id, display_name?, avatar_url? }`; a `null` field (or no row) means "use the main profile".
- `list_my_aliases(user_id)` → `GroupAlias[]` — **#2003.** Every alias this account owns, including in groups it left (`POST /v1/read/my-aliases`).
- `set_group_alias(user_id, group_id?, display_name?, avatar_url?)` — **#2003.** Write the caller's alias in one group, or with `group_id` omitted in every group they are currently in ("apply to all"), overwriting only the given fields (`POST /v1/group-aliases/set`). Per field: omitted leaves it, `""` clears it; clearing the last field deletes the row. Same name rules as `preferred_name`, no uniqueness; the avatar must be one of the caller's own content-addressed `avatars/<user>/<sha>.<ext>` keys. The DS wakes the group's rooms and the owner's inbox with `group_aliases_changed`.
- `list_group_roles(group_id)` → `GroupRole[]` — **#294.** The group's roles: the built-in Admin role first (`id: "admin"`, `builtin: true`, its members the group's admins), then its own, oldest first, each with its current members (`POST /v1/read/roles`); empty for a non-member. `GroupRole { id, group_id, name, mentionable, discord_role_id?, member_ids, builtin }`. See `roles.md`.
- `create_group_role(group_id, name, mentionable, member_ids)` → `GroupRole` — **#294, admins.** The name is normalized by `pollis_api::roles::role_name_from` (`Raid Team` → `raid-team`); refused with `role_name_invalid` (nothing usable), `role_name_reserved` (`admin`, `admins`, `all`, `everyone`, `here`) or `role_name_taken` (checked against a fresh read; the DS's UNIQUE is the backstop). `POST /v1/roles/create`, the client choosing the id.
- `update_group_role(group_id, role_id, name?, mentionable?)` / `delete_group_role(group_id, role_id)` / `set_group_role_members(group_id, role_id, add, remove)` — **#294, admins.** `POST /v1/roles/update`, `/v1/roles/delete`, `/v1/roles/members`, each naming the group. For the Admin role: `update` takes `mentionable` only (a name is `role_built_in`), `delete` is `role_built_in`, and `set_group_role_members` is `set_member_role` per person (admin / member). Every write wakes the group's rooms with `roles_changed` (desktop: `RealtimeEvent::RolesChanged { group_id }`); so does `set_member_role`.
- `reset_group_alias(group_id, user_id, requester_id)` — **#2003.** Delete one member's alias in one group: the owner at any time (also after leaving), or an admin of that group (`POST /v1/group-aliases/reset`). Idempotent.
- `set_channel_muted(user_id, channel_id, muted)` — **#1431.** Mute or unmute one group channel for the whole account (`POST /v1/channel-mutes/set`). The DS refuses a channel the caller is not a member of, a DM and a group id; both directions are idempotent. The push fan-out skips a muted member unless the message names them by `@username`; desktop's `notify.ts` applies the same rule to its own sounds and banners. See `notifications.md` → "Per-channel mute".
- `list_group_channels(group_id, requester_id)` → `Channel[]` — mobile bridge (desktop reads `list_user_groups_with_channels`).  **#917: members-only.** Took no caller until then, so any group's channel list was readable by anyone who named the group id. Channel names are content-adjacent metadata (`#general` says nothing, `#q3-layoffs` says a lot). Non-member → `you are not a member of this group`.
- `create_group(name, description?, owner_id)` → `Group`. Also wakes the creator's other devices with a `membership_changed` to their own inbox, after the reconcile that queued their Welcomes (`mls.md` → "A new group has no room yet"). Tests: flows `groups::a_group_created_on_one_device_wakes_the_users_other_devices`, Maestro `scripts/maestro-own-groups.sh`.
- `create_channel(group_id, name, description?, creator_id, category_id?, visibility?, member_ids?, role_ids?)` — **#2581:** `role_ids` (admins only, secret channels only) gives the new channel to roles (`admin` or role ids); their people start in it. **#2555:** `visibility: "secret"` makes a secret channel only the creator and `member_ids` (members of the group) see and read, its own MLS group (`mls.md` → "Secret channels"); absent or `"public"`, every member. Fixed at creation. Every `Channel` carries `visibility`; `GroupWithChannels.hidden_secret_channels` lists, for an admin, the secret channels it is not in as each one's policy allows (`count`: `{ id }`; `details`: also `name`, `member_count`). Refused with `secret_channel_needs_update` (naming who) when someone has no device whose build can show a secret channel. one channel kind (#2557): every channel holds text and, on desktop, can host a call, so there is no type to pass; the core writes the column's default (`text`) and no client reads `channel_type` (older clients may still send `channelType`, which is ignored). At the bottom of its block (#2031): of `category_id` when given (admins only; the DS refuses another group's category), else of the uncategorised block. Desktop's "+" on a category label and mobile's Edit mode "+" pass it. The returned `Channel` carries the `slug` the DS assigned (#2523; unique in the group, `-2`, `-3`, … on a collision); `update_channel` returns the regenerated one after a rename. Every `Channel` read carries `slug` (`null` from a DS that predates slugs). See `database.md` → `channels.slug`. Both refuse a name whose slug another channel of the group already has (#2525, `refuse_taken_name` in `commands/groups/channels.rs`, comparing by `derive_channel_slug`; a rename ignores the channel itself): `core_error:channel_name_taken: There's already a channel called <existing name>.`, worded by `errors:core.channelNameTaken` on desktop and mobile and shown as the English in the TUI. Each costs one extra group read; the DS suffix stays as the backstop for races and imports.
- `add_secret_channel_members(channel_id, user_ids, requester_id)` — **#2555.** `POST /v1/channels/secret/add`; any member of the secret channel may add any human member of its group, then the reconcile Welcomes their devices (history from the join).
- `leave_secret_channel(channel_id, user_id)` — **#2555.** `POST /v1/channels/secret/leave`; forgets the local group and wakes the channel's room so a member still online commits the removal. The last member out deletes the channel. **#2581:** someone one of the channel's roles keeps in it is refused (DS 409 `through_role`, `core_error:secret_channel_through_role`); only losing the role takes them out.
- `list_secret_channel_members(channel_id, requester_id)` → `SecretChannelMembers { members: SecretChannelMember[] { user_id, username, display_name, avatar_url, added_by, added_at, direct, role_ids }, role_ids }` — **#2555.** `POST /v1/read/secret-channel-members`; members only (anyone else gets `channel_gone`). **#2581:** `role_ids` are the roles the channel is given to; per member, `direct` is false for someone in it only through them and `role_ids` the channel's roles they hold.
- `set_secret_channel_roles(channel_id, role_ids, requester_id)` — **#2581.** `POST /v1/channels/secret/roles`: give a secret channel to exactly `role_ids` (`admin` or roles of its group). An admin of the group who is in the channel. Then catches up and reconciles, so this device adds the joiners' devices and removes the leavers'.
- `join_new_secret_channels(group_id, user_id)` — **#2581, mobile bridge.** Joins, by external commit, the secret channels of `group_id` the DS lists this account in but this device holds no group for (a role just brought it in). Desktop runs the same on the group room's `membership_changed` inside the core's realtime loop; mobile's realtime is JS, so `useInboxRealtime` calls this.
- `create_channel_category(group_id, name, requester_id)` → `ChannelCategory { id, group_id, name }` — **#2031.** A category at the bottom of the group's categories (`POST /v1/channel-categories/create`). Admin-only; the name follows the group-name rule, need not be unique.
- `rename_channel_category(group_id, category_id, name, requester_id)` — **#2031.** `POST /v1/channel-categories/rename`. Admin-only.
- `delete_channel_category(group_id, category_id, requester_id)` — **#2031.** `POST /v1/channel-categories/delete`. Admin-only. Its channels move to the end of the uncategorised block in their order; none is deleted.
- `move_channel_category(group_id, category_id, position, requester_id)` — **#2031.** Put a category at `position` (0 = top; past the end = bottom) (`POST /v1/channel-categories/move`). Admin-only.
- `move_channel(group_id, channel_id, category_id?, position, requester_id)` — **#2031.** Put a channel at `position` in `category_id`'s block, or the uncategorised block when `None` (`POST /v1/channels/move`). Admin-only; another group's category is refused. Every write above publishes `membership_changed` to the group room, which is how other members' lists follow. `list_user_groups_with_channels` returns each group's `channels` in display order (each with `category_id`) and its `categories` in order. An importer (#1180) creates categories in order, then channels into them in order, and needs no move at all: both land at the bottom.
- **Desktop only (#1179, #1180):** the three import commands below exist with the `import` cargo feature, which the desktop app has on by default (mobile and the CLI leave it off). The desktop page offers only Slack; the Discord folder path stays unoffered. See `import.md`.
- `import_preview(source, path, user_id, target?, include_archived?)` → `ImportPreview { source, path, plan, invite_sheet, target?, candidates, include_archived }` — **#1180, #1179.** `source` is `"slack"` (a workspace export ZIP or its folder), `"telegram"` or `"matrix"`; `"discord"` is refused (a server moves through `discord_move_*`). Reads it (`pollis-import`) and plans it against `target`: omitted picks the one admin-held group whose name matches the source's (a re-run), else a new group; `"new"` forces a new group; anything else is a group id (admin only). Archived Slack channels are left out unless `include_archived`. Writes nothing. Desktop-only (a phone has no export to hand); the shim requires `path` to have been chosen in this device's picker (`pathscope`). See `import.md`.
- `import_apply(source, path, user_id, target?, options?)` → `ImportResult` — **#1180, #1179.** `options` = `{ include_archived, invite_by_email }`. Re-plans against the target (never a plan from the renderer) and creates only what is missing, through the ordinary commands: `create_group` (+ icon via `upload_public_file` + `update_group`, new group only), `create_channel_category`, `create_channel` in plan order, `move_channel` only to restore order after a partial earlier run, `upload_group_emoji`, `create_group_invite_link` (7 days) unless a live link exists, and with `invite_by_email` one `invite_to_group` per planned email (`email_invites`: invited, already invited, already a member, you, no account). Per-item failures are returned, not thrown; a re-run retries them.
- `import_channel_history(source, path, user_id, group_id, channel, limit?, standard_emoji?)` → `HistoryBatch { channel, channel_id, channel_name, total, handled, posted, already_posted, pinned, files_uploaded, files_missing, files_missing_unlisted, failures, done }` — **#1179**; the one history poster for every source whose reader keeps message content (`SourceKind::imports_history`). Posts the next `limit` (default 25, at most 200) messages of one source channel (`channel` = its source id, its thread channels included) into the Pollis channel the structure import made (matched by category and name), each through `messages::send_imported_message` with the source's origin, under an id derived from (source, group, channel, source id); reply links and thread replies point at their original's derived id; pins through `pin_message`. The per-channel cursor (`<sent_at_ms>:<source id>`) and the missing-files report live in the local `kv` table (`import_history_cursor:` / `import_history_missing:`). `standard_emoji` maps standard shortcodes to the emoji (the renderer's table) for Slack's `:tada:` and reaction names. Files come from the export, or (Slack) only over https from the source's own hosts. A failed post stops the batch with the cursor before it. Admins only; the shim requires a picked `path`. See `import.md` "History: one path for every source".
- `send_group_invite(group_id, inviter_id, invitee_identifier)` — by username or email. Its core, `groups::invite_to_group` (not a command), returns the DS's answer (`InviteCreated`) instead of turning "no such user" / "already invited" / "already a member" into errors, so a batch (an import's email invites, #1179) reports each one; only `Ok` grafts the invitee's devices and notifies them.
- `get_pending_invites(user_id)` → `PendingInvite[]`
- `accept_group_invite(invite_id, user_id)` — the clients call `poll_mls_welcomes` right after it, awaited inside the same mutation, so the group can be opened (and its channels decrypted) the moment the accept settles. **#1560:** the accept is optimistic on desktop (`useAcceptInvite`) and mobile (`useAcceptGroupInvite`): `onMutate` takes the invite out of the pending list and puts the group into the `userGroups` / `userGroupsWithChannels` caches in one pass (pure rules: `hooks/queries/inviteAcceptOptimistic.ts`, twinned), `onError` restores the snapshot and the page says the accept failed, and `onSettled` returns the invalidations (plus the group's own `["groups", id]` caches), so the busy state lasts until the real rows land. The UI never shows neither the invite nor the group. Tests: `{frontend,mobile}/tests/invite-accept-optimistic.test.ts`, Playwright `e2e/invite-accept.spec.ts`, Maestro `two-client/membership/1-accept-and-post.yaml`.
- `decline_group_invite(invite_id, user_id)`
- `list_group_invites(group_id, user_id)` → `GroupInvite[]` — **#1506.** The member page's "Invited" section: every pending invite to the group, with invitee, inviter and `created_at` (newest first). Members only (an outsider gets the shared refusal); read as `POST /v1/directory/group` with `want_invites: true`, an opt-in flag so the roster and authz reads don't pay for it — an older DS ignores the flag and answers no invites.
- `revoke_group_invite(invite_id, group_id, user_id)` — **#1506.** Withdraw a pending invite (`POST /v1/invites/revoke`). The DS allows the member who sent it and the group's admins, both re-derived from the invite row, and deletes it — which takes the invitee out of the desired MLS roster (pending invitees count as present). The core then runs the same catch-up + reconcile a removal does, committing the invitee's devices (grafted in at invite time) out of the tree, and wakes the group room. The DS itself nudges the invitee's inbox: once the row is gone the revoker no longer shares a roster with them, so the broker would refuse the revoker's own publish.
- `create_group_invite_link(group_id, creator_id, expires_in_hours?, max_uses?)` → `CreatedInviteLink` — #847. Admin-only. The token is minted **client-side**; only the selector and `sha256(secret)` reach the DS. `token`/`url` are returned **once** and are unrecoverable afterwards — the server stores no secret, so there is no "re-copy" for an existing link. Both bounds `null` = unlimited.
- `list_group_invite_links(group_id, user_id)` → `InviteLinkSummary[]` — admin-only. **#875:** a non-member now errors with "you are not a member of this group" and a non-admin member with "only group admins can view invite links"; both used to return `[]`, which is the same value as "this group has no links". `get_group_join_requests` changed identically. Carries **no token field** by construction. `isLive` is computed server-side with the same `datetime()` normalisation redemption uses.
- `revoke_group_invite_link(link_id, user_id)` — one-way; keeps the first revocation timestamp. Admin of the link's own group, re-derived from the link row.
- `preview_group_invite_link(token, user_id)` → `InvitePreview { group_name }` (#1972) — `POST /v1/invite-links/preview`: the name of the group a live token would admit the caller to, so the landing asks "Join <name>?" before the press. Joins nothing and burns no use. It shares redeem's front half on the DS (`check_link`: rate limit, parse, every predicate), so it fails exactly like a redeem and every failure counts against the same per-user budget (and the same per-IP `invite_redeem` tier); it is no cheaper an oracle. A DS that predates the route answers 404, which the core turns into `group_name: None` (the generic title), so clients can ship before the DS. Desktop previews only a whole token (`frontend/src/utils/inviteToken.ts`: 16 + 43 base64url characters), so a half-typed code is never sent; mobile previews the deep link's token on arrival.
- `redeem_group_invite_link(token, user_id)` → `RedeemedInvite` — accepts a bare code, an `https://pollis.com/invite/…` URL, or `pollis://invite/…`. Adds the caller via the **same** `add_member_rows` path as invite-accept and join-request-approve, then self-heals into the MLS tree by external commit (a redeemer has no inviter to graft them). Every failure — wrong, malformed, revoked, expired, exhausted — returns the identical `INVITE_LINK_ERR`; only rate-limiting (429) is distinguishable, and only because it describes the caller, not the token.
- `request_group_access(group_id, requester_id)` — creates a pending join request. (Documented here as `request_to_join_group` until #714; that name has never existed in the tree.)
- `approve_join_request(request_id, approver_id)`
- `reject_join_request(request_id, approver_id)`
- `remove_member_from_group(group_id, user_id, actor_id)`
- `leave_group(group_id, user_id)`
- `set_member_role(group_id, user_id, role, requester_id)` — promote/demote; requester must be an admin, `role` is `'admin' | 'member'`. (Was documented as `update_member_role`; corrected in #714.) Demoting the group's only admin is `last_admin` (#2580: the schema keeps every group an admin; `roles.md`).
- `get_group_members(group_id, requester_id)` → `GroupMember[]` — **#917: members-only.** The headline exposure of that issue: this took no caller at all, so any signed-in user who named a group id got the full roster including usernames and avatar URLs, and ids were enumerable because every client held a whole-DB read-only Turso token (#987 removed that token; the roster is now re-derived server-side by `POST /v1/read/group` before it answers). Non-member → `you are not a member of this group` (an error, not `[]` — same reasoning as #875). (Was documented as `list_group_members`; corrected in #714.)
- `search_group_by_slug(slug)` → `GroupPreview` — finds the group whose name derives to `slug`; **errors** if there is no match (it is not a list-returning search). (Was documented as `search_groups(query)` → `Group[]`; corrected in #714.)
  - **#917: deliberately NOT membership-gated — narrowed instead.** This is the discovery step of the join flow (`SearchGroupPage` → `request_group_access`), so a membership check would delete the feature rather than harden it: you search for a group precisely because you are not in it. The guard is therefore the *shape*. It used to return the whole `groups` row; it now returns `GroupPreview` — `{ id, name, description }`, exactly what the join prompt renders.
  - `owner_id` (names a specific user — the roster leak in miniature) and `created_at` (no consumer) are gone. Member count was considered and **deliberately not added**: no consumer, and a per-group population figure is exactly what a slug-enumerating client would want.
  - `GroupPreview` is a distinct struct rather than a trimmed `Group`, so "which fields may an outsider see" is answered once by the type and a field added to `Group` cannot leak here by accident.
  - Still discloses *whether* a group exists at a guessed slug — inherent to slug lookup, and the same trade Discord's vanity invites and Slack's workspace URLs make. O(rows) per call (`derive_slug` is Rust, not SQL, so it cannot be an indexed lookup), and since #987 it runs on the DS, where it shares the tightest rate-limit tier with `account-probe`: those two are the only endpoints whose INPUT is guessable, so the generic write backstop was the wrong bound for them — exactly as it was for invite redemption (#847). `derive_slug` itself moved to `pollis-api` so client and server derive the same slug from the same code rather than from two copies.
- Also registered but undocumented here: `update_group`, `delete_group`, `update_channel`, `delete_channel`, `get_group_join_requests`, `get_my_join_request`. See Appendix A.
- **#917 — group READS take a caller.** #875 unified the *inconsistent* authz on group writes and admin-gated reads; #917 closed the reads that had *no* authz at all. `get_group_members`, `list_group_channels` and `list_group_emoji` each gained a `requester_id` and an `authz::require_member` call; `search_group_by_slug` kept its open access and lost fields instead (see above); and the DS's `apply_create_join_request` began re-deriving group-existence and not-already-a-member server-side rather than documenting them as client-side. Per-endpoint reasoning lives in the doc comments — the rule was decided per endpoint, not applied as a blanket guard.
  - **The residual #917 named is now closed (#987).** That entry used to end: the client's Turso token was short-TTL and read-only but **whole-DB**, so a user who ignored these commands and ran their own `SELECT * FROM group_member` still read any group's roster — the guards made group metadata *un-served by the app*, not *unreadable*, and closing the gap needed a row-scoped token nobody had built. #987 took the other route and removed the credential entirely: there is no client token to scope, `pollis-core` cannot open a database connection, and `POST /v1/read/group` re-derives membership server-side before it answers. The client-side guards stay as the first chokepoint (a wrong answer should fail here, close to the caller, not only at the DS), but they are no longer the *only* enforcement. See the "bound on every read guard" section in `pollis-core/src/commands/groups/authz.rs`.
- **Authorization preflight (#875):** every group-scoped command routes its membership/role check through `pollis-core/src/commands/groups/authz.rs` (`group_role` / `require_member` / `require_admin` / `require_target_member` / `channel_group_role`). One wording for "not a member" (`you are not a member of this group`), one shape for "not an admin" (`only group admins can {action}`). It is a preflight for the error message, not the enforcement point — the DS re-derives the same role from `group_member` and answers 403 (`pollis_delivery::groups::{group_role, is_admin}`, now also used by `emoji.rs`, which previously kept a copy that swallowed a decode error into a silent deny).

## messages (`commands/messages.rs`)
- `send_message(conversation_id, sender_id, content, reply_to_id?, thread_id?, sender_username?, message_id?)` → `Message` — **durable since #1335**: the local `message` row is written FIRST, as `send_state = 'pending'` with an empty ciphertext, before any network work (resolve, MLS catch-up, seal, DS post); delivery fills the ciphertext and clears the state; a transient failure is retried in place (2 s / 5 s / 15 s) with the row still `pending`, and `'failed'` is written once those are spent, the OS says offline, or the app leaves for the background (#2055). `message_id` (a ULID from `new_message_id`) lets the renderer name the message before it calls, so its optimistic stub and the stored row are one message; a repeat call with the same id is idempotent. `attachments?: OutgoingAttachment[]` (`{ path | stagedId, filename, contentType, blurhash?, width?, height?, sensitive? }`; `sensitive` (#1568) becomes the `_att` entry's `sens: true`, omitted when false) hands the UPLOAD to the outbox too: the bytes are stored encrypted with the row before any network work and `content` is then the caption. Thread replies take the same path. A failed attempt is `failed`, or `rejected` when no retry can fix it. See [MLS → The durable outbox](mls.md#the-durable-outbox-1335).
- `new_message_id()` → `String` — a fresh ULID for the renderer's next send (#1335), minted in Rust so it carries the crate's randomness (it is the envelope id the DS dedupes on).
- `retry_message(message_id)` → `Message` — deliver an unsent message again, under the same id; the renderer's Retry. The row reads `pending` from the call on and gets the same in-place retries as a send (#2055).
- `discard_unsent_message(message_id)` → `bool` — throw away an unsent message; waits out an attempt in flight. A row that was ever sealed may have reached the DS, so it is first withdrawn from everyone (`retract_for_everyone`: redaction + envelope removal, a no-op when nothing landed) and the discard fails rather than leave a delivered copy the sender could still have deleted — unless the withdrawal fails for good (no longer a member, conversation gone), when the row is removed anyway. `false` when there was nothing unsent under that id. `delete_message` on an unsent row routes here.
- `flush_outbox()` → `OutboxReport { delivered, failed, edits_delivered, edits_failed }` — deliver every `pending` / `failed` message, oldest first, then every queued edit (#1555); `rejected` ones (a refusal no retry fixes) are left to the user. Single-flight but never lossy: a call that arrives while a drain runs makes that drain go round once more (or drains itself if the last pass already ended) and returns the resulting report, which covers every pass of that drain (before, only its last, usually empty, pass, so a renderer that waited never saw the rows it delivered). Mobile re-reads its rows after every flush anyway, for cores built before that fix. Spawned by `unlock` (every cold start) and called by both renderers after launch, on a realtime reconnect, on the browser `online` event (desktop) and on returning to the foreground (mobile). Event-driven; nothing polls.
- `read_thread_messages(thread_id)` → `Vec<ChannelMessage>` — one thread's replies, oldest-first, local-only (#825)
- `list_thread_summaries(conversation_id)` → `Vec<ThreadSummary>` — reply count + last-reply time per thread root; read from the partial `idx_message_conversation_thread` alone (#2172), so a channel open touches only its thread replies
- `get_channel_messages(user_id, channel_id, limit, cursor?)` / `get_dm_messages(user_id, dm_channel_id, limit, cursor?)` → `MessagePage` — ingest, then the page. The CLI's read path and the flows harness only: since #1763 neither app registers them (both call `ingest_*_envelopes` and `read_*_messages`). An ingest that cannot reach the DS (`ds_client::is_transient`: the link, a timeout, a 5xx) leaves the stored page to be read as it is (#2469); any other failure is the read's.
- `read_last_messages(conversation_ids)` → `Vec<ChannelMessage>` — the newest message in each of the given conversations, in ONE call (#874). Drives every sidebar preview row (channels, DMs, DM requests): the previous shape was one `read_channel_messages` / `read_dm_messages` per ROW, re-fired on mount, on window focus and on every `deleted_message` event. One `prepare_cached` indexed `LIMIT 1` per de-duplicated id on `idx_message_conversation_order_v2`, all under one `local_db` lock, plus one batched username hydration (#2171; it was a `ROW_NUMBER()` window that sorted every row of every listed conversation, ~0.7 s at 100k messages). Rows come back in the order asked. Conversations with no local messages are ABSENT from the result — the caller keys by `conversation_id`, so a null placeholder would be a second spelling of the same answer. Ordering key matches `read_local_channel_page` exactly, so a preview and the top of the opened conversation cannot disagree.
- `edit_message(message_id, conversation_id, sender_id, new_content)` — **durable since #1555**: the edit is stored in `outbox_edit` before any network work and the local row takes the new text only once the DS holds the envelope; reads show the pending text with `edit_state` (`pending` / `failed` / `rejected`) meanwhile. A failed attempt returns the error and leaves the edit queued for the drain. See [MLS → The durable outbox](mls.md#the-durable-outbox-1335).
- `delete_message(message_id, user_id)` — hard-deletes the envelope on Turso + the sender's local row. Both branches (self and admin) build the `POST /v1/messages/delete` body through the one `delete_message_body(...)` helper so `actor_id` cannot be forgotten on either — see "Every DS write body must NAME ITS ACTOR" above; it was missing on both before #875, which made deletion 403 on any `require_auth = false` deployment. If the message had attachments (`_att` in the plaintext JSON payload), the client sends `/v1/attachments/delete` for each, best-effort. The delete itself released the message's references (`attachment_ref` rows, released only by a delete of their message for everyone, #1881); that call has the DS remove each file now that nothing references it — R2 object first, then the row. The client never deletes the R2 object, and keeps no local reference count: cross-user references are invisible locally, since attachment metadata lives inside the MLS-encrypted payload. Since #1382 every upload is its own object under a random file id, so there is no shared dedup row to re-register.
- `add_reaction(message_id, user_id, emoji)` / `remove_reaction(message_id, user_id, emoji)` — DS writes (`/v1/reactions/add` / `remove`). Since #2531 the add reads the local row's author and, when it isn't you, sends it as `notify_user_id`, so the DS can notify them (`notifications.md` → "Reaction notifications (#2531)"); a remove never notifies.
- `get_reacted_message(conversation_id, message_id, user_id)` → `ReactedMessage { held, not_mine, text, body_key }` — **#2531, Tauri only** (phones quote the message from the rich fetch). What a reaction notification may quote of the reacted message, from the local DB only: `held` whether this device has it, `text` its push-style preview (formatting stripped, ≤ 200 chars; `null` when not held, deleted, or only an attachment placeholder), `body_key` its attachment kind, and `not_mine` true when this device holds it and someone else wrote it, or files it under another conversation than `conversation_id` (the notification is then dropped). The rich push fetch uses the same function.
- `get_reactions(message_id)` → `Reaction[]` — one message's pills (a DS read). Desktop calls it only for a row whose cache is cold and that no page batch covered; mobile no longer calls it.
- `get_reactions_for_messages(message_ids)` → `{ [message_id]: Reaction[] }` — **#2115, Tauri + mobile bridge.** Many messages' reactions in ONE `POST /v1/messages/lookup` (`reactions_for`; chunked at 200 ids per request, the requests concurrent; a page is 50. The DS reads each request in one statement per 100 ids, the gate folded in — #2232: it had read per id, ~3 serial Turso reads each, ~13 s per call in a 900-message DM). Every requested id has an entry, `[]` when it has none, so "loaded, no reactions" differs from "not loaded". Reactions live on the DS, not the local DB, so each page needs this one round trip. Desktop's messages query calls it for each page and seeds every row's `["reactions", id]` cache as that row's in-flight fetch (`frontend/src/hooks/queries/reactionPrefetch.ts`); a first open waits up to 150 ms for it before painting, and `MainContent` batches older pages and new arrivals the same way. Mobile keeps one map per conversation (`mobile/hooks/queries/useReactions.ts` + `reactionBatch.ts`): a refresh re-reads the loaded ids in one call, and a new page or message reads only the ids the map lacks. The CLI reaches the same core function directly (`pollis-tui/src/data.rs`).
- `read_messages_around(conversation_id, message_id, limit?)` → `MessagePage` — a page CENTRED on one message (#850), `limit` before and `limit` after, anchored on `(sent_at, id)` because that is the order the log renders in. The jump-to-message read path: a search hit or permalink almost by definition points outside the loaded window, and the renderer's windowing can only reveal a row the query already holds. A message this device does not hold yields an empty page — the same honest answer `resolve_message_permalink` gives.
- `read_messages_after(conversation_id, cursor, limit?)` → `MessagePage` — the forward page read (#1039): the oldest `limit` (default 50, max 200) rows strictly NEWER than `cursor`, returned newest-first like every other page, with `next_cursor` = the newest row returned iff the page came back full (a short page is the tail this device holds, and an empty one never carries a continuation). Exclusive of the cursor row and tie-broken on `id` like the backward read, so walking forward from a `read_messages_around` page's head and backward from its `next_cursor` visits every row exactly once. This is what lets a jump-to-message window page toward the present until it rejoins the live tail instead of being merged with it. Local SQLite only — page reads never touch the DS.

### Search (#850, `commands/messages/search.rs`)
- `search_messages(query, conversation_id?, sort?, limit?, cursor?)` → `SearchPage` — FTS5 over the local index, NOT a `LIKE` scan. `sort` is `recent` | `relevant`; omitting it lets Rust pick (relevance globally, recency inside a conversation) and the page reports what it used. `query` is PARSED (`from:`, `in:`, `before:`/`after:`/`on:`, `has:attachment`, `has:link`) and re-emitted as a well-formed FTS5 expression — raw user text must never reach `MATCH`. Returns `total` (all hits, not the page), an offset `next_cursor`, and on the first page a `corpus` describing what this device actually holds. Full article: [Message Search](./search.md).
- `rebuild_search_index()` → `()` — drop the FTS index and rebuild it from `message`. The Preferences escape hatch for index drift; the first unlock of each build already repairs silently when `integrity-check` fails (#2175).

### Read state (#844, `commands/messages/read_state.rs`)
- `get_unread_counts(user_id)` → `UnreadCount[]` — one entry per conversation with something unread; a conversation with nothing unread is ABSENT rather than zero, so the result is the complete badge set. Derived by counting local `message` rows past the conversation's cursor (`(m.sent_at, m.id) > (c.last_read_at, c.last_read_message_id)` — a row-value compare matching the list's `ORDER BY sent_at DESC, id DESC`), excluding your own and deleted messages and any message from another platform (one with an origin: imported history or a bridge's forward, #2429). Computed from `idx_message_conversation_order_v2` alone (#2171): a loose index scan over the conversations, then one ranged count per conversation from its cursor, so it reads a few index pages per conversation rather than every stored message.
- `mark_conversation_read(conversation_id, user_id)` → `bool` — names the CONVERSATION, never a position: Rust resolves the newest message itself, so the renderer cannot assert a cursor pointing at a message that does not exist or is not the newest. Returns whether the cursor moved; a move schedules the debounced cross-device push, and (#1508) a debounced `POST /v1/push/dismiss` so the conversation's push notifications clear from the account's phones — from every client, desktop and TUI included (see `notifications.md` → "Clearing read push notifications").
- `report_push_activity(user_id, active)` → `()` — **desktop (#2056).** This window is, or is no longer, in use (focused, visible, not idle); `POST /v1/push/activity`. While any device of the account is active the DS holds its phone pushes and sends what is still unread once none is. Called by `useActivityReport` on change and at most once a minute on input; best-effort (an older DS answers 404). See `notifications.md` → "Fire and clear rules across devices".
- `dismissed_push_handles(user_id, handles)` → `string[]` — **mobile bridge only (#1508).** Which of the tray's notification handles were read since on any device (`POST /v1/push/dismissed`, at most 100). The phone asks on landing in the app and on every return to the foreground and clears those, covering a silent dismissal push that never arrived.
- `ingest_channel_envelopes(user_id, channel_id)` / `ingest_dm_envelopes(user_id, dm_channel_id)` → `ChannelMessage[]` — **#1628.** Besides storing what is new, they report the news a realtime wake may announce: per conversation of the group (a channel ingest covers every sibling channel), the newest message stored for the FIRST time since the call began that is someone else's, not deleted, and past the read cursor (`read_state::newest_unread_of`). Empty for a wake that brought a receipt, an edit, a replay, or a message already read on another device. Catch-ups of one group are single-flight (#1629), so the call that caused a pass may only have joined it; the answer therefore does not come from the caller's own pass but from `messages::news`, a per-`AppState` ledger every pass records its newly stored inbound ids into. A wake marks the ledger before its ingest and takes what its group's passes stored since; taking removes them, so two wakes sharing one pass announce a message once, and what a launch catch-up stored before the wake began is never its news.
- `ingest_missed_channel_envelopes(user_id, channel_id)` → `(ChannelMessage & { mention?: 'user' | 'all' })[]` — the same ingest for a realtime reconnect (desktop). The `user_mention` / `all_mention` pings of the outage were lost, so each conversation reports its newest unread message that names this user (by `@username` or a `@role` they are in), else its newest `@all`, else its newest (`news::take_missed`).
- `refresh_read_cursors(user_id)` → `string[]` — **#1628.** Converge with the account's other devices: pull the encrypted cursor blob from the DS, merge it (`max()` per conversation — cursors never rewind), and push the merged set back **only if this device then holds a position the blob lacks** (`is_ahead_of`). Returns the conversations whose cursor moved here, so the caller refetches unread counts, clears a status-bar alert for a conversation now read (desktop) and dismisses its tray notifications (mobile). Desktop runs it at startup, on every window focus, on `realtime_reconnected` and on the DS's `read_cursors_changed` nudge; mobile on landing in the app, on every return to the foreground, on `realtime_reconnected` and on the nudge. Event-driven, never polled; concurrent calls share one run plus one trailing run in each renderer, and one converge at a time in the core.
- **Pull before push (#1628).** The DS row is last-writer-wins, so every push — the debounced one after `mark_conversation_read` included — goes through the same converge: pull, merge, then push the merged set. Before #1628 the debounced push uploaded this device's set alone, so a desktop that had been running for days rolled back reads the phones made since it launched, and the badge came back on the next relaunch. Pinned by `src-tauri/tests/flows/read_sync.rs` (`a_stale_device_cannot_roll_back_a_read_made_on_another`). A narrow window remains when two devices push within one round trip of each other; the loser still holds its position locally and pushes it with its next converge (it is then ahead), and the `read_cursors_changed` nudge that follows every save makes that happen promptly.
- **One queued push per app, freed on drop.** The "push already queued" slot lives on `AppState` (`read_cursor_push_queued`) and is held by a `PushSlot` guard whose `Drop` frees it, so a push cancelled mid-debounce (its runtime shut down) can't leave it claimed, and one app's queued push can't swallow another's in the same process (the flows binary runs many devices in one process). The debounced task runs under `spawn_background`, so `settle_background` waits for it; the `read_sync.rs` tests settle instead of sleeping past the debounce. Pinned by `another_devices_queued_push_never_swallows_this_ones` and the `read_state` unit test `a_push_cancelled_mid_debounce_frees_the_slot`.
- **The nudge.** After every accepted `POST /v1/read-cursors/save` the DS sends a content-free `{"type":"read_cursors_changed"}` to the owner's `inbox-<user>` room (DS-originated, like `channel_mutes_changed`; a participant-published copy is dropped by `dispatch_data` and by mobile's `isTrustedOrigin`). It tells the LiveKit server only what the save already told the DS: that this account's read state changed, and when. Old clients ignore the unknown type, and since the DS sends it, a read on an old phone still nudges a new desktop.
- **Mobile (#1422):** these are bridge arms (same camelCase args), driven by `mobile/hooks/queries/useUnread.ts`. `get_unread_counts` is re-read on landing in the app (sign-in, unlock, cold start), on every return to the foreground and after every ingest (push receipt, live wake, resume / reconnect catch-up) and replaces `appStore.unreadCounts` whole; `mark_conversation_read` runs wherever a badge is cleared and from the chat screen itself (on focus, on blur, and as messages arrive while it is open); `refresh_read_cursors` runs as listed above, and each conversation it moved gets `dismissConversationNotifications` (#1508's tray clear, for a running app).

### Verification sync (#2482, `commands/verification_sync.rs`)
- `refresh_verifications(user_id)` → `string[]` — converge the account's safety-number decisions with its other devices, exactly as `refresh_read_cursors` does for reads: pull the sealed blob (`POST /v1/read/verifications`), merge per contact (later `decided_at` wins, a tie goes to "not verified"), apply to the pins, and push the merged set (`POST /v1/verifications/save`) only if this device holds a decision the blob lacks. Returns the contacts whose verified flag changed here, so the caller re-reads shields and safety numbers. Same triggers on both apps as `refresh_read_cursors` (startup / landing, focus / foreground, `realtime_reconnected`) plus the DS's `verifications_changed` nudge; `set_contact_verified` records the decision and converges in the background itself. Mobile bridge arm with the same camelCase args (`mobile/hooks/queries/useSafety.ts`). Full rules: safety.md → "Across your own devices".
- The blob reuses the read-cursor seal (`messages::seal_account_blob` / `open_account_blob`, account-key HKDF with `info` `pollis-verification-sync-v1`).

**The cursor syncs as ciphertext, unlike preferences.** `save_preferences` puts plaintext JSON in Turso's `user_preferences`; a read cursor must not go the same way, because `(conversation_id, last_read_at)` rewritten on every open is a timestamped log of which conversations a human reads and when. So the payload is padded to a size bucket (`commands::messages::framing::pad`, reused rather than reinvented) and sealed with AES-256-GCM under a key derived by HKDF-SHA256 from the **account identity key** — the key that represents the human, that every device of the account already holds, and that the DS has never seen in the clear. Same construction as the `account_recovery` wrap, different `info` string (`pollis-read-cursor-sync-v1`) so the one key cannot be repurposed across the two uses. Transport is `POST /v1/read-cursors/save` + `POST /v1/read/read-cursors`; the DS validates the blob's envelope (base64, 12-byte nonce, ≤ 256 KiB) and nothing about its contents, because it holds no key for it. Residual leak, stated plainly: the server sees that the blob changed, its size bucket, and when.

## dm (`commands/dm.rs`)
- `create_dm_channel(creator_id, member_ids)` → `DmChannel` — seeds creator's `accepted_at` as now, other members' as NULL (pending request). Rejects with `"message request pending"` if a block exists in either direction with any proposed member.
- `list_dm_channels(user_id)` → `DmChannel[]` — only channels where the caller has accepted (`accepted_at IS NOT NULL`) and neither party has blocked the other. **Sorted by latest activity (#1838)**, newest first: each DM's `last_activity_at` is the newest `sent_at` among its local `message` rows (sent or received, any row kind; `latest_sent_at_on`), else its `created_at`, and `sort_by_activity` orders by that instant (RFC 3339 or SQLite `datetime()` form, compared as instants; unparseable last) with ties broken by id descending, so the order is total and identical on every client (desktop, mobile, `pollis-tui`). With no local DB open the list still returns, by creation time. The DS bootstrap order is ignored; requests (`list_dm_requests`) and the block filter are unchanged. Groups and channels have no activity order to share. **Live moves** never re-read this (it is a DS round trip): the clients' twin `utils/dmActivity.ts` / `mobile/lib/dmActivity.ts` (`bumpActivity`, held byte-identical by `mobile/tests/dm-activity.test.ts`) patches the cached list with the same order — on a send as it starts (`useSendMessage` `onMutate`), and, when a DM gains stored rows, from one `read_last_messages` call (`refreshDMActivity`): on desktop after the DM ingest a `new_message` wake runs; on mobile after every DM ingest (`useIngestConversation`: the wake, the reconnect / resume / landing catch-ups, opening a DM) and from `usePersistedFeed` (the core's `wait_persisted` feed), which also catches rows stored by another path such as Android's in-process push fetch. Hooking only the wake missed a message Android's push fetch stored first. Activity only moves forward, so an edit, a receipt or opening an old DM moves nothing. Pinned by `dm::activity_order_tests` and `e2e/dm-activity-order.spec.ts`; mobile by `.maestro/two-client/dm-order/` (`scripts/maestro-dm-order.sh`).
- `list_dm_requests(user_id)` → `DmChannel[]` — channels where the caller's `accepted_at IS NULL` and no block exists with the other participant(s).
- `accept_dm_request(dm_channel_id, user_id)` — idempotent; flips the caller's `accepted_at` to now. The conversation then appears in `list_dm_channels`.
- `get_dm_channel(dm_channel_id)` → `DmChannel`
- `leave_dm_channel(dm_channel_id, user_id)` — if the last member leaves, channel + envelopes are cleaned up.

## blocks (`commands/blocks.rs`)
- `block_user(blocker_id, blocked_id)` — idempotent. Inserts `user_block` row and resets `accepted_at = NULL` on the blocker's `dm_channel_member` rows for every DM shared with the blocked user (so after unblock those conversations reappear as requests).
- `unblock_user(blocker_id, blocked_id)` — deletes the `user_block` row. DM history becomes visible again and un-accepted channels surface in `list_dm_requests`.
- `report_user(reported_id, reason, conversation_id?, message_id?, also_block)` (#1213) — `POST /v1/reports` with the reporter (this device's user), the reported account, a reason (`spam` | `harassment` | `illegal` | `other`) and optionally the conversation + message ids. **Never message text**: the wire type and `user_report` have no field for it. `also_block` then runs `block_user`. The DS refuses a self-report, a forged reporter, a message id without its conversation, a conversation the reporter is not in, an unknown account, and more than 20 reports per reporter per day; it emails support@pollis.com (ids only; a dev DS — one with `DEV_OTP` — prefixes the subject `[dev]` and points the suspend command at `DOPPLER_CONFIG=dev`) and stores the row. Desktop: message menu → Report, profile → Report, page `/report/$userId[/$conversationId/$messageId]`. Mobile: long-press → Report, user screen → Report, screen `app/report.tsx`.
- `list_blocked_users(user_id)` → `BlockedUser[]`
- Enforced in: `create_dm_channel`, `send_message` (DM only — group-channel sends are not gated), `send_group_invite`. All three return the identical string `"message request pending"` so the sender cannot infer which gate rejected them.

## bookmarks (`commands/bookmarks.rs`)

Saved messages and message permalinks (#854). **Every command here is device-local**
— pure rusqlite against the encrypted local DB (`bookmark` table in
`db/local_schema.sql`). None of them touch the DS or Turso, and no DS endpoint backs
any of them.

- `unsave_message(message_id)` → `bool` — true if a bookmark was removed. Works even
  when the message body is gone, so an unavailable saved item stays removable.
- `toggle_saved_message(message_id)` → `bool` — returns the saved state *after* the
  flip, so the caller never re-reads to know what to render.
- `list_saved_messages()` → `SavedMessage[]` — newest save first, LEFT JOINed to the
  local message body. A bookmark deliberately outlives retention eviction and soft
  delete: those rows come back with `available: false` and `content`/`sender_id`/
  `sent_at` all `null`, rather than vanishing from the list or rendering a blank body.
- `resolve_message_permalink(conversation_id, message_id)` → `PermalinkTarget` —
  resolves `pollis://m/<conversation_id>/<message_id>` **strictly against the local
  database**.

  There is deliberately **no server-side permalink lookup, and none may be added** — a
  "fetch this message by id" endpoint is exactly what would turn a permalink from a
  harmless pointer into a leak. A permalink grants nothing, so forwarding one to a
  stranger is safe.

  Resolution requires the message to exist locally **and** to be in the conversation
  the link claims, so a caller cannot pair a real message id with a guessed
  conversation id to confirm where it lives. Every failure mode — unknown message,
  evicted message, mismatched conversation — returns the byte-identical
  `{ found: false, conversation_id: null, message_id: null }`, so the command cannot be
  used as an existence oracle.

  A device that was not in the MLS group when the message was sent never received the
  key material, so it never decrypted the envelope and never wrote it locally. The miss
  is therefore *cryptographic*, not a permission check — accepted loss (1) in
  `CLAUDE.md`.

## export (`commands/export.rs`)

On-device plaintext export (#856): one conversation, or the whole account, written as
a JSON file to a path the user picked in the OS save dialog. **Strictly device-local**
— pure rusqlite against the encrypted local DB; no DS, no Turso, no R2. The module's
own test scans its source for the network helpers (`ds_client`, `ds_post`, `ds_reads`,
`reqwest`, `presign`, `r2::`) so that stays true.

Every write goes through `private_fs` (0600 files, 0700 directories), never the process
umask (#1093) — an export is the one artefact holding full plaintext history and every
attachment, and it lands wherever the picker pointed, often a shared-machine directory.
A second source scan bans `std::fs::write` / `File::create` / `create_dir_all` in
`export.rs` and `export_fetch.rs` so the next write site cannot regress it.

- `export_archive(path, conversation_id?)` → `ExportSummary` — `conversation_id`
  narrows to one conversation; `null` is the full account archive (which also carries
  the Vault). `path` must be absolute (a dialog result); the file is written to a
  sibling `.part` and renamed into place, so a failed write never leaves a truncated
  archive. Returns `{ path, conversations, messages, attachments, vault_entries, bytes }`.

**Shape** (`format: "pollis-archive"`, `version: 1`): `account { user_id, username }`,
`conversations[] { id, kind, name, group_id, group_name, peer_user_id, messages[] }`,
`vault[]`. Each message carries `text`, `attachments[] { name, content_type, size_bytes,
content_hash, storage_key, sha256, key_version }` (`content_hash` is the random file id,
`sha256` the plaintext digest, `key_version` the file-key-ring version, `0` = Vault; the
last two are `null` for a reference from before #1382), reply/thread ids, timestamps, `saved` (bookmark) and
`receipts[]`. Since #2109 a new attachment carries `version: 2` instead of `key_version`
(a shared object, keyed by its `sha256`). Names come from `conversation_cache` / `user_cache` — a conversation the
cache never learned still exports, with `name: null`. A deleted message exports as a
tombstone (`text: null`, `deleted_at` set), never its last body. The `{"_att","_txt"}`
envelope is unpacked; a body that merely starts with `{` is kept as text.

**What it is not.** Not key backup, and not history sync: it reads plaintext this
device *already* decrypted, so accepted losses (1) and (2) in `CLAUDE.md` apply to the
archive exactly as they apply to the message list. Ciphertext, `mls_kv`, `identity_key`,
`pin_key_cache`, `contact_verification` and the keystore are never read
(`archive_never_carries_key_material` seeds each with a marker and asserts none reach
the file). **No import command exists and none may be added** — a reader for this
format would be the backup channel #856 forbids; `there_is_no_import_command` and
`frontend/tests/export-archive.test.ts` guard both halves.

**Attachments.** Every reference carries its metadata plus a deterministic `file`
name (`<hash[..16]>-<sanitised name>`, one safe path component). Bytes are written to
the sibling `<archive>-files/` directory for every distinct attachment whose decrypted
copy is **already in this device's media cache** — looked up for the unlocked user *by
name* (`r2::find_cached_file_for_user`, the #1000 lesson), decrypted under `db_key` and
re-verified against its `sha256` before being vouched for; anything that fails is reported
missing rather than aborting. Still zero network. The summary returns `files_dir`,
`attachments_written` and `attachments_missing[]` (the exact list the opt-in fetch
takes). The JSON never claims a file exists — the filesystem is the source of truth.
The archive holds no file key in its object names: `content_hash` is the object's name (a
random file id before #2109, `v2-` + the ciphertext's SHA-256 since). A v2 attachment's
`sha256` IS the input its key is derived from, so the archive (plaintext by design, written
where the user chose) can open v2 files it lists, exactly as it already holds their decrypted
bytes. Fetching a missing v1 attachment later needs a device that can still open the
conversation's file key ring (or, for Vault files, the account key); a v2 one needs only the
archive entry. A pre-#1382 reference (no `sha256`/`key_version`)
is not listed as missing — its object can no longer be opened.

## export_fetch (`commands/export_fetch.rs`)

The **opt-in second step** of the export, and the one place the feature touches the
network. A separate module and command on purpose: `export.rs` stays scannable as
strictly local, and the default path never comes here.

- `fetch_export_attachments(files_dir, attachments: MissingAttachment[])` (each
  `{ content_hash, storage_key, sha256, scope: AttachmentKeyScope, content_type, file }`) →
  `FetchSummary { fetched, failed[] { content_hash, file, error } }` — downloads the
  attachments an export reported missing into its files directory, via
  `r2::download_media` (DS-minted presigned GET, decrypt under the ring key named by
  `scope`, `sha256` check). Only
  ever reachable from the separately-worded "Download the missing attachments" button
  that appears *after* an archive is written; `frontend/tests/export-archive.test.ts`
  pins that to `ExportArchiveButton` alone. Sequential — one presigned GET at a time,
  so a large archive cannot fan out into a burst against the DS.
- The list comes from the renderer and is treated as untrusted: `files_dir` must be
  absolute and every `file` a single path component (no separators, no `..`), or the
  whole call is refused before any byte moves. A file already present with the right
  hash is counted and skipped (idempotent, no re-download); bytes that fail their hash
  are a per-file failure and never reach the disk.

UI: Security page → "Your data" (account), `DMSettings` and the channel header
(conversation) — all through `components/Security/ExportArchiveButton`, which also
carries the opt-in fetch offer when the summary reports missing attachments.
Playwright: `e2e/export-archive.spec.ts` (both skins; the picker is the mock's
`plugin:dialog|save`, driven by the `exportSavePath` preload — `null` = cancel).

**Mobile** (`bridge.rs` arms `export_archive`, `fetch_export_attachments`,
`bundle_export`; `mobile/components/ExportArchive.tsx` on Security, `dm/info` and
`conversation/info`). A sandboxed app has no "save as", so the archive is written
under the app's cache dir (`pollis-export/`), optionally completed with the fetch,
then `bundle_export(path)` → `bundle_archive` zips `archive.json` + `files/` into one
`<archive>.zip` for the OS share sheet (`expo-sharing`). Desktop keeps the loose
JSON-plus-folder layout because the user chose the destination there. Maestro:
`mobile/.maestro/flows/export.yaml`.

## pinned_messages (`commands/pinned_messages.rs`)

Pinned messages (#99). Not `pin` — that module is the device-unlock PIN. Pins are
per-conversation SHARED state, so unlike bookmarks they are DS-backed: the server
stores a content snapshot per pin, sealed under the conversation's 32-byte pin master
key (`Kpin`), which itself is stored server-side only WRAPPED under a KEK derived from
the current MLS epoch's exporter secret (`export_secret("pollis-pin-kek")`). The
unwrapped `Kpin` is cached in the local encrypted DB (`pin_key_cache`) because
`max_past_epochs = 0` destroys the previous exporter at every merge — a device that
holds the key re-wraps it under the new exporter after each epoch advance
(`maybe_rewrap_pin_key`, hooked at every `voice_e2ee::on_mls_epoch_changed` site plus
a per-catch-up backstop next to `ensure_group_info_published`); a device that does not
unwraps the stored wrap the moment its `(generation, epoch)` matches
(`try_adopt_pin_key` fires right after a Welcome lands, before the post-join
self-update moves the epoch). Minting is INSERT-ONLY on the DS so two racing minters
can never fork the key. See `.codesight/wiki/mls.md` § "Pinned-message key state".

- `pin_message(conversation_id, message_id, user_id)` — snapshot the message from the
  local `message` row, its stored link preview and (for an imported or forwarded message) its origin included (#2127, #2430; a message this device cannot read cannot be pinned), seal under
  `Kpin`, `POST /v1/pins/pin`. Mints the conversation's key on first use. Idempotent
  per `(conversation_id, message_id)`.
- `unpin_message(conversation_id, message_id, user_id)` — `POST /v1/pins/unpin`. Any
  current member may unpin (Slack's model); idempotent.
- `list_pinned_messages(conversation_id, user_id)` → `PinnedMessage[]` — newest first,
  decrypted locally; `sender_username` resolved from the local `user_cache` when known;
  `origin` (#2430) from this device's current copy of the message when it holds one (so the pin
  names whoever the message names), else the origin sealed with the pin; both apps then show the
  original author and time instead of the poster.
  Skips (with a log line) a pin that fails AEAD or whose decrypted snapshot names a
  different message/conversation than its row — a spliced row must not render as a
  relocated pin. Errors with "pin key not yet available" on a device that cannot
  unwrap the current wrap yet (a fresh external joiner); that heals when any
  key-holding member's next pass re-wraps.

All three are dispatched by the mobile bridge (`pollis-core/src/bridge.rs`) as
well. Desktop's UI is the message menu's Pin / Unpin plus `PinnedPanel` in the
right panel; mobile's (#1315) is the message sheet's `btn-pin` plus
`mobile/app/conversation/pins.tsx` behind the chat header's `btn-pins`, whose
rows jump back to the message (`mobile/stores/messageJumpStore.ts`). Proofs:
`src-tauri/tests/flows/pinning.rs`; on a device `mobile/.maestro/flows/pins.yaml`
and the two-member `mobile/scripts/maestro-pins.sh` (dev-DS peer
`pollis-tui/examples/pins_peer.rs`: each side sees the other's pin and unpin).

## shared_files (`commands/shared_files.rs`, #2109)

**Stored files are deduplicated across all accounts** (a settled requirement, `CLAUDE.md`):
each distinct file is stored once, every message or Vault entry using it is a reference, and
the object goes with its last reference. #1382 dropped this when it replaced the old
single-derivation convergent scheme; #2109 restored it with separated derivations.

- `h = SHA-256(plaintext)`, carried only inside the E2EE reference (`_att` `sha`).
- `content_key(h)`: HKDF-SHA256(salt `pollis-shared-file-v2`, ikm `h`), info
  `pollis-file-key-v2` (key) / `pollis-file-nonce-v2` (base nonce). Deterministic, so identical
  files seal to identical bytes; the chunked AES-256-GCM (4 MiB) is `r2::encrypt_chunked`.
  The bulk AES-256-GCM and SHA-256 of attachments and the media cache run on ring
  (`r2::media_crypto`, #2163), byte-identical to the RustCrypto code they replaced: its tests pin
  known-answer vectors and open old-sealed bytes with the new code and the other way round.
- `object_id(ciphertext)` = `v2-` + hex SHA-256 of the ciphertext: a name the bucket can check
  bytes against, from which no key follows. `seal` / `open` (open checks the name, decrypts,
  checks `h`).
- Unit tests pin determinism, the 4 MiB chunking, substitution refusal, and
  `nothing_the_server_stores_yields_the_file_key`.

**Behind a DS switch, off until the stores catch up.** `POST /v1/attachments/format` answers
`{shared}` from `POLLIS_DS_SHARED_ATTACHMENTS` (default off); the client asks before every upload
(`r2::shared_uploads_enabled`; a DS without the route = off) and, while off, uploads v1 exactly
as before (ring key, random id, `kv`), which every build in the stores opens. The DS also refuses
a claim (403) while off. Reading v2 ships now everywhere; the follow-up (#2112) raises the client-policy
minimum to the first builds that read v2 and turns the switch on.

Upload when on (`r2::upload_plaintext` → `store_shared_object`): `POST /v1/attachments/claim` →
`stored` (upload nothing), `upload` (presigned create-only checksummed PUT, a 412 counts as
stored, then `/v1/attachments/register` `ObjectOnly`), `busy` (the DS is deleting it: ask again,
bounded), `removed` (operator removal: `Error::AttachmentRemoved`, permanent in the outbox).
No conversation key is needed, so with the switch on an outbox send does not wait on a file
key ring (`check_outbox_upload_key` passes at once). Download: `AttachmentKeyScope::Content`.

## file_keys (`commands/file_keys.rs`, #1382)

**Uploads use it while the #2109 switch is off** (the shipped default); once it is on, new
uploads are shared objects (above). Either way the ring is kept, minted and re-wrapped exactly
as before, so every member keeps opening files stored under it (`_att` with `kv`, scope
`conversation` / `vault`).

The per-conversation **attachment file key ring** — the key every channel/DM
attachment stored before #2109 is sealed under. Same construction as the pin key above, with one
difference: the ring rotates. Each MLS conversation has a ring of random 32-byte
keys (each entry also records the `(generation, epoch)` it was added at); the DS
stores it only WRAPPED under `export_secret("pollis-file-kek")` in `file_keystate`
(`key_version` = ring length), and the unwrapped ring is cached locally in
`file_key_cache`. Every current member — late joiner, external joiner, newly
enrolled device — can unwrap it and open every file the conversation ever shared,
including files from before it joined (deliberate). Replaced convergent encryption,
under which the bucket plus the DS's `attachment_object` rows decrypted every file.

Internal hooks (not invokable commands):
- `mint_file_keys_for_new_group` — at conversation creation, while the creator is the
  sole member (best-effort; the first upload mints otherwise). DS mint is insert-only.
- `maybe_rewrap_file_keys` — at every epoch-advance site next to `maybe_rewrap_pin_key`
  (`group_state.rs`, `reconcile.rs`, `self_update.rs`, `migrate.rs`); re-wraps under the
  new exporter and settles any owed rotation.
- `try_adopt_file_keys` — right after a Welcome or external join.
- `on_member_removed` — called by the device that committed a removal: records a
  durable "rotation owed at `(g, e)`" mark (`file_key_cache.rotation_owed_*`), then
  appends a fresh key wrapped at the post-removal epoch. New uploads use it; old files
  are not re-encrypted. The mark clears only once the ring holds a key added at or after
  `(g, e)`, so two racing removals are safe.
- `upload_key` / `key_at_version` — the newest key for a v1 upload; the key at a given
  version for a download (refetching from the DS when the cached ring is shorter).
- `test_file_key_version` — test harness only (`src-tauri/tests/flows/file_keys.rs`:
  ring mint, late join, rotation on removal).

DS endpoints: `POST /v1/file-keys/keystate` (mint / re-wrap / rotate; the DS refuses
every fork — mint only at `key_version = 1`, re-wrap at the same version and a newer
`(generation, epoch)`, rotate at exactly `+1`) and `POST /v1/read/file-keystate`.
Both membership-gated. See `.codesight/wiki/database.md` § `file_keystate`.

## share (`share/`, mobile bridge only)

Sharing into Pollis from other apps (#2100); details in [share.md](share.md). Desktop has no
share-in (exempt), so these are bridge arms with no Tauri shim.

- `share_targets(query?, limit?)` → `ShareTarget[]` — the picker's rows, best first: the Vault,
  then accepted unblocked DMs and every channel (#2557). Never a request or a blocked DM.
- `share_enqueue(request)` → `QueuedShare[]` — `{ shareId, targets[1..5], text, attachments[≤10] }`;
  every target's row stored (ids derived from `shareId`), or nothing.
- `share_deliver(queued)` → `ShareOutcome[]` — `sent | queued | rejected` per target.

The iOS share extension calls the same code through the C ABI in
`pollis-core/include/pollis_share.h`.

## vault (`commands/vault.rs`)

The Vault (#107): a personal encrypted space that presents as a chat with yourself
and syncs across the account's devices like cloud storage. Entries are sealed under
HKDF-SHA256(account identity key seed, salt = user id, info = `pollis-vault-v1`) →
AES-256-GCM over the padded entry JSON — the read-cursor construction (#844), per
entry. Because the account key transfers at enrollment, a brand-new device decrypts
the ENTIRE vault: the deliberate, cryptographic inversion of accepted loss (2)
("a new device starts empty"). The pinned flag lives INSIDE the ciphertext, so
pin/unpin is indistinguishable from an edit on the wire. Entry bodies are the same
content string chat uses (plain text or the `_att` attachment envelope), so file
drops ride the normal staged-upload/R2 pipeline; every save declares its attachment
object ids so the DS's `vault_attachment_ref` rows keep the objects alive against
attachment GC. With the #2109 switch on a Vault file is a shared object like any other
(`v: 2`): the same file in a chat and the Vault is one stored object, its key rides inside
the entry, which every enrolled device decrypts and the DS cannot. With it off (and for
older files) a Vault file is sealed under the account's Vault file root (`vault_file_root_key`: HKDF over the account
identity key seed, `info = "pollis-vault-files-v1"`, #1382) and carry `kv: 0`. Remote-first writes, local `vault_message` cache for offline reads;
the remote is the source of truth (sync replaces the cache).

- `get_vault_messages(user_id)` → `VaultMessage[]` — oldest first (chat order). Pulls
  and replaces the local cache when the DS is reachable; serves the last synced state
  when not. An entry this build cannot decrypt is hidden, never deleted. A row the
  DS has only ever inserted carries `updated_at == created_at`; a rewrite (edit or
  pin) stamps the server clock, which is what both UIs' "(edited)" keys on.
- `send_vault_message(user_id, content, message_id?, attachments?)` → `VaultMessage` — through
  the Vault's durable queue (#2100, [share.md](share.md#the-vaults-durable-queue-commandsmessagesvault_queuers)):
  stored with its files before any network work, under `message_id` (a repeat saves once), files
  uploaded under the Vault key. A save that cannot finish now stays queued (`send_state`
  `failed`) for the next outbox drain or a Retry.
- `retry_vault_message(id, user_id)` → `VaultMessage`; `discard_unsent_vault_message(id)` → `bool`
  — a queued save that reads "Not saved".
- `edit_vault_message(id, new_content, user_id)` → `VaultMessage` — keeps `pinned` and
  `created_at`. A file the edit drops is collected like a deleted one (below).
- `set_vault_message_pinned(id, pinned, user_id)` → `VaultMessage`
- `delete_vault_message(id, user_id)` — hard delete, remote first; releases the
  entry's attachment references, then collects every file no other local entry
  holds (#1491) and drops this device's media-cache entry. The DS deletes the
  object and its row itself once no message or vault entry references it
  (#1881); the client's `/v1/attachments/delete` call has it do that now. The
  client never deletes an attachment's R2 object. A file something else still
  holds survives. Until #1491 nothing
  ever collected a deleted Vault file: the object and its row stayed for the life
  of the account.

Both apps use the same commands (mobile through the `bridge.rs` arms, #1316). Desktop
is `frontend/src/pages/Vault.tsx` (sidebar row at the top of the DM list, Cmd+K
"Vault"); mobile is `mobile/app/vault.tsx` (a row at the top of the Direct tab, and a
Search-tab quick-jump), with `mobile/hooks/queries/useVault.ts` and the pure rules in
`mobile/lib/vault.ts` (`tests/vault.test.ts`). Search is client-side in both: they
filter the loaded entries on the caption
and attachment filenames. An edit of an entry with files rebuilds the same `_att`
envelope around the new caption, so files survive a text edit. Mobile reaches pin /
edit / delete through a long-press sheet, edit and delete replace the composer as on
desktop, and the media view's grid (virtualised) opens the shared full-screen viewer
(`app/media.tsx`, `source=vault`), which swipes through the grid's images and videos
in grid order, newest first (#1492, `vaultViewerItems`) — desktop's
`MediaGalleryView` walks the same roll with ←/→ and its on-screen previous/next.
Mobile attaches photos from the library only (the
chat composer's picker); desktop takes any file. Maestro: `mobile/.maestro/flows/vault.yaml`,
`vault-swipe.yaml` (twelve images, swipe, position, swipe-down dismiss).

**A failed save (#1497)** says why and is retryable on both apps: the draft (text and
the SAME attachment objects) goes back into the composer, a line above it names the
reason — `vaultSaveFailure` (`mobile/lib/vault.ts`, `frontend/src/utils/vaultSaveFailure.ts`)
sorts the core's error text into offline (a connection failure or a DS/R2 5xx),
too large, or other — and "Try again" sends the restored draft. Each app's
`buildMessageContent` lets every upload settle and remembers the ones that succeeded
against their attachment object, so a retry uploads only what failed. The save path's
DS endpoints (`/v1/r2/presign`, `/v1/attachments/register`, `/v1/vault/save`,
`/v1/vault/delete`) are declared `idempotent` in `pollis-api`'s endpoint table, so
`ds_post` resends them once after a connection failure (`send_ds_resending`); the DS
treats a byte-identical re-save as a no-op (it does not mark the entry edited).
Maestro: `mobile/.maestro/flows/vault-retry.yaml` (a twelve-image entry; an offline
save and its retry on Android); Playwright: `e2e/vault-save-failure.spec.ts`.

## mls (`commands/mls/`)
Only three MLS commands are registered (`src-tauri/src/commands/mls.rs`):
- `process_pending_commits(conversation_id, user_id)`
- `poll_mls_welcomes(user_id)`
- `catch_up_all_mls_groups(user_id)`: the launch sweep (`AppShell` on sign-in, and `pollis-bot`). One order (`mls/sweep.rs` `sweep`, #2161): read the directory, then catch up (each catch-up drains Welcomes first when its read says one is pending, #2160) and reconcile up to 8 conversations at once (`for_each_concurrent` on the command's own task, nothing spawned), then the migration and self-update backstops one conversation at a time, groups then DMs, so their per-sweep caps stay exact. Returns only after every conversation's catch-up, so `isSyncing` and the first outbox flush stay behind it.

Mobile-only bridge arm (`pollis-core/src/bridge.rs`, no Tauri shim): `wait_persisted({ after })` → `{ seq, conversationIds }` (#1610). Parks until the ingest stores rows (`commands/messages/persisted.rs`: noted per epoch run mid-replay, before the commit fetch, backstops, watermark and receipts that still follow, and again after tombstones and loss placeholders), then names the conversations noted since `after`. Nothing is drained: each conversation keeps the position of its latest note and every waiter brings its own cursor, so a feed loop left parked across a sign-out cannot take notes from the new one (`everything: true` when the cursor predates a reset of the bounded list). `mobile/hooks/usePersistedFeed.ts` keeps one call parked while signed in and re-reads those conversations' cached pages, on screen or not, so a message shows when it is stored, whichever path stored it (the conversation's ingest, a catch-up sweep, Android's in-process push fetch). Event-driven: one outstanding call, no timer. Desktop has realtime events and re-reads after each ingest returns, so it has no shim.

Mobile-only bridge arm (`pollis-core/src/bridge.rs`, no Tauri shim — desktop runs the full sweep above): `reconcile_backstop_all(userId)` → `{ checked, reconciled, self_updated }` (#1571, #1880). The same `sweep` as the launch sweep without its Welcome drain, catch-up or migration (reconciles concurrently, self-updates in order), run by `useInboxRealtime` after the landing and resume ingest pass (`mobile/lib/mlsBackstop.ts`, single-flight), so a device missing from a conversation's tree is re-added on an all-mobile roster too, and mobile rotates an overdue leaf on the same 7-day + jitter schedule and per-pass cap as the desktop sweep.

Corrected 2026-08-03 (#714):
- ~~`reconcile_group_mls(conversation_id, actor_user_id)`~~ — **not a command**. Reconcile is internal: `pollis_core::commands::mls::reconcile_group_mls_impl`, driven by the sweep in `commands/mls/sweep.rs` and by `auth.rs`. It has no shim and no `generate_handler!` entry.
- ~~`generate_mls_key_package(user_id)`~~ — **does not exist** anywhere in the tree under that name.

## device_enrollment (`commands/device_enrollment.rs`)
Every path that produces a fresh `account_id_key` (signup, approval, Secret-Key recovery, identity reset) hands the bytes to `AppState.unlock` — never to the keystore unwrapped. The frontend then routes to pin-create; `set_pin` wraps under the user's PIN and opens the local DB.
- `start_device_enrollment(user_id)` → `EnrollmentHandle`. Generates X25519 + ML-KEM-768 keys (#2314) and mints `request_id` = `<ULID>-PQ1-<hash of both public keys>`, so the code (which binds `request_id`) authenticates the ML-KEM key too; the request carries `new_device_kem_pub`. `poll_enrollment_status` opens either wrap format (`seed_handover::unwrap_seed`): hybrid from a current approver, X25519-only from one that predates #2314.
- `poll_enrollment_status(request_id)` → `EnrollmentStatus` — one status read, for the CLI and the flows tests; neither app calls it (both call `await_enrollment_approval`; mobile's 3 s poll of it went in #1809, along with its bridge arm). On `Approved`, populates `AppState.unlock`; defers cert / KP / external-join to `finalize_device_enrollment`. The row read is `POST /v1/read/enrollment`, gated on possession of `request_id` (#987 — see "The client holds no database credential" above): this runs on a device with no local DB, no keystore entry and an already-expired OTP session, so the capability is the only credential that exists. It superseded a `RemoteDb::with_retry` read (#874) whose purpose — surviving a dropped libsql stream rather than stranding the user on a spinner — is now the HTTP client's problem.
- `await_enrollment_approval(request_id)` → `EnrollmentStatus` — resolves once the request reaches a terminal state (#874). What the renderer calls; it replaced a 2-second `setInterval` on `poll_enrollment_status`, which CLAUDE.md bans. The new device is pre-enrollment and cannot subscribe to realtime, so the answer genuinely has to be fetched — but the waiting is the backend's, with 1s→8s exponential backoff and a hard stop at the request's own 10-minute TTL, so it cannot outlive the thing it waits on. The renderer awaits one promise and ignores late answers from superseded requests via a generation counter. Mobile calls it too, through the bridge (#1809): `mobile/lib/enrollmentWait.ts` awaits it once per request, ends the wait on an error with a Try again (a fresh await while the request is open, else a new request; never on a timer), and holds one deadline timer at `expires_at` + 15 s in case the call hangs. Unmounting or Cancel drops the answer; the Rust call itself runs on to its own TTL stop.
- `approve_device_enrollment(request_id, user_id, verification_code)` — `verification_code` is what the approver **TYPED**, read off the NEW device's screen, and it is checked against the code Rust derives from the ephemeral key it fetched (#793) — never against the DS's stored copy. A disagreement between the two is additionally reported as tampering rather than passed silently. Then `seed_handover::resolve_target`: a tagged `request_id` needs the served ML-KEM key to match its commitment (a stripped or swapped key is refused as altered in transit) and gets the hybrid wrap; an untagged one, from an older app, gets the X25519-only wrap it can open.
- `reject_device_enrollment(request_id, user_id)`
- `list_pending_enrollment_requests(user_id)` → `PendingEnrollmentRequest[]` — carries **no verification code** (#1096). It used to, and the approval UI displayed that value and submitted it straight back, so the SAS comparison was performed by nobody: a DS that swapped the new device's ephemeral key and its stored code to match satisfied `approve_device_enrollment`'s derived check too, because both sides of it came from the server. Only the human comparing two screens caught it, and one tap handed over the account private key. Leaving the field out of the type is what makes the pre-fill unrepresentable — there is nothing to pre-fill with. `RealtimeEvent::EnrollmentRequested` drops it for the same reason (the DS's packet still has one, for shipped clients; the dispatch does not read it).

  The approving UI is `EnrollmentApprovalPrompt` (desktop) and the pending card on `self/security` (mobile): an eight-character field, approve disabled until it is full, submitted verbatim, cleared on a mismatch. The input rule — upper-case, drop anything outside Rust's Crockford-style alphabet, never map a lookalike (`O`→`0` would let a mis-read code compare equal), truncate to eight — is `frontend/src/utils/enrollmentSas.ts` and its mobile twin `mobile/lib/enrollmentSas.ts`, each pinned against the Rust constants by a unit test. Proofs: `e2e/enrollment-approval.spec.ts` (desktop, five specs; four of them fail if the code is pre-filled) and `mobile/.maestro/flows/enrollment-approval.yaml` (two-client).
- `recover_with_secret_key(user_id, secret_key)` — same handoff pattern as the approval path.
- `reset_identity_and_recover(user_id, email)` — soft recovery, callable from a fresh not-yet-enrolled device (every DS call on its path is device-signed when it can sign, OTP-session when it cannot, #1616); `reset_identity` populates `AppState.unlock` with the new keypair before this command's local-DB cleanup runs. Both apps reach it from sign-in's Secret Key step, behind the same confirmation (an acknowledgement plus the account's email typed back): desktop `EnrollmentGateScreen`, mobile `app/(auth)/enrollment.tsx` through its `bridge.rs` arm (#2466). Either then shows the new Secret Key once after PIN creation. Proofs: flows `auth::reset_identity_and_recover_from_a_fresh_device`, Maestro `flows/secret-key-reset.yaml`.
- `finalize_device_enrollment(user_id)` — call after `set_pin` completes. Publishes the device cert + a fresh MLS key package, then external-joins every existing group / DM the device isn't in yet. Idempotent for fresh signup.
- `list_user_devices(user_id)` → `DeviceInfo[]`
- `revoke_device(user_id, device_id)` — tombstones the device (`POST /v1/devices/revoke`), writes the `device_revoked` security event, sends the `device_revoked` inbox nudge, and **returns**. Removing its leaf from every group and DM tree (one reconcile commit per conversation) runs detached afterwards (`spawn_revoked_leaf_removal`), four conversations at a time, and revokes coalesce: one made while a pass runs only queues one more pass, and each pass removes every device revoked by then, so clearing many stale devices costs about two passes. The tombstone is what cuts the device off, since the DS refuses everything it signs from then on, and every member's MLS sweep evicts a revoked leaf anyway. It used to wait for all of those commits, which held "Revoking…" for minutes on a slow link and made clearing several stale devices impractical.
- `is_current_device_registered(user_id)` → `bool`. The authoritative re-check behind the `device_revoked` inbox nudge: the nudge is per-user so it reaches every device, and only the one that answers `false` signs out (a forged nudge can't evict a valid device). `false` requires an ACTIVE row — revocation is a tombstone, so this filters `revoked_at IS NULL` (#685). Returns `true` when the device id isn't known yet, so early boot never self-logs-out. A revoked device's own signed read is answered `device_revoked`, which maps to `false` here, not an error (#1338).
- **Revoked device (#1338).** The DS answers a request signed by a revoked device's own key with 401 `{"error":"device_revoked"}` plus `x-pollis-auth-error: device_revoked` (an unknown device or a bad signature keeps the bare `unauthorized`, so only the key holder learns it). `ds_client` turns that into `Error::DeviceRevoked` and records `AppState.revoked_device` — bound to the exact `(user_id, device_id)` that signed the refused request, and only while that device is still this process's device (`note_revoked_response`), so a response landing after a sign-out or another account's sign-in marks nobody. Only that device's later signed calls short-circuit. `logout` wipes (keys, device id, local DB) whatever `delete_data` says only when the account being signed out is the revoked one, and always clears the record, so the next sign-in is a new device. The DS reads the revoked key in the same single lookup as a live one and verifies either way, so the refusal's timing reveals nothing. The hosts notice the error (exact `device_revoked`, or `…: device_revoked`) in one place each — desktop `frontend/src/bridge/invoke.ts`, mobile `mobile/lib/deviceRevoked.ts` via `lib/native/bridge.ts` — and run one handler that first asks `is_current_device_revoked` (a stray or late rejection never ends a healthy session), then signs out with `deleteData: false` (the core decides the wipe) and shows `auth:login.deviceRemoved` on sign-in; the live nudge and desktop's startup check call the same handler (`deviceWasRevoked()`).
- `is_current_device_revoked()` → `bool`. Whether this process's current device is the one the DS answered `device_revoked` for (#1338). Tests: `pollis-delivery/tests/auth.rs`, flows `auth::a_revoked_device_that_missed_the_nudge_is_told_and_wiped`, `e2e/device-revoked.spec.ts`, `mobile/tests/device-revoked.test.ts`, Maestro `scripts/maestro-device-revoked.sh`.
- `reset_identity(user_id)` → new secret key. **Not a registered Tauri command** as of 2026-08-03 (#714): it is `pollis_core::commands::account_identity::reset_identity`, reached from the registered `reset_identity_and_recover`.
- `list_security_events(user_id, limit?, before?, kinds?)` → `SecurityEventsPage { events: SecurityEvent[], next_cursor: SecurityEventCursor | null }` (#1548). One keyset page of the account's audit log, newest first: `before` is the previous page's `next_cursor` (`{ created_at, id }`), `kinds` narrows to those kinds (`None`/empty = all), `limit` is clamped 1..=500 here and again on the DS (`POST /v1/read/security-events`; query and indexes in `database.md` → `security_event`). Neither new field is sent when unset, so the body is the pre-#1548 one. Used by the Security page's three-row preview (`limit: 3`) and the Security events page (desktop `/security/events`, mobile `self/security-events`), which pages with `useInfiniteQuery` and keeps the previous filter's rows on screen (`keepPreviousData`) until the new filter's page lands. The quick filters — All · Devices (`device_enrolled`/`device_rejected`/`device_revoked`) · Identity & keys (`identity_reset`/`identity_rotated`/`secret_key_rotated`/`recovery_blob_fetched`) · Account (`email_changed`) — #1735 adds `history_transfer_approved` (on the source, `device_id` = the receiver, metadata `via=link|sibling`) and `history_transfer_completed` (on the receiver, `device_id` = the source); the UI tables decide which filter shows them — are one table per app (`frontend/src/components/Security/securityEvents.ts`, `mobile/lib/securityEvents.ts`; `mobile/tests/security-events.test.ts` fails if they drift). Proofs: `pollis-delivery/tests/security_events_page.rs`, flows `device_link::a_qr_link_enrolls_a_phone_without_the_email_otp`, `e2e/security-events.spec.ts`, Maestro `flows/security-events.yaml`.

## bots (`commands/bots/`) — bots (#1182)
Admin commands, camelCase over Tauri and the mobile bridge (same arg names): `list_group_bots(groupId)` → `BotSummary[]`, `get_bot(botUserId)` → `BotDetail` (`BotSummary` + live `hosts` + `groupBotCap`), `create_bot(groupId, code, displayName)` → `BotSummary`, `add_bot_host(botUserId, code)` → `BotHost`, `revoke_bot_host(botUserId, deviceId)`, `delete_bot(botUserId)`. TS: `frontend/src/types/bots.ts`, twin `mobile/types/bots.ts`. Errors the pages tell apart start with `pairing_code_mismatch`, `bot_cap_reached`, `pairing_request_expired`. The typed code is re-derived from what the lookup served (ephemeral key, device id, and the new bot's account key or the existing bot's id) and compared in constant time, never against a DS copy (#1096). `create_bot` waits (backing off, at most two minutes) for the host's key packages and then reconciles the group, so the host arrives by Welcome; a host slower than that external-joins by itself. `revoke_bot_host` and `delete_bot` reconcile the bot's leaves out at once. The host-side library (`pollis-bot` calls it): pairing, `await_pairing`, `join_bot_group`, `handle_host_approvals`, `start_unattended`; its summary heads `commands/bots/mod.rs`, and [Bots](./bots.md) has the protocol. `GroupMember` and `UserProfile` carry `is_bot` (from the DS, default false).

App approvals (#2005), same transport: `get_bot_app(groupId, botUserId)` → `BotAppView` (admins: the approved App as verified on this device, the runtime's last report, the pending artifact with its diff against the approved manifest and suggested grants), `approve_bot_app(input: ApproveBotAppInput)` → `BotAppView` (signs the next `seq`; refuses grants wider than the manifest and anything that is not what the page showed: errors start with `app_approval_changed` or `app_approval_stale`), and **`list_group_apps(groupId)`** → `GroupAppView[]` for **any member**: each installation's approved manifest (parsed and as JSON text), grants, `development` and `cannotSendOutside`, verified on the reader's device; #2018's slash commands read it. Implementation: `pollis-core/src/commands/bots/apps.rs`; see [Bots](./bots.md) "App approvals".

Slash commands (#2018), any member: `list_group_commands(groupId)` → `GroupCommand[]` `{installationId, botUserId, botUsername, appName, command, description, argHint, request, channels, needsTarget}` (TS: `frontend/src/utils/slashCommands.ts`, port `mobile/lib/slashCommands.ts`) — every command of every bot's approved App in the group, `channels` = the App's granted channel ids, `needsTarget` when two Apps declare the name. The approved manifest comes through `bots::app_commands::approved_app`, the one seam to App approval (#2005). `send_command_request(groupId, channelId, botUserId, command, args)` delivers a `request: true` command sealed to the bot; the transport is #2008's, so today it refuses with `bot_requests_unavailable` and sends nothing. A command is otherwise an ordinary `send_message`.

## discord_move (`commands/discord_move/`) — moving a group from Discord (#1180)

Contract: `docs/discord-move.md`. Args camelCase; results snake_case. `move_sources()` → `[{id, kind}]` (`discord` / `live` only while the relay's health check answers 200; `slack`, `telegram`, `matrix` / `file`); `discord_move_begin(groupId)` → `{authorize_url}` (admins; mints the group's ingest key ring, gets a DS ticket, the relay registers its writer; open it with the OS, system browser or the Discord app, never an app window, #2545); `discord_move_begin_new_group(provisionalName)` → `{group_id, authorize_url}` (#2545: makes a group with no channels under the provisional name and begins; the DS renames it to the server's name, with the slug collision suffix, when a server is bound, even after an Undo and a later plain begin; deletes the group again if begin fails); `discord_move_complete(groupId, params)` → status (#2545: `params` may be `{}`; state `linking` = still waiting, the failure the relay recorded (`link_error`) or an `error` param = its error; call it on the group's `discord_move_status` event, on window focus / app foreground and on a `pollis://discord-move?…` link); `discord_move_preview(groupId)` → `{server, retention_warning, channels: [{discord_id, name, slug, category, private, proposed}]}` (slug matching; private proposes skip); `discord_move_configure(groupId, mapping)` → status (creates channels under the next free slug, the gated invite, brings the server's custom emoji into the group from Discord's CDN under the shared shortcode policy and gives the relay the map it rewrites `<:name:id>` by (`discord_move::emoji`; `docs/discord-move.md` → "Custom emoji"), starts the copy); `discord_move_status(groupId)` → `{state, server_name, server_id, channels, messages, files, eta_seconds, people, invite_pinned, lock_channels, link_error}` (any member; an admin's device asks the relay once per run to re-fetch missed files, below); `discord_move_refetch_files(groupId)` → `bool` (admins, #2545: the relay re-reads the copied channels and posts edits that add the files the move named missing; a no-op when none was missed since the last one; `true` while one runs); `discord_move_remind(groupId)` (one post, in the server's public #general or its first public text channel); `discord_move_undo(groupId)` → status; `discord_move_finish(groupId, lockChannels)` → status; `imported_authors(groupId)` → `[{source, external_id, display_name, message_count, claimed_by, assigned_by_admin, deleted}]` (any member); `assign_imported_author(groupId, source, externalId, userId?)` (admins; a `0xFB` record). The DS packet `discord_move_status` (realtime `DiscordMoveStatus { group_id }`) says to re-read the status. Imported records are read by `discord_move::ingest::pull` after each group catch-up that reports a newer head. Errors: `discord_move_in_progress`, `discord_move_not_started`, `discord_move_cancelled`, `discord_move_not_allowed`, `discord_move_server_taken`, `discord_move_failed`, `discord_move_remind_too_soon`, `discord_proof_required`, `discord_relay_unreachable`, `group_admin_only`.

## discord_claim (`commands/discord_claim.rs`) — claiming forwarded Discord messages (#2465)

Any member, or someone joining a moved group through its invite. Args camelCase, results camelCase. `discord_claim_begin(groupId, conversationId?, inviteToken?)` → `{nonce, url}` (the url names the group's moving server, `&g=`, so the attestation proves membership; with `inviteToken` finishing the claim redeems the gated invite and joins) (both apps, #2545: open `url` with the OS, system browser or the Discord app, or copy it to any browser on any device; it ends on the relay's result page); `discord_claim_pickup(nonce)` → `DiscordClaim | null` (#2545: `null` = not back yet; collects the relay-held attestation with the pickup secret only this device derives from `r`, then posts the claim; call it on window focus / app foreground and on `pollis://discord-claim?n=<nonce>`; once); `discord_claim_complete(attestation?, error?)` (core and tests only: the `ret=app` return of builds before #2545); `discord_claim_cancel(nonce)`; `discord_claims(groupId)` → `DiscordClaim[]` `{claimId, discordUserId, userId, claimedAt, accepted, groupId, joined, admin}` (unrevoked claims; `accepted` = the earliest for its Discord id; `admin`: the claim proved Manage Server, so the DS made the claimer an admin); `discord_claim_withdraw(groupId, conversationId, claimId)` (an unclaim for one's own claim, else an admin's revoke). Errors: `discord_claim_cancelled`, `discord_claim_failed`, `discord_claim_taken`, `discord_relay_unreachable`, `group_admin_only`. See [Import](./import.md) "Discord forwarding" → "Claiming".

## device_link (`commands/device_link.rs`) — QR device link (#1207, #1361)

Sign a new device in by QR instead of the email OTP plus a typed SAS, in either direction: v1, an enrolled device shows the QR and the new device scans it (desktop pastes its code, having no scanner), or v2, the NEW device shows the QR and a signed-in phone scans it. Protocol, threat model and guardrails: `docs/qr-device-link-design.md`. Mobile no longer shows a v1 code; its Security screen is the v2 scanner.

- `create_device_link(user_id, pin)` → `DeviceLinkHandle { link_id, qr_payload, expires_at }`. **Requires the PIN** (`pin::verify_pin`, same attempt counter and lockout as unlock). Holds the link token in memory only; the DS gets `SHA-256(HKDF(t, "pollis-link-claim-v1"))` and a server-set 60 s expiry.
- `await_device_link(user_id, link_id, since)` → `DeviceLinkStatus` (`open | claimed | ready_to_approve | tampered | expired`). One awaited call with Rust-side backoff — the renderer never polls. `ready_to_approve` means the request's **link tag verified** against the QR-derived MAC key the DS never sees; `tampered` means it did not, and is never approvable. A `since` that matches no state returns the current status at once (the flows tests read it that way; #1763 removed the one-shot `poll_device_link`).
- `approve_device_link(user_id, link_id)` — re-verifies the tag, then runs the same wrap as typed-code approval (`device_enrollment::wrap_and_approve`); security event `device_enrolled` with `via=qr_link`.
- `cancel_device_link(link_id)` — forget the token locally.
- `claim_device_link(payload, device_name)` → `UserProfile` (`enrollment_required = true`). Signs in with a **`DeviceLink`-scoped session**: the DS's OTP-only gates (soft reset, reset-and-recover, establish-identity) refuse it; it can only register the device and file its enrollment request, which `start_device_enrollment` then tags. Clears on finalize and on any email sign-in. Refuses a v2 code with "scan it with your signed-in phone".

**v2, the NEW device shows the QR (#1361)** — `docs/qr-device-link-design.md` § v2:

- `create_device_offer(device_name)` → `DeviceOfferHandle { link_id, qr_payload, expires_at }`. New device, no credential. `qr_payload` = `pollis-link:v2:<link_id>:<base64url(ephemeral X25519 pub)>`, **no secret**; `link_id` is `<ULID>-PQ1-<hash>` committing to the ML-KEM-768 key too (#2314), which the scanner checks before the hybrid wrap. Plain text, **never a link**: no app registers `pollis-link`, so the system camera cannot open Pollis with it (`mobile/tests/link-codes.test.ts` pins this). The poll secret and the private key stay in memory (`state.device_offer`); the DS gets `SHA-256(poll_secret)` and sets a 120 s expiry. Replaces any earlier offer.
- `await_device_offer(link_id)` → `DeviceOfferWait` (`signed_in { profile } | expired`). One awaited call with Rust-side backoff, bounded by the offer's lifetime. On `signed_in` the device holds a **`DeviceOffer`-scoped session** (enrollment-only, like `DeviceLink`), and `start_device_enrollment` files its request with the QR's key and no tag.
- `cancel_device_offer()` — forget the offer locally.
- (mobile bridge only, #1361: desktop has no scanner) `accept_device_offer(user_id, pin, payload)` → `AcceptedDeviceOffer { link_id, new_device_id, device_name }`. Signed-in scanner. **Requires the PIN** (`pin::verify_pin`) before anything is sent; binds the offer to this account, once. Refuses a v1 code with "enter it on the device you're signing in".
- `finish_device_offer(user_id, link_id)` → `DeviceOfferOutcome` (`linked { device_name } | tampered | expired`). Waits for the request and wraps the account key only if the request's ephemeral key is **byte for byte the scanned one**; otherwise it reports `tampered` and wraps nothing. Security event `device_enrolled` with `via=qr_scan`.

## history_transfer (`commands/history_transfer/`) — copy history between own devices (#1735)
Design: `docs/history-transfer-design.md`. Args camelCase, results snake_case (like device_link).
- `list_history_transfer_sources()` → `TransferSource[]` `{device_id, device_name, platform, last_active_at, online, supports_transfer, approved_this_device}` — own live, cert-verified devices except this one; the enrollment approver first, then online.
- `request_history_transfer(sourceDeviceId, via: "link"|"sibling")` → `HistoryTransfer` (receiver). Refused while this device has an open receiving transfer.
- `list_pending_history_transfer_requests()` → `PendingTransferRequest[]` `{transfer_id, requester_device_id, requester_device_name, requester_added_at, via, pin_required, created_at}` — only requests whose signature, cert and freshness verify; `pin_required` false only for the link-time shortcut.
- `approve_history_transfer(transferId, pin?)` → `HistoryTransfer` (source). A wrong PIN is the PIN screens' error (`pin incorrect; N attempts remaining`) and counts toward lockout. Security event `history_transfer_approved`.
- `decline_history_transfer(transferId)`, `cancel_history_transfer(transferId)` (either side).
- `list_history_transfers()` → `HistoryTransfer[]` newest first: `{transfer_id, role: "source"|"receiver", peer_device_id, peer_device_name, via, state, chunks_done, rows_done, rows_skipped, deferred_conversations, estimated_total, error, updated_at}`; `state` ∈ awaiting_approval, transferring, paused, completed, declined, cancelled, expired, failed.
- `run_history_transfer(transferId, onProgress: Channel<HistoryTransfer>)` → `HistoryTransfer`: drives either role until it ends or pauses (≈60 s without progress; 120 s awaiting approval). Safe to call again any time (resumes; a second concurrent call follows the first). Unlock resumes open transfers in the background. Security event `history_transfer_completed` on the receiver.
- `await_history_transfer(transferId, since?)` → `HistoryTransfer` — mobile bridge only (desktop gets progress over `run_history_transfer`'s channel) once `updated_at` differs from `since` (or after 25 s) — mobile's progress stream (uniffi has no channel).
- Realtime: `RealtimeEvent::HistoryTransfer` = `{"type":"history_transfer","transfer_id","event"}` (`requested`/`accepted`/`chunk`/`acked`/`declined`/`cancelled`/`completed`), DS-originated only, content-free.

## livekit (`commands/livekit/`)
- Tokens are minted by the DS now (#393) — no on-device signer. `get_livekit_token` and friends call `ds_livekit_token` (`POST /v1/livekit/token`); server-side fan-out/roster go through `ds_livekit_send_data` / `ds_livekit_participants`. The client holds no LiveKit API secret.
- `get_livekit_token(room_id, user_id, username)` → token string — mobile bridge only (desktop connects with `connect_rooms`) (identity/name derived server-side; the args are ignored)
- `subscribe_realtime(on_event: Channel)`
- `connect_rooms(room_ids, user_id, username)`
- `set_presence_active(active)` (#2110) — desktop only: the renderer says whether the user is at the app (`userActivityStore.presenceActive`: the window visible and some input within the idle window; sent once at sign-in, then on change). The core combines it with the shell's `set_window_hidden` (closed to the tray/Dock; cleared on show/focus) and, when the combination flips, writes the LiveKit participant attribute `active: "1" | "0"` to every connected room (`livekit_roster::ACTIVE_ATTRIBUTE`); a room joined while not in use gets `"0"` at once. On change only, never a timer. Needs the token grant `canUpdateOwnMetadata` (DS `broker.rs`). Peers' attribute changes re-emit `presence_changed` with `active`.
- `publish_typing(room_id, channel_id, conversation_id, user_id, username, is_typing)` — unreliable, identity-free body (`livekit_signalling::typing_payload`, #836); the receiver takes the typist from the publishing participant. Senders re-emit every 3 s while typing and send one stop; receivers age entries out after 6 s.
- Mobile-only bridge arm `livekit_room_presence({ room, identities, inactive? })` → `{ online: [userId], away: [userId] }` (#2059, #2110; `inactive` = the identities whose `active` attribute is `"0"`, missing = in use; a core before #2110 answered a bare `[userId]`, which mobile still reads as all online): the users a room's remote participants show (every wire identity in the room, resolved through the shared `#836` cache), each once, never self, never the DS or an unresolved pseudonym (`commands/livekit_roster.rs`). Mobile replaces its snapshot of that room with the answer on every roster change; desktop gets the same rule as `presence_changed` events from its own realtime loop.
- Mobile-only bridge arm `resolve_livekit_identities({ room, identities })` → `[{ identity, userId, username }]` (#1635). Mobile's realtime runs in JS (`livekit-client`, data-only), so the per-room participant pseudonyms (#836) it sees are resolved here via `ds_livekit_identities` (`POST /v1/livekit/identities`, no longer media-gated), the way desktop's realtime loop resolves them. Unresolvable identities are left out. Used for `typing`, whose sender is never read from the body. Mobile publishes `typing` itself from JS (`mobile/lib/realtime/client.ts` `publishRealtime`, same wire body as desktop) and shows it over the composer (`components/chat/TypingIndicator.tsx`, `text-typing-indicator`).

## voice (`commands/voice/`)
**Participant identity** is per-device: `voice-{user_id}:{device_id}` (device_id from `AppState.device_id`; falls back to legacy `voice-{user_id}` pre-login). This lets two devices of the same user coexist in one room instead of colliding on the SFU (#140) — mirrors the realtime/inbox scheme in `livekit/realtime.rs`. Parse the user back out with `voice::user_id_from_voice_identity` (Rust) / `voice/identity.ts` (frontend). The voice event loop **does not play back** audio tracks whose parsed user_id is the local user's (self-hear mute) but still shows them as participants. `RoomEvent::Disconnected` now fully tears down the room + mic stream via `release_voice_resources` (previously leaked).
- `prepare_voice_connection(channel_id, user_id, display_name)` — best-effort warmup fired on user "intent" (hover, route entry). Pre-fetches + caches the DS-minted voice token (identity derived server-side, so it matches the join) and runs a one-shot HTTPS probe to warm DNS / TLS / connection pool. Idempotent; safe to call eagerly. Consumed by the next `join_voice_channel` for the same channel + identity.
- `join_voice_channel(channel_id, user_id, display_name, input_device, output_device, audio_processing)` — connect to LiveKit and publish the local mic. `audio_processing` is the `ApmConfig` struct (AGC + NS + AEC settings) — see [Audio Processing](./audio-processing.md). Consumes a fresh warmup if present and runs `Room::connect` + cpal mic init concurrently to minimise cold-start latency.

  **Join path (post join-latency work).** After the token (0 when a warmup is consumed; a join that arrives while a warm for its channel is in flight waits up to 1.5 s for that token instead of minting a second one) three things run at once under one `JoinClock`: `Room::connect` (with an *unarmed* E2EE key provider — every ring slot random until the key lands, so an early frame fails closed), the mic → APM → speaker chain (bounded by `MIC_OPEN_BUDGET` = 6 s, after which the join goes on listen-only rather than waiting on an ALSA outlier), and `derive_voice_key` (MLS catch-up + exporter). The room's event task is spawned the moment the room exists, so already-present peers' `TrackSubscribed` never wait on the roster; it parks on a `playback_ready` gate until the mixer is up (a track registered before `ensure_playback` would be dropped by it). The key is installed (`arm_key_provider`) before anything is published. The roster seed is ONE DS resolve (names, mute state); `join_voice_channel` returns, and avatars arrive as a follow-up `participant_joined` upsert per tile. `ParticipantConnected`/`Disconnected` handling (two DS round trips) runs off the event loop, in arrival order. The MLS-group resolve POST is gone: the renderer passes `group_id` (its `VoiceIntent.groupId`), else the channel → group memo `messages::ingest` keeps, else one POST (remembered). `leave_voice_channel` returns before `room.close()` completes (it runs with its 5 s timeout in the background) so the next join starts immediately; the SFU evicts the stale participant itself. `prepare_voice_connection` also connects the shared audio host on a blocking thread (`devices::warm_host`; on Linux the PulseAudio handshake), so the join's mic open skips it. The mic and speaker open through `devices::open_device`: a saved device that is gone or refuses to open falls back to the default, so only a failing *default* makes the join listen-only ([audio-processing.md](./audio-processing.md#devices-1989)).
- `leave_voice_channel()` — also cancels a join still in flight: the join stops at its next phase, gives back what it holds (closes the half-open room, drops the mic stream) and rejects with `voice_join:cancelled`.

**Join deadline, cancellation and typed errors.** Every join phase (`token`, `e2ee`, `connect`, `publish`, `speaker`, `roster`) runs under one `JoinClock` (`voice/join.rs`): a 20 s whole-join budget (`VOICE_JOIN_DEADLINE`) and the cancel flag `leave_voice_channel` raises. A phase that overruns fails as `deadline`, naming the phase; everything a failed join had acquired is released (`JoinPartial::discard`), so a `publish_track` failure after connect no longer leaves the room open. The session is stored and its event task started under one lock, so a `Disconnected` racing the store can't be swallowed, and a room task only releases state when its room is still the live one (`release_voice_resources(.., only_if)`). Failures are the typed `VoiceJoinError` (`commands/voice_join_error.rs`, always compiled because `error::Error::VoiceJoin` names it): `already_joined`, `join_in_progress`, `not_configured`, `ds_unreachable`, `not_member`, `no_mls_group`, `token_rejected`, `livekit_unreachable`, `publish_failed`, `deadline`, `cancelled`, `internal`. On the wire it is the string `voice_join:<kind>[: <detail>]`; the renderer (`frontend/src/voice/joinError.ts`, `friendlyJoinError`) matches the kind, never the English detail, and shows nothing for `cancelled`. Two availability events follow a join: `mic_availability` and `speaker_availability` (the latter only when the speaker failed to open).

**Reconnect.** The room task (`run_room_task`) owns the session for its whole life. The SDK's own resume/restart surfaces as `VoiceEvent::Reconnecting { attempt: 1 }` / `Reconnected` (roster re-seeded, gate re-applied, sender key index re-synced). When the SDK gives up — it retries ~10× over ~45 s but **reuses the join token**, which the DS mints for 15 minutes, and bails on 401/403 — a retryable `Disconnected` reason (`join::disconnect_is_retryable`: link/server failures, not duplicate-identity/removed/room-deleted) starts an in-session reconnect: re-mint via the DS, `Room::connect` again with the same `KeyProvider`, republish the mic, re-apply the gate, re-seed the roster, `Reconnected`. Mic stream, APM, playback and the E2EE key provider all survive. Attempts back off 0.5 → 8 s for up to `VOICE_RECONNECT_WINDOW` (60 s); only then does the renderer get `Disconnected { error }`. Local screenshare/camera are stopped at the start of an in-session reconnect (they published into the dead room). No periodic polling: every attempt is a reaction to the previous failure.

**SFU-down gate** (`livekit/sfu_gate.rs`, process-wide). A user's ~12 realtime rooms and the voice session dial the same SFU; when it is down, the first loop to fail becomes the single prober and the rest park on a notify (`SfuGate::wait_up`) instead of each re-minting a DS token per attempt. The prober's success releases everyone. Only connect-level failures count (`livekit::sfu_unreachable`); a rejected token is not an outage.

**Crashed participants.** Observers outside a voice room learn of a clean leave from the leaver's `voice_left`; a crash never sends one. A peer still in the room publishes an identity-free `voice_roster_changed { channel_id }` to the group's realtime room on `ParticipantDisconnected`; receivers refetch the roster and counts (idempotent).

**Warmup probe.** `prepare_voice_connection` hits `GET <sfu>/rtc/validate?access_token=<token>` — the SDK's own pre-connect check — so it warms DNS/TLS *and* validates the warm token; a rejected token is dropped from the warmup so the join mints a fresh one. Success is logged only on a 2xx.

**Transmit gate — push-to-talk, mute, deafen (#849).** All local gating decisions live in one pure state machine, `voice::TransmitGate` (`commands/voice/gate.rs`). The commands below are thin wrappers: each applies one transition, then republishes the result to the three places that consume it — the `transmit_muted` atomic read by the cpal capture callback, the `deafened` atomic read by the playback mixer, and the LiveKit publication's mute state (so remote tiles show the truth). They all return the same `VoiceGateState` snapshot `{ mode, self_muted, deafened, ptt_held, transmitting }`, mirrored in TS as `VoiceGateState` in `frontend/src/types/voice-state.ts`.

Invariant: **`deafened ⇒ self_muted`** — the gate's fields are private and unmuting while deafened also undeafens, so the contradiction is unconstructible. Undeafen restores the mute state deafen displaced; it never blindly unmutes.

- `toggle_voice_mute()` → `VoiceGateState` — **returns the full gate snapshot, not a bool** (changed in #849): a toggle can clear deafen as a side effect, so the renderer must be told the whole outcome.
- `toggle_voice_deafen()` → `VoiceGateState` — silences all *incoming* audio (the mixer zeroes its mixed frame after draining, so undeafening resumes at the live edge) and implies self-mute.
- `set_voice_input_mode(mode)` → `VoiceGateState` — `"voice_activity"` (default; mic open whenever unmuted) or `"push_to_talk"`. Persisted by the renderer in the preferences blob and pushed on load as well as on change, so it is valid to call outside a call. Always drops any held PTT latch.
- `set_voice_ptt_held(held)` → `VoiceGateState` — push-to-talk key down/up.
- `release_voice_ptt()` → `VoiceGateState` — same transition as `set_voice_ptt_held(false)`, named for its reason: the window lost keyboard focus, so the matching keyup will never arrive and the mic must not be left hot. The renderer calls it from `window.blur` / `visibilitychange` / `pagehide`.
- `get_voice_gate_state()` → `VoiceGateState` — read without mutating; used to resync after a renderer reload.

- `set_voice_input_device(device_name)` / `set_voice_output_device(device_name)` — switch device mid-call; `device_name` is a `list_audio_devices` id or `"default"`. A device that is gone or will not open falls back to the default rather than failing. The pipeline is 48 kHz whatever the device, so APM carries over.
- `set_voice_audio_processing(config)` — push live APM config (AGC target, NS level, AEC on/off) without rejoining. Internal echo / noise / AGC state is preserved; only the changed submodule re-initialises.
- `subscribe_voice_events(on_event: Channel)` — also starts the device hot-plug watch (once per process), which sends `audio_devices_changed` on this channel.
- `list_audio_devices()` → `AudioDevice[]` — `{ id, name, kind }`: `id` is the cpal device id (`pulseaudio:…`, `coreaudio:…`, `wasapi:…`, `alsa:…`), `name` the host's description. No monitors or plugin PCMs; the renderer adds the "Default" entry (#1989).
- `get_last_join_timings()` — debug: most recent `JoinTimings` record (jwt mint, **e2ee**, room connect, mic init, first publish, **roster**, total). `e2ee_ms` is the MLS resolve + catch-up + exporter-secret derivation, which runs *before* the LiveKit connect because the key has to be in `RoomOptions`; `roster_ms` is the pseudonym resolution + the one batched avatar lookup that seeds the participant list. Those two phases are where a slow join usually lives — `room_connect_ms` and `mic_init_ms` overlap each other, so `total` minus them is mostly DS round trips.

## screenshare (`commands/screenshare/`) and camera (`commands/camera/`)
Capture, publish and the remote drain are described in [capture-split.md](./capture-split.md); the frame WebSocket in [media-server.md](./media-server.md). Both lifecycles carry a **session token** (`ScreenShareState::begin_session` / `CameraState::begin_session`): a start re-checks it after every await, so a stop that lands during the helper handshake or the publish ends the start quietly instead of leaving a published track with no capture behind it, and a reader task whose capture dies mid-share runs the stop path (`stop_screen_share_if` / `stop_camera_if`, token-checked, so a reader from a session the user already replaced cannot kill the new one) and then reports `LocalError` — never a frozen "sharing" state.
- `enumerate_screen_sources()` → `SourceList` — macOS/Windows: the in-app picker's list (the macOS helper is spawned and parked here). Linux: empty, meaning the portal picks. The renderer's share state is `enumerating` from the click until this (or, on Linux, the start) resolves; a second click meanwhile is ignored.
- `cancel_screen_share_picker()`, `start_screen_share(selection?, max_framerate?, with_audio?, max_height?)` (`max_height` is the share-resolution setting, `0`/absent = source), `set_screen_share_max_height(max_height?)` (#1902: moves a running share's ceiling with no republish; see capture-split.md "Changing the resolution mid-stream"), `stop_screen_share()`, `subscribe_screen_share_events(on_event)`, `screenshare_ws_url()` → the loopback frame socket URL or `null`. (`subscribe_screen_share_frames`, the per-frame IPC `Channel` the frame socket replaced in #305, is gone — nothing called it.)
- `set_video_wants(track_key, wants: { width, height, fps } | null)` — **subscriber-driven video.** Every `RemoteVideoTile` reports its container's size in device pixels while it is on screen (ResizeObserver + IntersectionObserver + page visibility), and `null` when hidden; `frontend/src/screenshare/videoWants.ts` folds the tiles showing one track into a single demand (max size, max fps) and sends it only when it changes. Rust (`screenshare/wants.rs`) keeps it per track in a `watch`: for a remote track it calls `RemoteTrackPublication::update_video_dimensions` so the SFU sends the simulcast layer that fits, and `set_enabled(false)` for a hidden one so nothing is received or decoded; the drain task skips packing while hidden, paces to the wanted fps, and `I420Scale`s to the wanted box before packing when the decoded frame is at least 2× larger. The room joins with `adaptive_stream` + `dynacast`, so the publisher also stops encoding layers nobody subscribes to. The two local self-preview keys (`__local_preview__`, `__local_camera_preview__`) report through the same path.
- camera: `list_video_devices()` → `CameraList` (helper parked for `start_camera`), `start_camera(device_id, max_height?)` (`max_height` is the camera-resolution setting, `0`/absent = the camera's own size), `set_camera_max_height(max_height?)` (#1902, live like the share's), `stop_camera()`, `start_camera_preview(device_id)` / `stop_camera_preview()` (settings self-preview, no publish), `subscribe_camera_events(on_event)`.

## r2 (`commands/r2.rs`)
- `download_file(key)` → bytes — returned over the JSON IPC as an array of integers (~3x inflation). Now only the FALLBACK path for legacy non-content-addressed keys; see `get_public_file_url`.
- `upload_public_file(prefix, data, content_type)` → `UploadResult` — uploads an avatar / group icon under a CONTENT-ADDRESSED key `{prefix}/{sha256}.{ext}` (#874). Avatars used to live at a stable `avatars/{user_id}` overwritten in place, and a mutable key is what made a local cache impossible: nothing short of re-fetching could tell you whether a cached copy was current, so every viewer re-downloaded every avatar on every launch. A new avatar is now a new key, which the profile row already publishes.
- `get_public_file_url(key)` → URL — resolves a public object to a loopback media-server URL, caching the bytes on disk encrypted at rest under the same content-addressed scheme attachments and custom emoji use. The key IS the expected digest, so the integrity check is free and mandatory (these objects are stored unencrypted). Returns `""` — the same sentinel `get_media_url` uses — for a LEGACY key that carries no digest, or when the media server isn't up; the frontend falls back to `download_file` for those.
- ~~`presign_upload(key, content_type)`~~ — **does not exist** under that name as of 2026-08-03 (#714). Presigning is server-side: the DS secrets broker mints URLs via `POST /v1/r2/presign` (see `delete_r2_object` below and `docs/secrets-broker.md`).
- `get_media_url(r2_key, content_hash, content_type, sha256, key_scope)` → URL — builds the loopback media-server URL (`http://127.0.0.1:<port>/<token>/<hash>`) for a cached item; errors if the server isn't started or there is no active unlock. See `pollis-core/src/media_server.rs`.
- `download_media(r2_key, content_hash, sha256, key_scope)` — the sealed media path (#2109; see `shared_files` below). Uploads happen inside the outbox and the Vault's queue (#1335, #2100; `upload_media` / `upload_media_staged` were removed in #2100), streamed from the stored bytes (`r2::StreamUpload`); a shared upload reads them twice, once for the plaintext digest its key comes from and once to seal. With the DS switch on (`shared_uploads_enabled`), an upload seals the file under the key its own SHA-256 yields (AES-256-GCM, 4 MiB chunks, deterministic), names it `media/v2-{hex SHA-256 of the ciphertext}.enc`, claims it at the DS and uploads only if nobody has: **each distinct file is stored once across all accounts**. With it off (the shipped default) it is the v1 upload: a random file id under the conversation's newest ring key (or the Vault root), `kv`. `MediaUploadResult` carries `content_hash` (the object id), `version` (`2` or `1`), `key_version` (v1 only) and `sha256`; a v2 `_att` reference carries `hash`, `v: 2`, `sha` and no `kv` (an older app then draws it as unavailable instead of trying a ring key). `key_scope` is a tagged enum: `{ kind: "content" }` for a v2 file, or for one stored before #2109 `{ kind: "conversation", conversation_id, key_version }` / `{ kind: "vault" }`. A v2 download checks the bytes hash to the name, decrypts under `content_key(sha256)` and checks the plaintext digest; a presign the DS answers `410` (operator removal) is `Error::AttachmentRemoved` (`"attachment_removed"`), which both apps show as "File removed" and never retry. A download refuses a reference with neither `v` nor `kv` (pre-#1382 convergent objects; no fallback). The renderers show a reference with `v > 2` as "Update Pollis to open this file" (`needs_update`), never fetching it. A file over `R2_MEDIA_MAX_BYTES` (104 MiB) is refused from its metadata before it is read (#1491) — reading first held a 2 GB pick in memory just to say no. Image metadata (the blurhash is computed from a ≤64 px thumbnail; width/height stay the original's; `image`, `png`, `fdeflate`, `image-webp` and `blurhash` are built at opt-level 3 in release for it, #2165) runs on the blocking pool, one image at a time, and at most three uploads run at once (`MAX_CONCURRENT_UPLOADS`) (#1497). An attachment `path` is a file the **user** already has (picker selection, OS drag-and-drop); **the shims enforce that** — see "Path-taking commands are scoped to what the user picked" below.
- `save_media_to_path(r2_key, content_hash, sha256, key_scope, target_path)` → `"marked"` | `"unsupported"` | `"failed: …"` — "save attachment as…". Downloads, decrypts, verifies `sha256` and writes the file in Rust, then applies this platform's download marker (macOS `com.apple.quarantine`, Windows `Zone.Identifier`). The renderer used to `fetch` the loopback URL and `writeFile` the bytes, which left the file with no provenance marker at all — Gatekeeper and SmartScreen both treat an unmarked file as locally authored. A marker that cannot be written (FAT32, a network share) does NOT fail the save; the return value says what happened. `target_path` is gated by `PathScope`. See `.codesight/wiki/media-server.md`.
- `OutgoingAttachment.poster` on `send_message` / `send_vault_message`: a video's frame from the client's platform decoder, base64; the result then carries the video's `blurhash`, `width`, `height` and `poster` (the bounded JPEG for `pv`). See [media-server.md → Video posters](media-server.md#video-posters-1837).
- `get_local_video_poster(content_hash)` → `SavedVideoPoster | null` / `save_local_video_poster(content_hash, frame)` → `SavedVideoPoster` (`commands/poster.rs`, #1894) — device-local: the poster this device decoded for a video with no `pv`, bounded by `poster::from_frame_b64` and kept in the local `video_poster_cache` table, so it is decoded once. `SavedVideoPoster` = `{ jpeg: string | null, blurhash, width, height }`. Never sent anywhere. See [media-server.md → Video posters](media-server.md#video-posters-1837).
- Test harness only: `test_upload_v1(conversation_id, data)` stores a v1 object (random id, ring key) so the flows prove v1 still downloads.
- Internal: `delete_r2_object(state, r2_key)` — DS-presigned DELETE (via `presign_r2`), used for custom-emoji objects. Attachments are never deleted by a client: since #1881 the DS deletes them itself once every message referring to them is deleted, and refuses a `media/` DELETE presign. Treats 404 as success. The client holds no R2 credentials — every get/put/delete is presigned by the DS secrets broker (`POST /v1/r2/presign`, #393).

### Path-taking commands are scoped to what the user picked

The commands that take a filesystem path as an IPC argument — `send_message` and
`send_vault_message` (their attachments, #1335 / #2100), `upload_group_emoji`,
`export_archive`, `fetch_export_attachments` — act on it with the app process's
full authority. They are the only ones, and each one's
`#[tauri::command]` shim in `src-tauri/src/commands/` calls
`PathScope::require` before forwarding to `pollis-core`. A path that is not in
the scope is refused with *"that location was not chosen in a file dialog on
this device"*, and nothing is read or written.

`src-tauri/src/pathscope.rs` owns the registry. It is **written only from inside
the process**, which is the whole point — a "register this path for me" command
would be one a compromised renderer calls with `~/.ssh/id_rsa`:

| writer | when |
| --- | --- |
| `commands::pathscope::pick_open_paths` | the OS open/folder picker, driven from Rust |
| `commands::pathscope::pick_save_path` | the OS save panel, driven from Rust |
| `pathscope::remember_dropped` | the `DragDrop` window event in `run()`, with the paths the OS put in it |
| `read_clipboard_files` (lib.rs) | a paste: the files the OS clipboard holds as a typed file list (`text/uri-list`, Finder `NSURL`s, `CF_HDROP`), existing regular files only, never from plain text (#1794) |

The renderer's `bridge/dialog.ts` calls the two `pick_*` commands; `dialog:*` is
no longer in `src-tauri/capabilities/default.json`, so `plugin:dialog|open` is
unreachable from the webview and there is no way to obtain a path Rust did not
witness. Directories are stored as prefixes (an export's sidecar `files/` lives
under the folder the user chose) and `..` is collapsed lexically before the
prefix test, so a picked directory cannot be walked out of. A save target is
stored as given rather than canonicalized, because it does not exist yet —
which is why Tauri's own `fs::Scope` could not be used for this.

Mobile is exempt: it reaches the same `pollis-core` implementations through the
uniffi bridge, where the OS app sandbox already bounds what a path can name.

`tests/flows/security.rs::path_taking_commands_refuse_a_path_the_user_never_chose`
drives all four through the real IPC pipeline with an empty scope.

## staging (`commands/staging.rs`)
In-memory custody of attachment bytes that arrive through the webview with no filesystem path (#1000). The renderer used to manufacture one by writing the raw file into the OS temp directory as `pollis-<ts>-<original filename>`; nothing ever deleted it, so the plaintext of every file a user had ever pasted stayed there under its own name. There is no file now — bytes go into a process-global registry keyed by an opaque id, bounded by `STAGED_MAX_TOTAL_BYTES` (512 MiB, which refuses rather than evicting), and released on upload success, on removal, on composer unmount, and wholesale by `lock` / `logout` / `wipe_local_data`.
- `stage_attachment(<raw IPC body>)` → `{ id, size_bytes }` — the payload is the `Uint8Array` itself (`tauri::ipc::Request`, same shape as `terminal_write`), not a JSON number array.
- `discard_staged_attachment(staged_id)` → `bool` — release bytes the composer will not send.
- `open_file_preview(path)` → `{ id, url }` — serve a user-chosen file over the loopback media server so the webview can take a video's poster frame without reading the file (`media-server.md`). Path-scoped; refuses anything over `R2_MEDIA_MAX_BYTES` or not a regular file. `close_file_preview(id)` → `bool` ends it, as do lock, logout and wipe.
- `note_attachment_refused(size_bytes)` — one `[composer]` diagnostics line when the composer refuses a file for its size; the size only, never the name.

The limit itself is `MAX_ATTACHMENT_BYTES` (100 MiB) in `design/attachmentLimit.ts`, shared by the desktop and mobile composers, and is checked from the file's size **before** any read: a 5 GB video read into the webview for its poster froze the window. The core checks again at send (`plan_attachments`).

## emoji (`commands/emoji.rs`)
Custom per-group emoji (#848). Remote metadata lives in `custom_emoji_object` (content-addressed, one row per stored image) + `group_emoji` (one row per group that uses it); writes go through the DS (`POST /v1/emoji/{create,remove,gc}`). The objects are **unencrypted** in R2, deliberately — see the module docs and migration `000015_custom_emoji.sql`. `create` names its actor as `created_by` and `remove` as `actor_id` (both filled from `current_user_id`) — neither did before #875, so both 403'd on an unsigned deployment; see "Every DS write body must NAME ITS ACTOR" at the top of this page.
- `list_usable_emoji(user_id)` → `CustomEmoji[]` — every custom emoji the user may SEND, i.e. every emoji registered to any group they are a current member of. Discord's rule: usable in ANY conversation, not just the registering group. This is both the picker's source and the permission predicate — deliberately one query, so the set offered and the set permitted cannot drift.
- `list_group_emoji(group_id, requester_id)` → `CustomEmoji[]` — one group's emoji (the management page). **#917: members-only**, and this does *not* contradict #848. #848 requires that an emoji from a group you are in none of still **renders**; that is discharged entirely by `get_emoji_url`, which takes a content hash, no group, and no membership check. *Resolving one hash you were handed* and *enumerating a group's emoji set* are different acts — the second is group metadata (shortcodes name things, `created_by` names members). So the hash stays open and the list closes, the narrowest rule that keeps cross-group rendering intact. The picker was never affected: `list_usable_emoji` has always joined through `group_member`.
- `upload_group_emoji(group_id, shortcode, path)` → `CustomEmoji` — reads the file from disk (no bytes over IPC), **re-encodes** it to WebP/GIF under 48 KiB (`encode_emoji`), content-hashes the *re-encoded* bytes, skips the R2 PUT on a dedup hit, uploads under a length-bound presign, then registers via the DS. `shortcode` must be `[a-z0-9_]{2,32}`.
- `remove_group_emoji(group_id, shortcode)` — DS remove (group admins only — #1280; any member may upload), then an event-driven GC sweep that deletes any now-unreferenced R2 blob.
- `get_emoji_url(content_hash)` → URL — loopback media-server URL for rendering. The content type is looked up from `custom_emoji_object` rather than passed in — the wire token carries only the hash, so a caller would have had to guess, and guessing wrong derives the wrong R2 key. Fetches the plain object, **verifies `sha256(bytes) == content_hash` and the size ceiling before caching**, then writes into the shared media cache so `media_server.rs` serves it unchanged. Rendering is unauthorized by design — a user in none of the registering groups must still see the emoji. The mobile uniffi bridge (`pollis-core/src/bridge.rs`) exposes `get_emoji_path(content_hash, dest_dir)` instead — no loopback server exists in a sandboxed RN app, so it materialises the verified bytes to a sandbox `file://` path (mirroring `get_media_path`); both share the fetch/verify core `emoji::download_verified_emoji`.
- **The use rule is enforced inside the send and edit paths, not by a command (#1808).** The rule cannot be enforced server-side (message content is E2EE, so the DS never learns which emoji a message carries), so it runs on the sender's device against the same predicate that fills the picker (`list_usable_emoji`): `emoji::enforce_use_rule` keeps a `<:shortcode:hash>` token only if its hash is in that set and degrades every other token to plain `:shortcode:`. The message outbox calls it just before sealing (`messages::send::apply_emoji_rule`, under the message's outbox lock, and only while the row has never been sealed — once a ciphertext exists the DS may hold it, so the text is fixed for every retry and re-seal), and the edit outbox calls it in `post_edit` (`edit_outbox::apply_emoji_rule`: text the rule changes is stored and posted as a new edit under a new envelope id, so one id never carries two texts). Both write the result back locally, so the sender's copy matches what recipients receive. Every client — desktop, mobile through `bridge.rs`, `pollis-tui` — sends and edits through these outboxes, so there is no client-side step to forget. Degrades rather than refuses: a message is not worth failing over an emoji, and if the allowed-set lookup fails (network or DS error) every token goes out as plain `:shortcode:` and the message is delivered. Recipients render whatever token arrives (they cannot see the sender's memberships). Pinned by the `emoji_use_rule_*` flows in `src-tauri/tests/flows/messages.rs`.

## overlay (`commands/overlay.rs`)
Runtime application of the closed-overlay relay mode (design `docs/relay-overlay-design.md` §14). Off-by-default; when off no shim runs and every network path is byte-for-byte the direct path.
- `get_overlay_mode()` → `"off" | "prefer" | "strict"` — the CURRENT live mode (the running shim's mode, or `off` when no shim).
- `set_overlay_mode(mode)` — parse + APPLY LIVE. Off→non-off builds the `RealRelayFactory` and starts the loopback SOCKS5 shim; publishing the handle IS the routing, because every overlaid caller reads `AppState::overlay_handle()` on its hot path. non-off→Off drops the handle, which aborts the accept loop and returns every caller to direct; Prefer↔Strict flips the shim's policy mode live (no restart). #987 removed the libsql half of this: there are no database handles to reconnect, and the only overlaid protocol left is HTTPS (the DS and R2), which rides reqwest's own SOCKS support. Idempotent — safe to call on every app start / login (the UI calls it after loading the saved preference; boot calls the same `apply_overlay_mode` with `POLLIS_OVERLAY`). On failure to bring the overlay up it rolls back to the previous working state and errors — never a half-routed app; Strict degrades (surfaced error) rather than silently going direct. Config: `POLLIS_OVERLAY` (mode), `POLLIS_OVERLAY_RELAY` (comma-sep relay endpoints — a POOL: `RealRelayFactory` tries them in health order and fails over to the first success, marking a failed relay dead for a cooldown, fail-open if all dead, single-hop), `POLLIS_OVERLAY_RELAY_CERT` (path or base64 DER of the pinned relay QUIC leaf). Persisting the choice is the settings-UI slice's job.
- **Frontend surface:** Preferences → "Network privacy (relay)" (`PreferencesPage.tsx`) — an Off/Prefer/Strict `radiogroup`. `overlay_mode` lives in `PreferencesData` (`usePreferences.ts`, synced blob, default `off`); selecting a mode persists it (`save_preferences`) and applies it live (`set_overlay_mode`); on login/restart the saved mode is re-applied once, guarded by a `get_overlay_mode` diff so an unchanged mode never restarts the shim. An apply error (e.g. Strict with no relay) surfaces inline and the control reflects the real resulting mode from `get_overlay_mode` — never a silent direct.

## server (`commands/server.rs`, #2399)

Which server this install talks to; the logic is `pollis-core/src/server.rs` (`.codesight/wiki/self-host.md`). Registered on desktop, the mobile bridge, and the CLI (`pollis server`, `pollis join`). No app screen calls them yet (#2410).

- `get_server()` → `ServerInfo { kind: "cloud" | "self_hosted", url, name, restart_required }` — the server this process runs against.
- `choose_server({ url, certSha256? })` → `ServerInfo` — signed out only; fetches the server's `/v1/deployment` (trusting what the OS trusts, plus the certificate whose SHA-256 is `certSha256`, from a join link), has it prove the identity key the document names, and records the server and its pins as this install's server from the next start (#2400). Choosing the server already running, with the same certificate pin, applies at once and re-pins its identity, which clears `server_identity_changed`.
- `use_pollis_cloud()` → `ServerInfo` — signed out only; back to Pollis cloud from the next start.
- `parse_join_link({ link })` → `JoinLinkInfo { url, invite, cert_pinned }` — what a join link names, for a screen to show before joining; anything else is `join_link_invalid`. Contacts nothing (#2401).
- `join_server({ link })` → `ServerInfo` — signed out only; `choose_server` for the server a join link names, held to the certificate it pins and to the identity it names from the first request (`join_link_server_mismatch` when the server names or proves another key). An invite's sign-up pass is kept for signing up (#2403) (#2401).
- `take_join_link()` → `{ link, info } | null` — desktop shell only: the `pollis://join/…` link the app was opened with, once (`src-tauri/src/join_links.rs`, #2401).
- `take_invite_link()` → `string | null` — desktop shell only: the token of the `pollis://invite/<token>` group invite link the app was opened with, once (`src-tauri/src/join_links.rs`). The renderer holds it in `inviteLinkStore` and the signed-in shell opens `/invite/$token` (`useInviteLinkArrivals`); nothing is redeemed until Join is pressed.
- `take_discord_link()` → `string | null` — desktop shell only (#2545): the Discord result link the app was opened with, once: `pollis://discord-move?…` or `pollis://discord-claim?n=…`, the relay result page's "Open Pollis" (`src-tauri/src/join_links.rs`, after `discord-link:received`). The renderer holds it in `discordLinkStore`; `useDiscordMoveReturns` hands it to `discord_move_complete`, `useDiscordClaimReturns` to `discord_claim_pickup`. Discord's pages open in the system browser; there is no app-owned sign-in window any more.

## offline (`commands/offline.rs`, #2469)
Offline reading: with the DS out of reach, the conversation list and message pages come from this device's store.
- `ds_status()` → `{ offline }` — whether the last conversation-list read (`list_user_groups_with_channels`, `list_user_groups`, `list_dm_channels`) or ingest (`ingest_*_envelopes`, `get_*_messages`) failed to reach the DS. Local, no network. An answer clears it, an unreachable DS sets it, a refusal leaves it. Both apps re-read it after each of those reads settles and show an offline line (desktop status bar `status-bar-offline`, mobile `OfflineNotice`); they try the DS again on Retry, the network returning, window focus / app resume and a realtime reconnect, never on a timer.
- The list reads go through `offline::directory_lists`: every successful `/v1/directory/bootstrap` is saved whole (groups with channels and categories, accepted DMs) as one JSON value in the local `kv` table (`offline_directory_v1`, bound to the user id), and an unreachable DS serves that copy. With nothing saved the DS's error stands.

## client_policy (`commands/client_policy.rs`, #1611)
The minimum-version check; full design in [client-policy.md](./client-policy.md).
- `check_client_policy({ force })` → `ClientPolicyStatus` — fetch the published policy (4 s bound), fall back to the pre-unlock cache, decide, and record the verdict on `AppState` so a blocked build's DS requests fail locally with `upgrade_required`. `force: false` (focus / resume) reuses a fetch from the last 5 minutes.
- `get_client_policy_status()` → the last verdict, no network (what a DS 426 left).
- `peek_client_policy()` → the cache's verdict, no network; launch goes on without waiting when it allows this build and runs the forced check behind it.
- `set_client_policy_override({ url, policy })` — mobile bridge only, dev builds only (refused for the prod DS): a persisted test override.

## relay_serving (`commands/relay_serving.rs`)
The mirror image of `overlay` (design §10.2, #813): `overlay` decides whether *your* traffic goes through the overlay, this decides whether *other people's* traffic goes through *your* device. Neither implies the other, and this one is off by default behind explicit consent. Engine: `pollis-core/src/net/peer/`.
- `get_relay_serving_status()` → `RelayServingStatus` — the CURRENT live state, the same role `get_overlay_mode` plays for the mode control. Shape (serde snake_case, mirrored by `frontend/src/hooks/queries/useRelayServing.ts`): `{ config: { enabled, wifi_only, power_only }, state: "off" | "serving" | "waiting" | "unsupported", hold: "metered_network" | "on_battery" | "offline" | "no_inbound_path" | null, on_wifi: bool | null, on_power: bool | null, active_circuits, bytes_forwarded }`. `hold` is non-null exactly when `state == "waiting"`. `on_wifi`/`on_power` are `null` when the platform cannot report them (Linux reads sysfs/procfs, macOS shells out to `pmset`/`route`, Windows reports neither yet) — and **a null signal never satisfies a condition**: if `wifi_only` is set and we cannot tell whether the link is unmetered, the device does not relay. Reading the status re-probes and reconciles, which is how a change (charger unplugged) gets noticed without a poll (CLAUDE.md bans polling).
- `set_relay_serving(config)` → `RelayServingStatus` — apply live, idempotent, and it returns the status it **settled on**, not an echo of the request: consent given while on battery settles to `waiting` + `on_battery`. Consent plus the user's own conditions decide whether the relay node runs; reachability decides whether the state is `serving`, so a device nothing can reach honestly reports `waiting` + `no_inbound_path` while the node runs and tries. `unsupported` is the answer on platforms that cannot serve at all (mobile). Persisting the choice is the settings-UI slice's job.
- **Event `relay-serving-status`** — carries a `RelayServingStatus` whenever the state, a platform signal, or the live circuit count changes. Wired in `src-tauri/src/lib.rs` setup via `commands::relay_serving::install_status_sink`. Required rather than optional: without it the status line only refreshes on remount.
- **How a device becomes reachable (`net::peer::park`, #813 wave 3).** A peer never listens for inbound connections, so reachability is something it earns by dialling **out**: on consent it opens one QUIC connection to **every** first-party relay in the signed directory, runs the ordinary device handshake (`proto::verify_handshake` — no new auth), registers with a `Park` frame carrying its own relay leaf DER, and leaves the connection parked. Every stream a relay then opens on that connection is an `Extend` being spliced into this device: it becomes a `PeerLink` and goes straight to the loopback engine, so nothing about the onion wire changes — only who dialled whom. `no_inbound_path` therefore means what it says (nothing can reach this device *right now*) and clears the moment one parked connection is live. Losing a parked connection re-dials on exponential backoff driven by the drop itself, never by a sweep. `src-tauri/src/lib.rs` setup calls `commands::relay_serving::attach_app_state` to supply the directory + device identity; without it the node runs and parks nowhere.
- **A serving peer's own revocation store is directory-backed.** `PeerEngine` is handed a `RevocationStore` keyed on the same pinned `POLLIS_OVERLAY_DIRECTORY_KEY` the directory is verified with, kept current alongside the directory refresh. A device with no directory key gets `RevocationStore::unconfigured()`, which admits nothing — so it runs a node, parks nowhere, and forwards nothing. Being unable to evaluate revocation is a refusal to extend, never a default-open.
- **What a relaying device can do is bounded structurally**, not by policy: the node runs with an **empty destination allowlist** (so a `Connect` frame — the only frame naming a destination — is refused before any socket is opened; a peer can never be a circuit's exit) and listens on **loopback only** (no new externally-reachable port; traffic arrives over a link the device opened outbound). Path selection additionally refuses a peer at the guard or exit position (`net::peer::discovery`).
- **Frontend surface:** Preferences → "Run a relay for others" (`PreferencesPage.tsx`). Consent + both conditions persist as three flat booleans in the synced prefs blob (`relay_serving`, `relay_serving_wifi_only`, `relay_serving_power_only`; defaults off / true / true). Every toggle calls `set_relay_serving`, as does login/restart once, guarded by a config diff against the live status. A failed call does **not** revert the toggle (consent is the user's statement, not the backend's) — the status line is the single place that says what is actually true.

## verified_update (`src-tauri/src/commands/verified_update.rs`, #2315) — desktop only
The desktop auto-update, end to end in Rust. The renderer (`frontend/src/bridge/updater.ts`, used by `UpdateScreen`, `UpdatePage`, `ClientBlockedScreen` and the launch check) calls only these two; it holds **no** updater plugin permission (`capabilities/default.json` has no `updater:*`), so it cannot reach the plugin's own download/install, which skip the log check.
- `check_for_update()` → `{ version, currentVersion } | null` — applies the overlay plan (`get_update_check_plan`: direct, `socks5h` proxy, or blocked → `null`), checks the configured endpoints, and keeps the found `Update` in the `PendingUpdate` state.
- `install_verified_update(onEvent: Channel<DownloadEvent>)` — downloads the pending update (progress as the plugin's `Started`/`Progress`/`Finished` events), then installs it only if **both** checks pass: (1) the minisign signature, which with `requireSignedVersion: true` (`tauri.conf.json`) must also carry the exact version the manifest announced, so an older signed build cannot be served under a newer number; (2) the binaries transparency log: the download's sha256 must be an included, non-`exe` leaf of `v<version>` for this platform (`pollis_core::commands::transparency::verify_update_artifact`, the same pinned-key fetch as `verify_own_build`). **Fail-closed**: an unreachable log, a missing release or a missing file refuses the install with a one-line reason; the update screen offers retry, the download page, or continuing on the current build. The renderer relaunches afterwards.
- **Why the log always has it.** `scripts/attest-binaries.sh` logs every file an updater downloads: the NSIS installer (`signed`), AppImage/deb/rpm (`payload`) and, since #2315, the macOS `.app.tar.gz` (bundle `app`, `signed`, bound to the dmg payload after checking it holds the dmg's executable). `desktop-release.yml` publishes the update manifests only after `scripts/wait-for-logged-release.sh` sees them all in the published tree.
- **Tests:** `cargo test -p pollis --no-default-features --test verified_update` — the real plugin on a mock app against a local manifest and a local log built by the real builder (good update installs on macOS; tampered file, unlogged file, release missing from the log, unreachable log, unpinned log key, older build under a newer version, unversioned signature all refused; a lower version is not offered). Pure verdict: `derive_update_verdict` unit tests in `transparency.rs`. Pipeline: `scripts/test-wait-for-logged-release.sh`, `updater_bundle_sha` in `scripts/test-attest-helpers.sh`.

## release_notes (`src-tauri/src/commands/release_notes.rs`, #1916) — desktop only
The newest desktop release's notes, shown on Software Update (`UpdatePage.tsx`) under the status block: for the update on offer, for the version already running, and for a managed install.
- `get_latest_release_notes()` → `ReleaseNotes | null` — `{ version, notes }` (mirrored by `ReleaseNotes` in `frontend/src/types/index.ts`): the updater feed's version (no leading `v`) and its `notes` field. `null` when there are none: offline, a feed without `notes` (every release before v1.19.12, and any release without a changelog entry), or a strict overlay with no circuit. It never returns an error for a failed fetch; the reason goes to the on-device log.
- **Where the text comes from.** `CHANGELOG.md` has one `## vX.Y.Z — YYYY-MM-DD` entry per release. In `desktop-release.yml`'s `release` job, the "Read this release's CHANGELOG entry" step runs `scripts/changelog-section.mjs <tag>` (always exits 0; prints nothing when the entry is missing) and the text becomes the `notes` field of every `update*.json` that `publish-update-manifests` writes and the "What changed" part of the GitHub release body. The step is `continue-on-error` and an empty result only leaves `notes` out, so a missing entry or a renamed heading cannot fail a release. `node --test scripts/test-changelog-section.mjs` (in `scripts-check.yml`) covers the extraction and checks that the newest dated entry in `CHANGELOG.md` is readable.
- **No second destination.** The command asks the updater plugin itself (`UpdaterExt::updater_builder()` with a comparator that accepts any version, so the feed comes back even when the running version is the newest) and reads `Update::raw_json`. The endpoints, the per-bundle feed (`update-<bundle type>.json`, then `update.json`), the HTTP client and the overlay plan (`get_update_check_plan`: direct, proxy, or blocked → no notes) are therefore the ones every update check (`check_for_update`) uses. One request per call, 10 s timeout, no retry.
- **Why it is in the shell, not pollis-core.** The feed is picked by Tauri's bundle type, which only the shell knows, and a pollis-core change would move the mobile OTA fingerprint for a feature mobile does not have (the App Store and Google Play deliver and describe mobile updates; those notes are in `mobile/store/release-notes/`). Same reasoning as `save_diagnostics`.
- **The text is untrusted.** The feed is not signed (only the update artifact is), so `parse_release_notes` accepts a version only if it looks like one, drops control characters, and caps the notes at 8,000 characters on a line end. The renderer never treats it as HTML: `frontend/src/utils/releaseNotes.ts` parses paragraphs, `-` bullets (a wrapped line joins its bullet), `#` headings, `**bold**`, `` `code` `` and `<https://…>` autolinks (shown as the bare address) into spans, and `components/ReleaseNotesText.tsx` renders them as React text nodes. No links, no images; anything else stays literal. The block is `lang="en" dir="ltr"` because the changelog is English in every locale; the heading (`settings:update.whatsNew`) is localised.
- **Renderer:** `useLatestReleaseNotes` (`hooks/queries/useReleaseNotes.ts`) — one request each time the page opens, `retry: false`, no refetch on focus or reconnect. No answer means the page has no notes section. Playwright: `e2e/update-release-notes.spec.ts` (the mock answers from `__POLLIS_PRELOAD__.releaseNotes`).

---

## Appendix A — full registered-command inventory (names only)

Mechanically extracted from `tauri::generate_handler![…]` in `src-tauri/src/lib.rs` at `77abb2b` on **2026-08-03** (#714), plus the two `relay_serving` commands added by #813, the six `emoji` commands added by #848, the two `messages` receipt commands added by #857, the two `autolock` commands added by #851, and the four added by #874 (`messages::read_last_messages`, `r2::upload_public_file`, `r2::get_public_file_url`, `device_enrollment::await_enrollment_approval`), and the three added by #1000 (`r2::upload_media_staged`, `staging::stage_attachment`, `staging::discard_staged_attachment`), and the nine added by #99/#107 (`pinned_messages::{pin_message, unpin_message, list_pinned_messages}`, `vault::{get_vault_messages, send_vault_message, edit_vault_message, set_vault_message_pinned, delete_vault_message}`, `search_vault_messages` since removed). #1763 removed 22 unused registrations; the index below is current for those. Grouped by the `commands::<module>::` path used at the registration site; **names only — no descriptions are given here because they were not verified.** A name in this list that has no prose above is real and callable; read its implementation in `pollis-core/src/commands/` before using it.

Regenerate with:

```bash
sed -n '/generate_handler!\[/,/^\s*\]) *$/p' src-tauri/src/lib.rs
```

- **`(lib.rs, no module)`** — `hide_window`, `read_clipboard_files`, `read_clipboard_image`, `read_clipboard_text`, `app_handles_paste`, `write_clipboard_text`. The clipboard commands are `async` and run their OS work through `clipboard::off_main` (blocking pool + hard timeout): a sync command runs on the main thread, which on Linux is the GTK/WebKit thread, and an X11 clipboard owner may answer late or never (#1794). On X11 they read through `clipboard::x11`, which asks the owner for `TARGETS` first and only requests what it offers, and accepts Steam's `text/uri-list` that is typed `UTF8_STRING`. `read_clipboard_image` refuses frames over 64 MP.
  - **App-owned paste on X11.** WebKitGTK's own paste asks the clipboard owner for targets it never offered (`org.webkitgtk.WebKit.custom-pasteboard-data`, `text/plain;charset=utf-8`, …) and waits ~30 s (GTK3's idle abort) on each one left unanswered. Steam's "Copy to clipboard" leaves them all unanswered, so the page froze before any paste handler ran. When `app_handles_paste` is true (X11 only), `frontend/src/utils/appPaste.ts` intercepts Ctrl+V, Ctrl+Shift+V and Shift+Insert at window keydown (capture phase), so WebKit never reads. It fetches the text with `read_clipboard_text` (`clipboard::x11::read_text`: offered targets only, INCR supported, 16 MiB cap, 5 s limit) and dispatches a synthetic `paste` event carrying it to the focused field, or uses `insertText` where no handler takes it. The composer's file and image fallback runs on that event as on a native paste. The WebKit context menu's Paste item is swapped for one that runs the same path (`reroute_context_menu_paste`). Real-app proof: `node e2e/run.js clipboard-x11` (Xvfb + fake owner).
- **`autolock`** — `report_user_activity`, `set_auto_lock_timeout`
- **`auth`** — `delete_account`, `get_device_id`, `get_session`, `initialize_identity`, `is_current_device_registered`, `list_known_accounts`, `list_user_devices`, `logout`, `request_email_change_otp`, `request_otp`, `revoke_device`, `verify_email_change`, `verify_otp`, `wipe_local_data`
- **`blocks`** — `block_user`, `list_blocked_users`, `unblock_user`, `report_user`
- **`client_policy`** — `check_client_policy`, `get_client_policy_status`, `peek_client_policy` (#1611)
- **`offline`** — `ds_status` (#2469)
- **`bookmarks`** — `list_saved_messages`, `resolve_message_permalink`, `toggle_saved_message`, `unsave_message`
- **`camera`** — `list_video_devices`, `set_camera_max_height`, `start_camera`, `start_camera_preview`, `stop_camera`, `stop_camera_preview`, `subscribe_camera_events`
- **`device_enrollment`** — `approve_device_enrollment`, `await_enrollment_approval`, `finalize_device_enrollment`, `list_pending_enrollment_requests`, `list_security_events`, `recover_with_secret_key`, `reject_device_enrollment`, `reset_identity_and_recover`, `start_device_enrollment`
- **`dm`** — `accept_dm_request`, `create_dm_channel`, `get_dm_channel`, `leave_dm_channel`, `list_dm_channels`, `list_dm_requests`
- **`emoji`** — `get_emoji_url`, `list_group_emoji`, `list_usable_emoji`, `remove_group_emoji`, `upload_group_emoji`
- **`groups`** — `accept_group_invite`, `add_secret_channel_members`, `approve_join_request`, `create_channel`, `create_channel_category`, `create_group`, `create_group_invite_link`, `create_group_tag`, `decline_group_invite`, `delete_channel`, `delete_channel_category`, `delete_group`, `delete_group_tag`, `get_group_join_requests`, `get_group_members`, `get_my_join_request`, `get_pending_invites`, `leave_group`, `leave_secret_channel`, `list_group_aliases`, `list_group_invite_links`, `list_group_invites`, `list_group_tags`, `list_muted_channels`, `list_my_aliases`, `list_secret_channel_members`, `list_user_groups`, `list_user_groups_with_channels`, `move_channel`, `move_channel_category`, `redeem_group_invite_link`, `reject_join_request`, `remove_member_from_group`, `rename_channel_category`, `request_group_access`, `reset_group_alias`, `revoke_group_invite`, `revoke_group_invite_link`, `search_group_by_slug`, `send_group_invite`, `set_channel_muted`, `set_group_alias`, `set_group_tag_members`, `set_member_role`, `set_secret_channel_roles`, `update_channel`, `update_group`, `update_group_tag`
- **`install_kind`** — `detect_managed_install`, `detect_read_only_location` (macOS: running from the DMG or translocated, so the updater would hit EROFS; a translocation caused by an older release's own quarantine stamp is repaired in place and reported as `translocated_healed`)
- **`livekit`** — `cancel_call` (awaits the DS; retried once on a link failure — the receiver is idempotent), `connect_rooms`, `list_voice_room_counts` (one `POST /v1/livekit/room-counts` per 64 channels for the whole sidebar, which asks about every channel since any can host a call, #2557; the DS answers with one `ListRooms` and lists only the rooms that exist — a DS without the endpoint gets the old per-channel fan-out), `start_call` (also warms the real `call-<ulid>` room's token so the caller's join finds it), … `list_voice_participants`, `list_voice_room_counts`, `publish_typing`, `publish_voice_presence`, `start_call`, `subscribe_realtime`
- **`media_permissions`** — `get_media_permission_status`, `open_privacy_settings`, `revoke_media_permissions`, `set_revoke_media_on_exit`
- **Forwarded messages** (#1180, core only, used by the bot runtime; no shim) — `messages::send_message_with_origin(message_id, conversation_id, sender_id, content, origin, state)` (the durable outbox send with a `MessageOrigin`, refused if invalid), `messages::send_imported_message(message_id, conversation_id, sender_id, content, attachments, reply_to_id, thread_id, origin, state)` (the same with files, a reply link and a thread, for the history import, #1179, and a bot's forward with files, #2462), `messages::edit_forwarded_message(conversation_id, message_id, user_id, text, keep, state)` (#2462: an edit that keeps the message's files, all or those `keep` names, via `forwarded_edit_content`) and `messages::find_forwarded_message(conversation_id, origin_source_id, sender_id, state)` (the sender's own non-deleted forward of that Discord message). `ChannelMessage.origin` and `SearchResult.origin` carry the origin to both apps.
- **`link_preview`** (#1987) — `fetch_link_preview(url)` (the composer's draft, or `null`: setting off, overlay strict, or nothing usable), `get_link_previews_enabled`, `set_link_previews_enabled(enabled)`. `send_message` and `edit_message` take an optional `linkPreview` (the draft, checked against the text in core). Mobile also gets `discard_staged_attachment(stagedId)` to release a draft's staged thumbnail.
- **`messages`** — `add_reaction`, `delete_message`, `edit_message`, `get_message_retention`, `get_reacted_message` (#2531), `get_reactions`, `get_reactions_for_messages`, `get_unread_counts`, `ingest_channel_envelopes`, `ingest_dm_envelopes`, `ingest_missed_channel_envelopes`, `list_thread_summaries`, `mark_conversation_read`, `read_channel_messages`, `read_dm_messages`, `read_last_messages`, `read_messages_after`, `read_messages_around`, `read_thread_messages`, `rebuild_search_index`, `remove_reaction`, `search_messages`, `send_message`, `set_message_retention`, `refresh_read_cursors`, `report_push_activity` (#2056), plus the outbox (#1335): `discard_unsent_message`, `flush_outbox`, `new_message_id`, `retry_message`
- **`mls`** — `catch_up_all_mls_groups`, `poll_mls_welcomes`, `process_pending_commits`
- **`overlay`** — `get_overlay_mode`, `set_overlay_mode`
- **`pathscope`** — `pick_open_paths`, `pick_save_path`
- **`pin`** — `get_unlock_state`, `lock`, `set_pin`, `unlock`
- **`pinned_messages`** — `list_pinned_messages`, `pin_message`, `unpin_message`
- **`poster`** — `get_local_video_poster`, `save_local_video_poster` (#1894)
- **`r2`** — `download_file`, `download_media`, `get_media_url`, `get_public_file_url`, `save_media_to_path`, `upload_media`, `upload_media_staged`, `upload_public_file`
- **`staging`** — `close_file_preview`, `discard_staged_attachment`, `note_attachment_refused`, `open_file_preview`, `stage_attachment`
- **`relay_serving`** — `get_relay_serving_status`, `set_relay_serving`
- **`safety`** — `get_safety_number`, `list_key_change_notices`, `list_peer_verifications`, `refresh_verifications`, `set_contact_verified`
- **`screenshare`** — `cancel_screen_share_picker`, `enumerate_screen_sources`, `screenshare_ws_url`, `set_screen_share_max_height`, `set_video_wants`, `start_screen_share`, `stop_screen_share`, `subscribe_screen_share_events`
- **`sfx`** — `play_sfx`, `start_ring`, `start_ringback`, `stop_ring`, `stop_ringback`
- **`terminal`** — `get_terminal_enabled`, `set_terminal_enabled`, `terminal_ack`, `terminal_close`, `terminal_open`, `terminal_resize`, `terminal_write`
- **`transparency`** — `audit_peer_account_key`, `self_audit_account_key`, `verify_own_build` (mobile's bridge arm of the same name takes a `build` argument, the running OTA bundle and the install channel, and runs `verify_mobile_build`, #2480; the pollis.com APK also checks its installed APK, #2470)
- **`tray`** — `tray_set_close_to_tray`, `tray_set_enabled`, `tray_set_unread`, `tray_set_voice_state`
- **`update`** — `clear_update_required`, `mark_update_required`
- **`verified_update`** — `check_for_update`, `install_verified_update` (#2315; desktop shell only, see below)
- **`release_notes`** — `get_latest_release_notes` (#1916; desktop shell only, see above)
- **`history_transfer`** (9, #1735) — `approve_history_transfer`, `cancel_history_transfer`, `decline_history_transfer`, `list_history_transfer_sources`, `list_history_transfers`, `list_pending_history_transfer_requests`, `request_history_transfer`, `run_history_transfer`
- **`user`** — `get_preferences`, `get_user_profile`, `get_user_profiles`, `save_preferences`, `search_user_by_username`, `update_user_profile`
- **`vault`** — `delete_vault_message`, `edit_vault_message`, `get_vault_messages`, `send_vault_message`, `set_vault_message_pinned`
- **`voice`** — `get_last_join_timings`, `get_voice_gate_state`, `join_voice_channel`, `leave_voice_channel`, `list_audio_devices`, `prepare_voice_connection`, `release_voice_ptt`, `set_remote_user_volume`, `set_voice_audio_processing`, `set_voice_input_device`, `set_voice_input_mode`, `set_voice_output_device`, `set_voice_ptt_held`, `subscribe_voice_events`, `toggle_voice_deafen`, `toggle_voice_mute`
- **`voice_test`** — `play_test_tone`, `record_and_play_back`, `set_mic_test_monitor`, `start_mic_test`, `stop_mic_test`, `stop_test_playback`, `subscribe_voice_test_events`

If this appendix and `src-tauri/src/lib.rs` disagree, `lib.rs` is right and this file is stale.

---
_Back to [index.md](./index.md)_

---

## Complete registered-command index

Generated from `src-tauri/src/lib.rs`'s `invoke_handler!` — **256 commands** in 39 shim modules.
Prose above covers roughly half of these; this index covers all of them, so a name that
appears here but not above is registered and real, just undocumented. Regenerate rather
than hand-edit.

**`(root)`** (6) — `hide_window`, `read_clipboard_files`, `read_clipboard_image`, `read_clipboard_text`, `app_handles_paste`, `write_clipboard_text`

**`media_permissions`** (4) — `get_media_permission_status`, `open_privacy_settings`, `revoke_media_permissions`, `set_revoke_media_on_exit`

**`auth`** (14) — `delete_account`, `get_device_id`, `get_session`, `initialize_identity`, `is_current_device_registered`, `list_known_accounts`, `list_user_devices`, `logout`, `request_email_change_otp`, `request_otp`, `revoke_device`, `verify_email_change`, `verify_otp`, `wipe_local_data`

**`pin`** (4) — `get_unlock_state`, `lock`, `set_pin`, `unlock`

**`autolock`** (2) — `report_user_activity`, `set_auto_lock_timeout`

**`bots`** (11) — `add_bot_host`, `approve_bot_app`, `create_bot`, `delete_bot`, `get_bot`, `get_bot_app`, `list_group_apps`, `list_group_bots`, `list_group_commands`, `revoke_bot_host`, `send_command_request`

**`discord_move`** (12) — `assign_imported_author`, `discord_move_begin`, `discord_move_begin_new_group`, `discord_move_complete`, `discord_move_configure`, `discord_move_finish`, `discord_move_preview`, `discord_move_remind`, `discord_move_status`, `discord_move_undo`, `imported_authors`, `move_sources`

**`discord_claim`** (5) — `discord_claim_begin`, `discord_claim_cancel`, `discord_claim_pickup`, `discord_claims`, `discord_claim_withdraw`

**`device_enrollment`** (9) — `approve_device_enrollment`, `await_enrollment_approval`, `finalize_device_enrollment`, `list_pending_enrollment_requests`, `list_security_events`, `recover_with_secret_key`, `reject_device_enrollment`, `reset_identity_and_recover`, `start_device_enrollment`

**`device_link`** (8) — `approve_device_link`, `await_device_link`, `await_device_offer`, `cancel_device_link`, `cancel_device_offer`, `claim_device_link`, `create_device_link`, `create_device_offer`

**`safety`** (5) — `get_safety_number`, `list_key_change_notices`, `list_peer_verifications`, `refresh_verifications`, `set_contact_verified`

**`transparency`** (3) — `audit_peer_account_key`, `self_audit_account_key`, `verify_own_build`

**`overlay`** (2) — `get_overlay_mode`, `set_overlay_mode`

**`relay_serving`** (2) — `get_relay_serving_status`, `set_relay_serving`

**`user`** (6) — `get_preferences`, `get_user_profile`, `get_user_profiles`, `save_preferences`, `search_user_by_username`, `update_user_profile`

**`groups`** (47) — `accept_group_invite`, `add_secret_channel_members`, `approve_join_request`, `create_channel`, `create_channel_category`, `create_group`, `create_group_invite_link`, `create_group_tag`, `decline_group_invite`, `delete_channel`, `delete_channel_category`, `delete_group`, `delete_group_tag`, `get_group_join_requests`, `get_group_members`, `get_my_join_request`, `get_pending_invites`, `leave_group`, `leave_secret_channel`, `list_group_aliases`, `list_group_invite_links`, `list_group_invites`, `list_group_tags`, `list_muted_channels`, `list_my_aliases`, `list_secret_channel_members`, `list_user_groups`, `list_user_groups_with_channels`, `move_channel`, `move_channel_category`, `redeem_group_invite_link`, `reject_join_request`, `remove_member_from_group`, `rename_channel_category`, `request_group_access`, `reset_group_alias`, `revoke_group_invite`, `revoke_group_invite_link`, `search_group_by_slug`, `send_group_invite`, `set_channel_muted`, `set_group_alias`, `set_group_tag_members`, `set_member_role`, `set_secret_channel_roles`, `update_channel`, `update_group`, `update_group_tag`

**`dm`** (6) — `accept_dm_request`, `create_dm_channel`, `get_dm_channel`, `leave_dm_channel`, `list_dm_channels`, `list_dm_requests`

**`blocks`** (3) — `block_user`, `list_blocked_users`, `unblock_user`

**`bookmarks`** (4) — `list_saved_messages`, `resolve_message_permalink`, `toggle_saved_message`, `unsave_message`

**`export`** (2) — `export_archive`, `fetch_export_attachments`

**`pinned_messages`** (3) — `list_pinned_messages`, `pin_message`, `unpin_message`

**`poster`** (2) — `get_local_video_poster`, `save_local_video_poster`

**`vault`** (7) — `delete_vault_message`, `discard_unsent_vault_message`, `edit_vault_message`, `get_vault_messages`, `retry_vault_message`, `send_vault_message`, `set_vault_message_pinned`

**`messages`** (31) — `add_reaction`, `delete_message`, `discard_unsent_message`, `edit_message`, `flush_outbox`, `get_conversation_receipts`, `get_message_retention`, `get_reacted_message`, `get_reactions`, `get_reactions_for_messages`, `get_unread_counts`, `ingest_channel_envelopes`, `ingest_dm_envelopes`, `ingest_missed_channel_envelopes`, `list_thread_summaries`, `mark_conversation_read`, `mark_messages_read`, `new_message_id`, `read_channel_messages`, `read_dm_messages`, `read_last_messages`, `read_messages_after`, `read_messages_around`, `read_thread_messages`, `rebuild_search_index`, `remove_reaction`, `retry_message`, `search_messages`, `send_message`, `set_message_retention`, `refresh_read_cursors`

**`mls`** (3) — `catch_up_all_mls_groups`, `poll_mls_welcomes`, `process_pending_commits`

**`livekit`** (9) — `cancel_call`, `connect_rooms`, `list_voice_participants`, `list_voice_room_counts`, `publish_typing`, `publish_voice_presence`, `set_presence_active`, `start_call`, `subscribe_realtime`

**`emoji`** (5) — `get_emoji_url`, `list_group_emoji`, `list_usable_emoji`, `remove_group_emoji`, `upload_group_emoji`

**`r2`** (8) — `download_file`, `download_media`, `get_media_url`, `get_public_file_url`, `save_media_to_path`, `upload_media`, `upload_media_staged`, `upload_public_file`

**`staging`** (5) — `close_file_preview`, `discard_staged_attachment`, `note_attachment_refused`, `open_file_preview`, `stage_attachment`

**`update`** (2) — `clear_update_required`, `mark_update_required`

**`verified_update`** (2) — `check_for_update`, `install_verified_update`

**`release_notes`** (1) — `get_latest_release_notes`

**`client_policy`** (3) — `check_client_policy`, `get_client_policy_status`, `peek_client_policy`

**`offline`** (1) — `ds_status`

**`install_kind`** (2) — `detect_managed_install`, `detect_read_only_location`

**`voice`** (16) — `get_last_join_timings`, `get_voice_gate_state`, `join_voice_channel`, `leave_voice_channel`, `list_audio_devices`, `prepare_voice_connection`, `release_voice_ptt`, `set_remote_user_volume`, `set_voice_audio_processing`, `set_voice_input_device`, `set_voice_input_mode`, `set_voice_output_device`, `set_voice_ptt_held`, `subscribe_voice_events`, `toggle_voice_deafen`, `toggle_voice_mute`

**`voice_test`** (7) — `play_test_tone`, `record_and_play_back`, `set_mic_test_monitor`, `start_mic_test`, `stop_mic_test`, `stop_test_playback`, `subscribe_voice_test_events`

**`screenshare`** (8) — `cancel_screen_share_picker`, `enumerate_screen_sources`, `screenshare_ws_url`, `set_screen_share_max_height`, `set_video_wants`, `start_screen_share`, `stop_screen_share`, `subscribe_screen_share_events`

**`camera`** (7) — `list_video_devices`, `set_camera_max_height`, `start_camera`, `start_camera_preview`, `stop_camera`, `stop_camera_preview`, `subscribe_camera_events`

**`sfx`** (5) — `play_sfx`, `start_ring`, `start_ringback`, `stop_ring`, `stop_ringback`

**`pathscope`** (2) — `pick_open_paths`, `pick_save_path`

**`terminal`** (7) — `get_terminal_enabled`, `set_terminal_enabled`, `terminal_ack`, `terminal_close`, `terminal_open`, `terminal_resize`, `terminal_write`


_Back to [index.md](./index.md)_
