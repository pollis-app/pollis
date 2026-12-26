# Database

Two databases. Remote schema starts from `000000_baseline.sql` (a full canonical dump) plus additive migrations (`000NNN_*.sql`). Local schema is in `local_schema.sql`.

## Where the remote schema lives (#875)

`pollis-schema/` — its own dependency-free crate, holding `migrations/` (main DB)
and `migrations-log/` (commit-log DB) plus the Rust constants that embed them:
`BASELINE_SQL`, `LOG_DB_SCHEMA`, `POST_BASELINE_MIGRATIONS`,
`POST_BASELINE_LOG_MIGRATIONS`, and the ordered `main_scripts()` /
`log_scripts()` / `single_db_scripts()`. `pollis-core::db` re-exports the four
constants, so existing import paths are unchanged.

It is a separate crate because `pollis-delivery` must not depend on
`pollis-core` (see `.codesight/wiki/mls.md` — the DS is the sole writer to the
MLS control plane and does not take the client core into its build). Before the
split, that independence was paid for with ~22 hand-rolled `const SCHEMA` blocks
across the DS's tests, which had drifted into eleven different `user_device`
definitions and several `group_member` tables with no primary key — so those
tests could create duplicate membership rows production rejects. DS tests now
call `pollis_delivery::db::apply_schema::{main_db, log_db, single_db}` and run
against exactly what ships. The runner lives in the DS, not in `pollis-schema`
(#2213): pollis-core depends on `pollis-schema` too, and a libsql-using feature
there was unified into pollis-core's test binary by `cargo test --workspace`. `pollis-device-cert` is
the same pattern for the device-cert wire format.

Adding a migration: drop the numbered file in `pollis-schema/migrations/` (or
`migrations-log/`) **and** add it to the matching list in
`pollis-schema/src/lib.rs`. `every_migration_file_is_listed` fails the build if
you add the file and forget the list — which would otherwise mean prod applies
the migration and no test harness does.

## How schema changes ship

1. Write a new migration file: `pollis-schema/migrations/000NNN_description.sql`. Version number must be the next integer.
2. Run it by hand against your dev Turso DB to test.
3. Merge to main. When a release tag is pushed, `.github/workflows/desktop-release.yml` runs `scripts/db-apply.sh` against **production** after all builds succeed and before the release job uploads artifacts. A migration failure aborts the release.

The bash runner (pure `curl` + `jq`, no Node/toolchain install) reads `schema_migrations` from the target DB, diffs against the files on disk, and applies pending ones atomically (libsql batch with step conditions — any failure rolls the whole batch back and records nothing).

Nobody ever applies migrations to prod by hand. Prod is CI-only.

## Migrations must be additive and backward-compatible

**This is the hard rule. Every migration must be safe for the currently-shipped version of the desktop app to run against.**

Why: desktop users update on their own schedule. After a release ships, there will be a mix of old-and-new app versions hitting prod for days or weeks. The schema must work for both.

Safe (additive):
- `CREATE TABLE` (new table)
- `ALTER TABLE … ADD COLUMN` — column must be nullable or have a DEFAULT so old INSERTs without the column still succeed
- `CREATE INDEX`
- New CHECK constraints that every existing row already satisfies

Unsafe (requires a multi-release dance — don't do these casually):
- `DROP TABLE`, `DROP COLUMN`, `ALTER … RENAME`
- Changing a nullable column to `NOT NULL`
- Tightening a CHECK constraint
- Anything that makes the old app's SQL fail

If you genuinely need to remove something, the pattern is: (1) ship an app version that no longer reads/writes the doomed thing, (2) wait long enough that nearly all users have updated, (3) *then* drop it in a later migration. Stage over multiple releases.

> **A note on migration numbers.** Numbers below the baseline (`000000_baseline.sql`)
> refer to a **pre-baseline** series that no longer exists as files — the baseline
> collapsed them. Where this doc says e.g. "migration 13" or "migration 18" it means
> that historical series, not `pollis-schema/migrations/`. Post-baseline
> migrations are cited with their full six-digit name. The commit-log DB has its own
> independent series under `migrations-log/`, starting again at `000001`; do not
> confuse the two. Main-DB `000007` is a permanent hole — never reuse it.

## Remote Database (Turso)

Source: `pollis-schema/migrations/000000_baseline.sql` + numbered migrations `000001`+.

### How the DS connects to it (#777)

`pollis-delivery/src/db.rs` **pools** libsql connections; `Db::conn()` returns a
`ConnGuard` (derefs to `libsql::Connection`, parks it again on drop) rather than
a fresh connection. Two things are pooled, at two lifetimes:

- **Sockets (#2179).** Every connection of one remote `Database` sends through
  that database's ONE hyper client and keep-alive pool (`patches/libsql`), so a
  TCP + TLS socket outlives any connection on it. Before, upstream libsql built
  a client per connection, so a socket lived exactly as long as its connection
  and every request after a 3 s lull paid fresh handshakes to both databases
  (one connection per request had cost the ~1 530 ms/request dev regression in
  #658). One pool per database, never per process: main, log and the
  transparency-log builder never share sockets. An idle socket is let go after
  `libsql::REMOTE_POOL_IDLE_TIMEOUT` (20 s), under Turso's measured 30.0 s idle
  close. A streamed `/v3/cursor` answer is read to its end even when the
  caller stops early (hyper re-pools a socket only then; without it every read
  dialed a new socket).
- **Connections**, i.e. hrana streams, under the rules below.

Three rules keep reuse safe, all enforced in `db.rs` rather than by convention:

- **Checkout is exclusive.** The connection is removed from the pool and only the
  guard's `Drop` returns it, so no two callers hold one. Required: a connection
  carries per-connection state (`changes()`, `last_insert_rowid()`) and one hrana
  stream whose statements serialize on a single mutex — a process-wide shared
  connection would corrupt the former and funnel every DS query through the
  latter.
- **Parked connections expire.** A `query()` leaves its hrana stream open
  (a `/v3/cursor` never closes it) and the server reaps idle streams, so
  anything parked past `DEFAULT_MAX_IDLE` (3s) is discarded instead of reused.
  That is precisely the sporadic-traffic case where the handshake cost is
  irrelevant anyway. The age runs from the connection's last *use* (#1500): a
  checkout that never touched it re-parks it with its old age, and the auth gate
  checks one out only on a device-key cache miss. Before, every cached signed
  request re-parked the connection as new, so one whose stream Turso had expired
  stayed in circulation and the next query on it failed with `stream not found`.
- **A connection that saw a transport failure is dropped (#1500).** libsql keeps a
  stream's baton when a request fails at the HTTP layer, so every later statement
  on that connection fails the same way. A transient database error passing
  through `AppError` (or the error-log insert) calls `db::note_transport_fault`,
  and every connection checked out at that moment is dropped instead of parked.
  Transient errors (dropped/timed-out connection, `stream not found`, a 5xx from
  Turso, `SQLITE_BUSY`/`LOCKED`) answer **503 `{"error":"unavailable"}`**, not
  500; a database failure during the device-key lookup is the same 503, not a
  401, and still never authenticates.
- **A socket that saw a fault is never reused (#2179).** libsql drops a
  database's whole socket pool after a failed exchange or a 5xx answer (a
  wedged Turso node stays wedged for everything sent to it), and every `Db`
  drops its own again on the first checkout or statement after any
  `note_transport_fault`, so the next request dials a new connection, which
  Turso's load balancer can route to a healthy node. A commit whose answer is
  lost is still adopted, never forked (`tests/remote_sqld.rs`).
- **Age counts from the last statement (#2179).** A guard stamps its
  connection's last use as each statement starts, never at release, so a
  guard that sat idle while checked out does not park as fresh.
- **Checkout never blocks.** The pool is elastic (mint on miss, cap the *parked*
  count, never the live count) because handlers nest checkouts — `submit` holds a
  `log_db` connection while taking a `db` one, and in single-DB deploys those are
  the same pool. A fixed-size blocking pool would deadlock there.

Transactions are untouched: hrana's `transaction()` calls `open_stream()`, so
every transaction runs on its own stream regardless of pooling. Pooling also does
not widen concurrency — every request already had its own connection; they are
now reused rather than rebuilt.

**Every DS write transaction is `BEGIN IMMEDIATE` (#1890).** Open one with
`db::write_tx`, a read-only snapshot with `db::read_tx`; `pollis-delivery/clippy.toml`
forbids libsql's `transaction()`/`transaction_with_behavior()` anywhere else. A
deferred transaction that reads before its first write holds a read snapshot, and
if any other writer commits in between (the spawned `last_seen` bump, a concurrent
request) the upgrade fails with `SQLITE_BUSY` immediately — the busy timeout does
not apply — which the DS answers as a spurious 503. `IMMEDIATE` takes the write
lock at BEGIN, so the other writer waits instead. Pinned by `db::tests`.

### How it dials Turso (TLS) (#1303)

Every libsql dependent in the workspace builds libsql **0.10** with
`default-features = false` (`core` + `remote` only — no `replication`, `sync` or
`tls`). libsql's own `tls` feature wraps hyper-rustls 0.25 → rustls 0.22 →
rustls-webpki 0.102 (RUSTSEC-2026-0049/0098/0099), still in 0.10, and there is
no hyper-0.14-compatible hyper-rustls on rustls 0.23. So both remote callers —
`Db::connect_remote` here and `verifiable-log-builder`'s `connect_with_token` —
pass `pollis_libsql_connector::Connector::new()` to `Builder::connector`: plain
tokio TCP, wrapped in rustls 0.23 for `https`, ALPN `http/1.1` only, trust
anchors = Mozilla's set via `webpki-roots` (was the host CA bundle via
rustls-native-certs; reqwest already used webpki-roots for the DS's other
outbound calls). `http://` URLs stay plain TCP (local sqld, the #777 hrana
double).

**Every new `Builder::new_remote` must call `.connector(...)`.** With `tls` off
and no connector, libsql panics on the first remote query ("you must provide
your own http connector"). `pollis-libsql-connector/tests/connector.rs` pins the
contract: verified chain + name, untrusted CA and wrong name refused, `http`
plain, other schemes refused, and a real libsql remote handle completing the
handshake through it. libsql itself comes from `patches/libsql`: the crates.io
0.10.0 source with these edits, each listed with its reason and its "when
deleting" check in the provenance header of `patches/libsql/Cargo.toml`:

- **#1847** — `http2` dropped from its hyper 0.14 features, so no h2 crate is
  linked at all.
- **#2178** — a remote statement no longer sends a `describe` before it runs.
  Upstream's `hrana::Statement::new` awaited a `/v3/pipeline` describe ahead of
  every query's `/v3/cursor`, so each DS read cost two round trips to Turso;
  the answer only fed `Statement::columns()`, which nothing calls remotely.
  Now one SELECT is one `/v3/cursor` (a send dropped from 11+4 to 7+2 Turso
  round trips, a group catch-up from 12+2 to 6+1). `execute()` never
  described. Pinned by `pollis-delivery/tests/remote_round_trips.rs`, which
  counts the requests a remote read makes against the hrana double, so a
  libsql upgrade that brings the describe back fails a test instead of
  silently doubling every read.

Blast radius of a change here: the DS, `verifiable-log-builder` (`db-source`),
`verifiable-log-serve`, and `src-tauri`'s dev-only `test-harness`.

### users
- `id` TEXT PK
- `email` TEXT NOT NULL UNIQUE
- `username` TEXT NOT NULL UNIQUE — **may not contain `@`**, enforced by the
  `users_username_no_at_insert` / `users_username_no_at_update` triggers of
  migration `000021` (see below)
- `phone` TEXT
- `avatar_url` TEXT _(partial index `idx_users_avatar_url`, migration `000060`, for the avatar reclaim's lookup)_
- `created_at` TEXT NOT NULL DEFAULT now
- `account_id_pub` BLOB _(ML-DSA-44 pub key, 1312 bytes since #668 — was 32-byte Ed25519. Folded into the baseline)_
- `identity_version` INTEGER NOT NULL DEFAULT 1 _(increments on identity reset. Folded into the baseline)_
- `preferred_name` TEXT _(migration `000001`)_
- There is **no** `identity_key` column. This doc used to list one as "legacy, unused"; it does not exist in the schema (#804). The local DB has an unrelated table of that name — see below.

**`email` is the account's identity, so it must be canonicalized before it reaches
this table** — `NOT NULL UNIQUE` cannot merge `" a@x.com "` with `"a@x.com"`, it just
lets both exist as two accounts for one person. Canonical form is **`trim` +
`lower`** — one function, `pollis_delivery::otp::normalize_email`, which is also
what the OTP store hashes into its `otp_mailbox` key.

It used to be trim only, with the lowercasing applied to the store key alone. That
split was the bug (#1088): `Alice@x.com` and `alice@x.com` were *one* mailbox to
the code that mails the OTP and *two* accounts to the table that stores them, so
signing in with a different capitalisation dropped you into a fresh empty account
while your real one, its groups and its devices stayed where they were. Every
read and write of `users.email` now canonicalizes, each at the function holding
the statement rather than at its handler, because all of them are also called
directly by in-process harnesses:

| site | function | statement |
|---|---|---|
| sign-in (resolve-or-create) | `pollis_delivery::otp::apply_verify_otp` | the `users` lookup folded into the code's accept statement + `INSERT INTO users` |
| email change | `pollis_delivery::email_change::apply_verify_email_change` | the conflict `SELECT` + `UPDATE users SET email` |
| identifier lookup | `pollis_delivery::directory::user_by_identifier` | the email-branch `SELECT` (usernames are already `a-z0-9_.-`, so there is no case to fold) |

Migration `000026_email_case_insensitive` makes the database agree: it lowercases
every row that *cannot* collide, then adds `UNIQUE INDEX idx_users_email_lower ON
users (lower(trim(email)))`. Rows left over after the backfill are exactly the
genuine two-accounts-one-mailbox pairs, and for those the index creation fails and
aborts the release **on purpose** — deciding which of two real accounts survives is
not a migration's call. Confirm before a release with
`SELECT COUNT(*) - COUNT(DISTINCT lower(trim(email))) FROM users;` (want `0`).

**`username` has a shape, and the shape is what makes identifier lookups sound.**
Every "find a person by what the user typed" on the DS — `/v1/invites/create`,
`/v1/directory/users` (behind the client's `search_user_by_username`) — goes
through ONE function, `directory::user_by_identifier`, which matches an identifier
containing `@` against `email` ONLY and anything else against `username` ONLY. It
used to be `WHERE username = ?1 OR email = ?1`, first row wins, and SQLite's
multi-index OR scans the `username` term first — so an account that had set its
username to `alice@corp.com` was what an admin's invite to Alice resolved to, and
the MLS Add admitted the squatter. The dispatch is only sound if no username can
contain `@`, which three layers now guarantee:

| layer | rule | where |
|---|---|---|
| DS chokepoint | `^[a-z0-9_.-]{3,32}$`, else 400 (`USERNAME_INVALID`) | `pollis_delivery::profile::is_valid_username`, applied by `apply_update_profile` |
| DS minting | default names (`<email local part>_<ulid suffix>`) are lower-cased and squeezed into the same rule | `pollis_delivery::otp::default_username` |
| schema | `@` refused on INSERT and UPDATE OF `username`, with no DS code in the path | migration `000021` (`users_username_no_at_*` triggers) |

The schema layer refuses only `@` — the load-bearing half — so that the migration
is **already satisfied** by every default name minted before it (the ULID suffix
was upper-case Crockford base32; a local part cannot contain `@`). Those legacy
names keep working: `apply_update_profile` validates a username only when it
differs from the stored one, because both clients re-send the current username on
every save and a rename-or-nothing rule would have locked such accounts out of
editing their display name. The carve-out never covers `@`. Triggers rather than
a CHECK because SQLite cannot `ALTER TABLE … ADD CHECK` without the 12-step rebuild.
The clients mirror the rule (`frontend/src/utils/username.ts`,
`mobile/lib/username.ts`) so the form can say why before the round trip; tests:
`pollis-delivery/tests/username_shape.rs` (all three layers, plus the
squatter-resolution regression), `frontend/tests/username.test.ts`,
`mobile/tests/username.test.ts`.

**There is exactly one writer since #910.** `pollis-core` used to carry a twin
(`auth::resolve_or_create_user_by_email`, reached from the `#[cfg(debug_assertions)]`
no-DS dev-login shortcut) that INSERTed the `users` row client-side — the one live
counter-example to *"Never add a client-side remote INSERT/UPDATE/DELETE — extend a DS
endpoint"*. It is gone, along with the other two direct-to-Turso fallbacks it turned
out to be keeping company with (`key_packages`' replenish/publish and
`account_identity::generate_account_identity`). Keeping two hand-maintained twins in
step was itself a standing cost — before #875 they had already drifted, the client copy
not trimming the address.

A DS-less client is not a degraded configuration, it is a non-functional one: every
remote write is a `POST /v1/...`, so such a client could not send a message or register
a device either. `DEV_EMAIL` auto-login now fails with that message rather than creating a local
account that 401s on everything.

`pollis-core/tests/no_client_side_remote_writes.rs` keeps it that way: it parses the
remote table list out of `pollis-schema` and fails the build if any non-test code in
`pollis-core` writes one.

### conversation _(migration `000016`, #880)_
- `id` TEXT PK — the conversation-id namespace, shared by all three kinds
- `kind` TEXT NOT NULL CHECK (`dm` | `group` | `channel`)
- `created_at` TEXT NOT NULL DEFAULT now
- UNIQUE index on (`id`, `kind`) — redundant against the PK today; it exists to back the composite foreign key the tightening phase needs (see below)

**What it is for.** `dm_channel`, `groups` and `channels` are three tables with
three separate primary keys, so SQLite accepts the same id in all three — and
`is_member` (`pollis-delivery/src/writes.rs`) ORs across all three on one id. A
DM whose id is a victim group's id therefore made `is_member(victim_group, you)`
true: membership of a group you were never in, and with it commit injection, a
GroupInfo/Welcome overwrite and a LiveKit token for their room. Not a ULID
collision — every creation endpoint takes the id from the request body, so an
attacker *names* an existing conversation.

`conversation` owns that namespace. Every DS create path claims the id here **in
the same transaction** as the row it names (`writes::claim_conversation_id`), so
a second claim of one id cannot commit: the primary key refuses it and the
creation rolls back whole. `conversation_id_taken` still runs first and is still
worth having — it turns the refusal into a clean 403 instead of a 500 — but it is
no longer the only thing standing between an attacker and a shared id.

**Append-only.** Rows are never deleted, not even when the conversation is. A
claimed id is claimed forever, because the attack is *reuse*: a deleted
conversation is the most attractive id to squat (members' clients may still hold
MLS state keyed to it), and with `foreign_keys=OFF` in production the baseline's
`ON DELETE CASCADE` clauses do not fire. The cost is one small row per
conversation ever created, with no user linkage.

(The "a deleted group leaves its `group_member` and `channels` rows behind" that
used to motivate this paragraph was literally true and is now fixed —
`pollis-delivery/src/teardown.rs` deletes them by name. The registry stays
append-only regardless: id reuse is the attack, and not re-opening that window
does not depend on teardown being complete.)

**Enforced by triggers since `000017` (#948).** Each of the three tables now
carries a `BEFORE INSERT` and a `BEFORE UPDATE OF id` guard trigger that
`RAISE(ABORT)`s unless the registry holds exactly `(NEW.id, that table's
kind)` — so a row the registry never granted, or one naming another kind's id,
is refused **by the database**, with no `pollis-delivery` code in the path.
Triggers rather than a foreign key for two reasons:
- production Turso runs with **`foreign_keys=OFF`**, so any FK is inert there;
  triggers fire regardless of the pragma, which the commit-log DB already
  relies on (`migrations-log/000005`). A composite `(id, kind)` FK (a bare one
  is satisfied by the same parent row for two children) would also mean
  rebuilding all three tables — SQLite's non-additive 12-step dance;
- the triggers are **validators, not claimers**: `claim_conversation_id`
  remains the one writer (same transaction, so the trigger sees the
  uncommitted claim), which made `000017` deployable against the running DS
  with no code change. A claiming trigger would have double-inserted against
  the live DS and failed every creation until the next deploy.
Test fixtures that seed these tables raw must claim first — the registry
insert precedes the row it names, exactly as production does. The DB-level
refusal is pinned in `pollis-delivery/tests/conversation_namespace.rs` (the
"guard triggers" section), and `db-audit.yml` (workflow_dispatch) runs the
read-only collision + registry-gap audit against dev or prod where the
credentials live.

### groups
- `id` TEXT PK — also registered in `conversation` with `kind='group'` (#880)
- `name` TEXT NOT NULL
- `description` TEXT
- `icon_url` TEXT
- `owner_id` TEXT NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now

### group_member
- PK: (`group_id`, `user_id`)
- `group_id` TEXT NOT NULL FK groups
- `user_id` TEXT NOT NULL FK users
- `role` TEXT NOT NULL DEFAULT 'member'
- `joined_at` TEXT NOT NULL DEFAULT now
- **A group always has an admin** _(migration 000079, #2580)_: the trigger `group_member_keeps_an_admin` (BEFORE UPDATE OF role) refuses demoting a group's only admin with `RAISE(ABORT, 'last_admin')`, which the DS answers as a 400 `last_admin`. Deleting the row (leave, removal, group teardown) is not affected. Tests: `pollis-delivery/tests/group_roles.rs`, `tests/group_roles_query_plan.rs` (an index lookup).

### channels
- `id` TEXT PK — also registered in `conversation` with `kind='channel'` (#880), including the default channels `groups/create` makes (`#General`; `Voice Chat` only for a client from before #2557)
- `group_id` TEXT NOT NULL FK groups
- `name` TEXT NOT NULL
- `description` TEXT
- `channel_type` TEXT NOT NULL DEFAULT 'text' _(text or voice)_ — **not read since #2557**: one channel kind, every channel holds text and can host a call on desktop. Current clients write the default; the DS still returns the stored value for older clients, which tell the two apart.
- `created_at` TEXT NOT NULL DEFAULT now
- `category_id` TEXT _(migration 000052, #2031)_ — the `channel_category` it sits in; NULL = the uncategorised block. Triggers `channels_category_same_group_{insert,update}` refuse a category of another group.
- `position` INTEGER _(migration 000052, #2031)_ — its place in its block, 0-based. NULL until the block is first arranged: a block sorts positioned channels first, then unpositioned ones by `created_at`, `id`, so a group nobody has arranged keeps its creation order and no row was rewritten by the migration. `UNIQUE (group_id, COALESCE(category_id, ''), position) WHERE position IS NOT NULL` (`idx_channels_block_position`) makes a duplicate position unrepresentable.
- `slug` TEXT _(migration 000067, #2523)_ — URL-safe handle, unique within the group (`UNIQUE (group_id, slug)`, `idx_channels_group_slug`), derived from the name by `pollis_api::channel_slug::derive_channel_slug` (lowercase ASCII letters/digits, other letters transliterated, every other run of characters one `-`, trimmed, capped at 100 = Discord's channel-name cap, `channel` when nothing is left; collisions `-2`, `-3`, …). A CHECK holds every stored slug to that shape; the trigger `channels_slug_not_cleared` refuses setting one back to NULL. The DS sets it on `groups/create` (default channels), `channels/create` (answered as `{"status":"ok","slug":…}`) and every rename on `channels/update` (`pollis-delivery/src/channel_slug.rs`, inside the write transaction). The clients refuse a taken slug before asking (#2525, `commands.md` → `create_channel`), so the suffix is only a backstop for races and imports. NULL only for rows a pre-slug DS wrote: the boot backfill (`channel_slug::backfill_channel_slugs`, `main.rs`) fills them group by group, collisions in `created_at` order, because the transliteration cannot be expressed in SQL. Links keep using channel ids. Tests: `pollis-delivery/tests/channel_slugs.rs`, `pollis-api/src/channel_slug.rs`.
- `visibility` TEXT NOT NULL DEFAULT 'public' _(migration 000073, #2555)_ — `public` (every group member) or `secret` (only its `secret_channel_member` rows). Fixed at creation: the trigger `channels_visibility_fixed` refuses any change, and `channels_secret_group_fixed` refuses moving a secret channel to another group. A secret channel is its own MLS group keyed by the channel id (a public one shares the group's), so `directory::RESOLVE_COLUMNS` / `RESOLVED_GROUP_SQL` resolve it to itself; see `mls.md` → "Secret channels".
- `admin_visibility` TEXT NOT NULL DEFAULT 'count' _(migration 000073, #2555)_ — what a group admin who is not in a secret channel learns of it: `none` nothing, `count` its id (so it counts and can be deleted), `details` also its name and member count (`secret_channels::hidden_from_admin`). A DS filter, never a key: no value ever admits a read. Meaningless on a public channel. No endpoint changes it; whatever changes it later must post a notice in each affected channel, and nobody is ever added to a channel without its members seeing it.

### ingest_pin _(migration 000074, #1180)_
- The Discord pins of a moved group's imported messages, until a member's device applies them as Pollis pins: `id` PK (the relay's record id), `group_id`, `conversation_id`, `target_id` (the message's Pollis id), `key_id`, `ciphertext` (sealed `{ v, discord_message_id, pinned }`), `quiet`, `sent_at_ms`, `sig`, `sig_kid`, `channel_key`, `applied_at_ms` (NULL until the first device applies it), `created_at`. One row per message (`idx_ingest_pin_target UNIQUE (group_id, target_id)`), the newest by `sent_at_ms`; `idx_ingest_pin_owed (group_id) WHERE applied_at_ms IS NULL`. Kept apart from `ingest_record`, whose stream older apps read and whose `kind` CHECK knows no pins. `/v1/pins/pin` and `/v1/pins/unpin` with `ingest_pin_id` set `applied_at_ms` and change the pin in one transaction, only while it was NULL (`ingest::take_pin`). A delete record of the message removes the row and its `pinned_message`; Undo removes every row and the imported messages' `pinned_message` rows; group teardown removes the rows.

### ingest_reaction _(migration 000076, #1180)_
- The Discord reaction counts of a moved group's imported messages: `id` PK (the relay's record id), `group_id`, `conversation_id`, `target_id` (the message's Pollis id), `seq` (the group's reaction stream, `idx_ingest_reaction_seq UNIQUE (group_id, seq)`), `key_id`, `ciphertext` (sealed `{ v, discord_message_id, reactions: [{ emoji, count }] }`), `quiet`, `sent_at_ms`, `sig`, `sig_kid`, `channel_key`, `created_at`. One row per message (`idx_ingest_reaction_target UNIQUE (group_id, target_id)`), the newest by `sent_at_ms`; a newer snapshot replaces the row under the group's next seq. Read by every member past its cursor (`/v1/read/ingest-reactions`), filtered as `ingest_record` is; the catch-up head's `reactions` is the newest seq the member may read. Kept apart from `ingest_record`, whose stream older apps read. A delete record of the message removes the row; Undo and group teardown remove them all. Device side: `imported_reaction`, `imported_reaction_seen`, `ingest_reaction_cursor` in the local DB.

### discord_move_secret_channel / secret_channel_left _(migration 000073, #2555)_
- `discord_move_secret_channel(channel_id PK, group_id, ingest_key_id, ingest_key_sha256)`: the secret channels a Discord move made (an admin's create with `discord_move: true` while the move is in review). A claim admits only to these; the rows go on Undo and when a new move begins. The channel's own ingest key is registered here once (`/v1/ingest/channel-key`, trigger `discord_move_secret_channel_key_fixed`); its records are stored only sealed to it (`ingest_record.channel_key = 1`).
- `secret_channel_left(channel_id, user_id)`: someone who left a secret channel or its group; a later claim never puts them back. A member's add clears it.
- `user_device.caps` (bit 1): the device's build can show secret channels.

### secret_channel_role _(migration 000078, #2581)_
- PK: (`channel_id`, `role_id`); indexes on `role_id` and `added_by`. `role_id` is `admin` (the built-in Admin role, `group_member.role = 'admin'`) or a `group_tag.id` of the channel's group (`secret_channel_role_insert_guard`); never re-pointed. A deleted role (`group_tag_delete_secret_channel_roles`) or channel (`channels_delete_secret_roles`) takes its rows.
- **The roster follows the roles, in the database.** Giving a channel a role, giving someone a role (`group_tag_member` insert), making someone an admin (an update of `group_member.role`, or joining as one) inserts a `secret_channel_member` row with `direct = 0` for every holder not already in it; taking a role off, taking someone out of a role or demoting deletes every `direct = 0` row whose user holds none of the channel's roles any more. `secret_channel_member_role_guard` refuses a `direct = 0` row for anyone holding none of them; `secret_channel_member_direct_fixed` refuses turning a direct row into one. A row a role brings in seeds its live devices' watermarks at the channel's head (history from the join) and bumps `conversation_membership_version`, as does one a role takes out. The inserts never conflict (they skip a row already there), so no outer `OR REPLACE` can overwrite a direct row. The DS's only single-person removal, a leave, refuses a role holder (`secret_channels::apply_leave`). Tests: `pollis-delivery/tests/secret_channels.rs` (`the_schema_keeps_the_roster_in_step_with_the_roles` and the role tests above it).

### secret_channel_member _(migration 000073, #2555)_
- `direct` INTEGER NOT NULL DEFAULT 1 _(migration 000078, #2581)_ — 1 added directly (creator, a member's add, a Discord claim), 0 in it only through the channel's roles (`secret_channel_role`). A direct add of someone already in through a role sets it to 1.
- PK: (`channel_id`, `user_id`); index `idx_secret_channel_member_user(user_id)`
- `added_by` TEXT NOT NULL — an audit field; account deletion collapses it to the member's own id (`teardown::hand_over_dangling_pointers`)
- `added_at` TEXT NOT NULL DEFAULT now — the member's "joined" time for `reads::member_since`

**Invalid states.** `secret_channel_member_insert_guard` refuses a row for anyone who is not a current member of the channel's group, and any row for a public channel; `secret_channel_member_update_guard` refuses re-pointing a row. `group_member_leaves_secret_channels` (AFTER DELETE ON `group_member`) and `channels_delete_secret_members` cascade as a backstop: the DS deletes the rows explicitly in the same transaction (`secret_channels::leave_all_in_group`, `teardown::purge_group`, `teardown::purge_user_rows`) and tears down a channel its last member left (`secret_channels::reap_emptied`). The membership predicate (`writes::secret_member_predicate`) also joins `group_member`, so a row orphaned any other way admits nothing. A secret channel with no member cannot be created (its creator is inserted in the creating transaction) and is torn down when its last member goes. Tests: `pollis-delivery/tests/secret_channels.rs`.

### channel_category _(migration 000052, #2031)_
- `id` TEXT PK _(client-minted ULID)_
- `group_id` TEXT NOT NULL
- `name` TEXT NOT NULL _(the group-name rule, `profile::is_valid_display_name`; need not be unique)_
- `position` INTEGER NOT NULL, `UNIQUE (group_id, position)` (`idx_channel_category_position`)
- `created_at` TEXT NOT NULL DEFAULT now

**Display order.** The DS returns a group's channels (`directory::groups_with_channels` for the launch read, `channels_of` for `/v1/directory/group`) already in display order, `directory::CHANNEL_ORDER_SQL`: the uncategorised block first, then category by category in `channel_category.position`, each block by `position` then creation. A client that knows nothing of categories (the oldest store build) therefore shows the right order as a flat list. Categories ride along as `categories` on both reads, in order; members-only like channel names (#917).

**Writes** (`pollis-delivery/src/channel_order.rs`): create / rename / delete / move a category and move a channel, all admin-only (role re-derived), each in ONE write transaction (`BEGIN IMMEDIATE`) that renumbers every block it touches from 0 (`renumber_block` clears the block's positions first; `renumber_categories` lifts them past the max), so two admins dragging at once serialize and never collide. `channels/create` puts a new channel at the bottom of its block (a `category_id` there needs an admin). Deleting a category moves its channels to the end of the uncategorised block, in order, before the row goes; the `BEFORE DELETE` trigger `channel_category_delete_detaches` detaches anything a raw delete would leave behind, so a category delete can never take a channel with it (with or without `foreign_keys`). `teardown::purge_group` deletes a group's categories. Tests: `pollis-delivery/tests/channel_categories.rs`.

### message_envelope
- `id` TEXT PK _(the client's message id; a re-post of an id already stored in the same conversation, carrying the same `delete_token_hash`, is answered as a REPLAY — 200, nothing written, no push, regardless of current membership — so a sender's durable outbox can retry without double-delivering, #1335. Any other collision gets `Forbidden`, the non-member answer. Posts of one id are serialized across the replay check and the epoch gate)_
- `conversation_id` TEXT NOT NULL _(channel ID or DM channel ID)_
- `sender_id` TEXT NOT NULL _(server-writable; NOT trusted for attribution — see below)_
- `ciphertext` TEXT NOT NULL _(MLS-encrypted, hex-prefixed with `mls:`)_
- `reply_to_id` TEXT
- `sent_at` TEXT NOT NULL
- `delivered` INTEGER NOT NULL DEFAULT 0
- `sealed` INTEGER NOT NULL DEFAULT 0 _(migration 000008; sealed sender, #331)_ — always 1, and `sender_id` always `'sealed'`, for every row of every kind since migration 000065 (#2478)
- `type` TEXT NOT NULL DEFAULT 'message' — `'message'` | `'edit'` | `'delete'`
- `target_message_id` TEXT _(the message an `edit`/`delete` envelope acts on)_
- `delete_token_hash` TEXT _(migration `000027`; the per-envelope deletion capability, #1086 — **required on every new envelope since #1135**, see below)_
- `seq` INTEGER _(migration `000028`, #1087)_ — the **delivery sequence**: assigned by the DS, strictly increasing per conversation. The fetch is `seq > last_seq` ordered by `seq`; the GC floor is `seq <= MIN(last_seq)`. `UNIQUE (conversation_id, seq) WHERE seq IS NOT NULL` (`idx_envelope_conv_seq`) makes the position a schema rule rather than a convention.

**Removing an envelope takes proof, not a claim (#1086).** Sealed sender blinds
`sender_id`, so the DS cannot tell whose envelope a row is. The self-delete
branch therefore trusted the caller's own `msg_sender_id` hint — and any member
could remove any envelope in a conversation, with no tombstone, before slower
recipients fetched it, or clobber another author's pending edit the same way.
CLAUDE.md allows exactly three message losses; that was a fourth, and the only
attacker-controlled one.

The fix does not try to re-identify the sender — that is what sealing exists to
prevent. The sender stores `SHA-256(token)` on the row at send time and must
present the preimage to remove it; the DS authorizes nobody, it compares a hash
(`messages::check_delete_capability`, constant-time).

**Required on every new envelope (#1135).** #1086 could only enforce the
capability for rows that *had* one: no shipped client produced one yet, so
demanding it would have black-holed every send. That left the hole open for
anything a pre-#1086 client wrote — a NULL hash keeps the membership-only check,
so any member could still remove any member's not-yet-fetched envelope. Once
#1086 shipped (v1.12.0) the client became the floor, and `apply_send_message`
now refuses a body whose `delete_token_hash` is missing or empty
(`WriteOutcome::Invalid` → 400).

The NULL fallback **stays for rows that already exist** — they age out under the
#720 retention bound — so `DeleteCapability::NotRequired` is still a live branch,
just a shrinking one. The test for it writes such a row **directly** rather than
through the send endpoint, because the endpoint can no longer produce one: going
through `send` would leave no row at all, and a *missing* row also reads
`NotRequired`, so the test would pass while asserting nothing
(`delete_capability_tests_support::insert_pre_1135_envelope`).

**Account deletion withdraws by capability (#1866).** `purge_user_rows` can only
match `sender_id`, which a sealed envelope does not carry. So `delete_account`
in pollis-core sends `DeleteAccountBody.withdraw`: up to `WITHDRAW_MAX` (10,000)
`(message_id, delete_token)` pairs, newest first. They come from the device's
`known_envelope` 'own' rows (every envelope it posted) plus the `message` rows the
account authored inside the 400-day window
(`delete_capability::own_envelope_ids`). `messages::withdraw_envelopes` runs first in
the deletion transaction. It removes each envelope whose stored hash matches, any
pending edit of it (an edit carries its target's hash), and their
`attachment_ref` / `message_reaction` rows. A pair that matches nothing is skipped.
Older clients omit the field, and only the DS-side purge runs for them.

Client side, a device that cannot compute a capability is one that is **locked**
(the account seed is gone). `receipts.rs` seals no receipt then rather than
posting a frame the DS will refuse: the receipt stays owed (`receipt_owed`, see
`mls.md` → "Receipts are owed until sent") and the app's next drain sends it.

The token is **derived, never transmitted**:

```text
delete_key = HKDF-SHA256(account identity key, "pollis/envelope-delete/v1")
token      = HMAC-SHA256(delete_key, message_id)
```

so every device of the author can recompute it — which is what keeps
delete-from-another-device working — and no one else can. Putting it in the
ciphertext instead would hand it to every member, i.e. back to the original
problem. Two layers on purpose: what the DS stores is not itself the capability
and cannot be replayed as one, and an HMAC means seeing tokens does not let the
DS mint one.

Not linkable: the value is a fresh-looking 32 bytes per message, so it gives the
operator nothing sealing took away.

Three things it deliberately does not cover:

- **Rows written before it shipped** hold NULL and keep the membership-only path.
  The DS cannot demand a capability for an envelope no client produced one for,
  so *requiring* one is a follow-up once clients that produce them have reached
  the fleet.
- **Admin delete** presents none — it is authorised by the re-derived admin role,
  and an admin cannot compute another member's token by design.
- **After an identity rotation** the account key changes, so tokens for messages
  sent under the old one can no longer be recomputed. The MLS-authenticated
  redaction path still works, and a reset already orphans every device and drops
  group membership.

An **edit** envelope inherits its target's hash, because replacing a pending edit
is itself a delete: the next edit proves authorship of the original rather than
needing a capability of its own that the DS could not check against anything.

**This narrows Solution A (#607) for edits, and the schema leaves no choice.**
#607 had the DS accept an edit envelope from any member, leaving authorship to
the recipient's ingest check, because the DS could not tell an author from anyone
else. But `idx_envelope_one_edit_per_message` — a partial UNIQUE on
`(conversation_id, target_message_id)` where `type = 'edit'` — allows exactly one
pending edit per message, so accepting a second one MUST delete the first. There
is no "accept but do not clobber" state this table can hold, which is why the
clobber was unavoidable rather than incidental, and why the DS now refuses an
edit whose caller cannot open the target's capability.

It does not undo what #607 bought: the DS still cannot tell whose envelope a row
is. It verifies possession of a secret, not an identity. The **ingest-side author
check is unchanged and still load-bearing** — it is what covers a legacy envelope
whose capability is NULL, where the DS still accepts any member's edit.

**Deletion.** A **self-delete** ("delete for everyone") does NOT use a `'delete'`
envelope — it sends an ordinary `'message'` envelope carrying an E2EE **redaction
control frame** (`0xF6`, see [mls.md](./mls.md#message-deletion--delete-for-everyone-e2ee-redaction)),
so the server never learns which message was redacted, and separately removes the
original envelope. A `type='delete'` **tombstone** (empty ciphertext,
`target_message_id` set) is written only by **admin-delete** (server-authorized
moderation); recipients apply it epoch-independently on ingest.

**`sent_at` is DISPLAY metadata (#1087).** It is the time the sender stamped on
the envelope, shown in the UI. It is **not** the delivery order, **not** the read
cursor, and **not** what retention compares against — `seq` is all three. A
client with a wrong clock now produces a wrong timestamp in a bubble rather than
an undeliverable message.

**Why the sequence is not `MAX(seq)+1`.** The counter lives in its own table,
`conversation_seq(conversation_id, next_seq)` (`next_seq` holds the last value
handed out). Deriving it from `message_envelope` is wrong in a way that is easy
to miss and produces silent message loss: envelope GC **deletes rows**, so once
every member device has read past everything the conversation is emptied,
`MAX(seq)` goes NULL, and the next envelope is assigned `1` again — at or below
every device's cursor, so `seq > last_seq` never selects it and it reaches
nobody. That is the #692 shape reappearing inside the design meant to retire
it. GC never touches `conversation_seq`; only teardown removes a row, at which
point the cursors pointing into it go too.

**The database assigns it (#2180, migration `000058`).** Two triggers on
`message_envelope` hold the invariant at the lowest layer:

- `message_envelope_assign_seq` (AFTER INSERT, row inserted without a seq)
  bumps the conversation's counter and stamps the row, inside the inserting
  statement. A SQLite statement is atomic, so allocation and insert commit or
  roll back together: no envelope exists without its seq, no reader ever sees
  the counter ahead of its row, and a failed insert burns nothing.
- `message_envelope_seq_from_counter` (BEFORE INSERT, row naming a seq)
  refuses any seq but the counter's current value, so a writer that bypassed
  the counter (`MAX(seq)+1`, a copied seq) fails loudly. The DS deployed before
  000058 bumps the counter and inserts exactly that value in one transaction,
  so it still passes: old and new DS can write one database during a rolling
  deploy or a rollback. A test fixture that needs a specific seq bumps the
  counter to it first, the same way.

Every envelope — send, edit, tombstone — goes through one chokepoint,
`messages::insert_envelope`, which names no seq (source-shape guard:
`envelope_insert_site_tests`). A **send is one autocommit statement**, so
Turso's database-wide write lock is held for one statement instead of across
the four or five round trips of the old BEGIN / bump / INSERT / COMMIT (which
capped total send capacity at ~18 sends/s at 10 ms RTT); an edit or tombstone
runs it inside its own transaction. The chokepoint **fails closed**: the INSERT
is conditioned on both triggers existing (`sqlite_schema`) and must store
exactly one row, so on a database the migration never reached a send stores
nothing and errors (the client keeps it and retries) instead of acknowledging
an envelope with no seq; the DS also refuses to start without them
(`messages::require_seq_triggers`). The migration must be applied before the
DS that relies on it is deployed (the deploy workflows migrate first).

Pinned by `tests/envelope_seq.rs` (local) and `remote_sqld.rs::delivery_sequence_invariants_hold_over_hrana`
(a real sqld): next value, N concurrent same-conversation sends dense and
unique, the counter outliving GC, teardown restarting at 1, a failed insert
burning nothing, explicit seqs refused unless equal to the counter, multi-row
inserts consecutive, no trigger means no envelope and no startup, and old-DS
and new-DS writers interleaving on one database.

**One read before a send (#2180).** `send_envelope_once` reads the replay row
(the envelope already under `body.id`), what `body.conversation_id` resolves to
(the epoch gate's MLS group) and the member check in ONE statement
(`send_probe`), built from the shared definitions `writes::member_predicate`
(which `is_member` itself runs) and `directory::RESOLVE_COLUMNS` (which
`resolve_conversation` runs), bound by name. It then evaluates them in the order
they always ran: replay, the head, the actor and membership, the body. So a
non-member at a stale epoch still gets `EpochBehind`, and an existing id still
reveals nothing (`epoch_gate_tests::the_folded_send_checks_keep_their_order`).
The `EnvelopeIdLock`, both head reads and the delete-on-`EpochBehind` are
unchanged. A send is now 2 main + 2 log round trips (was 11 + 4).

**What the sequence retired**, all of it the cost of ordering by a lexically
compared string that two different clocks wrote:

- **The tombstone floor.** A DS tombstone used to need `sent_at_after(now,
  tombstone_floor(..))`, because a whole-second DS stamp sorts *below* a
  sub-second client stamp in the same second (`'+'` 0x2B < `'.'` 0x2E) and the
  delete was buried under the message it redacted. #692 then found that a
  GC-pruned conversation lost the envelope side of that floor and fell back to
  wall-clock `now`, reintroducing the clock dependency the guard existed to
  remove. `TOMBSTONE_FLOOR`, `tombstone_floor` and `sent_at_after` are all gone: a
  tombstone takes the next sequence, which is above every cursor by construction.
- **The seeded-cursor format trap (#908).** A `datetime('now')` seed sorted below
  every RFC 3339 stamp sharing its day, because a space sorts below a `T`. Seeds
  now write `conversation_seq.next_seq` — "this device has consumed the backlog"
  — with `COALESCE(…, 0)` for a conversation nobody has posted in.
- **Ties.** Two envelopes could share a `sent_at`, which is why the watermark rule
  stops STRICTLY BELOW the first un-handled cursor. A sequence is unique, so the
  GC floor is now `seq <= MIN(last_seq)` — the boundary envelope is provably
  handled by everyone — where the timestamp version had to be conservative.

**A client-chosen `sent_at` is bounded, never trusted (`check_cursor_stamp`).**
The value stays client-chosen — the sender's own local `message.sent_at` carries
the same stamp and cross-device read cursors (#844) compare against it, so a DS
re-stamp would make one message sort differently on the sender's device than on
everyone else's — but `/v1/messages/send` and `/v1/messages/edit` admit it only
when it is a **canonical UTC RFC 3339** rendering (`…+00:00`, 0/3/6/9 fraction
digits — exactly the set `envelope_sent_at` and `now_rfc3339` produce) **and no
further ahead of the DS clock than the request-signature window**
(`CURSOR_STAMP_SKEW_SECS` = `auth::REPLAY_WINDOW_SECS`, 300 s). Anything else is
a `400` and nothing is stored. Before this bound one member posting
`sent_at = "9999-…"` blacked out the conversation for every member: each
recipient fetched it (it sorts above every cursor), reported a `9999-…`
watermark, and `sent_at > cursor` matched nothing ever again; once every live
device had reported, the next GC sweep deleted every envelope in the
conversation, fetched or not. The honest client already meets the bound — its
stamp is written before the request is signed, and a signature further ahead
than the window is already refused. `Z` suffixes, non-zero offsets, SQLite's
`YYYY-MM-DD HH:MM:SS` and truncated/padded fractions are refused as
non-canonical because each sorts somewhere other than where its instant
belongs. Pinned by `messages::cursor_stamp_tests` and
`pollis-delivery/tests/cursor_poisoning.rs`.

**The CLIENT side is correct as it stands, and must not be "fixed" to match
(#875).** `chrono::Utc::now().to_rfc3339()` is `SecondsFormat::AutoSi`, which
emits 0, 3, 6 or 9 fraction digits — it **omits** the fraction only when the
instant's nanoseconds are genuinely zero, and it never **truncates** a real one.
A fraction-less client stamp therefore denotes `.000000000`, the earliest instant
of its second, so sorting below every fractional stamp in that second is the
*correct* answer and `'+' < '.'` is what produces it. The #692 bug was a
hand-rolled DS formatter that threw a real fraction away; that is a different
thing, and only the DS needed `SecondsFormat::Nanos`. Switching the ~25
`to_rfc3339()` call sites in `pollis-core` to `Nanos` would change no ordering
and buy nothing.

What #875 *did* change is where the client's format is decided: the five sites
that write a `message_envelope.sent_at` now all go through
`pollis_core::commands::messages::envelope_sent_at`, so the format is one
function with `sent_at_format_tests` around it rather than five independent
`now()` calls. The sites that write LOCAL-only timestamps (`message.deleted_at`,
`message.edited_at`, `mls_self_update.last_at`, profile/group `created_at`, …)
deliberately do **not** use it — those columns are never compared against a
cursor, and routing them through an envelope-specific helper would imply a
constraint they do not have.

Four tests pin the ordering: `sent_at_format_tests::
sent_at_never_truncates_a_real_fraction` (pollis-core), `timestamp_tests::
lexical_order_matches_chronological_order_across_precisions`,
`admin_delete_visibility_tests::admin_tombstone_always_reaches_a_caught_up_recipient`
(which runs the zero-nanosecond shape through the real delete path) and
`…::a_zero_nanosecond_client_message_still_outsorts_the_preceding_tombstone`
(the reverse direction — a message sent on a second boundary after a tombstone
still clears the recipient's watermark). Any change to timestamp formatting on
either side must keep all four green.

That floor is the greater of `MAX(sent_at)` over `message_envelope` **and**
`MAX(last_fetched_at)` over the conversation's **member-device roster** in
`conversation_watermark` — the same `channel_member_device_rows!` /
`dm_member_device_rows!` join the GC predicate aggregates over, both shapes
UNIONed since the floor does not know which one the id is (#692; roster join
added with the cursor bound). The envelope side alone is not enough: envelope GC deletes
rows once every current member device has watermarked past them, and since the
TTL arm's removal that deletion is purely watermark-gated — so a fully-collected
conversation ends up with *no* envelopes, `MAX(sent_at)` goes NULL, and the stamp
falls back to wall-clock `now`. A recipient whose watermark came from a client
clock running ahead of the DS clock would then never fetch the tombstone (the
cursor only moves forward, so an envelope at or below it is skipped permanently,
not merely delayed) and the deleted message would stay readable on that device
forever. `conversation_watermark` rows outlive envelope GC — they are only ever
advanced, or deleted with the device itself — so they are the evidence the floor
must also consult. Only *roster* rows, though: a recipient is by definition a
member device, and the unjoined `MAX` was an attack surface — with
`/v1/watermarks/advance` then unauthorized beyond the user binding, any account
could park `last_fetched_at = "9999-…"` under a victim conversation, the floor
adopted it, and the next admin delete was stamped `9999-…000000001`; every
device that applied that tombstone took it as its cursor and went dark, then GC
collected the conversation. The endpoint is now membership-gated and the value
bounded, and the floor ignores a stray row exactly as GC does. Pinned by
`messages::tombstone_floor_tests` (including the non-member and DM-roster
cases), `pollis-delivery/tests/envelope_retention.rs` (Part F) and
`pollis-delivery/tests/cursor_poisoning.rs`.

**Sealed sender (#331, #607).** Attribution is taken from the MLS credential inside
the ciphertext, never from `sender_id` — the ingest reader ([mls.md](./mls.md#sealed-sender-331))
decrypts and reads the credential's `{user_id}:{device_id}`, so a server-written
`sender_id` cannot forge or reveal authorship. Envelope-sender *blinding* is now
**unconditional** (#607): every `type='message'`/redaction envelope is written
`sealed = 1` with a non-identifying sentinel `sender_id` (the string `"sealed"`)
rather than the real sender, so a Turso breach/subpoena of the stored table reveals
nothing about who sent which message. There is no `POLLIS_SEAL_SENDER` flag and no
way to emit an unsealed envelope (invariant test in `flows/sealed_sender.rs`).
Because the stored `sender_id` no longer identifies the author, edit/delete
authorization moved fully **client-side / cryptographic** (Solution A) — the DS
membership-gates edit/self-delete and admin-gates admin-delete, and authorship is
enforced on ingest by matching the MLS credential to the target's author, NOT by a
server policy on this column. `sender_id` stays `NOT NULL` and the sentinel is a
valid value, so the previously-shipped app keeps working (see migration 000008's
backward-compat note; version 000007 is deliberately skipped). **No data
migration** was needed for the cutover — sealing was never previously on, so there
are no pre-existing unsealed rows to convert; new sends simply start sealing.

**Every kind is sealed (#2478, migration 000065).** Edits and admin-delete
tombstones used to store the acting account's id. Now no envelope of any kind
names its author, enforced at two layers: the DS's one insert path
(`insert_envelope`) writes `sender_id = 'sealed'`, `sealed = 1` itself and takes
no sender from its callers, and the schema holds the rule — trigger
`message_envelope_sender_sealed` (AFTER INSERT) rewrites any other value to the
sentinel inside the inserting statement, and `message_envelope_sender_stays_sealed`
(BEFORE UPDATE) refuses writing one back. The migration scrubbed existing rows.
It rewrites rather than refuses so a pre-#2478 DS still works against the
migrated database. The DS still membership-gates the edit on the authenticated
editor (the body's `sender_id` is the actor claim, held to the signer, never
stored). Tests: `pollis-delivery/tests/sealed_envelopes.rs`. Account deletion no
longer looks envelopes up by `sender_id` (nothing matches); it withdraws the
user's own by capability.

Honest scope: this is an **at-rest** defense only. The DS still authenticates
every write with an `X-Pollis-User` header and gates on membership, so a *live* DS
operator still sees the sender in real time. Closing that axis is v1.5
anonymous-membership (not shipped — tracked in #489).

### dm_channel
- `id` TEXT PK — also registered in `conversation` with `kind='dm'` (#880)
- `created_by` TEXT NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now

### dm_channel_member
- PK: (`dm_channel_id`, `user_id`)
- `dm_channel_id` TEXT NOT NULL FK dm_channel
- `user_id` TEXT NOT NULL FK users
- `added_by` TEXT NOT NULL
- `added_at` TEXT NOT NULL DEFAULT now
- `accepted_at` TEXT _(migration 15, NULL = pending request for this member)_
- `request_pushed_at` TEXT _(post-baseline 000044, #1734: when the pending request's one message-time push went out. The DS claims it in `push::dm_push_plan` (`UPDATE … WHERE accepted_at IS NULL AND request_pushed_at IS NULL`, so one of two racing sends wins) and pushes no later message while the member is pending; `push::reset_request_push` clears it on accept, so a request that comes back after a block and unblock is pushed once again. A DS on a database without the column pushes as before #1734. See `notifications.md` → "DM requests".)_

### user_block _(migration 15)_
- PK: (`blocker_id`, `blocked_id`)
- `blocker_id` TEXT NOT NULL FK users
- `blocked_id` TEXT NOT NULL FK users
- `created_at` TEXT NOT NULL DEFAULT now
- Directional — A blocking B does not imply B blocks A. Enforcement checks both directions, so once either side blocks, neither can DM or group-invite the other.

### user_report _(migration 33, #1213)_
- `id` TEXT PK (ULID)
- `reporter_id` TEXT NOT NULL FK users, `reported_id` TEXT NOT NULL FK users — `CHECK (reporter_id <> reported_id)`
- `reason` TEXT NOT NULL `CHECK IN ('spam','harassment','illegal','other')`
- `conversation_id` TEXT NULL, `message_id` TEXT NULL — `CHECK (message_id IS NULL OR conversation_id IS NOT NULL)`
- `created_at` TEXT NOT NULL DEFAULT now; index `(reported_id, created_at)`
- **No content column, by design.** Written only by `POST /v1/reports`; purged in both directions on account deletion (`teardown::purge_user_rows`); survives conversation teardown (`EXEMPT_FROM_CONVERSATION_PURGE`).

### account_suspension _(migration 33, #1213)_
- `user_id` TEXT PK FK users, `reason` TEXT NOT NULL (non-blank), `suspended_at` TEXT NOT NULL DEFAULT now
- While a row exists the DS's device-key lookup (`auth.rs` `lookup_device_pubkey`) treats every device of the account as revoked → 401 on every device-signed request (a cached key keeps working up to `DEVICE_KEY_CACHE_TTL_SECS`, 30s). Written only by the operator script `scripts/suspend-account.sh`; no endpoint touches it. Purged on account deletion.

### ds_error_log _(migration 35, #1305)_
- `id` INTEGER PK AUTOINCREMENT, `at` INTEGER NOT NULL (unix seconds)
- `request_id` TEXT NULL — `CHECK` 1–32 alphanumeric chars (the client's random `X-Pollis-Request-Id`)
- `method` TEXT `CHECK IN (GET, POST, PUT, PATCH, DELETE)`, `route` TEXT (matched pattern, `CHECK` starts with `/`, ≤ 128), `status` INTEGER `CHECK 400–599`
- `error` TEXT NULL (≤ 200), `detail` TEXT NULL (≤ 1000) — scrubbed by the DS before insert
- **No user, device, email or IP column, by design.** Trigger `ds_error_log_bound` (AFTER INSERT) deletes rows older than 72 h and all but the newest 500, so the table cannot grow past that whatever writes to it. Written only by `pollis-delivery/src/error_log.rs`; read by `GET /v1/ops/errors` (operator token).

### group_invite
- `id` TEXT PK
- `group_id` TEXT NOT NULL FK groups
- `inviter_id` TEXT NOT NULL FK users
- `invitee_id` TEXT NOT NULL FK users
- `created_at` TEXT NOT NULL DEFAULT now
- `status` TEXT NOT NULL DEFAULT 'pending' CHECK (`pending`, `accepted`, `declined`)

### group_join_request
- `id` TEXT PK
- `group_id` TEXT NOT NULL FK groups
- `requester_id` TEXT NOT NULL FK users
- `created_at` TEXT NOT NULL DEFAULT now
- `reviewed_by` TEXT FK users
- `reviewed_at` TEXT
- `status` TEXT NOT NULL DEFAULT 'pending' CHECK (pending, approved, rejected)
- UNIQUE: (`group_id`, `requester_id`)

### user_preferences
- `user_id` TEXT PK FK users
- `preferences` TEXT NOT NULL DEFAULT '{}' _(always a JSON object)_
- `updated_at` TEXT NOT NULL DEFAULT now

One blob shared by desktop and mobile, and neither knows all its keys (mobile
writes `mobile_behavior`, which desktop never parses). The colour keys are
shared: `accent_color` and `background_color` (`design/theme.ts`), with
`accent_hex` kept as a write-only mirror of the accent for mobile builds that
predate the unification. So
`POST /v1/profile/preferences` **merges** rather than replaces (#1650,
`profile::apply_save_preferences`): in one statement, each top-level key the
save names takes the new value whole (nested objects replaced, not deep-merged),
a key set to `null` is deleted, and every other key keeps its stored value. A
save that is not a JSON object is refused (400). Clients still send the whole
blob they hold, with unknown keys carried through (desktop
`utils/preferencesBlob.ts`, mobile `hooks/queries/usePreferences.ts`), so a
save is also correct against a DS from before the merge.
`pollis-delivery/tests/preferences_merge.rs` pins it.

### read_cursor_sync _(migration 000018, #844)_
- `user_id` TEXT PK
- `nonce` BLOB NOT NULL _(12-byte AES-256-GCM nonce, fresh per push)_
- `blob` BLOB NOT NULL _(AES-256-GCM ciphertext + tag over the padded cursor JSON)_
- `updated_at` TEXT NOT NULL DEFAULT now

One row per account: the user's read positions, so a conversation read on the
laptop is not unread on the phone. **Ciphertext, unlike its neighbour
`user_preferences`,** and that difference is the whole point. Preferences in the
clear cost the operator's knowledge of a theme name; a read cursor in the clear
would be a timestamped log of which conversations a human reads and when — a
behavioural profile richer than the envelope metadata the threat model already
concedes. The client seals it with AES-256-GCM under a key derived by HKDF-SHA256
from the **account identity key** (every device of the account holds a copy; the
DS never has it in the clear), after padding the payload to the size buckets in
`pollis_core::commands::messages::framing`. The DS validates only the envelope —
base64, nonce length, ≤ 256 KiB — and stores the bytes verbatim
(`pollis-delivery/tests/read_cursor_sync.rs` pins byte-exact custody, since a
server that "helpfully" re-encoded the blob would break every other device's tag
check). Last-writer-wins is safe because the merge is a client-side `max()` over
per-conversation positions that only move forward. What the server still learns:
that the blob changed, its size bucket, and when.

### verification_sync _(migration 000066, #2482)_
- `user_id` TEXT PK
- `nonce` BLOB NOT NULL _(12-byte AES-256-GCM nonce, fresh per push)_
- `blob` BLOB NOT NULL _(AES-256-GCM ciphertext + tag over the padded record JSON)_
- `updated_at` TEXT NOT NULL DEFAULT now

One row per account: the user's safety-number decisions (per contact: SHA-256 of
the key compared, verified or not, when), so a contact verified on one device is
verified on all of them. `read_cursor_sync`'s construction with its own HKDF
`info` (`pollis-verification-sync-v1`) and its own row: a client that shipped
before #2482 would read a changed read-cursor payload as corrupt and overwrite
it. Endpoints `POST /v1/verifications/save` and `POST /v1/read/verifications`
(own row only; envelope checks as for read cursors); every accepted save sends
the content-free `verifications_changed` nudge to `inbox-<user>`. Deleted with
the account (`teardown.rs`). `pollis-delivery/tests/verification_sync.rs` pins
custody and authz. The server learns that the blob changed, its size bucket and
when, never who was verified.

### pin_keystate _(migration 000019, #99)_
- `conversation_id` TEXT PK _(the MLS conversation — group id or DM id, same key as `mls_group_info`)_
- `wrapped_kpin` BLOB NOT NULL _(AES-256-GCM ciphertext of the 32-byte pin master key under the epoch's exporter-derived KEK)_
- `nonce` BLOB NOT NULL _(12 bytes, fresh per re-wrap)_
- `generation` INTEGER NOT NULL DEFAULT 0
- `epoch` INTEGER NOT NULL
- `updated_at` TEXT NOT NULL DEFAULT now
- `updated_by_device_id` TEXT NOT NULL _(diagnostic; authz is the signed request)_

One mutable row per MLS conversation: the CURRENT wrap of `Kpin`, the key every
pin snapshot in the conversation is sealed under. Re-wrapped (~60 bytes) whenever
the epoch advances — O(1) per commit regardless of pin count — under the same
lexicographic `(generation, epoch)` CAS as `mls_group_info`, so a stale wrap can
never roll the row back to an epoch a removed member could still derive. A MINT
(`mint: true` on `POST /v1/pins/keystate`) is insert-only — refused whenever any
row exists, even at a newer epoch — which is what makes a key fork
unrepresentable when two devices race to create the first key. The DS can open
neither this wrap nor the pins it protects. Purged with its conversation, and
deliberately NOT purged when a member leaves (the remaining members' pin access
lives in this row).

### file_keystate _(migration 000036, #1382)_
- `conversation_id` TEXT PK _(the MLS conversation — group id or DM id, same key as `pin_keystate`)_
- `wrapped_keyring` BLOB NOT NULL _(AES-256-GCM ciphertext of the serialized ring: `key_version` entries of a 32-byte key + the big-endian `(generation, epoch)` it was added at — 48 bytes each — under the KEK from `export_secret("pollis-file-kek")` at the row's `(generation, epoch)`)_
- `nonce` BLOB NOT NULL _(12 bytes, fresh per (re-)wrap)_
- `key_version` INTEGER NOT NULL CHECK `>= 1` _(ring length; the newest key is the one uploads use)_
- `generation` INTEGER NOT NULL DEFAULT 0
- `epoch` INTEGER NOT NULL
- `updated_at` TEXT NOT NULL DEFAULT now
- `updated_by_device_id` TEXT NOT NULL _(diagnostic; authz is the signed request)_

One mutable row per MLS conversation: the CURRENT wrap of the conversation's
**attachment file key ring** — the keys every channel/DM attachment stored
before #2109 is sealed under (each file: `HKDF(salt = random file id, ikm =
ring key)`). New uploads are shared objects keyed by their own digest
([attachment_object](#attachment_object)); the ring stays so those older files
keep opening. It replaced
convergent encryption (key = HKDF(SHA-256(plaintext)), hash stored in
[attachment_object](#attachment_object)), under which the bucket plus this
database decrypted every attachment — that scheme was broken and is gone. Same
construction and `(generation, epoch)` CAS as [pin_keystate](#pin_keystate),
re-wrapped by any key-holding device at every epoch advance, so every current
member (late joiner, external joiner, new device) can open every file the
conversation ever shared. The difference: the ring ROTATES — the device that
commits a member removal appends one fresh key at the post-removal epoch, so the
removed member cannot open files posted afterwards (old files are not
re-encrypted). `key_version` is plaintext precisely so the DS can make a fork
unrepresentable: **mint** is insert-only at `key_version = 1`; **re-wrap** must
keep `key_version` and strictly advance `(generation, epoch)`; **rotate** must be
exactly stored `+ 1` at a pair no older than the stored one. The written pair is
ceilinged at the commit log's head; `key_version` is capped at 1024 and the
wrap's length must match it. Written via `POST /v1/file-keys/keystate`, read via
`POST /v1/read/file-keystate`, both membership-gated
(`pollis-delivery/src/file_keys.rs`). The DS can open neither the wrap nor any
file. Purged with its conversation (`purge_group` / `purge_dm_channel`), and —
like `pin_keystate` — NOT purged when a member leaves.

### pinned_message _(migration 000019, #99)_
- `id` TEXT PK _(pin ULID)_
- `conversation_id` TEXT NOT NULL _(the channel or DM the message lives in)_
- `message_id` TEXT NOT NULL _(no FK — a pin snapshot deliberately outlives envelope GC)_
- `pinned_by` TEXT NOT NULL
- `encrypted_content` BLOB NOT NULL _(AES-256-GCM under the conversation's `Kpin`: a padded JSON snapshot of the message)_
- `nonce` BLOB NOT NULL _(12 bytes)_
- `pinned_at` TEXT NOT NULL DEFAULT now
- UNIQUE `(conversation_id, message_id)`; index `(conversation_id, pinned_at DESC)`

Written once at pin time, never re-encrypted. The snapshot repeats
`message_id`/`conversation_id` INSIDE the ciphertext so a spliced row is detected
client-side instead of rendering as a relocated pin. Membership gates every read
and write (`writes::is_member` accepts all three id kinds). Rows a departing user
pinned go with their account; the conversation keeps other members' pins.

### vault_message _(migration 000020, #107)_
- `id` TEXT PK _(entry ULID, minted client-side, stable across edits)_
- `user_id` TEXT NOT NULL _(owner; bound to the authenticated user on every touch)_
- `nonce` BLOB NOT NULL _(12 bytes, fresh per save)_
- `blob` BLOB NOT NULL _(AES-256-GCM ciphertext + tag over the padded entry JSON)_
- `created_at` TEXT NOT NULL _(client-supplied; kept on edits)_
- `updated_at` TEXT NOT NULL DEFAULT now
- index `(user_id, created_at DESC)`

The Vault: `read_cursor_sync`'s construction per entry — HKDF-SHA256 from the
ACCOUNT identity key (info `pollis-vault-v1`) → AES-256-GCM — so every enrolled
device decrypts every entry and the DS decrypts none. This is the stated,
cryptographic exception to accepted loss (2): a new device starts FULL here. The
entry body, its pinned flag and its attachment references all live inside the
ciphertext; the upsert's update arm carries `WHERE vault_message.user_id = ?`
so a colliding ULID from another account is a refused write, not an overwrite.
Hard-deleted on entry delete and purged with the account.

### vault_attachment_ref _(migration 000020, #107)_
- `content_hash` TEXT NOT NULL _(the object id: a shared `v2-` id since #2109 — the same object a chat message with the same file references — or a pre-#2109 random file id)_
- `vault_message_id` TEXT NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now
- PK `(content_hash, vault_message_id)`; index on `vault_message_id`

The vault's leg of the attachment-GC liveness predicate: `live_ref_exists`
(`pollis-delivery/src/messages.rs`) now ORs "an `attachment_ref` joined to a
live envelope" with "a `vault_attachment_ref` joined to a live `vault_message`",
so a file that exists only in someone's vault survives every collect pass.
Maintained by `/v1/vault/save` (replace-on-save — an edit that drops a file
releases it) and `/v1/vault/delete`; reaped by `sweep_envelope_gc` if ever
orphaned. A save that adds a file settles the saver's claim on it
([attachment_lease](#attachment_lease)); a save naming a removed file
([attachment_removed](#attachment_removed)) drops it. Releasing the last
reference marks the object released and the DS reclaims it (#1881). The user→file-id pairing it records is already conceded by the signed
upload presign. Nothing in this row or the object opens a file: a v2 file's key is derived
from the digest inside the encrypted entry; a pre-#2109 Vault file is sealed
under the account's Vault file root (HKDF over the account identity key, info
`pollis-vault-files-v1`, #1382).

### message_reaction
- `id` TEXT PK
- `message_id` TEXT NOT NULL
- `user_id` TEXT NOT NULL FK users
- `emoji` TEXT NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now
- `conversation_id` TEXT _(migration `000039`, #1433 — the conversation the add was membership-gated against; NULL only for rows written before it whose envelope was already collected)_
- UNIQUE: (`message_id`, `user_id`, `emoji`)

Read gate (`directory::visible_reactions`, behind `/v1/messages/lookup`'s `reactions_for`) is **per row**: a row is shown to members of its `conversation_id`, and a NULL row to members of the envelope's conversation while the envelope survives. Before #1433 the read asked only the envelope, so envelope GC (#689) hid every reaction on a message once everyone had read it — a tapped pill appeared optimistically and vanished on the refetch. A row declared against another conversation after GC (the add gate trusts the declaration then, #1161) stays visible only inside that conversation. A repeat add stamps a legacy NULL row (it is the actor's own row). The read is batched (#2232): one statement per `BIND_CHUNK` ids joins each row to its envelope and evaluates `writes::member_predicate` on `COALESCE(row.conversation_id, envelope.conversation_id)`, seeking `idx_reaction_message`; `tests/reaction_lookup_batch.rs` pins it to the old per-id read over a 960-message DM.

### attachment_object
- `content_hash` TEXT PK _(the object id. Since #2109 `v2-` + the hex SHA-256 of the stored **ciphertext**: one row per distinct file across all accounts. #1382–#2109: a random 32-byte file id, hex. Before #1382: SHA-256 of the plaintext, the convergent key. Never key material now.)_
- `r2_key` TEXT NOT NULL _(`media/{id}.enc`; for a `v2-` id exactly that, enforced by triggers `attachment_object_shared_key_insert` / `_update`, migration `000057`)_
- `created_at` TEXT NOT NULL DEFAULT now
- `uploaded_by` TEXT _(migration `000031`; **dead since migration `000032`** — never written, never read, and existing values cleared. Not dropped because migrations here are additive only)_
- `reclaim_state` TEXT NULL CHECK IN ('released', 'deleting') _(migration `000050`, #1881. NULL while referenced; `released` once the delete that released its last reference committed; `deleting` while the DS deletes the R2 object. Partial index `idx_attachment_object_reclaim`)_

**Stored files are deduplicated across all accounts (#2109, a settled requirement in `CLAUDE.md`)** — for uploads made while the DS's `POLLIS_DS_SHARED_ATTACHMENTS` switch is on (off as shipped, until every build in the stores reads v2; #2112 turns it on). One row and one R2 blob per distinct file: every message and Vault entry carrying it is a reference, and the object goes with its last reference, whoever sent them. #1382 had dropped this when it replaced the pre-#1382 convergent scheme, in which the row's id was the very hash the key came from, so this table plus the bucket decrypted every attachment. #2109 keeps the key and the name on separate derivations (`pollis-core/src/commands/shared_files.rs`): the key comes from SHA-256 of the plaintext, which rides only inside the E2EE reference; the id is SHA-256 of the ciphertext. Files stored between #1382 and #2109 keep their random ids and ring keys, and duplicates among them stay separate (the server cannot tell they match).

**A shared row exists only with its bytes.** `ensure_shared_object` (`messages.rs`) is the only writer of a `v2-` row: it asks the bucket first, inserts, and asks again (a reclaim could have deleted the bytes in between; then it takes the row back). `apply_register_attachment` writes no `v2-` row and refuses a reference to one that does not exist. The bytes are the right ones because the presigned PUT signs `x-amz-checksum-sha256` (the id's digest) and `If-None-Match: *` (`broker.rs`, `pollis_api::messages::shared_object_put_headers`): R2 stores only bytes hashing to the name, once. So nobody who knows a file can store wrong bytes under its name or a row without bytes, and a second uploader's racing PUT fails 412 and references the first. The client asks first: `/v1/attachments/claim` answers `stored` / `upload` / `busy` / `removed` and takes an [attachment_lease](#attachment_lease). DS tests: `pollis-delivery/tests/attachment_dedup.rs`; flows: `src-tauri/tests/flows/attachment_dedup.rs`. Written via `/v1/attachments/register` (`register_attachment_in`), never a client-side INSERT.

**Deletion is reference-counted server-side (#690, #1881).** An object is kept while any [attachment_ref](#attachment_ref) row, live Vault reference or unexpired claim names it (`live_ref_exists` in `messages.rs`: `EXISTS attachment_ref` OR `EXISTS vault_attachment_ref ⋈ vault_message` OR `EXISTS attachment_lease` younger than 30 days). A message reference is released only by a delete of that message for everyone (see [attachment_ref](#attachment_ref)); a Vault reference by deleting or editing its entry, or with the account's vault. The release and `mark_released_objects` (`UPDATE … SET reclaim_state = 'released' WHERE … AND NOT live_ref_exists`) run in the delete's own transaction. `reclaim_released_attachments` then, per released row: clears the state if the object is referenced again; else claims it (`deleting`), deletes the R2 key through `BrokerConfig`'s `ObjectStore` impl (a DS-signed SigV4 DELETE; 404 = done), and only then deletes the row and any leftover references. It runs synchronously in `/v1/attachments/delete` (the collect the client sends right after its delete), in the background after the message and vault delete handlers, and on every envelope-GC tick, which is the retry: a failed R2 delete leaves the row in place. Once claimed, a reference that lands cannot save bytes that may already be gone, so the row and its references go with them; no row ever names a missing blob. The DS deletes only `media/<file id>…` for the row's own id, whatever `r2_key` says. The client-requested collect (`COLLECT_UNREFERENCED_OBJECT_SQL`) skips released rows, which the reclaim still needs. Legacy rows with no references stay collectable as before.

**The reference count is the whole rule, for everybody.** `object_is_referenced` takes a `content_hash` and nothing else — no actor, no uploader. Only the DS deletes an attachment (#1881): `/v1/r2/presign` mints no `delete` for a `media/` key and no `put` onto a file id that has a row (`object_is_known`), and `apply_delete_attachment` (the collect shipped clients still send) changes nothing — the handler only runs the reclaim for that file. An unreferenced row that no delete released is kept: since the pre-#1881 GC reaped references of delivered messages, a missing reference is not proof that no history holds the file. Messages belong to users, so "my references" are exactly the declarations naming my messages: you release yours by deleting your messages, and the object survives past that only while somebody else's live message still carries the same file.

**The uploader exemption (migration `000031`) was a mistake, and is gone.** It recorded `attachment_object.uploaded_by` / `attachment_ref.registered_by` and gave the first uploader a delete that excluded other accounts' references — so account A deleting its own file destroyed the blob account B's live message depended on, 404'ing B's attachment in a conversation A cannot see. That is not a security property and was never a trade worth making: one blob backing every copy is a *storage optimisation*, and an optimisation must not be visible to users as "someone else deleted my file". Duplicate blobs would have been better. Both columns are now dead (migration `000032` stops writing them, clears the values, and nothing reads them); the index `idx_attachment_ref_registrar` is dead with them. A later release may drop all three once no deployed DS mentions them.

What the #1161 M5 review actually found and what stays fixed: a reference could be **forged** — you could declare `(victim_hash, message_id)` naming a message you do not own and pin their blob. #1165 fixed that by binding every declaration to `message_envelope.sender_id` (`apply_register_attachment` refuses otherwise), and that binding stays. The review's second half — "the uploader's delete presign 403s while others reference the blob" — was mis-framed as a defect. Under plain reference counting it is correct behaviour: you do not get to destroy bytes another user's live message still depends on. An honest re-send and an abusive "pin" are the same act precisely because neither denies the uploader anything real — their own reference goes when their message goes, their own access goes with it, and the bytes persist only because somebody else legitimately still has that file.

### attachment_lease _(migration 000057, #2109)_
- `content_hash` TEXT NOT NULL CHECK `v2-` + 64 hex _(a shared object)_
- `user_id` TEXT NOT NULL _(the account sending it)_
- `pending` INTEGER NOT NULL DEFAULT 1 CHECK 1..1000 _(that account's sends of it still outstanding)_
- `updated_at` TEXT NOT NULL DEFAULT now; index on it
- PK `(content_hash, user_id)`

A sender's hold on a shared object between the claim (which may say "stored, upload nothing") and their reference landing. Without it, another account deleting the last message that held the file in that window would reclaim bytes the sender's message is about to point at. `live_ref_exists` counts a lease younger than 30 days (`ATTACHMENT_LEASE_DAYS`). `/v1/attachments/claim` takes one (or counts it up); each reference that lands for that account (`apply_register_attachment` on a new `(hash, message)`, a Vault save adding the file) counts it down via `settle_lease`, the last one deleting the row. A lease whose reference never comes (a discarded send) lapses: `expire_attachment_leases`, on every envelope-GC pass, drops it and releases what it alone held. Records which account is sending which object for that window only; the signed presign already shows the DS the same.

### attachment_removed _(migration 000057, #2109)_
- `content_hash` TEXT PK
- `removed_at` TEXT NOT NULL DEFAULT now

**Operator removal of a stored file.** Because a file is stored once, `scripts/remove-stored-file.sh` (an operator command run with the DS's own Doppler config, no route or token; `docs/ds-operator-endpoints.md`) removes it from every message and Vault entry in one action: `remove_stored_object` writes this row first, deletes the object's own R2 key, then its row, references and leases. The row stays, so the id is refused everywhere afterwards: a claim answers `removed`, registration and references are refused, a Vault save drops it, and a presign answers `410 attachment_removed`, which both apps show as "File removed" without retrying. Sending the identical file again therefore cannot restore it. Holds no account, message or conversation.

### attachment_ref _(migration 000012, #690)_
- PK: (`content_hash`, `message_id`)
- `content_hash` TEXT NOT NULL _(the referenced [attachment_object](#attachment_object): a shared `v2-` id since #2109, else a random file id)_
- `message_id` TEXT NOT NULL _(the message that carries the attachment)_
- `delete_token_hash` TEXT NULL _(migration `000050`, #1881: the message's deletion-capability hash (#1086), copied from its envelope at registration, so the author's delete can release the reference after envelope GC; NULL for a legacy envelope with none)_
- `created_at` TEXT NOT NULL DEFAULT now
- `registered_by` TEXT _(migration `000031`; **dead since migration `000032`** — never written, never read, and existing values cleared. The #1165 binding is enforced at registration, so no later reader needs to know who declared a row. Not dropped because migrations here are additive only; the index `idx_attachment_ref_registrar` over it is dead too)_

One row = "message `message_id` carries the file with `content_hash`". Because the DS cannot read message content (bodies are E2EE ciphertext in [message_envelope](#message_envelope)), it cannot parse attachment references itself — the client DECLARES each one on send (`/v1/attachments/register`, carrying the `message_id`).

**A reference lasts as long as the message does in its members' history (#1881).** Envelope GC (#689) collects an envelope once every member device has fetched it; the message stays on those devices, which fetch its file from R2 lazily (`r2.rs` `download_media`, an LRU cache cleared on sign-out). The #720 window, account deletion (including the sealed-envelope withdraw) and group / channel / DM teardown likewise leave every member's local history in place — no client deletes local messages when a conversation is torn down. So none of them touches `attachment_ref`, and envelope GC no longer reaps declarations whose envelope is gone. Only `release_message_references`, called from `apply_delete_message` in its transaction, releases one, and only references whose `delete_token_hash` — copied from the envelope at registration, backfilled by `000050` — matches a proof: the hash of the envelope this delete actually removed (`remove_envelope_and_edit` reads it first), or the digest of the capability the author presents, which still works after GC collected the envelope. Message ids are client-chosen, so an id alone proves nothing: someone who reuses a collected id for their own envelope releases only references carrying their own hash. A reference with no hash (pre-#1086) is never released. The one exception to "only a delete releases": `/v1/attachments/release` (`apply_release_attachment`, #1987) drops ONE reference, `(content_hash, message_id)`, when an edit replaced that message's link-preview thumbnail. It takes the same proof (the capability digest must equal the reference's `delete_token_hash`), so it also works after envelope GC and releases nothing for anyone else. The admin tombstone releases only by the removed envelope's hash. `/v1/attachments/delete` never releases (Blocking 1): it only runs the collect and the reclaim. A late declaration (the client posts the envelope, then declares best-effort) revives a released object, and a Vault save does the same; once the reclaim has claimed the object (`deleting`), both answer 400 instead, since a reference could not keep bytes that may already be gone. Reclaim passes are single-flight (`AppState::attachment_reclaim`, `util::SingleFlight`) and take at most 100 random released rows each. Index `idx_attachment_ref_message` serves the release. PK `(content_hash, message_id)` makes registration idempotent and indexes `content_hash` left-most for the reference probe.

**A declaration is bound to its message's author (#1161 M5, fixed in #1165).** `apply_register_attachment` refuses a `(content_hash, message_id)` unless `message_id` names a still-existing envelope whose `sender_id` is the verified caller, so you cannot declare a reference for somebody else's message and pin their blob. The binding is enforced at write time and nothing downstream re-checks it — every stored row joined to a live envelope was written by that envelope's own author, which is why the liveness predicate needs no identity of its own.

**Sealed envelopes prove authorship by capability (#1330).** Every envelope a current client writes is sealed, so its `sender_id` is the sentinel `"sealed"` and the name check alone refused every real declaration: from #331 until #1330 no sent attachment was counted, and any delete of the same bytes could collect the blob ("Image unavailable" everywhere else it was sent). The body now carries the envelope's #1086 deletion capability (`delete_token`, optional on the wire); `envelope_is_authored_by` accepts the declaration only when the token hashes to the stored `delete_token_hash`. An envelope from before #1086 has no hash and is refused. Since #2478 the capability is the only proof: no envelope names its author, so the old `sender_id == caller` branch was removed. Sends made before the fix are re-declared once per device in the background after a PIN unlock (`spawn_attachment_ref_backfill`, kv key `attachment_ref_backfill`, at most three passes).

**Metadata-exposure trade-off (chosen deliberately; see `docs/metadata-retention-policy.md` §2/§5).** Storing `message_id` in the clear moves the attachment↔message linkage that previously lived only inside the MLS-encrypted payload out to the operator: joining `attachment_ref` to `message_envelope.conversation_id` reveals which messages carry which stored object. Before #1382 that id was the convergent content hash, so it also revealed which conversations shared the same file; between #1382 and #2109 ids were random per upload. Since #2109 one object per distinct file is the requirement, so the operator again sees which messages share a stored file (never what it is: the id is a hash of ciphertext under a key it never holds), and anyone holding a file can test whether it is stored. That is the stated cost of dedup. It does **not** reveal the file (plaintext is never seen, and nothing here is key material) or the sender (sealed, #607). The opaque-`ref_token` alternative would hide that graph but leaks references forever when a device loses local state and cannot release a token an admin never held — i.e. it fails deletion, the very thing #690 exists to make correct. We chose the counted, robust option; the incremental exposure is the message→object graph over ids the operator already stores.

### custom_emoji_object _(migration 000015, #848)_
- `content_hash` TEXT PK _(SHA-256 of the **re-encoded** bytes)_
- `r2_key` TEXT NOT NULL _(`emoji/<content_hash>.<ext>`, DERIVED server-side — never accepted from a client)_
- `content_type` TEXT NOT NULL _(`image/webp` or `image/gif` — the only two the re-encoder emits, allowlisted at the DS)_
- `size_bytes` INTEGER NOT NULL _(≤ 48 KiB, re-checked at registration and bound into the presigned PUT's signature)_
- `animated` INTEGER NOT NULL DEFAULT 0
- `created_at` TEXT NOT NULL DEFAULT now

Global dedup for custom emoji: one row (and one R2 blob) per unique image, shared by every group that registered it — fifteen groups adding party-parrot produce fifteen [group_emoji](#group_emoji) rows and exactly one object. The hash is of the bytes `pollis-core`'s `encode_emoji` produced, not of the user's file, so two people uploading the same picture in different formats still converge; the re-encoder is deterministic, which is what makes that true.

**These blobs are NOT encrypted**, unlike [attachment_object](#attachment_object). Deliberate (#848): the product rule is that a member of group A may use A's emoji while talking in group B, and everyone in B must *render* it — there is no key a B-only member could hold, so an encrypted emoji is one that cannot cross a group boundary. Message content stays E2EE; what leaves the envelope is `<:shortcode:hash>`. Cost, stated plainly: the operator can see every custom-emoji image and which group registered it — not who sent one, where, or in what message.

**Collection is reference-counted, derived exactly as attachments are.** The row goes only when no `group_emoji` row names its hash: `DELETE FROM custom_emoji_object WHERE content_hash = ?1 AND NOT EXISTS (SELECT 1 FROM group_emoji WHERE content_hash = ?1)`. Removing a group emoji runs that collect inline; `POST /v1/emoji/gc` sweeps in bulk for references dropped without going through it (notably group deletion, which releases via `release_group_emoji`). The R2 blob is gated by the same predicate — `/v1/r2/presign` refuses both `delete` **and** `put` for a referenced emoji hash (`broker.rs`), the `put` gate mattering more here than for media because the object is public and unencrypted, so an overwrite would replace an image every referencing group renders.

### group_emoji _(migration 000015, #848)_
- PK: (`group_id`, `shortcode`)
- `group_id` TEXT NOT NULL
- `shortcode` TEXT NOT NULL _(`[a-z0-9_]{2,32}`, validated at the DS)_
- `content_hash` TEXT NOT NULL _(the referenced [custom_emoji_object](#custom_emoji_object))_
- `created_by` TEXT NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now
- INDEX: (`content_hash`), (`created_by`)

One row = "group `group_id` calls this object `:shortcode:`". The PK makes a shortcode unique within its group (two members racing to add `:parrot:` cannot both win) while the same image in another group is a second row pointing at the one object.

**Permissions.** *Adding* requires current membership of the target group; *removing* requires being a group admin — the creator gets no exemption (#1280), and since there is no rename/edit endpoint, remove is the only destructive verb. *Using* is broader and is the #848 rule verbatim: `user_can_use_emoji` is true when the emoji is registered to **any** group the user is currently a member of, with no conversation term at all — so a member of group A may send A's emoji in group B, and a user in neither cannot send it but still renders it. That predicate is also what fills the picker (`list_usable_emoji`), so the set offered and the set permitted cannot drift. It cannot be enforced server-side at send time — the DS never sees message content — so it is enforced on the sender's device, inside pollis-core's send and edit outboxes just before sealing (#1808; `emoji::enforce_use_rule`, see `commands.md` → emoji): a disallowed token degrades to plain `:shortcode:` rather than failing the send, and if the allowed set cannot be looked up every token degrades and the message still goes.

**Bounds.** There is deliberately **no per-group cap** (#848 is explicit). The bound is per-person: `EMOJI_MAX_PER_USER` (1000) rows per creator across all groups, which with the 48 KiB object ceiling caps one account's worst-case storage at 48 MiB — and usually far less, since their second copy of a popular emoji costs a row and no bytes.

### account_log_purge _(post-baseline 000049, #1883)_
- `user_id` TEXT PK: the account
- `scrub_account` INTEGER NOT NULL CHECK IN (0, 1): 1 for an account deletion (the account's own commit-log rows go too), 0 for an identity reset (only its torn-down conversations)
- `device_ids` TEXT NOT NULL: the deleted account's former device ids (JSON array; empty for a reset)
- `dead_conversations` TEXT NOT NULL: conversations the operation tore down (JSON array)
- `created_at` TEXT NOT NULL DEFAULT now

The commit-log half an identity reset or account deletion still owes, written in that operation's transaction (merged with anything already owed for the account) and deleted once the half has run (see "Teardown" below). An unreadable id list is logged and read as empty, so the row still runs and goes. Exempt from the user purge for that reason (`EXEMPT_FROM_USER_PURGE`).

### conversation_membership_version _(post-baseline 000046, #1874)_
- `conversation_id` TEXT PK: the MLS group id (a group id, or a DM id)
- `version` INTEGER NOT NULL DEFAULT 0
- `updated_at` TEXT NOT NULL DEFAULT now

A counter bumped (`directory::bump_membership_version`) whenever an account or device leaves the group's roster: account deletion, identity reset, group leave/removal, DM leave, device revocation, and logout with data deletion. A missing row reads as 0. `catch-up` returns it when asked, and a sender that sees it change re-runs the pre-seal reconcile before sealing (`.codesight/wiki/mls.md`). It holds no user or device id, and goes with its group or DM (`purge_group` / `purge_dm_channel`).

### conversation_watermark _(migration 5, re-keyed in migration 16)_
- PK: (`conversation_id`, `user_id`, `device_id`)
- `conversation_id` TEXT NOT NULL
- `user_id` TEXT NOT NULL
- `device_id` TEXT NOT NULL
- `last_seq` INTEGER _(migration `000028`, #1087; **the cursor** — the delivery sequence this device has handled up to. The fetch is `seq > last_seq`; the GC floor is `MIN(last_seq)` over the member-device roster)_
- `last_fetched_at` TEXT NOT NULL _(**legacy since #1087** — still written and carried, read by nothing. It was the cursor until the sequence replaced it)_
- `reported_at` TEXT _(migration 000012, #720; server-stamped wall-clock time of the device's LAST report — the device-liveness signal, distinct from the message cursor. Nullable: pre-migration rows are NULL and treated as live)_

**Who may write a row, and what (`apply_advance_watermark`).** Both halves of the key are bound to the verified signature — `user_id` via `resolve_actor`, `device_id` must equal the signing device (`gate_identity_and_parse` → `verify_request_identity_cached`, the same gate `report_commit_since` uses) — and the user must be a current `is_member` of the conversation; otherwise `403`. The value is admitted only through `check_cursor_stamp` (canonical UTC RFC 3339, at most `CURSOR_STAMP_SKEW_SECS` ahead of the DS clock; otherwise `400`, row untouched). The upsert is monotone (`MAX`) and nothing ever rewinds a cursor, so a far-future value that got in was a permanent blackout for that device and — once every device held one — GC of the whole conversation; and without the membership gate any account could plant a row under any conversation id, which the tombstone floor (above) used to read. Pinned by `pollis-delivery/tests/cursor_poisoning.rs`.

**The two columns are in different text formats, deliberately (#908).** A text timestamp's format is decided by one thing: what it is compared against. `last_fetched_at` is compared lexically against `message_envelope.sent_at`, so it is **RFC 3339** — clients write it through `pollis_core::commands::messages::envelope_sent_at`, and the DS's own server-side seeds write it through `pollis_delivery::messages::seeded_watermark_cursor`; `check_cursor_stamp` refuses any other shape at the endpoint. `reported_at` is compared against `datetime('now', ?)` in the `CLEANUP_*` predicate, so it stays in **SQLite's `YYYY-MM-DD HH:MM:SS`**. Until #908 the three seed paths (device registration, DM create / DM member-add, group join) wrote `datetime('now')` into *both*; because a space (0x20) sorts below a `T` (0x54), a seeded cursor compared as older than every RFC 3339 stamp sharing its calendar day — the opposite of the "this device has already consumed the backlog" the seed exists to assert. Fail-safe (over-pin, under-collect — envelopes were kept, never lost), but the seed did not do what its comment claimed. `seeded_watermark_cursor` is the DS-side counterpart to `envelope_sent_at`: one function owns the format so five call sites cannot each get it wrong.

**Read as a NON-correlated value, inlined (#1049, #2181).** `fetch_envelopes` in
`pollis-delivery/src/directory.rs` serves every conversation in one query, so
each needs its own cursor — and the cursor must be something the planner can
use as an index range on `idx_envelope_conv_seq(conversation_id, seq)`.
Expressing it as a subquery correlated on `message_envelope.conversation_id`
reads correctly and **silently loses the range**: the comparison value is not
known until the outer row exists, so SQLite plans `SEARCH (conversation_id=?)`
plus a `CORRELATED SCALAR SUBQUERY` and reads every retained envelope in the
conversation before discarding it (measured at 200k envelopes for a caught-up
device returning zero rows: 36 ms / ~200k billed rows, versus 0.1 ms / none).
Until #2181 the watermarks were therefore fetched in a read of their own and
bound per conversation. Now each is inlined as a subquery over BOUND parameters
only, `(conversation_id = ?k AND seq > COALESCE((SELECT last_seq FROM
conversation_watermark WHERE conversation_id = ?k AND user_id = ?1 AND
device_id = ?2), 0))`, which SQLite evaluates once as a constant: the plan is
still `MULTI-INDEX OR` with a real `(conversation_id=? AND seq>?)` seek per
branch, one round trip fewer, and the watermark and the envelopes are one
snapshot. The **outer** `COALESCE(.., 0)` is load-bearing: it maps both a
missing row (a new device, a channel it never fetched) and a NULL `last_seq`
to 0 (fetch everything); a `SELECT COALESCE(last_seq, 0)` inside would leave a
missing row NULL, `seq > NULL` would match nothing, and that device would
never be delivered to. `pollis-delivery/tests/envelope_query_plan.rs` EXPLAINs
the SQL the production builder emits (`directory::envelope_fetch_sql`, not a
copy), because this regressed once already: #875 batched the per-channel
fetches into one and turned a bound `?1` into a correlation, which no
correctness test could see.

**Catch-up is three round trips, in order (#2181).** `catch_up_answer` (behind
`/v1/conversations/catch-up` and `/v1/push/fetch`): (1) one main-DB statement
of scalar subqueries — the resolve (`RESOLVE_COLUMNS`, precedence channel →
DM → group), the membership predicate on the RESOLVED group
(`writes::member_predicate`, the one `is_member` runs), the group's channel
list and its membership version; authorization is decided here and a
non-member gets nothing else of it; (2) the log-DB head, alone, before (3) the
envelope read (#1041: the client bounds its replay to that head). The DM's
channel and the roster stay their own flag-gated reads. Byte-for-byte equal to
the old sequence of reads for every shape (`directory::catch_up_fold_tests`,
which keeps the old code verbatim to compare against). A group catch-up went
from 6 + 1 to 2 + 1 Turso round trips.

**What else a catch-up answers (#2160).** All additive (`serde(default)`; an old client asks none
of it and gets the same bytes plus `advanced: 0`, which it ignores):
- `advance` (owed cursors, at most `MAX_ADVANCES`) is applied FIRST, each through
  `messages::apply_advance_watermark` (the watermark endpoint's own write: identity, membership,
  `MAX` upsert, `reported_at`), keyed on the VERIFIED signing device; a refusal counts as
  processed, a database error stops the list. `advanced` says how many were processed.
- `pending_in_suite` turns on `pending` (`welcome_pending` for this device across all
  conversations, by `reads::PENDING_WELCOME_WHERE`, the drain's own selection; the KeyPackage pool
  and last-resort package by the drain's own two reads) and `group_info_head`. The head, the
  Welcome flag and the GroupInfo position are ONE log-DB statement (`commit::HEAD_COLUMNS` /
  `HEAD_FROM`, `head_and_pending`), so a commit that added this device and its Welcome are seen
  together; the pool read runs beside it on the main DB.
- `want_blocked` (with `want_dm`) answers `blocked` for a DM by `directory::blocked_among`, the
  one block predicate `/v1/directory/users` also answers by.
- The catch-up handler now takes the device half from the verified signature (`reads::reader`),
  as the watermark and Welcome endpoints do; a body naming another user is still a 403.
- `/v1/push/fetch` passes its `advance` and its suite into the same handler body.
Pinned by the `catch_up_fold_tests` added with it (`welcome_pending_is_exactly_what_the_drain_would_fetch`,
`the_log_read_answers_the_head_and_group_info_by_their_own_definitions`,
`carried_cursors_apply_first_and_exactly_as_the_endpoint_does`, …).

Used by the envelope cleanup sweep — the `CLEANUP_CHANNEL_ENVELOPES` / `CLEANUP_DM_ENVELOPES` DELETEs in `pollis-delivery/src/messages.rs` — to decide when it is safe to drop a row from `message_envelope`. The **trigger** is server-side (#689): the DS runs `sweep_envelope_gc` on a fixed cadence (`POLLIS_DS_GC_SWEEP_SECS`, default 3600s) over every conversation with envelopes, so GC no longer rides a member's ingest path and a conversation whose members all go quiet is still collected. The sweep is set-based (#2184): one statement (`GC_CANDIDATES_SQL`) computes every conversation's floor from the same floor text the DELETEs use (`channel_envelope_floor!` / `dm_envelope_floor!`), the canonical DELETE then runs only for conversations holding an envelope at or below their floor (it re-checks the full predicate itself; the screen can only skip, never delete), and one grouped `COUNT(*), MIN(sent_at)` gives the retention snapshot. So a sweep costs a fixed few Turso round trips plus one per conversation with something to collect, not three per conversation. `gc_sweep_set_tests` pins floor parity on every fail-closed edge, the screen covering every conversation the DELETE would collect from, and an end state identical to the old per-conversation walk; `tests/gc_sweep_remote.rs` (`#[ignore]`, needs `sqld`) bounds the round trips. The per-conversation `apply_envelope_gc` (the `/v1/envelopes/gc` endpoint) runs the same watermark-gated cleanup on demand; both share the one cleanup chokepoint. That endpoint has **no client caller and is not meant to have one** — it is operator tooling, classified `Audience::Operator` in `pollis-api`'s endpoint table (so `ds_post` will not accept it) and documented in `docs/ds-operator-endpoints.md` (#925). A row is deleted **only** when every **non-revoked, live** device of every current member has watermarked past `sent_at`. Retention is bounded by the slowest member device **and by device liveness** — invariant **I3** in `docs/backend-core-invariants.md`.

**Device-liveness bound (#720).** A member device that has not **reported** a watermark within `POLLIS_DS_WATERMARK_STALE_MONTHS` (**12 months** — the code default since #1486, also set explicitly in both wrangler configs; `0` disables) stops pinning: the `CLEANUP_*` `?2` arm excludes it from the roster (`cw.reported_at IS NULL OR cw.reported_at >= datetime('now', ?2)`), mirroring the revoked-device exclusion. The bound is keyed on `reported_at` (the device's last report), **never** on `last_fetched_at` or the envelope's `sent_at`, so a device that reported recently pins every envelope below its cursor however old — this is **not** a TTL. The predicate lives OUTSIDE the shared roster macro (which stays byte-for-byte identical to `commit::current_member_devices` for the I5 parity test); it is an envelope-only bound. Both GC paths pass the same window through the one chokepoint, so they cannot diverge. A NULL `reported_at` (pre-migration row, or a device with no watermark row) is treated as live and keeps pinning (fail-closed). Reporting refreshes `reported_at` to now, so the bound is reversible: a returning device pins again immediately, without being revoked or removed from any roster. The trade is the **third accepted message loss** (a device dormant past the window may return to gaps). N was set to **12 months** on 2026-08-04 — rationale in `docs/metadata-retention-policy.md` §1, disclosed publicly on the Learn page and in `CLAUDE.md`.

There is **no TTL, and no time-based gate on the MESSAGE may be added here.** An OR'd `sent_at < datetime('now','-30 days')` arm used to sit alongside the watermark gate; because it was OR'd it deleted on its own, without consulting a single watermark, so encrypted mail no recipient device had ever collected was destroyed 30 days after it was sent, and any member offline for longer silently and permanently lost messages. That is failure mode **F3**. Age is not evidence of delivery. (The #720 liveness bound is gated on the recipient DEVICE's report time, not the message's age, so it is categorically different — it never deletes an envelope a live device has yet to fetch.)

Every branch of the remaining gate fails closed: a member device that has never reported a watermark breaks the `COUNT(devices) = COUNT(watermarks)` check (the LEFT JOIN yields NULL, which `COUNT` skips), so the CASE returns NULL and `sent_at < NULL` deletes nothing; an empty member-device roster — including one emptied because every device is revoked OR stale — aggregates to `COUNT 0 = COUNT 0` with `MIN(...) = NULL` over zero rows and likewise deletes nothing. An unresolvable or fully-vacated roster is never read as "everybody has collected".

**Revoked devices are excluded from the roster the watermark gate is measured against** (`AND ud.revoked_at IS NULL` in the `user_device` join, #685). A revoked device can never rejoin the tree (invariant I5), so it must not count: otherwise its stale watermark pins `MIN(cw)` down, or — with no watermark row at all — it breaks the `COUNT(devices) = COUNT(watermarks)` "every device reported" check and disables pruning **entirely**, leaving envelopes every live device has long since read on the server forever. This mirrors `commit::current_member_devices`, which excludes revoked devices from the commit-log retention floor for the same reason.

**So are devices that never published their cert** (`AND ud.mls_signature_pub IS NOT NULL`, #2212). Registration (`apply_register_device`) writes no watermark rows (#1092), so such a device had no row in a channel created or joined later and broke the `COUNT` check forever: the #720 bound keys on a report it never makes. It cannot authenticate a fetch (every read and write is signed with the key the publish installs) or publish KeyPackages, so it holds no leaf, and its first publish seeds it at the head (`seed_conversation_watermarks`): nothing stored before then is owed to it. All three rosters exclude it, and the parity fixture carries one.

That mirroring is **enforced, not merely documented** (#722). "Which member devices count toward retention" has three implementations that had to agree by hand — the two `CLEANUP_*` DELETEs and `commit::current_member_devices` — and a divergence is an I5 violation surfacing as dropped mail (roster too narrow) or retention that never clears (roster too wide). The roster half of each DELETE now lives in the `channel_member_device_rows!` / `dm_member_device_rows!` macros in `messages.rs`, `concat!`-ed back into the statement (the executed SQL is byte-identical, pinned by a test). `messages::roster_parity_tests` SELECTs the *same* join chain the DELETE aggregates over and asserts it resolves the identical device list as the Rust function, over a fixture covering plain members, mixed live/revoked devices, all-revoked members, non-members, member devices with no watermark row, and both conversation shapes.

Seed paths (so a new device or a pre-join user doesn't block cleanup retroactively). A seed at the counter says "nothing before now is yours", which is true at exactly two moments, the first two accepted losses: a user joining a conversation, and a device's first enrollment. **A seed anywhere else would put a device's cursor past mail it never fetched**, so every seed runs inside the transaction of the event that justifies it, and every one is `INSERT OR IGNORE` (an existing row, wherever it points, is never moved). All of them skip revoked devices (`revoked_at IS NULL`, #685) — a revoked device is not part of the GC roster, so seeding it a row would just re-introduce the wedge:
- group member-add (`pollis-delivery` `groups.rs::add_member_rows`) seeds one row per (channel, device) for the joining user at join time, in the join's transaction; a join whose seed fails does not commit (it used to be best-effort).
- **channel create** (`groups.rs::seed_new_channel_watermarks`, in `apply_create_channel`'s transaction) seeds every live, certified device of every member at the channel's start, 0: each of them is owed everything the channel will hold. The row reads exactly as a missing one did (fetch everything), but it exists, so no later seed can place that device's cursor anywhere else, and the device pins the channel's retention under the #720 bound from the start (a missing row pinned it forever).
- DM create / DM member-add (`pollis-delivery` `profile.rs`) seed per (member, device), in their transactions.
- **cert publish** (`pollis-delivery` `bootstrap.rs::seed_conversation_watermarks`, called from `apply_publish_device_cert`) seeds per conversation the user is already a member of, for a **newly enrolled** device only: the statement itself requires the device's `mls_signature_pub` to still be NULL, in the same transaction as the UPDATE that sets it. It used to run at `register_device`, one step earlier — but a device that has only registered has proved nothing beyond holding an OTP session: a sibling still has to approve it, and it may never publish a cert at all. Seeding there let such a never-enrolled ghost pin every conversation's envelopes for the whole #720 staleness window (#1092). Cert publish is the pivot where the device becomes real, so that is where it starts pinning. It also used to run on EVERY publish, and a device publishes again on every unlock: a channel created and written to while a member's device was locked had no row for it yet, so the unlock seeded one at the head, and the device never received that channel's earlier messages. Pinned by `tests/watermark_seeding.rs` and the flows test `lost_messages::a_channel_written_while_a_member_was_locked_reaches_them_after_unlock`.

Teardown: `POST /v1/devices/revoke` (`account.rs::apply_revoke_device`) DELETEs the revoked device's watermark rows in the same transaction as the tombstone, scoped `WHERE user_id = actor AND device_id = ?` (#685). The read-time filters above already make the prune floor correct, so this is the "invalid states unrepresentable" half: a cursor that can never advance stops existing rather than relying on every future reader remembering to exclude it. Note `POST /v1/auth/logout` DELETEs the `user_device` row outright, and the watermark join hangs off `user_device`, so a logged-out device's leftover rows are already invisible to the gate.

### voice_presence _(removed in migration 18)_
Dropped. LiveKit's `RoomService.ListParticipants` / `ListRooms` is the source
of truth for who is currently in a voice channel. The shadow table drifted
on every crash/force-kill/network blip; querying LiveKit directly closed
that class of bug.

### user_device _(migration 11 + 13 + post-baseline 000011)_
- `device_id` TEXT PK
- `user_id` TEXT NOT NULL FK users
- `device_name` TEXT
- `created_at` TEXT NOT NULL DEFAULT now
- `last_seen` TEXT NOT NULL DEFAULT now _(set on register; bumped by the DS on a verified device-signed request, at most every 15 min per device — `pollis-delivery/src/last_seen.rs`. Read only by the Devices list)_
- `device_cert` BLOB _(migration 13; since #668 a **v2** cert — a 2420-byte ML-DSA-44 signature by `account_id_pub` binding BOTH leaf keys below, so neither is uncertified. It was the classic→PQ overlap that needed that; #669 ended the overlap but the cert format and both keys are unchanged)_
- `cert_issued_at` TEXT _(migration 13)_
- `cert_identity_version` INTEGER _(migration 13)_
- `mls_signature_pub` BLOB _(migration 13; the device's raw 32-byte **Ed25519** MLS leaf key — the one the retired classic suite's leaves signed with. No longer the DS request-auth credential since #668, and since #669 no live suite mints a leaf under it; still generated, still published, and still bound by the v2 cert, because `load_or_create_device_signer` is keyed by signature *scheme* and a group persisted under an older code point must stay readable.)_
- `mls_signature_pub_pq` BLOB _(post-baseline 000011, #668; the device's raw 1312-byte **ML-DSA-44** MLS leaf key — the one `CS_PQ` leaves sign with, and the credential `X-Pollis-Signature` is verified against (`pollis-delivery/src/auth.rs`). A separate column and not an overload of `mls_signature_pub`: overwriting that one with a 1312-byte key would break auth for every already-shipped client the instant the migration ran. Nullable — NULL means the device predates #668; such a row is skipped by `resign_stale_device_certs`, verdicts `Unverifiable` in `IdentityDirectory::leaf_verdict`, and self-heals on that device's next `ensure_device_cert`.)_
- `pq_capable` INTEGER NOT NULL DEFAULT 0 _(post-baseline 000010; **DEAD since #669** — retired in place, not dropped, because migrations must stay additive. Nothing writes it (`devices.rs::mark_pq_capable` and both `UPDATE user_device SET pq_capable = 1` statements are gone) and nothing reads it. Under #454 P2 the DS publish/replenish endpoints set it to 1 when a device published a hybrid KeyPackage pool — server-derived from what landed in `mls_key_package`, never a client UPDATE — and #454 P5 read it two ways: per-roster by `roster_is_fully_pq_capable`, and deployment-wide by `fleet_is_fully_pq_capable` (no row with `revoked_at IS NULL` and `last_seen` inside 90 days still at 0). Both had to pass before a group was born on or migrated to the hybrid suite. #669 retired the classic suite, so there is no classic-only device for the flag to distinguish; all three readers are deleted — see `.codesight/wiki/mls.md`.)_

### mls_key_package _(migration 3 + 11 + post-baseline 000010 + 000042)_
- `ref_hash` TEXT PK _(KeyPackageRef hash, hex)_
- `user_id` TEXT NOT NULL FK users
- `key_package` BLOB NOT NULL _(TLS-serialized KeyPackage)_
- `claimed` INTEGER NOT NULL DEFAULT 0
- `created_at` TEXT NOT NULL DEFAULT now
- `device_id` TEXT _(migration 11)_
- `ciphersuite` INTEGER NOT NULL DEFAULT 1 _(post-baseline 000010; MLS code point. Still written and still queried after #669 — every package now carries `0x0052` (`CIPHERSUITE_PQ`), which is also what the DS assumes when a publish/claim request omits the field (it defaulted to the classic `1` before #669). A column and not derived-on-read because `key_package` is an opaque TLS blob the DS must not parse. Claims narrow on it: under #454 that kept the classic and hybrid pools disjoint, and it still keeps a package published under a retired code point from being served for a current group — see `pollis-delivery/src/devices.rs`. The SQL default of 1 is left as-is because migrations must stay additive; no live writer relies on it.)_
- `last_resort` INTEGER NOT NULL DEFAULT 0 _(post-baseline 000042, #1571: the device's last-resort package, served by a claim only when its regular pool in that suite is empty and never consumed. `idx_mls_kp_last_resort` — UNIQUE `(user_id, device_id, ciphersuite) WHERE last_resort = 1` — allows one per device per suite, and trigger `mls_key_package_last_resort_never_claimed` resets `claimed` to 0 on such a row, so a claimed last-resort package cannot be stored (a reset rather than an abort, so a DS that predates the column still gets the bytes from its claim). The refill count (`account_reads::unclaimed_key_package_count`) excludes it; a rotation deletes it with the rest of the unclaimed pool of the suites it publishes. See `.codesight/wiki/mls.md`.)_


### mls_key_package_claim _(post-baseline 000022)_
- `id` TEXT PK _(ULID)_
- `claimer_id` TEXT NOT NULL — the authenticated account that claimed
- `target_user_id` TEXT NOT NULL — whose pool was drawn from
- `target_device_id` TEXT — the device, when the claim named one
- `claimed_at` TEXT NOT NULL DEFAULT now
- INDEX `idx_kp_claim_pair` on `(claimer_id, target_user_id, claimed_at DESC)`; INDEX `idx_kp_claim_target` on `(target_user_id, target_device_id, claimed_at DESC)`

The durable budget behind `POST /v1/key-packages/claim`, and the audit trail for
"who drained this pool". A claim is a one-way flip of `mls_key_package.claimed`,
so an unlimited claim loop empties a target's pool for good and a device with no
unclaimed package cannot be added to any group — a stranger holding an arbitrary
user out of every conversation they are invited to. Counting from the table
rather than from process memory is the same reasoning as
`group_invite_link_redemption` (#847): the DS restarts on every deploy, and a
bound a rolling restart clears is not a bound. Only SUCCESSFUL claims are
recorded — charging for a claim against an already-empty pool would let a
target's own exhaustion lock out the honest adders retrying behind it. Nothing is
recorded on the DS's no-auth path, which has no signed identity to attribute a
claim to.

Only the last hour (`CLAIM_WINDOW_SECS`) is ever counted, so the GC sweep deletes
older rows (`devices::sweep_key_package_claims`); account deletion deletes every
row naming the account as claimer or target.

### mls_commit_log _(migration 3 + 14)_
- `seq` INTEGER PK AUTOINCREMENT
- `conversation_id` TEXT NOT NULL
- `epoch` INTEGER NOT NULL _(epoch BEFORE this commit)_
- `sender_id` TEXT NOT NULL FK users
- `commit_data` BLOB NOT NULL _(TLS-serialized MLS Commit)_
- `created_at` TEXT NOT NULL DEFAULT now
- `added_user_id` TEXT _(migration 14, NULL if no adds; comma-separated — every distinct user the commit added, in add order. A **prefetch hint** the DS uses to fold cert rows into the commit batch, never what a replaying member verifies: it reads the added leaves off the commit's own Add proposals)_
- `added_device_ids` TEXT _(migration 14, comma-separated; same hint status)_
- `generation` INTEGER NOT NULL DEFAULT 0 _(commit-log-DB migration 000004, #454 P4 — the **suite generation**)_
- UNIQUE INDEX `idx_mls_commit_conv_gen_epoch` on `(conversation_id, generation, epoch)` _(migration 000004, replacing `idx_mls_commit_conv_epoch`)_

**Schema-layer I1 triggers (commit-log-DB migration 000005, #691).** Three
`BEFORE` triggers make a gap/rewrite/head-loss physically unrepresentable, as a
second line of defence behind the CAS insert (`submit_commit`) — the invariant
enforced at the lowest layer, not just the protocol layer:
- `trg_mls_commit_log_no_forward_gap` (INSERT) — rejects `NEW.epoch` above the
  lineage head (`MAX(epoch)+1` within `(conversation_id, generation)`). Kills F1
  (skip-ahead gap). The head append and any `epoch ≤ MAX` resubmit (absorbed by
  the CAS `ON CONFLICT`) pass; only a forward jump aborts.
- `trg_mls_commit_log_immutable` (UPDATE) — rejects any change to the chain
  identity (`conversation_id`/`generation`/`epoch`) or payload (`commit_data`).
  Kills the history-rewrite half of F2. The DS never UPDATEs this table, so it
  has no legitimate traffic to fire on.
- `trg_mls_commit_log_keep_head` (DELETE) — rejects deleting the live head
  (`MAX(epoch)` of `MAX(generation)`) **while any earlier commit of the same
  conversation still exists** (`AND EXISTS (… row with a different `seq` …)`).
  Kills the catastrophic half of F2 (the ELECTRON deletion that wedges every
  member: the head regresses out from under members who had applied it, with
  earlier commits still present that it can no longer reconcile against). The head
  is invariant under BOTH retention delete shapes (`delete_commits_below`,
  floor ≤ head−1; `delete_generations_below`, closed generations only), so those
  never trip it. Interior-gap-on-delete is NOT trigger-enforced — a per-row
  `BEFORE DELETE` trigger cannot tell a mid-chain hole from an intermediate state
  of a legitimate bulk prefix prune — so interior contiguity stays with the CAS +
  the clamped retention floor in Rust. Proven by
  `pollis-delivery/tests/commit_log_triggers.rs` (direct-SQL violation attempts).

  *Full-conversation erasure IS allowed (the `EXISTS` clause was narrowed in the
  #691 review; an earlier draft blocked it and took down 81/82 flows scenarios,
  whose `wipe_remote` reset issues a bare `DELETE FROM mls_commit_log`).* The guard
  fires only on a head-with-siblings delete, so a conversation can be emptied:
  bottom-up (the final row is head-and-only-row → allowed), or via a bare
  `DELETE FROM mls_commit_log` (SQLite deletes in ascending `seq`/rowid order and
  the head holds the highest `seq` in its conversation, so it is visited last,
  after its siblings are gone → the `EXISTS` is false). A future delete-account /
  erase-conversation path therefore needs **no** bypass primitive. Cost, stated
  plainly: buggy code that sweeps an entire *live* conversation is no longer stopped
  at the schema layer — acceptable, since that is whole-conversation removal (not
  I1's head-regression failure mode) and nothing above the DB issues an unscoped
  per-conversation delete (`account.rs` account deletion never touches
  `mls_commit_log`).

  Trigger bodies (`BEGIN … ; END`) carry inner `;` that are not statement
  boundaries, so the migration appliers (`scripts/db-apply.sh`, the flows/tui
  test harnesses' `split_sql_statements`) were taught to keep a `CREATE TRIGGER`
  intact until its `END`.

**Suite generations (#454 P4).** MLS binds the ciphersuite into the group, so a
conversation cannot be switched to another suite in place: the migration stands up
a *successor* group for the same conversation and moves the roster into it by
Welcome. #454 used this to move classic conversations onto the PQ suite; since #669
retired the classic suite it is the mechanism for moving off a **retired code
point** — `0x0052` is provisional and the draft has renumbered once already. A
successor restarts at MLS epoch 0, so the monotone
key widens from `(conversation_id, epoch)` to `(conversation_id, generation,
epoch)`, ordered **lexicographically**. Every row that exists today is
generation 0, and a pre-hybrid client — which sends no generation field — is a
generation-0 writer, so nothing about its behaviour changes. The DS accept rule
(`pollis_delivery::commit::submit_commit` / the pure `accepts`) has exactly two
branches:
- **Continue** the head lineage: `generation = MAX(generation)` and
  `based_on_epoch` = that lineage's head. Byte-for-byte the pre-P4 rule.
- **Open** the next lineage: `epoch = 0`, `generation = MAX(generation) + 1`, and
  the submitter must name the head it closes in `closes_epoch`. That makes a
  migration a compare-and-swap on the OLD head too, so a commit landing on the old
  lineage between the migrator's read and its submit invalidates the migration
  rather than being orphaned by it. A generation can never be opened twice.

### mls_welcome _(migration 3 + 11; now on the commit-log DB)_
- `id` TEXT PK _(ULID)_
- `conversation_id` TEXT NOT NULL
- `recipient_id` TEXT NOT NULL FK users
- `welcome_data` BLOB NOT NULL _(TLS-serialized Welcome)_
- `delivered` INTEGER NOT NULL DEFAULT 0
- `created_at` TEXT NOT NULL DEFAULT now
- `recipient_device_id` TEXT _(migration 11)_
- `generation` INTEGER NOT NULL DEFAULT 0 _(migration 000004, #454 P4)_ — the lineage this Welcome **admits into**, so a recipient can tell "added to the group you're in" from "moved to the successor group" BEFORE applying the blob. It needs that before, not after: `max_past_epochs = 0` means it must finish draining its current lineage first.
- `submitted_by` TEXT _(commit-log-DB migration 000006)_ — who published this Welcome: the commit bundle's `sender_id`, or the actor of a `/v1/welcomes/resubmit`. NULL for rows written before the column existed. The tuple below is UNIQUE, so a resubmit IS an overwrite; without an owner the DS could not tell an honest resend from one member replacing the pending Welcome the real adder had just written. Overriding somebody else's UNDELIVERED Welcome takes the head commit's author or a group admin.
- UNIQUE INDEX `idx_mls_welcome_recipient` on `(conversation_id, recipient_id, recipient_device_id)` _(commit-log-DB migration 000002, #430 P2)_ — one live Welcome per recipient device. It is the conflict target the DS submit bundle's and `/v1/welcomes/resubmit`'s idempotent `ON CONFLICT … DO UPDATE` upserts key on, so a re-sent Welcome refreshes the blob and re-arms delivery (`delivered = 0`) instead of stacking a duplicate row. The migration collapses any pre-existing duplicates (keeping the newest per tuple) before adding the index.

`mls_welcome`, `mls_commit_log`, and `mls_group_info` live on the **separate
commit-log Turso DB** (`LOG_DB_URL`) post-#420. The Delivery Service holds the
only token of any kind for it — clients used to hold a read-only one, and since
#987 hold none: they read the control plane through
`POST /v1/read/conversation-state` and `POST /v1/welcomes/fetch`. Their migrations are
numbered independently in `pollis-schema/migrations-log/` and applied by the
desktop-release workflow's second `db-apply` step (`MIGRATIONS_DIR=…/migrations-log`).

### mls_group_info _(migration 13)_
- `conversation_id` TEXT PK
- `epoch` INTEGER NOT NULL
- `group_info` BLOB NOT NULL _(TLS-serialized MlsMessage containing GroupInfo)_
- `updated_at` TEXT NOT NULL DEFAULT now
- `updated_by_device_id` TEXT NOT NULL
- `generation` INTEGER NOT NULL DEFAULT 0 _(migration 000004, #454 P4)_

Both writers (`writes::upsert_group_info` and the inline write in the DS submit
bundle) guard the upsert on `(generation, epoch)` **lexicographically**, not on
`epoch` alone. The generation term is load-bearing at a migration: the successor
lineage's epoch 1 is numerically BELOW the retired lineage's last epoch, so an
epoch-only guard would reject the successor's GroupInfo and strand every
externally-joining device on the retired suite.

### mls_commit_since _(commit-log-DB migration 000003, #539)_
Per-device commit-log catch-up high-water — the signal the **retention floor** is
computed from. On its catch-up a client reports the epoch it is caught up FROM
(its current local MLS epoch); the DS records it and prunes `mls_commit_log` below
the floor. Lives on the commit-log DB; the DS is the sole writer.
- `conversation_id` TEXT NOT NULL
- `user_id` TEXT NOT NULL _(FK users dropped — cross-DB, like the sibling log tables)_
- `device_id` TEXT NOT NULL
- `since_epoch` INTEGER NOT NULL _(the device's applied MLS epoch; it still needs commits `>= this`)_
- `generation` INTEGER NOT NULL DEFAULT 0 _(migration 000004, #454 P4)_ — the reported high-water is the PAIR `(generation, since_epoch)`, upserted monotone **lexicographically**. A per-column `MAX` would get the migration backwards: moving to the successor lineage at epoch 0 is forward progress even though the epoch drops.
- `updated_at` TEXT NOT NULL DEFAULT now
- PRIMARY KEY `(conversation_id, user_id, device_id)`; INDEX `idx_mls_commit_since_conv` on `(conversation_id)`

**Retention floor (I4, #539).** Without pruning, `mls_commit_log` grows with
membership-churn × time. The DS (sole writer) prunes commits below a floor,
event-driven on commit-append (`POST /v1/commits`) and on a device's catch-up
report (device-signed `POST /v1/commits/since`) — never on a timer.
Two tiers (`pollis_delivery::commit::prune_floor`, modelled in
`specs/tla/Delivery.tla` Spec B):
- **Tier 1 (zero loss):** floor = MIN applied epoch across all CURRENT member
  devices, minus a small slack. Everyone still needs commits `>= that`, so nothing
  anyone is waiting on is deleted — the spec's `NoLossForCurrentMember` (guarded by
  the SLOWEST member, never the fastest). Only applied when the WHOLE roster has
  reported; an unreported/legacy member pins the floor at 0. A revoked device is
  excluded (it can't rejoin — I5).
  A device whose user was REMOVED keeps pinning the floor at its last report
  (#1772, `departed_devices`), and in the generation floor keeps its own lineage,
  as long as it is still registered, unrevoked, and advanced within
  `POLLIS_DS_WATERMARK_STALE_MONTHS`. When it is re-added it replays the log to
  its own removal, which is how it learns the exact removal epoch without
  trusting the DS. It only lowers the minimum: being absent from the head
  lineage never disables Tier 1 the way an unreported current member does. Tier
  2 still caps it, and past the cap the device shows everything it never reached
  as lost.
- **Tier 2 (hard cap):** floor = `head − PRUNE_MAX_BEHIND_HEAD`, bounding storage +
  catch-up even against a perpetually-offline device. A member pruned past its epoch
  reads an earliest-available epoch above its own, trips the client gap detector
  (`invariants::classify` → `GapRecover`), and external-joins at head — forfeiting
  only the pruned-gap messages (accepted loss #1). `may_rejoin` (I5) still blocks a
  removed/revoked device from that rejoin.

Under suite generations the floor becomes a **pair** — a generation floor plus an
epoch floor within the head generation (`closed_generation_floor` alongside
`prune_floor`):
- The epoch floor is the two-tier floor above, computed strictly WITHIN the head
  generation over devices that have reported themselves in it. A device still on
  an older lineage has no comparable epoch there, so it counts as *unreported* —
  which conservatively disables Tier 1 rather than letting a stale lower epoch
  masquerade as a bound.
- The generation floor retires whole CLOSED lineages, which epoch pruning alone
  would keep forever (all their epochs sit below their own head, never below the
  head generation's floor). Tier 1: delete generations below the MIN reported
  generation — every current member device has moved past them, so zero loss.
  Tier 2: once the head generation has itself run `PRUNE_MAX_BEHIND_HEAD` epochs,
  a device stranded on an older lineage is by construction at least that far
  behind head, which is already the accepted-loss condition. The LIVE lineage is
  never retired wholesale, whatever the reports say.

Distinct from `conversation_watermark` (main DB), which tracks message-envelope
FETCH progress, not applied MLS epoch — the two GC floors are computed
independently.

### account_recovery _(migration 13)_
- `user_id` TEXT PK FK users
- `identity_version` INTEGER NOT NULL
- `salt` BLOB NOT NULL
- `nonce` BLOB NOT NULL
- `wrapped_key` BLOB NOT NULL _(account_id_key.private encrypted under Secret Key)_
- `created_at` TEXT NOT NULL DEFAULT now
- `updated_at` TEXT NOT NULL DEFAULT now

### device_enrollment_request _(migration 13)_
- `id` TEXT PK
- `user_id` TEXT NOT NULL FK users
- `new_device_id` TEXT NOT NULL
- `new_device_ephemeral_pub` BLOB NOT NULL
- `verification_code` TEXT NOT NULL
- `wrapped_account_key` BLOB _(filled on approval)_
- `status` TEXT NOT NULL CHECK (pending, approved, rejected, expired)
- `created_at` TEXT NOT NULL DEFAULT now
- `expires_at` TEXT NOT NULL
- `approved_by_device_id` TEXT
- `new_device_kem_pub` BLOB _(migration `000061`, #2314; NULL or exactly 1184 bytes: the new device's ML-KEM-768 key. Served only with the approval columns. Opaque to the DS: the approver checks it against the commitment in a `<ULID>-PQ1-<hash>` request id, and an untagged id from an older app gets the X25519-only wrap)_
- `id` is the CLIENT's `request_id`, so a duplicate submit is an ordinary retry rather than a fault. `POST /v1/auth/enrollment-request` inserts `OR IGNORE` and then resolves the conflict by READING the winning row: the same session's own id is idempotent (200), anybody else's is a typed 409 `request_id_taken`. It is never an overwrite — the row carries the `verification_code` the approving device compares against, so letting a second caller replace it in place is how an approval gets steered onto the wrong device. (A bare INSERT here surfaced the UNIQUE violation as a 500.)

### security_event _(migration 13)_
- `id` TEXT PK
- `user_id` TEXT NOT NULL FK users
- `kind` TEXT NOT NULL
- `device_id` TEXT
- `created_at` TEXT NOT NULL DEFAULT now
- `metadata` TEXT
- Client-reported kinds arrive **only** through `POST /v1/security-events`, which attributes the row to the signer — a caller cannot forge an entry under another user. Two kinds are **DS-authored** instead, written by the endpoint that performs the action so the client cannot omit them: `recovery_blob_fetched` (`POST /v1/read/recovery-blob`) and `identity_rotated` (`POST /v1/account/rotate-identity`, inside the rotation transaction; `metadata = credential=<session|signature|none>,new_identity_version=<n>`, `device_id` = the verified signing/session device). Read back by `list_security_events` for the Security settings page.
- INDEX `idx_security_event_user` on `(user_id, created_at DESC)` _(baseline; redundant since 000041, kept because dropping is not additive)_
- INDEX `idx_security_event_user_created_id` on `(user_id, created_at DESC, id DESC)` and `idx_security_event_user_kind` on `(user_id, kind, created_at DESC, id DESC)` _(migration 000041, #1548)_. `POST /v1/read/security-events` pages by keyset: `WHERE user_id = ? [AND kind IN (…)] [AND (created_at, id) < (?, ?)] ORDER BY created_at DESC, id DESC LIMIT n+1` — `id` is the tiebreak because `created_at` is second-granular, the extra row decides `next_cursor`, and there is no OFFSET. A body without `before`/`kinds` is the pre-#1548 body and gets the newest `n` rows (`n` clamped 1..=500, default 100). `pollis-delivery/tests/security_events_page.rs` pins cursor stability over equal `created_at`, the kind filter, the clamp, the old-client body and the query plan (no temp sort).
- Kinds emitted today: `device_enrolled` (`metadata = via=approval,approver=<device>`), `device_rejected`, `device_revoked` (`metadata = name=<device name at revocation>`, #947), `identity_rotated`, `recovery_blob_fetched`, `secret_key_rotated`. `identity_reset` (client-written) is no longer emitted but is still rendered for rows inside the retention window. An unknown kind renders as its raw wire string rather than being dropped, so a newer client's event is never invisible on an older one.
- All of these writes are best-effort by design: the state change they record has already committed, so failing the command on a flaky audit write would report a failure for something that did happen. `revoke_device` posts its event immediately after the tombstone lands and *before* the per-conversation MLS reconcile loop, so the trail does not depend on N commits succeeding — "did the revocation take effect?" is the question that flow produces, and it is asked under pressure.

### account_key_log _(migration 000005)_
Append-only history of account identity keys — the data source for the
account-key transparency tenant (#330). One row per key version per user, never
updated or deleted; mirrors `mls_commit_log`'s shape (an AUTOINCREMENT `seq` for
global ordering + a UNIQUE index enforcing the per-subject invariant).
- `seq` INTEGER PK AUTOINCREMENT _(stable global ordering, the log leaf order)_
- `user_id` TEXT NOT NULL
- `account_id_pub` BLOB NOT NULL _(ML-DSA-44 pub authoritative at this version)_
- `identity_version` INTEGER NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now
- UNIQUE INDEX `idx_account_key_log_user_version` on `(user_id, identity_version)` — one row per version per user; a duplicate INSERT conflicts rather than silently forking the history.
- Dual-written in lock-step with `users.account_id_pub` by `generate_account_identity` (v1 at signup) and `reset_identity` (+1 per rotation). Migration backfills the current key of every user that already has an `account_id_pub`.

### push_token _(migration 000006)_
- `token` TEXT PK _(one Expo push token per device install)_
- `user_id` TEXT NOT NULL
- `platform` TEXT NOT NULL
- `updated_at` TEXT NOT NULL
- Mobile only — desktop never registers, so the fanout is a no-op for desktop-only users.
- **Content bound:** the notification this routes carries only an opaque handle (`{ "h": … }`, #1122) — never the conversation, plaintext, sender, or any content. Fan-out is the DS's (`pollis_delivery::push::notify_new_message`).
- `device_id` TEXT _(#1090 — the **server-verified** `X-Pollis-Device` of the registering request, never a body field)_
- `install_secret_hash` TEXT _(#2219 — SHA-256 of the install secret; nullable)_
- `token` is the PK so a re-register from the same device upserts rather than duplicating.
- Retention: rows unrefreshed for `POLLIS_DS_PUSH_TOKEN_RETENTION_DAYS` are swept by the DS.

**Ownership (#1090).** The conflict branch used to reassign `user_id` unconditionally, so anyone holding a victim's token string could point it at their own account: the victim's phone then received the attacker's notifications and none of its own. Refusing every reassignment would have broken what the PK comment above describes — switching accounts on one phone re-registers the same token under a new user — so the row records the registering device and a takeover is honoured only from that same device. A pre-#1090 row has no binding and is adopted by the first device to re-register it. Migration `000024` adds the column.

**Install secret (#2219, migration `000059`).** A device id is per account (each sign-in enrols its own), so the next account signed in on the same phone never asks from the registering device: after a sign-out, a wipe or a reinstall that kept the token, #1090's rule alone refused it with a 403 and that account got no pushes. The app now mints a random secret once per install (`new_push_install_secret`, 32 bytes base64url), keeps it beside Expo's installation id (iOS keychain, after first unlock, this device only; app data on Android), and sends it as `install_secret` with every register. The DS stores only `install_secret_hash` (SHA-256, hex) and, once a row has one, moves the token to another account only for a register presenting the matching secret, compared in constant time. The token string alone, a wrong secret or none moves nothing, so #1090's guarantee is unchanged; a failed attempt leaves the hash as it was. A row with no hash (an older client, or written before `000059`) keeps the device rule and takes its owner's hash on the owner's next register; a register without a secret keeps a stored hash. A malformed secret is a 400 (`devices::is_push_install_secret`).

**Release (#2259).** Signing out deletes this install's row before the session is dropped: the core keeps the token the DS last accepted for the account in its per-account keystore slot `push_token` (`commands::push::PUSH_TOKEN_SLOT`, also in `auth::WIPED_USER_SLOTS`) and `logout` / `wipe_local_data` post `POST /v1/push-tokens/release` `{ token }` (signed or OTP session), which runs `DELETE FROM push_token WHERE token = ? AND user_id = actor` (`devices::apply_release_push_token`). Both columns must match, so a caller can only drop a token its own account holds; the answer is `200` whether or not a row went. The release is bounded to 5 s and never fails the sign-out: offline or refused, it is written to the diagnostics log, and the #2219 install secret still moves the token to the next account. Account deletion drops every token of the account in its teardown. Revoking or logging out a device (`account::purge_device_state`, behind `/v1/devices/revoke` and `/v1/auth/logout`) deletes the tokens bound to that `device_id` in the same transaction, and the fan-out read (`push::push_tokens`) LEFT JOINs `user_device` and skips a token whose bound device is revoked; a row with no binding still counts.

**Two further bounds (#1090).** The token must be shaped like an Expo token (`devices::is_expo_push_token`), so the table cannot be padded with junk that inflates every fan-out; and a user keeps at most `PUSH_TOKENS_PER_USER` (10), oldest evicted first, so a reinstall loop cannot grow one message into an unbounded number of Expo calls.

**Capabilities (#1599, migration `000043`).** `caps` INTEGER NOT NULL DEFAULT 0 CHECK (`caps >= 0`) — a bitmask; bit 0 = `rich`. Written only by the DS from the optional `caps` list on `POST /v1/push-tokens` (`PushTokenBody::caps`, `pollis_api::devices::PUSH_CAP_RICH`), reduced to the known values by `push::PushCaps::from_wire` (unknown values dropped, never refused) and **replaced on every register**, so an install that goes back to an older build goes back to today's payload. Missing = 0 = exactly the pre-#1599 payload. Bit 1 = `dm_request` (#1734, `PUSH_CAP_DM_REQUEST`): the client knows the `dm_request` push kind, so the DS pushes it a new DM request and that request's first message under that kind (`notifications.md` → "DM requests"); without it a token gets exactly the pre-#1734 pushes. No schema change: the CHECK leaves the set of bits open. What `rich` changes, in `push::expo_message` (only when a handle was minted; otherwise the generic push): iOS keeps the generic title/body and adds `mutableContent: true`, so the Notification Service Extension can decrypt and rewrite it; Android gets a data-only `{ to, priority: "high", data: { h } }` — no title, body, `channelId` or `tag` — and the app posts the notification itself (tag = `h`, so #1508 dismissal still matches). `data` is `{ h }` in every variant (`push::tests::every_payload_variant_carries_only_the_handle`).

### push_handle _(migration 000030, #1122)_
- `handle` TEXT PK _(128 bits from the OS CSPRNG, base64url)_
- `user_id` TEXT NOT NULL
- `conversation_id` TEXT NOT NULL
- `kind` TEXT NOT NULL _(`dm` | `channel`)_
- `created_at` TEXT NOT NULL DEFAULT `datetime('now')`
- `dismissed_at` TEXT NULL _(migration 000040, #1508 — set when the user read the conversation on any client)_
- `message_id`, `message_sent_at` TEXT NULL _(migration 000056, #2056 — the envelope the push was for, so a read clears it by position; NULL for a DM request or a handle minted before 000056, which clear by time)_
- INDEX `idx_push_handle_user_conversation` on `(user_id, conversation_id)` _(000040)_

**Read notifications are cleared everywhere (#1508).** When a client's read cursor moves, the core reports the conversation and how many seconds ago it was read to `POST /v1/push/dismiss` (`pollis_api::devices::DismissPushBody`, debounced 2 s in `pollis-core/src/commands/push.rs`). The DS stamps `dismissed_at` on that user's undismissed handles for it that were minted **before** the read (an age, so the clocks never have to agree, rounded up by the client so it can only err old: a message that lands after the read keeps its notification), and sends each of the user's tokens one silent push `{ "d": [handles] }` — no title, no body, `priority: normal`, `contentAvailable` on iOS — coalesced per user over `push::DISMISS_COALESCE` (2 s). The handles are the values the original notifications already carried, so the providers learn only that those notifications were read, never a conversation. Rows are stamped rather than deleted: a phone that missed the silent push asks `POST /v1/push/dismissed` on foreground with the handles in its tray (scoped to the signer; another user's handle is simply absent), and a second read of the same conversation finds nothing outstanding and sends nothing. **What the DS learns:** that this user read this conversation at about this time — what the read-receipt envelope (#892, on by default) already tells it; the encrypted read-cursor blob is untouched. Android new-message pushes also carry `tag: <handle>`, because the system posts a backgrounded app's notification itself and keeps only the tag readable afterwards.

**Why the payload stopped naming the conversation.** It was already content-free — no plaintext, no sender — but it carried `conversationId`, and Expo/APNs/FCM sit **outside the overlay by design**, so every field was disclosed to three third parties on every message. "Which conversation, when" is precisely the signal the metadata-minimisation design sets out to withhold. The DS now mints a handle per notification, puts only that in the payload, and the client trades it at `POST /v1/push/resolve` over its own authenticated channel. `kind` moved into the response with the id — low-entropy, but it still told the provider DM-vs-channel every time.

**Why random rather than an HMAC of the conversation id.** An HMAC is a *stable pseudonym per conversation*: the providers could not name it but could **count** it, and "this handle fires 40 times a day" is most of what the metadata was worth. A fresh handle per notification leaves nothing to count. It also needs no per-user secret and no rotation, and — unlike encrypting the id to each device key — does not couple push routing to the device-cert lifecycle, the churniest subsystem here.

**Granularity is per (message, recipient user), not per device.** All of a user's devices share a handle, so a provider cannot correlate *across* users; correlating one user's own devices reveals nothing the authenticated resolve does not already assume.

**Resolution is scoped and non-committal.** `user_id` is part of the SQL predicate rather than a check afterwards, so a handle belonging to someone else is indistinguishable from one that never existed — a distinct answer would confirm the handle is real, which is the one thing an opaque handle exists to avoid. Deliberately **not single-use**: a background data push resolves it to re-ingest and a later tap resolves the same handle to navigate.

**The honest cost, and its mitigation.** The DS gains a durable record that a notification for conversation X went to user Y. It already knew that while building the payload; this makes it last for `PUSH_HANDLE_TTL_DAYS` (7), which it did not before. That argues for a short TTL and a real sweep — both in `push::sweep_push_handles`, on the same schedule as the other retention sweeps — not for a different design. Rows also go with account deletion and conversation teardown.

**Rollout, and why it took one step rather than two (#1157).** #1122 landed the handle alongside `conversationId` on the usual additive plan — send both, prefer the handle, drop the old field once clients that prefer it are the floor. #1157 then dropped it immediately, because the floor turned out to be vacuous: **mobile has never been distributed** (#712, #340 and #341 are all still open), and mobile is the only push consumer — desktop never registers a token. There is no shipped client reading `conversationId`, so waiting a release would have bought nothing and left the disclosure open for it.

### push_held _(migration 000056, #2056)_
- `user_id`, `conversation_id` TEXT NOT NULL, PK `(user_id, conversation_id)`
- `kind` TEXT NOT NULL _(`dm` | `channel`)_
- `message_id`, `message_sent_at` TEXT NOT NULL _(the newest message held; `(sent_at, id)` order)_
- `created_at` TEXT NOT NULL DEFAULT `datetime('now')` _(when the newest message was held; the time cutoff of an older client's dismiss)_

A message push the DS did not send because the recipient was at an active desktop (`push_hold`). A read of the conversation deletes it; the user going inactive, their active report lapsing, or a DS restart sends one push per row and deletes it. Activity itself is memory only. Purged with the account and the conversation (`teardown.rs`). See `notifications.md` → "Fire and clear rules across devices".

### push_ticket _(migration 000037, #1423)_
- `ticket_id` TEXT PK _(Expo's ticket id, 1-128 chars)_
- `token` TEXT NOT NULL _(the push token the message went to)_
- `created_at` INTEGER NOT NULL _(unix seconds)_
- trigger `push_ticket_bound`: every insert drops rows more than 24 h older than it

**Why.** Expo answers a push with a per-message ticket, and what APNs/FCM made of an accepted message arrives only later as a receipt, fetched by ticket id. `DeviceNotRegistered` after an uninstall or an FCM token rotation, and `InvalidCredentials`, often show up only there. `push::send_batch` reads every ticket (an error class is counted, logged by class only, and `DeviceNotRegistered` deletes the `push_token` row), and keeps each accepted ticket id here; `push::check_push_receipts`, run by the GC sweep, asks Expo for the receipts, handles them the same way, and deletes each answered row. Counts are served on `GET /v1/ops/push`.

**Not who.** The token is already in `push_token`; nothing here says which user or conversation a push was for. Rows go with the token, with account deletion (through the user's tokens, `teardown::purge_user_rows`), and after 24 hours, when Expo would no longer answer anyway.

The payload is now `data: { h }` and nothing else, and `mobile/lib/push/routing.ts` has no `conversationId` branch at all — a payload carrying one is *ignored*, so a rolled-back DS or a malicious push to a stolen token cannot re-enable the disclosure by putting the field back.

### channel_mute _(migration 000038, #1431)_
- `user_id` TEXT NOT NULL, `channel_id` TEXT NOT NULL — PRIMARY KEY `(user_id, channel_id)`
- `muted_at` TEXT NOT NULL DEFAULT `datetime('now')`
- index `idx_channel_mute_channel(channel_id)` — the fan-out reads by channel

**Why it is on the server, in the clear.** Every group-channel message pushes every other member since #1431, and the push fan-out runs on the DS (#987), so a mute only works if the DS can read it before it sends. A row here is per account, so every device of the account sees the same mute. `push::push_recipients` drops a member who muted the channel unless the send's `push_mentions` names them (a direct `@username`); `@all` and chatter stay silent. Unlike `read_cursor_sync` this cannot be ciphertext — the server is what acts on it — and what it reveals (this user muted this channel, and when) is membership-level metadata, not content or reading habits.

**Invalid states.** The row's existence is the mute, so a double mute is one row (PK) and an unmute deletes it. `profile::apply_set_channel_mute` writes a row only for a group channel the caller is a member of (a DM or group id is refused); leaving or being removed from a group drops the member's rows for its channels (`teardown::purge_member_channel_mutes`), an identity reset drops all of them, channel/group teardown drops the channel's rows, and account deletion drops the user's (`teardown::purge_user_rows`). The read (`list_channel_mutes`) also joins on current membership, so a row stranded by an older DS is never served.

### group_alias _(migration 000051, #2003)_
- `group_id` TEXT NOT NULL, `user_id` TEXT NOT NULL — PRIMARY KEY `(group_id, user_id)`
- `display_name` TEXT NULL (1–100 characters), `avatar_url` TEXT NULL — CHECK at least one is set
- `updated_at` TEXT NOT NULL DEFAULT `datetime('now')`
- index `idx_group_alias_user(user_id)` — the owner's list and account deletion
- index `idx_group_alias_avatar_url(avatar_url) WHERE avatar_url IS NOT NULL` _(migration 000060, #2184)_ — the avatar reclaim's "still referenced?" lookup

**What it is.** The name and picture a member shows in one group instead of their main profile. A `NULL` field, or no row, means "use the main profile" for that field; a row with neither is refused by the CHECK, so clearing the last field deletes the row. No backfill. Stored in the clear: every member of the group renders it, as they render `users.preferred_name`.

**Who reads and writes.** `aliases::apply_set_group_alias` writes only the caller's own row, only in a group they are currently in ("apply to all" resolves those groups server-side, in one transaction, overwriting only the given fields); a name passes `is_valid_display_name`, an avatar must be the caller's own content-addressed `avatars/<user>/<sha>.<ext>` key. `list_group_aliases` answers only a CURRENT member, and includes rows of members who have left, so their old messages keep rendering the alias. `list_my_aliases` is the owner's own list. `apply_reset_group_alias` deletes one row for the owner, or for an admin of that group.

**Lifecycle.** A row survives leave and removal (a rejoin restores it). It goes with an owner or admin reset, with the group (`teardown::purge_group`) and with the account or an identity reset (`teardown::purge_user_rows`).

### group_tag / group_tag_member / discord_move_member _(migration 000075, #294)_
- `group_tag(id PK, group_id, name, mentionable 0|1 DEFAULT 1, discord_role_id NULL, created_by, created_at)`; UNIQUE `(group_id, name)`; partial UNIQUE index `idx_group_tag_discord_role(group_id, discord_role_id) WHERE discord_role_id IS NOT NULL`
- `group_tag_member(tag_id, user_id, added_by, added_at)`, PK `(tag_id, user_id)`; index by `user_id`
- `discord_move_member(group_id, discord_user_id, user_id, claimed_at)`, PK `(group_id, discord_user_id)`; index by `user_id`

- `groups.admin_role_mentionable` INTEGER NOT NULL DEFAULT 0, CHECK 0|1 _(migration 000077)_; indexes `idx_group_tag_created_by`, `idx_group_tag_member_added_by` _(000077, for account deletion)_

**What it is.** The group's own roles (#294): a role is a named set of a group's members that its admins manage; it grants nothing (no DS gate reads these tables). The tables kept the feature's first name. The built-in Admin role has no row here: its members are `group_member.role = 'admin'` and its one setting is `groups.admin_role_mentionable` (default 0: only admins may mention `@admin`). `name` is what follows `@`: the CHECK holds it to 1–32 of `a-z0-9_-`, starting and ending with a letter or digit, never `all` / `everyone` / `here`, and 000077's triggers never `admin` / `admins` (the same rule as `pollis_api::roles::is_role_name`). `mentionable = 0`: only the group's admins may mention it (the sender's device decides; the DS cannot read mentions). `discord_role_id`: the Discord role a move made it from, one role per Discord role. `group_tag_member.added_by` is the admin, or `discord` for a row a claim's proof or a live role change made, which only a later role change takes away. `discord_move_member` remembers which member claimed which Discord account in a moving group, so a role change the relay reports (`/v1/relay/member-roles`) reaches the right member; it goes at Finish, Undo, leave/removal and account deletion.

**Invalid states.** `group_tag_member_insert_guard` refuses a row for anyone who is not a current member of the role's group; `group_tag_member_update_guard` refuses re-pointing a row; `group_tag_group_fixed` refuses moving a role to another group; `group_tag_name_not_admin_insert` / `_update` refuse the built-in role's name; `group_member_leaves_tags` (AFTER DELETE ON `group_member`) and `group_tag_delete_members` cascade as a backstop for the explicit deletes in `roles::leave_all_in_group`, `roles::purge_group` and `roles::purge_user`. The read (`roles::list_roles`) also joins `group_member`, so a stranded row is never served. Every query and trigger statement is an index lookup (`tests/group_roles_query_plan.rs`). Tests: `pollis-delivery/tests/group_roles.rs`.

### avatar_release _(migration 000051, #2003)_
- `r2_key` TEXT PRIMARY KEY, `released_at` TEXT NOT NULL DEFAULT `datetime('now')`

Avatar objects (`avatars/<user>/<sha>.<ext>`) a write or a teardown stopped referencing: a replaced or cleared `users.avatar_url`, an alias picture replaced or reset, a group or account torn down. `aliases::reclaim_released_avatars`, kicked on every GC tick and single-flight (`AppState::avatar_reclaim`), takes rows older than `AVATAR_RELEASE_GRACE_SECS` (10 min, so re-choosing a just-dropped picture between upload and save keeps its bytes): a key still named by `users.avatar_url` or `group_alias.avatar_url` (an index lookup on each: partial indexes `idx_users_avatar_url` / `idx_group_alias_avatar_url`, migration `000060`, #2184; plan pinned by `tests/avatar_query_plan.rs`) just loses its row; otherwise the DS deletes the R2 object, then the row. A failed delete keeps the row for the next pass. Only content-addressed avatar keys are ever deleted.

### bot / bot_pairing_request / bot_trigger_claim, `users.kind` _(migration 000052, #1182)_
A bot is a user (`users.kind = 'bot'`, default `'human'`, CHECK, immutable) scoped to one group; its hosts are its `user_device` rows. Full flow: `.codesight/wiki/bots.md`.
- `bot(user_id PK, group_id, created_by NULL-able audit pointer, description ≤ 500, created_at)`; index by group and creator.
- `bot_pairing_request`: a host asking to be a bot's device — `kind` `create` (carries the bot's ML-DSA-44 `account_id_pub`) or `add_host` (names `user_id`/`group_id` from the start); 32-byte `code_lookup` (UNIQUE), `poll_verifier`, `ephemeral_pub`; `status` `pending`→`approved`; `reviewed_by`/`approver_device_id`; `host_approval` and `wrapped_account_key`/`wrapped_by_device_id` for `add_host`; unix `expires_at`; `kem_pub` (migration `000061`, #2314: NULL or 1184 bytes, the add-host's ML-KEM-768 key; the host proposes its own `<ULID>-PQ1-<hash>` request id, which the admin-signed approval then carries); `app` (migration `000062`, #2383: NULL or JSON of at most 73 728 bytes, the App a new bot will run, `PairingApp`, served to the admin on lookup; display data, the approval binds the hash); `platform` (migration `000064`, #2389: NULL or at most 16 characters, the host's `std::env::consts::OS`, kept by the DS only from an allowlist and copied onto the host's `user_device.platform` when it joins, so the bot's page can tell its hosts apart). Table CHECKs make each kind's and status's shape the only one storable.
- `bot_trigger_claim(installation_id, trigger_key) PK`, `device_id`, unix `claimed_at`: the first host to claim a trigger wins. Pruned after 7 days.

**Invalid states (triggers, tested in `pollis-delivery/tests/bot_schema.rs`).** A bot user needs its `bot` row, a non-admin membership in `bot.group_id` and exactly `bot-<id lowercased>@bot.invalid`; a human never has a bot row or a `bot.invalid` address; a bot is never in another group, an admin, a group owner, in a DM, invited, a join requester, or a push-token holder; a group with bots cannot be deleted; a bot's group never changes. **Insert order** `bot` → `group_member` → `users`; **delete order** `users` → `bot` → the rest (`bots::delete_bot_in_tx`), since the `bot` row cannot go while its user exists and its membership cannot go while the `bot` row does. Lapsed requests and old claims go in the GC tick (`bots::sweep_expired`); account deletion and group teardown purge all three.


### bot_app_state, `bot_trigger_claim.state_committed` _(migration 000053, #2004)_
A bot installation's App key-value state, sealed by its hosts (keys derived from the bot's account secret) and shared by all of them. `(installation_id, key_id)` PK; `key_id` 32 bytes (HMAC of the App's key), `sealed` 30–70 000 bytes, `version` ≥ 1, `updated_at` Unix seconds. Triggers refuse: state for a non-bot, a first version other than 1, a version that does not advance by exactly one, and an installation over 1 MiB sealed. `bot_trigger_claim.state_committed` (0/1, never back to 0) marks a claim whose state was written, so a retried job never writes twice. Written only by `/v1/bots/app-state/commit` (`bots::apply_app_state_commit`) under a claim the writing device won; deleted with the bot (`purge_bot_rows_of`).
### bot_block _(migration 000063, #2387)_
`bot_block(kind, value) PK`: Apps and bots Pollis no longer serves, written by the operator only (no endpoint writes it). `kind` `app_hash` (value 64 lowercase hex, CHECK) or `installation` (a bot's user id); optional operator `note`, `created_at`. Read by `bot_policy::{app_hash_blocked, bot_blocked}`; see [Bots](./bots.md#bot-level-rights-at-the-ds-2387-pollis-deliverysrcbot_policyrs). A bot's `installation` row is deleted with the bot (`bot_apps::purge_bot_app_rows_of`); `app_hash` rows stay.

### bot_app_approval, bot_app_report _(migration 000054, #2005)_
`bot_app_approval(installation_id, seq) PK`: an admin's signed App approval, opaque to the DS (`record` base64 ≤ 32 KiB, `kind` `production`/`development`, the `manifest` JSON text its `manifest_hash` names ≤ 64 KiB, the storing admin and device, `created_at`). Triggers refuse: a non-bot installation, a `seq` that is not exactly `MAX(seq) + 1`, any UPDATE, and any DELETE while the bot's `users` row exists (so a DS cannot roll an installation back by deleting rows without dropping a trigger; the runtime's own seq check covers that case). `bot_app_report(installation_id PK)`: the runtime's last report (`state` running/awaiting_approval/refused, `reason` code, `detail`, the artifact's `app_hash`, `manifest`, `source`, `developer_key`, reporting device, `updated_at`), upserted; bots only. Written by `/v1/bots/app/approve` (current admin of the bot's group) and `/v1/bots/app/report` (the bot's own host); both deleted with the bot (`bot_apps::purge_bot_app_rows_of`, from `purge_bot_rows_of`).

### history_transfer / history_transfer_chunk / history_transfer_budget _(migration 000045, #1735)_
The DS's relay for copying message history between two of one account's devices (`docs/history-transfer-design.md`). `history_transfer`: one row per transfer — `user_id`, `src_device_id`, `dst_device_id` (CHECK different), `via` (`link`/`sibling`), `state` (`requested` → `accepted` → `completed`; or `declined`/`cancelled`), the opaque signed `req`/`req_sig` and `acc`/`acc_sig` (CHECK: an acceptance exists exactly from `accepted` on), `acked_through` (trigger: only moves forward), unix-second `created_at`/`updated_at`/`expires_at`. A partial UNIQUE index allows one OPEN transfer per receiving device. `history_transfer_chunk(transfer_id, idx, sealed ≤ 1 MiB)`: triggers refuse a chunk for a transfer that is not accepted, outside the 8-chunk window above the ack, or not contiguous, and refuse any UPDATE (a stored chunk is immutable). Ended rows are kept an hour (chunks deleted at once); the GC tick (`history_transfer::sweep_expired`) deletes everything past `expires_at` (requests 15 min, accepted 24 h after last activity). `history_transfer_budget(user_id, window_start, used)`: the durable per-account request budget (12/hour). All three are purged by account deletion; revocation and logout purge the device's transfers; identity reset purges the account's.

### otp_mailbox _(migration 000048, #1879)_
The per-mailbox sign-in code limits (`pollis-delivery/src/otp.rs`), one row per mailbox that asked for or guessed a code recently. `mailbox` TEXT PK: HMAC-SHA256 (hex) of `scope ‖ 0 ‖ normalize_email(address)` under `MailboxKey`: an HKDF-SHA256 expansion (label `pollis-otp-mailbox-key`) of the DS-only derivation root `POLLIS_PSEUDONYM_KEY` (#2338), or, until that is set, derived from `LIVEKIT_API_SECRET` with a domain label as before. Either way every process of a deployment computes the same row. On a key switch, while `POLLIS_PSEUDONYM_OVERLAP_UNTIL` has not passed, the first request or check for an address moves its live row from the previous key to the current one (`adopt_previous_row`), so a throttle, send budget or lockout in progress carries over and the table never holds an address (a CHECK admits exactly 64 lowercase hex characters). `scope` keeps sign-in, email-change-new and email-change-current apart. Columns: `failed`, `locked_until`, `last_sent_at`, `sends`, `window_start`, `updated_at`, `expires_at` (unix seconds). The codes are not here: their salted hashes stay in DS memory, so a restart only means the user asks for a new code.

**One statement per decision.** `PREPARE_SQL` (may a code go out), `WRONG_GUESS_SQL` (count it, lock at the limit) and `accept_sql!` (a correct code: refused while locked, else the row resets) are each a single `INSERT … ON CONFLICT DO UPDATE … WHERE … RETURNING`, so concurrent requests are serialized by the database. Every statement treats a row past `expires_at` as absent. Sign-in folds its `users` lookup into the accept statement's RETURNING, so a successful `verify-otp` costs the same round trips as a plain account lookup; `request-otp` costs one.

**Bounded.** `expires_at` is when the row stops mattering (last code's expiry, or lockout end); `AFTER INSERT` / `AFTER UPDATE` triggers delete every row past it on each write. No sweep, no timer. Proofs: `otp.rs` unit tests, `tests/otp_state_durability.rs` (limits hold across a fresh `AppState` over the same DB).

### user_groups / user_dms _(migration 000009 — created, then retired #1085)_
**Empty and unreferenced.** Created by migration `000009` as the directory index for the per-conversation-DB split (#261 Phase 2). #261 was dropped (not-planned) and the maintenance + reads were reverted, leaving a frozen backfill of the roster as of the moment the migration ran — never inserted into, never read, only deleted from. That is the worst shape a table can have: it could only drift further from `group_member` / `dm_channel_member`, so anything that started reading it would have served a confidently wrong sidebar while looking authoritative.

Retired by #1085. Migration `000025` emptied them (the frozen snapshot was real membership metadata about real users, and once the DS stopped purging on teardown it would otherwise have lingered), and the DS no longer names them anywhere — the eight DELETE sites in `teardown.rs`, `groups.rs` and `profile.rs` are gone. `pollis-delivery/tests/retired_directory_mirror.rs` fails if any SQL in the crate starts naming them again, keyed on SQL keyword adjacency so prose about the decision does not trip it.

**Dropped by migration `000029` (#1143).** #1085 deliberately left the tables in place, because a rolling deploy still had older DS instances executing the removed DELETEs and pulling the tables out from under them would have failed account and group deletion. Several DS deploys later that no longer holds, so `000029` drops both. That is the second half of the multi-release dance a `DROP` requires: release N stopped naming them, release N+1 removes them — and because no client has ever read or written these tables, no client release floor applied. `the_retired_tables_are_gone_from_the_schema` asserts the DROP actually took effect (with a positive control, so it cannot pass vacuously against an unapplied schema), and the two `EXEMPT_FROM_*_PURGE` entries are gone with the tables.

---

## Deletion and teardown (`pollis-delivery/src/teardown.rs`)

**Nothing in the DS may rely on `ON DELETE CASCADE`.** Production Turso runs with
`foreign_keys=OFF`, so every `REFERENCES ... ON DELETE CASCADE` in the baseline is
inert on every deployment. This was a live data-retention bug until 2026-08:
`delete_account` ran `DELETE FROM users` and `delete_group` ran `DELETE FROM
groups`, each trusting a cascade that never fired, so the device roster, DM
membership, invites, blocks, preferences, recovery blob, security events, push
tokens, directory-index rows and a deleted group's whole channel + message
history all survived.

Teardown is now enumerated in one module:

| Function | Scope |
|---|---|
| `purge_user_rows(conn, user_id)` | every main-DB table naming a user (caller deletes the `users` row last) |
| `purge_conversation_rows(conn, conversation_id)` | envelopes + the reactions / attachment refs hanging off them + cursors |
| `purge_group(conn, group_id)` | each channel's history, then the group's own rows; returns the dead conversation ids |
| `purge_dm_channel(conn, dm_id)` | a DM with no members left |
| `purge_user_log_rows` / `purge_device_log_rows` / `purge_conversation_log` | the commit-log DB (`mls_commit_since`, `mls_group_info`, `mls_welcome`, `mls_commit_log`) |
| `record_account_log_purge` / `finish_account_log_purge` / `drain_account_log_purges` | the commit-log half an identity reset or account deletion still owes, in `account_log_purge` (migration 000049) |

Rules that matter:

- **Main-DB teardown is one transaction.** The commit-log DB is a separate Turso
  and cannot join it, so its purges run **after** the main commit — deliberately
  in that order, so a rolled-back teardown can never have already destroyed a
  still-live conversation's MLS state. Leftover rows for a dead conversation are
  recoverable; deleted state for a living one is not.
- **Identity reset and account deletion record their commit-log half in their
  own transaction** (`account_log_purge`, #1883). A retry cannot redo it: a
  deleted account's devices can no longer sign, and a rerun reset finds the
  conversations the first one tore down already gone. The handler runs the
  half right after the commit and deletes the record. If that fails, a reset
  request fails (its rerun runs the record again); a deletion request still
  succeeds, since the account is gone and the work is owed durably. Any record
  left is run by the next account deletion or the next DS start
  (`spawn_account_log_purge_drain`, one drain at a time per process via
  `util::SingleFlight`). No timer. The reset's own Welcome delete is not
  recorded: its request deletes the account's Welcomes each time it runs.
- **Two tables are exempt, with reasons carried in code**
  (`EXEMPT_FROM_USER_PURGE`): `account_key_log` (published, client-verified,
  append-only) and `mls_commit_log` for a *surviving* conversation (deleting a
  departed member's commits gaps the epoch chain for everyone still in it — the
  baseline's `sender_id ... ON DELETE CASCADE` would do exactly that if FKs were
  ever switched on). Those commit rows stay but stop naming the account:
  `scrub_commit_log` blanks `sender_id`, drops the account and its devices from
  `added_user_id` / `added_device_ids`, and blanks `mls_group_info.updated_by_device_id`.
  It runs on the log DB after the main transaction, and `purge_legacy_log_copies` does the same to the main DB's pre-#420 copies of those tables where they still exist. `mls_welcome.submitted_by` naming the account is nulled. `conversation` is append-only by its own design (#880).
- **Adding a table with a `user_id` means adding it to the teardown.**
  `pollis-delivery/tests/teardown.rs` reads the live schema and fails if a table
  naming a user or a conversation is in neither the purge list nor an exemption
  list. It found `mls_commit_since` on its first run — a table nothing had ever
  deleted from.
- **Every delete is scoped to the id being torn down**, and the suite pins that
  deleting one account/group changes not one row of another (the #878 defect
  class).

---

## Local Database (SQLite, per-user, encrypted on every platform)

Source: `pollis-core/src/db/local_schema.sql`

File path: `pollis_{user_id}.db`, SQLCipher-encrypted at rest on every platform. The key is 32 random bytes held only in the device keystore, sealed under the PIN (`db_key_wrapped_{uid}`, see `pin-design.md`). Columns below that hold decrypted data (`message.content`, `pin_key_cache`, `file_key_cache`, vault entries) are readable only by the unlocked app — on disk the whole file is ciphertext, so a copy taken while the app is closed or locked reveals nothing.

**Windows links SQLCipher differently (#992).** SQLCipher's OpenSSL cannot be linked next to the BoringSSL that `libwebrtc-sys` puts in the same image under MSVC (1,253 duplicate symbols), so Windows takes `rusqlite`'s plain `sqlcipher` (linked) feature and gets the library from the `pollis-sqlcipher` workspace crate: the stock SQLCipher amalgamation compiled with `-DSQLCIPHER_CRYPTO_LIBTOMCRYPT`, whose ~20 crypto primitives are implemented over the RustCrypto crates already in the graph. No OpenSSL enters the Windows image at all. The ciphertext is identical to every other platform's — AES-256-CBC pages, HMAC-SHA512, SQLCipher 4 defaults.

Before #992 Windows wrote this file **in the clear**: a second sqlite3 amalgamation from `libsql` had been winning the `sqlite3_*` symbols on every shipped Windows build until #988 removed it, so `PRAGMA key` was a silently-ignored unknown pragma. `LocalDb::open_at` therefore checks every existing file for the unencrypted `SQLite format 3\0` header and, on a hit, overwrites the file and its `-wal`/`-shm`/`-journal` sidecars and recreates the database empty — never opening it, never falling back to plaintext.

Full reasoning: the rusqlite note in `pollis-core/Cargo.toml` and `docs/security-whitepaper.md` §7.0. Pinned by `sqlcipher_is_the_sqlite_we_actually_linked` (now with no `cfg` exception on any platform), `the_local_database_file_is_encrypted_at_rest`, `a_plaintext_database_is_destroyed_not_opened` and `the_crypto_provider_is_the_one_this_platform_documents` (#998) in `pollis-core/src/db/local.rs`. All four run on Linux in `mls-tests.yml`, natively on `windows-latest` in `.github/workflows/windows-link.yml`, and — since #998 — natively on `macos-latest` in `mls-tests.yml`'s `macos-at-rest` job, which is the first macOS runner in this repo to execute a test at all.

### kv
- `key` TEXT PK
- `value` TEXT NOT NULL
- `offline_directory_v1` _(#2469)_: the last successful directory listing (`/v1/directory/bootstrap`'s groups, with their channels and categories, and accepted DMs) as one JSON value with the user id it belongs to, replaced whole by the next one (`commands::offline`). Served only when the DS cannot be reached, so the conversation list still shows offline. Groups, channels and DMs stay remote-only: this is a read-only copy of the last answer, never queried or edited on its own, so it cannot become a second source of truth.

### identity_key
- `id` INTEGER PK CHECK (id = 1) _(single row)_
- `public_key` BLOB NOT NULL
- `created_at` TEXT NOT NULL DEFAULT now

### message
- `id` TEXT PK
- `conversation_id` TEXT NOT NULL
- `sender_id` TEXT NOT NULL
- `ciphertext` BLOB NOT NULL
- `content` TEXT _(decrypted message text — inside the encrypted file, never readable at rest; NULL if decryption failed)_
- `reply_to_id` TEXT
- `sent_at` TEXT NOT NULL
- `received_at` TEXT NOT NULL DEFAULT now
- `delivered` INTEGER NOT NULL DEFAULT 0
- `edited_at` TEXT
- `deleted_at` TEXT
- `thread_id` TEXT _(thread root, #825)_
- `undecryptable` TEXT _(#1312: set only on a **placeholder** row — `stranded` / `failed` / `lineage`; CHECK forces `content IS NULL`)_
- `send_state` TEXT _(#1335, the durable outbox: NULL for every delivered or received row; `pending` = this device's own message stored before any network work and not yet confirmed by the DS; `failed` = its last delivery attempt failed and a later one may not; `rejected` = refused in a way no retry fixes (the drain stops retrying it). CHECK admits only those three, and only on a real message with content — never a placeholder. Added to existing DBs by `add_missing_columns`; partial index `idx_message_send_state` serves the drain's scan. Retention eviction never removes an unsent row)_
- `delete_hash` TEXT _(#2590: the deletion capability's hash (#1086), what the DS stores, written when an outgoing row is queued so a background send without the account key can carry it. The hash only, never the capability. NULL on received rows and on rows queued before it. Added through `ADDITIVE_COLUMNS`)_

- `link_preview` TEXT _(#1987: the sender-built preview of the first link, `link_preview::wire::LinkPreview` JSON, written only once `wire::decode` / `from_stored` accepted it against this row's text, and re-checked on every read. Trigger `message_link_preview_follows_content` clears it whenever `content` goes NULL, so no delete path can leave one behind. Not carried by history transfer, not indexed by search. Added through `ADDITIVE_COLUMNS`)_
- `forward_origin` TEXT _(#1180: a forwarded message's origin, `pollis_app_manifest::MessageOrigin` JSON (who wrote it on Discord, when, the Discord message id and the one it replied to), from the `0xFA` trailer or, on the sending bot's own outbox row, from `send_message_with_origin`. Written only once `MessageOrigin::from_json` accepted it, re-validated on every read into `ChannelMessage.origin` / `SearchResult.origin`. Not `origin`, which marks a transferred row. Kept across edits (an edit never writes it); trigger `message_forward_origin_follows_content` clears it when `content` goes NULL. Not carried by history transfer. Added through `ADDITIVE_COLUMNS`)_
- `origin_source_id` TEXT _(#1180: that origin's `message_id` (the Discord message id). Ingest links a forwarded reply whose envelope has no `reply_to_id` to the same sender's row in the conversation with `origin_source_id = origin.reply_to`; `messages::find_forwarded_message` (the bot runtime's `edit-forwarded` / `delete-forwarded`) looks it up on the bot's own store, skipping deleted rows. Index `idx_message_origin_source`. Added through `ADDITIVE_COLUMNS`)_

A placeholder stands in for a message this device was entitled to read and
never decrypted: the ingest writes it when its cursor moves past such an
envelope, so the loss shows in the conversation instead of vanishing. See
[MLS → Lost messages are visible](mls.md#lost-messages-are-visible-1312).

**Indexes on `message`** (`CREATE INDEX IF NOT EXISTS`, so existing DBs gain them without a `LOCAL_SCHEMA_VERSION` bump; the first two are not in the replayed schema, see below):

- `idx_message_conversation_order_v2 (conversation_id, sent_at, id, sender_id, deleted_at, origin_source_id)` _(#2171, #2429)_ — the conversation index. Its order is the message list's (`sent_at DESC, id DESC` read backwards), and it carries `sender_id`, `deleted_at` and `origin_source_id` (unread counts skip a message from another platform, #2429), so these read only the index: `unread_counts` (a loose index scan over the conversations, then one ranged `COUNT(*)` per conversation from its read cursor, with- and without-cursor as separate `CASE` arms so no `OR` defeats the range), the newest message per conversation (`read_last_messages`: one `prepare_cached` `LIMIT 1` per id under one lock), page reads with no sort step, and `mark_conversation_read`'s newest-from-others lookup. It **replaces** `idx_message_conversation (conversation_id, sent_at)` and #2171's `idx_message_conversation_order` (the same without `origin_source_id`), both dropped once the replacements exist (`RETIRED_MESSAGE_INDEXES`): every SQLCipher table lookup is a page decrypt, and the old index made the unread count read every row of the table (~0.6 s desktop / ~2 s Android emulator at 100k messages, on every new message). Nothing names either index (`INDEXED BY`), so an older build opening the same file simply recreates the old one beside it (one rebuild) and reads the same results; the next upgrade drops it again.
- `idx_message_conversation_thread (conversation_id, thread_id, sent_at, deleted_at) WHERE thread_id IS NOT NULL` _(#2172)_ — thread replies only (about one row in twenty) with every column `list_thread_summaries` reads, so a channel open counts replies without touching the rest of the channel.
- `idx_message_origin_source (conversation_id, origin_source_id) WHERE origin_source_id IS NOT NULL` _(#1180)_ — forwarded messages only, for reply linking on ingest and the bot's forwarded edits and deletes. Built with the two above (`MESSAGE_INDEXES`); lookups are correct without it.
- `idx_message_thread (thread_id, sent_at)` — one thread's replies. `idx_message_received_at` — retention eviction. `idx_message_send_state` / `idx_message_unsent_line` (partial, unsent rows) — the outbox.

**How the #2171/#2172 indexes are built** (`db::local::MESSAGE_INDEXES`, `upgrade_message_indexes`). A build holds SQLite's write lock for its whole run (0.53 s on desktop at 100k messages, +12 MB; seconds on a phone), and a notification extension that hits `SQLITE_BUSY` past its 5 s busy timeout mid-decrypt, or an `mls_kv` write during `merge_staged_commit`, could lose a message. So:

1. **Only the app's own open builds them** (`LocalDb::open_at`, reached from `load_user_db_with_key` on `unlock` / `set_pin`). They are not in `local_schema.sql`, which `open_existing_for_user_in` replays, so the notification and share extensions and the resume reopen (`bridge.rs`) never build an index. (The one piece of DDL a headless open does run is the owed-receipt table, best-effort and one page; see `receipt_owed` below for why it is the exception.)
2. **Under the cross-process state lock**: the build joins the `AppState`'s `SharedStateLock` (the lock every MLS section holds, `notify/lock.rs`) with `try_acquire_now`, so it never overlaps a headless fetch or an MLS section.
3. **Best-effort, never blocking**: the lock is tried once, never waited for. If another process holds it, or a CREATE fails (disk full, busy), it is logged and skipped, the old `idx_message_conversation` stays, and the next open tries again. An unlock is never refused or delayed for it. Correctness never depends on any of these indexes, only speed.
4. **Create first, drop last**: each CREATE is its own statement and the DROP of the old index runs only after both succeeded, so a kill at any point leaves the old index (or the new ones) in place.

Once built, later opens see the set is current and take no lock. The retired index is not in the replayed schema either, so a headless open never recreates it. The unlock busy state (desktop `PinEntryScreen` / `PinCreateScreen`, mobile `pin.tsx`'s loader) spans the whole `unlock` / `set_pin` call, so it covers the build.

Pinned by `db::local::message_index_tests` (fresh open builds them; a headless open on a pre-upgrade DB builds nothing; a headless `StateLock` holder makes the open skip the build and still succeed, and during the build the lock is held; a CREATE forced to fail keeps the old index and the open succeeds; a kill between the CREATEs and the DROP is finished by the next open) and `messages::tests::index_equivalence` (old-vs-new results on a seeded DB with no-cursor, own-only, deleted, tied `sent_at`, missing-cursor-row, all-deleted-thread and empty cases, under every index set a device can hold: pre-upgrade, mid-upgrade, upgraded, downgraded; `EXPLAIN QUERY PLAN` asserting covering index ranges and no table scan).

### receipt_owed (DM receipts not yet sent)
The DM receipts this device owes (`messages::RECEIPT_OWED_DDL`), one row per `(conversation_id, kind, message_id)` (the PK, `WITHOUT ROWID`), cleared only once the envelope carrying it landed (`receipts::drain_owed`; `mls.md` → "Receipts are owed until sent").
- `kind` TEXT NOT NULL CHECK IN (`delivered`, `read`)
- `at` TEXT NOT NULL — the time the receipt states: when the message was stored (delivered), or the reader's own time (read, #2140). Never the time a later drain sealed it, so a receipt sent after a locked stretch still says when the device had the message (a delivered frame carries the latest store time among its ids; the user-requested export lists and orders receipts by this time)
- A delivered row is written in the per-envelope savepoint that stores its message; a read row by `mark_messages_read`. Neither while the opt-out (`send_read_receipts`) is off.
- Cleared per frame: a frame that landed, or that the DS refused in a way no retry fixes (400/403/404/410/422), clears only its own rows; the rest stay owed. Everything a conversation owes is cleared only when no receipt may go there at all: the opt-out, not a member, not a DM.
- **Created on every open** (`receipts::ensure_receipt_owed`, the one definition `RECEIPT_OWED_DDL`): strictly by the app's (`LocalDb::open_at`), best-effort by the headless opens (`open_existing_for_user_in`: notification and share extensions, the resume reopen), and by the store itself (`owe_delivered_on`) if neither could. The headless opens are **the one exception** to "DDL only on the app's open" (the #2171/#2172 indexes below): a message a push fetch stores must owe its receipt, and a pre-upgrade file the app has not opened yet would otherwise drop it. Unlike an index build it is one page, once per file, and nothing once the table exists. It runs under the caller's state lock (`SharedStateLock::try_acquire_now`; a headless fetch already holds it) with a 250 ms busy timeout (the open's own 5 s is restored after), and never fails or delays the open: busy or refused, it is logged, the store's own savepoint (which already holds the write lock) creates it, and the next open retries. The unreleased first shape (#2200: `read_at`, read rows only) is rebuilt in place, keeping every row. Additive: an older build never reads it. Pinned by `receipts::tests` (shape, owed once at the store time, opt-out, bounded frames, per-frame clearing, a refused frame costs only itself, the store creating a missing table, the first-shape rebuild, a request folded into a failing drain still runs) and `db::local::receipt_owed_open_tests` (headless opens create it under either lock policy, never wait for another process's lock, a busy file neither fails nor stalls the open).

### outbox_attachment (#1335)
- `message_id` TEXT NOT NULL — the message these bytes belong to (no foreign key: the bytes are written BEFORE the row, which is the commit point)
- `position` INTEGER NOT NULL CHECK ≥ 0 — PK is (`message_id`, `position`)
- `filename`, `content_type` TEXT NOT NULL
- `data` BLOB NOT NULL — the attachment's plaintext bytes
- `blurhash` TEXT, `width` / `height` INTEGER — a video's poster blurhash and size, from the client's frame (#1837) or the renderer; the upload's own values win
- `poster` TEXT — a video's bounded poster JPEG, base64 (#1837), written into both envelopes as `pv`. Added through `ADDITIVE_COLUMNS`, so a row queued by an older build has none ([media-server.md → Video posters](media-server.md#video-posters-1837))
- `sensitive` INTEGER NOT NULL DEFAULT 0 CHECK IN (0, 1) — marked sensitive in the composer (#1568); written into both envelopes as `sens: true`. Added through `ADDITIVE_COLUMNS`, so a row queued by an older build reads as not sensitive
- `link_preview` INTEGER NOT NULL DEFAULT 0 CHECK IN (0, 1) — 1 for a link-preview thumbnail (#1987), at position `i32::MAX`, one per message. Uploaded in the same `finish_uploads` pass and with the same failure handling as attachments, but its reference goes into the `0xF9` trailer, never `_att`, so it is in no gallery, search result or export. For an edit (#1555 outbox) the row is keyed by the delivered target's id, which holds no other outbox bytes. Added through `ADDITIVE_COLUMNS`

Attachment bytes an unsent message (or a queued Vault save, #2100) still has to upload, each
written before the message row and before any network work (#2100: a zero-filled blob of the
file's size, filled 1 MiB at a time with incremental blob I/O, and read back 4 MiB at a time by
the streamed upload, so no file is ever whole in memory), so a kill
mid-upload loses nothing; bytes whose row never landed are swept when the
database opens. Plaintext only inside this SQLCipher database (under the
session's `db_key`) — never a file on disk (#1000). At most
`MAX_OUTBOX_BYTES_PER_MESSAGE` per message. Deleted once uploaded (in the same
transaction that swaps the row's provisional `_att` content for the finished
envelope) and with the message on a discard; kept, like the rest of the outbox,
across a keep-data sign-out.

### outbox_edit (#1555)
- `target_message_id` TEXT PK — the edited message (one pending edit per message; a newer edit replaces an unconfirmed older one)
- `envelope_id` TEXT NOT NULL UNIQUE — the edit envelope's id, kept across every attempt at the same text (a new text gets a new id)
- `conversation_id`, `sender_id`, `content` TEXT NOT NULL — where, whose, and the edited text
- `send_state` TEXT NOT NULL DEFAULT `pending` CHECK IN (`pending`, `failed`, `rejected`) — as `message.send_state`; the drain retries pending and failed
- `created_at` TEXT NOT NULL DEFAULT now — drain order, and the `edited_at` reads show
- `link_preview` TEXT — the edit's link preview (#1987), `LinkPreview` JSON; NULL = the edited message has none. Its thumbnail waits in `outbox_attachment` (flagged) until `post_edit` uploads it; on confirm the row takes this preview, and the thumbnail it replaced is released at the DS (`/v1/attachments/release`). Added through `ADDITIVE_COLUMNS`

The edit outbox. `edit_message` stores the edit here before any network work and
leaves the `message` row alone; only once the DS holds the envelope does one
transaction write the text to the row and delete this entry (conditional on the
envelope id, so a late confirmation of a superseded edit changes nothing). Until
then every `ChannelMessage` read shows the pending text over the row, with
`edit_state`. Kept across a keep-data sign-out like the rest of the outbox.

### known_envelope (#1312)
- `id` TEXT PK — an envelope id
- `kind` TEXT NOT NULL CHECK IN (`own`, `opened`)
- `recorded_at` TEXT NOT NULL DEFAULT now

Envelopes this device already accounted for that leave no `message` row: ones it
**posted** (sealed sender hides the author, and MLS cannot decrypt a message for
the leaf that sealed it) and control frames or edits it already **opened** (an
MLS message cannot be decrypted twice, and an envelope can be fetched again).
Without it each would read as a loss. Pruned after 400 days, past the DS's
longest envelope retention.

The `message` table is bounded by a **device-local retention window** (#150). It
is not unbounded history — old rows are evicted to cap disk use on this device.
See [Local message retention](#local-message-retention) below.

### pending_message_change (#1735)
An edit, self-redaction or admin tombstone ingest received while its target was ABSENT or a loss PLACEHOLDER (`envelope_id` PK, `target_id`, `conversation_id`, `kind` edit/redact/tombstone, `actor_id` — NULL only for a tombstone, `content` — only for an edit, `seq`, `recorded_at`). `messages::pending_change::apply` runs on every path that creates or heals a real row (ingest's insert/heal, transfer import) in the same transaction: a tombstone, or a redaction by the row's author, deletes; else the latest edit by the author applies; then the changes for that target are deleted. Never recorded for a real target (ingest's author check stays as it was). Bounded: plausible ULID targets only, 5000 per conversation, 400 days, the retention window.

### history_transfer_local / history_transfer_outgoing (#1735)
`history_transfer_local`: this device's side of a transfer (`role` src/dst, `peer_device_id`, `state` awaiting_approval/transferring/paused/completed/declined/cancelled/expired/failed, `kem_sk` (receiver only, until the key is derived), `transfer_key` (32 bytes while open), `req`/`acc`, the source's `plan` and row `cursor`, `next_index` (trigger: forward only), `prev_hash`, `final_index`, progress counters, `estimated_total`, `local_deferred` (receiver: member conversations with no local group when it asked — reported as deferred), `updated_at` (ms, strictly increasing)). CHECKs: an ended transfer holds no key; a source never holds `kem_sk`; one open receiving transfer (partial UNIQUE). Ended rows stay 30 days and double as the "already handled" record that refuses a replayed request. `history_transfer_outgoing(transfer_id, idx, sealed)`: the source's sealed chunks from sealing (same transaction that advances `next_index`) until acknowledged. `message.origin` (`'transfer'` or NULL, additive column) marks copied rows; notifications never preview them. `kv.enrollment_approver_device_id` names the device that approved this one's enrollment.

### dm_conversation
- `id` TEXT PK
- `peer_user_id` TEXT NOT NULL UNIQUE
- `created_at` TEXT NOT NULL DEFAULT now

### preferences
- `preferences` TEXT NOT NULL DEFAULT '{}' _(single row, local mirror of remote)_
- `updated_at` TEXT NOT NULL DEFAULT now

### directory_lookup_budget _(#1089)_

`(user_id, day)` → `lookups`. One small row per active user per UTC day, charged
by `directory::charge_identifier_lookup` every time `/v1/directory/users`
resolves an `identifier` (a username **or an email**) to an account.

The endpoint is otherwise an email→identity oracle for any account holder: feed
it addresses and it answers which have Pollis accounts and under what name. The
per-IP middleware tier sheds floods but an attacker rotates IPs, so the bound
that binds is keyed on the authenticated user and read from the database —
restart-proof and shared across container instances, the same reasoning
`groups::apply_redeem_invite_link` writes down for redemption. Cap is
`IDENTIFIER_LOOKUPS_PER_DAY` (50): a handful for a human, years of work for a
mailing list.

Charged **before** the decision, so a refused attempt still costs — otherwise
the cap resets on every 429. Bulk hydration by `user_ids` is NOT charged: those
ids are already known to the caller and a cold launch legitimately issues many.
Records no identifier and no result, deliberately — bounding the oracle must not
build a log of who looked up whom. Purged on account deletion
(`teardown::purge_user_rows`).

### read_cursor _(#844)_
- `conversation_id` TEXT PK
- `last_read_at` TEXT NOT NULL
- `last_read_message_id` TEXT NOT NULL
- `updated_at` TEXT NOT NULL DEFAULT now

Where the human has read up to, per conversation. Unread counts are DERIVED from
it against the local `message` table rather than stored as a number — a count
records *how many* without recording *which*, so it cannot be reconciled against
the rows on disk nor merged with another device's idea of the same number. The
position is a pair because `sent_at` alone is sender-supplied and can tie; it is
compared as a row value so it matches the `ORDER BY sent_at DESC, id DESC` the
message list itself uses. The cursor only ever moves FORWARD
(`advance_read_cursor`), which is what makes the cross-device merge a `max()`
with no locking and no conflict resolution. Synced to the other devices as
ciphertext — see [`read_cursor_sync`](#read_cursor_sync-migration-000018-844).

### ui_state
- `key` TEXT PK
- `value` TEXT NOT NULL
- `updated_at` TEXT NOT NULL DEFAULT now

### contact_verification _(account-key TOFU pins)_
- `peer_user_id` TEXT PK
- `account_id_pub` BLOB NOT NULL _(first key ever seen for this peer)_
- `identity_version` INTEGER NOT NULL
- `verified` INTEGER NOT NULL DEFAULT 0 _(1 once the user confirms the safety number)_
- `first_seen_at`, `updated_at` TEXT NOT NULL DEFAULT now
- **Why it is local.** This is the pin that makes a malicious Turso write to `users.account_id_pub` *detectable*. Storing it remotely would let the same attacker rewrite the evidence. Written by `batch_check_and_pin_account_keys` (`commands/safety.rs`) on every group reconcile and DM ingest; a mismatch clears `verified`, and the `contact_verification_key_change` trigger records a `key_change_notice` row (#1605; see safety.md).
- The pin is per **user**, not per conversation, so verifying a peer once shields them everywhere they appear.
- `verified` is derived from `verification_record` once a record exists (#2482): 1 only while the record says verified AND names this pin's key.

### verification_record _(the account's verification decisions, #2482)_
- `peer_user_id` TEXT PK
- `key_fp` TEXT NOT NULL _(lowercase hex SHA-256 of the account key the decision is about; CHECK length 64)_
- `verified` INTEGER NOT NULL _(0/1)_
- `decided_at` TEXT NOT NULL _(UTC ISO 8601 with milliseconds; ordered as text)_
- The human's decision about one key, synced between the account's devices through `verification_sync` (`commands/verification_sync.rs`). The later `decided_at` wins; a tie goes to "not verified". Never deleted, so a decision keeps beating an older one from another device. See safety.md → "Across your own devices".

### mls_generation _(suite-migration lineage, #454 P4)_
- `conversation_id` TEXT PK
- `generation` INTEGER NOT NULL
- `updated_at` TEXT NOT NULL DEFAULT now
- Which suite *generation* of a conversation's MLS group this device is on. MLS binds the ciphersuite into the group, so moving a live conversation to a new suite means a **successor group** restarting at epoch 0 — a second lineage. `GroupId` is the conversation id verbatim at generation 0 and `"{conversation_id}#g{generation}"` after.

### mls_self_update _(PCS sweep bookkeeping, #666)_
- `conversation_id` TEXT PK
- `last_epoch` INTEGER NOT NULL
- `last_at` TEXT NOT NULL
- When this device last rotated its own leaf in this conversation, so the launch-driven sweep can honour `SELF_UPDATE_INTERVAL` (7 days + per-conversation jitter) without a background timer.

### pin_key_cache _(#99)_
- `conversation_id` TEXT PK _(MLS conversation id)_
- `kpin` BLOB NOT NULL _(the 32-byte pin master key, plaintext — this DB is the same trust domain as the MLS state itself)_
- `wrapped_generation` / `wrapped_epoch` INTEGER _(the newest pair this device published a wrap at — the no-network staleness check)_
- `updated_at` TEXT

Load-bearing, not a convenience: `max_past_epochs = 0` destroys the previous
exporter at merge, so a device that lost `Kpin` cannot recover it from a stale
server wrap — only from this row or a peer's fresh re-wrap.

### file_key_cache _(#1382)_
- `conversation_id` TEXT PK _(MLS conversation id)_
- `keyring` BLOB NOT NULL _(the unwrapped file key ring, 48-byte entries: key ‖ BE generation ‖ BE epoch; entry `i` is key version `i + 1`)_
- `wrapped_generation` / `wrapped_epoch` INTEGER _(the newest pair this device published or adopted a wrap at)_
- `rotation_owed_generation` / `rotation_owed_epoch` INTEGER NULL _(set by the device that committed a member removal; cleared only once the ring holds a key added at or after that pair — survives a crash between the commit and the rotation)_
- `updated_at` TEXT

The local half of [file_keystate](#file_keystate). Load-bearing for the same
reason as `pin_key_cache`: `max_past_epochs = 0` destroys the previous exporter
at merge, so a device that lost its ring cannot reopen an old server wrap — only
this row or a peer's fresh re-wrap restores it. Only a ring that came from a DS-
accepted write or from unwrapping the DS's row is ever cached.

### file_kek_history _(#1382)_
- `mls_group_id` TEXT _(openmls group id: the conversation id, plus `#g<n>` on a migrated generation)_
- `epoch` INTEGER
- `kek` BLOB NOT NULL, `CHECK (length(kek) = 32)` _(that epoch's `export_secret("pollis-file-kek")`)_
- PK `(mls_group_id, epoch)`; the newest 64 epochs per lineage are kept

The file KEK of every epoch this device has LEFT, written right before each
merge (`file_keys::keep_epoch_kek`; `every_merge_site_keeps_the_file_kek` pins
every merge site) and before a lineage is deleted. Lets a device that had not
adopted the ring yet open a wrap at any epoch it was a member at, instead of
only while sitting at exactly that epoch — without it, one commit of its own
before a key holder re-wrapped locked it out until that holder came online.
Opens only wraps of keys the device was entitled to at that epoch.

### vault_outbox _(local, #2100)_
- `id` TEXT PK _(the entry's id from the first attempt)_, `content` TEXT NOT NULL _(caption-only envelope until the files are uploaded, then the final one)_, `created_at` TEXT NOT NULL, `send_state` TEXT NOT NULL CHECK IN (`pending`, `failed`, `rejected`)

The Vault's durable queue: a save waits here, its files in `outbox_attachment` under the same
id, until the DS holds the entry and `vault_entry_cache` has it; then the row goes. Drained with
the message outbox. See [share.md](share.md#the-vaults-durable-queue-commandsmessagesvault_queuers).

### outbox_claim _(local, #2100)_
- `key` TEXT PK _(a message or Vault save id, a conversation's send line, an edit)_, `holder` TEXT NOT NULL _(a per-process id)_, `until_ms` INTEGER NOT NULL _(wall-clock lease end)_

Which process is working on an outbox key. The app and the iOS share extension open the same
database, and `OutboxLock`'s in-process mutex cannot keep them off the same row, so it also takes
this lease: renewed every 10 s while held, released when done and whenever the process closes the
database for a suspension, run out after 30 s otherwise. A holder id is `<role>:<id>` (`app` or
`share`); one process of each role runs at a time, so opening the database clears the claims a
killed process of the same role left, and a relaunch never waits out a dead lease. A drain that
passed by held rows looks once more after the lease could have run out. The drain passes by a key another process holds; a store holds its id's
claim from the first byte to the row, so the orphan sweep at open leaves its bytes. Not a file
lock: nothing is held across an iOS suspension. The extension releases its claims as it parks.

### vault_entry_cache _(local cache, #107)_
- `id` TEXT PK, `content` TEXT NOT NULL _(decrypted entry body — same shape as `message.content`)_, `pinned` INTEGER, `created_at` / `updated_at` TEXT

The decrypted mirror of the remote `vault_message` rows, replaced wholesale by
each sync (the remote is the source of truth) — which is also what lets the
vault render offline. Deliberately NOT named `vault_message`: local and remote
table names stay disjoint so the `no_client_side_remote_writes` guard can tell
the two apart by name alone.

### video_poster_cache _(local cache, #1894)_
- `content_hash` TEXT PK _(the attachment's `_att` `hash`)_, `jpeg` TEXT _(base64, ≤ 16384 chars = `POSTER_MAX_JPEG_BYTES`, or NULL)_, `blurhash` TEXT NOT NULL, `width` / `height` INTEGER NOT NULL CHECK > 0, `created_at` TEXT

The poster this device decoded for a video whose sender sent no `pv` (a build
older than #1837), bounded by `poster::from_frame_b64`, so later renders read it
instead of fetching and decoding the video again. Never written for a video that
has `pv`, never sent anywhere; goes with the database on a wipe or reset.

### user_cache
- `id` TEXT PK
- `username` TEXT NOT NULL
- `updated_at` TEXT NOT NULL DEFAULT now
- `preferred_name` TEXT _(#2085, additive column)_ — the display name, so message rows carry it beside the handle (`ChannelMessage.sender_display_name`, search hits, pins). Filled from the same `/v1/directory/users` batch as the handle; a blank one is stored as none.
- Username lookup cache so the UI can render a sender without a remote round trip. Not authoritative — `users` in Turso is.
- **Never the last word on a name (#2084).** `commands::user_cache` is the only code that reads or writes it. A row is trusted for `FRESH_SECS` (10 min); a stale or missing row is re-read in the ONE `POST /v1/directory/users` batch a page / search / push already makes, and the old name answers only when that read fails (offline). Every row is marked stale when the database opens (launch, unlock, a mobile resume), and every `get_user_profile(s)` read refreshes the rows it returns. Before #2084 a hit was final: only the renaming device ever updated its own row, so every other device, the user's own included, labelled old and new messages with the old handle forever, across restarts.


### group_alias_cache _(#2003)_
`(group_id, user_id)` PK → `display_name`. The alias names this device last read for each group (`commands::groups::aliases`), replaced whole on every read of the group's aliases, so a push for a group message names the sender as the group shows them (`notify::fetch::alias_names`, which also refreshes it within the fetch's deadline). Best-effort like `user_cache`: a miss renders the username.
### conversation_cache _(#850)_
- `id` TEXT PK — a channel id or a DM conversation id
- `kind` TEXT NOT NULL CHECK (`channel` | `dm`)
- `name` TEXT — the channel name, or the peer's username for a DM
- `group_id` TEXT / `group_name` TEXT — channels only
- `updated_at` TEXT NOT NULL DEFAULT now
- What a conversation id MEANS, locally. Channel and group names are remote-only
  and there is no embedded replica, so without this a search result can only
  render a UUID, cannot tell a channel from a DM (and so cannot route), and needs
  an N+1 round trip per page. Written by `list_user_groups_with_channels` and
  `list_dm_channels` — the two reads that already list them — exactly as
  `attach_sender_usernames_local` writes `user_cache`. Not authoritative; a miss
  renders the id.

### message_fts _(FTS5 virtual table, #850)_
- `body` — the only column; `content=''` makes it **contentless**, so FTS5 keeps
  the term dictionary and no copy of the message text.
- `tokenize="unicode61 remove_diacritics 2"` — `cafe` matches `café`. CJK is
  handled a layer up by `pollis_search_text`, which emits overlapping bigrams.
- Maintained by three triggers on `message` (`message_fts_ai` / `_ad` / `_au`),
  never by Rust call sites: there are ten write sites and a DB-level guarantee is
  what stops an eleventh from silently skipping the index.
- Both trigger halves call the `pollis_search_text` scalar function
  (`db/search_text.rs`), registered by `db::local::apply_local_schema`. A
  contentless index is told what to DELETE by being handed the body it indexed,
  so that function must stay deterministic forever.
- The delete halves additionally check `message_fts_docsize` (FTS5's per-row
  shadow table) before issuing the `'delete'` command: a contentless delete for
  a rowid the index does not hold is a hard `SQLITE_CORRUPT` error, not a no-op,
  and until the backfill reaches a pre-existing row that row is exactly such a
  rowid. The first post-upgrade retention sweep would hit it deterministically.
  Test: `db::local::tests::pre_backfill_writes_do_not_corrupt_the_index`.
- Additive `IF NOT EXISTS` DDL — `LOCAL_SCHEMA_VERSION` was not bumped, and must
  not be for this: a bump deletes the whole DB file including MLS state.
- Backfill state lives in `kv` under `search_index_backfilled`. Full article:
  [Message Search](./search.md).

### mls_kv _(OpenMLS storage provider)_
- PK: (`scope`, `key`)
- `scope` TEXT NOT NULL
- `key` BLOB NOT NULL
- `value` BLOB NOT NULL
- Values are JSON, except `Tree` rows, written `[0x00][layout][postcard]` (#2158,
  `mls_storage::tree_codec`); JSON `Tree` rows from older builds are read forever. A row that does
  not decode makes the group `Unreadable`, which holds instead of rebuilding (`mls.md`).

---

## Local message retention

The local `message` table is **bounded by a device-local retention window** (#150),
so message history on a device does not grow without limit.

- **Setting:** stored in `ui_state` under the key `message_retention_days` — an
  integer count of days. `0` means **Forever** (eviction disabled). The allowed
  values are `0` / `30` / `90` / `365`, validated by the Rust core
  (`set_message_retention`). This is **device-local** — it lives in the local
  SQLite DB and is **never synced** to remote/Turso or to the user's other devices.
  Desktop sets it in Preferences; mobile in Account → Preferences → Local message
  history (#2292, bridge arms `get_message_retention` / `set_message_retention`,
  `mobile/hooks/queries/useMessageRetention.ts`). Neither touches the synced
  preferences blob; `src-tauri/tests/flows/message_retention.rs` pins that two devices of
  one account keep their own values across a relaunch.
- **Eviction:** the sweep (`run_message_eviction`, also fired immediately when the
  setting changes) deletes `message` rows whose `received_at` is older than the
  window — except unsent ones (`send_state` set, #1335), which are the only copy of
  something the user wrote and is still waiting to deliver. Eviction is keyed on `received_at` (when the row landed on this device),
  not `sent_at`, so a backfilled-but-old message gets its full window locally.
- **mls_kv is never evicted.** Only the `message` table is bounded; MLS group state
  (`mls_kv`) is retained so the device stays a valid group member and can keep
  decrypting and receiving *new* messages. Bounded history never breaks delivery.
- **Reclaiming disk (#2176):** the DB runs with `auto_vacuum=INCREMENTAL`, and freed
  pages go back to the filesystem, so the file shrinks. `incremental_vacuum` frees one
  page per step, so `reclaim_free_pages` steps it to the end (`execute_batch` stepped it
  once: one page per sweep, and the file never shrank). The unlock sweep and the
  window-focus sweep only delete; `spawn_free_page_reclaim` then drains the freelist in
  `RECLAIM_CHUNK` (250-page, ~10 ms) steps under short local-DB mutex holds and truncates
  the WAL at the end. A retention change (`set_message_retention`) drains at once and returns
  only then; Preferences shows the choice busy meanwhile. 100k messages, 55% evicted: the
  file goes from 154 MB to 78 MB.

This is purely a local storage cap. It does not affect other devices, other
members, or delivery of new messages — see the "History is bounded, not flaky"
product principle in `CLAUDE.md`.

---
_Back to [index.md](./index.md)_
