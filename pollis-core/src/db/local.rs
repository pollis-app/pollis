use rusqlite::{Connection, OptionalExtension};
use crate::db::search_text::SEARCH_TEXT_VERSION;
use crate::error::{Error, Result};

// Windows (#992) and Android (#2305) link `sqlcipher` from `pollis-sqlcipher`; naming the crate is what puts its rlib on the link line.
#[cfg(any(target_os = "windows", target_os = "android"))]
use pollis_sqlcipher as _;

// Bump on an incompatible shape or encryption change. A mismatch DELETES the DB (MLS state + history): last resort.
//
// A purely additive `CREATE TABLE IF NOT EXISTS` needs no bump; `SCHEMA` is re-applied on every open.
const LOCAL_SCHEMA_VERSION: &str = "8";
const SCHEMA: &str = include_str!("local_schema.sql");

/// How long a connection waits on another connection's write lock before `SQLITE_BUSY` (#1599).
const BUSY_TIMEOUT_MS: u64 = 5_000;

/// Cached prepared statements per connection (#2174). rusqlite's default is 16; the ingest's
/// per-envelope statements and openmls storage's (`mls_storage`) together need more, and an
/// eviction re-prepares on every envelope.
const STATEMENT_CACHE: usize = 64;

/// The local schema, for unit tests that need real tables.
///
/// Prefer [`apply_local_schema`].
#[cfg(test)]
pub(crate) fn schema_sql() -> &'static str {
    SCHEMA
}

/// Make `conn` a usable local database: register the scalar functions the
/// schema's triggers call, then apply the schema.
///
/// **Paired, in order**: the FTS5 triggers call `pollis_search_text` (#850), and without it every `message` INSERT fails.
pub fn apply_local_schema(conn: &Connection) -> Result<()> {
    crate::db::search_text::register(conn)?;
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

/// The message indexes the read paths are built around (#2171, #2172), in build order.
///
/// - `idx_message_conversation_order_v2`: the message list's order (`sent_at, id`) plus
///   `sender_id`, `deleted_at` and `origin_source_id`, so unread counts (which skip messages from
///   another platform, #2429), the newest message per conversation and page reads are answered
///   from the index alone. Every SQLCipher table lookup is a page decrypt; the narrower
///   index it replaces made the unread count read every stored message.
/// - `idx_message_conversation_thread`: thread replies only, with every column
///   `list_thread_summaries` reads.
/// - `idx_message_origin_source`: forwarded messages only (#1180), by the source's message id,
///   for reply linking on ingest and the bot's `edit-forwarded` / `delete-forwarded`.
///
/// Deliberately NOT in `local_schema.sql`, which every open replays: only the app's own open
/// builds these ([`upgrade_message_indexes`]), under the cross-process state lock, best-effort.
/// Correctness never depends on them, only speed.
pub(crate) const MESSAGE_INDEXES: [(&str, &str); 3] = [
    (
        "idx_message_conversation_order_v2",
        "CREATE INDEX IF NOT EXISTS idx_message_conversation_order_v2
             ON message(conversation_id, sent_at, id, sender_id, deleted_at, origin_source_id)",
    ),
    (
        "idx_message_conversation_thread",
        "CREATE INDEX IF NOT EXISTS idx_message_conversation_thread
             ON message(conversation_id, thread_id, sent_at, deleted_at)
             WHERE thread_id IS NOT NULL",
    ),
    (
        "idx_message_origin_source",
        "CREATE INDEX IF NOT EXISTS idx_message_origin_source
             ON message(conversation_id, origin_source_id)
             WHERE origin_source_id IS NOT NULL",
    ),
];

/// The conversation index [`MESSAGE_INDEXES`] replaces. Dropped only once every one of them
/// exists; an older build that opens the file recreates it and reads the same results.
pub(crate) const RETIRED_MESSAGE_INDEX: &str = "idx_message_conversation";

/// Every index [`MESSAGE_INDEXES`] replaces: the conversation index, and the order index before
/// it carried `origin_source_id` (#2429). Dropped the same way, once the set exists.
pub(crate) const RETIRED_MESSAGE_INDEXES: [&str; 2] = [RETIRED_MESSAGE_INDEX, "idx_message_conversation_order"];

/// Create [`MESSAGE_INDEXES`], then drop [`RETIRED_MESSAGE_INDEXES`]: separate statements, the
/// drop last, so a failure or a kill at any point leaves a usable index set (the old one is
/// kept until its replacement exists). No lock: callers decide that.
pub(crate) fn apply_message_indexes(conn: &Connection) -> Result<()> {
    for (_, create) in MESSAGE_INDEXES {
        conn.execute_batch(create)?;
    }
    for retired in RETIRED_MESSAGE_INDEXES {
        conn.execute_batch(&format!("DROP INDEX IF EXISTS {retired}"))?;
    }
    Ok(())
}

/// Whether [`apply_message_indexes`] has nothing left to do.
fn message_indexes_current(conn: &Connection) -> Result<bool> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'message'")?;
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(MESSAGE_INDEXES.iter().all(|(name, _)| names.iter().any(|n| n == name))
        && !names.iter().any(|n| RETIRED_MESSAGE_INDEXES.contains(&n.as_str())))
}

#[cfg(test)]
thread_local! {
    /// Runs while [`upgrade_message_indexes`] holds the state lock, before the build. Tests only.
    pub(crate) static DURING_INDEX_BUILD: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

/// Build [`MESSAGE_INDEXES`] on the app's own open, best-effort (#2171, #2172).
///
/// The first open after the upgrade builds them (~0.5 s desktop, seconds on a phone, at 100k
/// messages). That holds SQLite's write lock throughout, so it runs only under the cross-process
/// state lock: a notification or share extension mid-decrypt (or mid-`merge_staged_commit`) can
/// never hit `SQLITE_BUSY` because of it. Never waits: when another process holds the lock, or
/// the build fails (disk full, busy), it is logged and skipped, the old index stays, and the
/// next open tries again. An unlock is never refused or delayed for it.
fn upgrade_message_indexes(
    conn: &Connection,
    data_dir: &std::path::Path,
    lock: &std::sync::Arc<crate::notify::lock::SharedStateLock>,
) {
    match message_indexes_current(conn) {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => {
            crate::diag!("[db] message index check failed; not building them this open: {e}");
            return;
        }
    }
    let _hold = match lock.try_acquire_now(data_dir) {
        Ok(Some(hold)) => hold,
        Ok(None) => {
            crate::diag!("[db] another process holds the state lock; message indexes on a later open");
            return;
        }
        Err(e) => {
            crate::diag!("[db] state lock unavailable ({e}); message indexes on a later open");
            return;
        }
    };
    #[cfg(test)]
    DURING_INDEX_BUILD.with(|hook| {
        if let Some(hook) = hook.borrow().as_ref() {
            hook();
        }
    });
    let started = std::time::Instant::now();
    match apply_message_indexes(conn) {
        Ok(()) => crate::diag!("[db] message indexes built in {} ms", started.elapsed().as_millis()),
        Err(e) => crate::diag!("[db] message index build failed, old index kept; retried next open: {e}"),
    }
}

/// How long a headless open waits on another connection's write lock for the owed-receipt
/// table's one-time `CREATE`: a small slice of [`BUSY_TIMEOUT_MS`], so it never eats the budget.
const RECEIPT_OWED_BUSY_MS: u64 = 250;

#[cfg(test)]
thread_local! {
    /// Runs while [`ensure_receipt_owed_headless`] holds the state lock, before the `CREATE`.
    /// Tests only.
    pub(crate) static DURING_RECEIPT_OWED_CREATE: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

/// A fresh `AppState`-style state lock, as the share extension and the app hold. Tests only.
#[cfg(test)]
pub(crate) fn per_section_lock() -> std::sync::Arc<crate::notify::lock::SharedStateLock> {
    crate::notify::lock::SharedStateLock::new(crate::notify::lock::LockPolicy::PerSection)
}

/// The owed-receipt table on a headless open (the notification and share extensions, the
/// resume reopen), unlike every other piece of DDL, which belongs to the app's own open.
///
/// The exception, because a message such an open's caller stores must owe its receipt
/// (`messages::RECEIPT_OWED_DDL`): without the table, a push stored while the app has not run
/// since the upgrade would never be acknowledged. It is safe here where an index build is not:
/// once per file, a single `CREATE TABLE IF NOT EXISTS` (one page), and nothing at all once the
/// table exists. Under the caller's state lock (`try_acquire_now`; a headless fetch already
/// holds it), with a short busy timeout, and never fatal: busy or refused, it is logged and the
/// open goes on; the store creates the table itself in its own savepoint
/// (`receipts::owe_delivered_on`), and the next open tries again. Errs only if the
/// connection's own busy timeout cannot be restored.
fn ensure_receipt_owed_headless(
    conn: &Connection,
    data_dir: &std::path::Path,
    lock: &std::sync::Arc<crate::notify::lock::SharedStateLock>,
) -> Result<()> {
    if crate::commands::messages::owed_table_exists(conn) {
        return Ok(());
    }
    let _hold = match lock.try_acquire_now(data_dir) {
        Ok(Some(hold)) => hold,
        Ok(None) => {
            crate::diag!("[db] another process holds the state lock; owed-receipt table on a later open");
            return Ok(());
        }
        Err(e) => {
            crate::diag!("[db] state lock unavailable ({e}); owed-receipt table on a later open");
            return Ok(());
        }
    };
    #[cfg(test)]
    DURING_RECEIPT_OWED_CREATE.with(|hook| {
        if let Some(hook) = hook.borrow().as_ref() {
            hook();
        }
    });
    conn.busy_timeout(std::time::Duration::from_millis(RECEIPT_OWED_BUSY_MS))?;
    let created = crate::commands::messages::ensure_receipt_owed(conn);
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))?;
    if let Err(e) = created {
        crate::diag!("[db] owed-receipt table not created on this open ({e}); the store or a later open will");
    }
    Ok(())
}

/// `<data_dir>/pollis_<user_id>.db`, the ONLY way a user id becomes a DB path.
///
/// The id is also validated at `commands::auth::accept_server_user_id`; this is the same check at the join.
pub fn user_db_path(data_dir: &std::path::Path, user_id: &str) -> Result<std::path::PathBuf> {
    if !crate::util::is_safe_id(user_id) {
        return Err(Error::Other(anyhow::anyhow!(
            "refusing to build a local database path for a malformed user_id"
        )));
    }
    Ok(data_dir.join(format!("pollis_{user_id}.db")))
}

pub struct LocalDb {
    conn: Connection,
}

/// #2159: the expanded signing key lives only while a database is open; any close (lock,
/// sign-out, account switch, suspension, a headless fetch finishing) drops and zeroizes it.
impl Drop for LocalDb {
    fn drop(&mut self) {
        crate::commands::mls::signer_cache::clear();
    }
}

impl LocalDb {
    /// Open the per-user database at `pollis_{user_id}.db`.
    pub fn open_for_user(user_id: &str, key: &[u8]) -> Result<Self> {
        Self::open_for_user_in(&dirs_path(), user_id, key)
    }

    /// [`LocalDb::open_for_user`] under an explicit data directory, for a caller with no
    /// `AppState`: it takes the cross-process state lock with a hold of its own.
    pub fn open_for_user_in(data_dir: &std::path::Path, user_id: &str, key: &[u8]) -> Result<Self> {
        let lock = crate::notify::lock::SharedStateLock::new(crate::notify::lock::LockPolicy::PerSection);
        Self::open_for_user_with_lock(data_dir, user_id, key, &lock)
    }

    /// The app's open ([`crate::state::AppState::load_user_db_with_key`]): `lock` is the
    /// `AppState`'s own state lock, which [`upgrade_message_indexes`] joins.
    pub fn open_for_user_with_lock(
        data_dir: &std::path::Path,
        user_id: &str,
        key: &[u8],
        lock: &std::sync::Arc<crate::notify::lock::SharedStateLock>,
    ) -> Result<Self> {
        crate::private_fs::create_dir_all(data_dir)
            .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("create data dir: {e}")))?;

        let db_path = user_db_path(data_dir, user_id)?;
        Self::open_at(data_dir, &db_path, key, lock)
    }

    fn open_at(
        data_dir: &std::path::Path,
        db_path: &std::path::Path,
        key: &[u8],
        lock: &std::sync::Arc<crate::notify::lock::SharedStateLock>,
    ) -> Result<Self> {
        // #2233: before anything touches the path, so a codec-less build creates no file at all.
        require_sqlcipher()?;
        let key_pragma = format!("PRAGMA key = \"x'{}'\"", hex::encode(key));

        // #992: a plaintext DB from a build whose `PRAGMA key` did nothing. Destroy it explicitly so its pages don't linger.
        let destroyed = destroy_plaintext_database(db_path)?;

        // "Fresh" gates `auto_vacuum=INCREMENTAL`, which must precede table creation. A destroyed DB may leave a zero-length file.
        let mut is_fresh = destroyed || !db_path.exists();

        // Wipe only for a wrong key, missing version row, or version mismatch; any other error is surfaced.
        if !destroyed && db_path.exists() {
            let conn = Connection::open(db_path)?;
            conn.execute_batch(&key_pragma)?;

            let version_res = conn.query_row(
                "SELECT value FROM kv WHERE key = 'schema_version'",
                [],
                |row| row.get::<_, String>(0),
            );

            // Logged (#1312): this deletes the device's history and MLS state.
            let wipe_reason: Option<String> = match version_res {
                Ok(v) if v != LOCAL_SCHEMA_VERSION => Some(format!(
                    "schema version {v} is not {LOCAL_SCHEMA_VERSION}"
                )),
                Ok(_) => None,
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    Some("no schema version recorded".to_string())
                }
                Err(rusqlite::Error::SqliteFailure(ffi_err, _))
                    if ffi_err.code == rusqlite::ErrorCode::NotADatabase =>
                {
                    Some("it does not open with this device's key".to_string())
                }
                Err(e) => return Err(e.into()),
            };
            let should_wipe = wipe_reason.is_some();
            if let Some(reason) = &wipe_reason {
                crate::diag!(
                    "[db] DESTROYING the local database — {reason}. This device's message \
                     history and MLS state are gone; it rejoins its groups from scratch"
                );
            }

            if should_wipe {
                drop(conn);
                // Shredded with sidecars: a plaintext DB can land here, and its `-wal` holds message bodies.
                destroy_unusable_database(db_path)?;
                is_fresh = true;
            }
        }

        let conn = Connection::open(db_path)?;
        conn.execute_batch(&key_pragma)?;
        // Incremental auto_vacuum lets `reclaim_free_pages()` shrink the file; a fresh DB sets it before any pages exist.
        if is_fresh {
            conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
        }
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        // A notification extension may hold a write on this file (#1599): wait, don't fail with SQLITE_BUSY.
        conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))?;
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
        if !is_fresh {
            ensure_incremental_auto_vacuum(&conn)?;
        }
        // Before the schema batch, which indexes one of these columns.
        add_missing_columns(&conn)?;
        apply_local_schema(&conn)?;
        // The receipts this device owes. Every open makes sure of it; the app's strictly.
        // Additive and idempotent: an older build ignores the table.
        crate::commands::messages::ensure_receipt_owed(&conn)?;
        // The app's open only, never `open_existing_for_user_in` (#2171, #2172).
        upgrade_message_indexes(&conn, data_dir, lock);
        // A killed earlier process's outbox claims (#2100): nothing of it is live.
        crate::commands::messages::purge_stale_outbox_claims_on(&conn)?;
        // Orphan attachment bytes (#1335); bytes another process is storing are under its claim.
        crate::commands::messages::sweep_orphan_attachments_on(&conn)?;
        conn.execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES ('schema_version', ?1)",
            rusqlite::params![LOCAL_SCHEMA_VERSION],
        )?;

        // The VFS creates the DB and WAL at the umask; tighten them here.
        restrict_database_files(db_path);

        Ok(Self { conn })
    }

    /// Open an EXISTING per-user database for a headless reader (#1599), never creating or wiping it.
    ///
    /// Unlike [`LocalDb::open_for_user_in`], a missing file, a wrong key or a schema mismatch is an
    /// error, not a reason to destroy the file: the app owns the database, and a stale notification
    /// key must never cost the user their history. Nothing that assumes "no other process is using
    /// this file" (the orphan-attachment sweep, eviction) runs here, and no index is ever built
    /// here ([`MESSAGE_INDEXES`] belong to the app's own open). The owed-receipt table is the one
    /// exception, best-effort ([`ensure_receipt_owed_headless`]): a message this open's caller
    /// stores must owe its receipt. `lock` is the caller's `AppState` state lock.
    pub fn open_existing_for_user_in(
        data_dir: &std::path::Path,
        user_id: &str,
        key: &[u8],
        lock: &std::sync::Arc<crate::notify::lock::SharedStateLock>,
    ) -> Result<Self> {
        require_sqlcipher()?;
        let db_path = user_db_path(data_dir, user_id)?;
        if !db_path.is_file() {
            return Err(Error::Other(anyhow::anyhow!("no local database for this user")));
        }
        let conn = Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\"", hex::encode(key)))?;
        conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))?;
        conn.set_prepared_statement_cache_capacity(STATEMENT_CACHE);
        let version: String = conn.query_row(
            "SELECT value FROM kv WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )?;
        if version != LOCAL_SCHEMA_VERSION {
            return Err(Error::Other(anyhow::anyhow!(
                "local schema {version} is not {LOCAL_SCHEMA_VERSION}; leaving it to the app"
            )));
        }
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        // Registers `pollis_search_text`, which the `message` triggers call; the batch is idempotent.
        // It builds no message index (#2171, #2172): a multi-second build here would hold the
        // write lock under an app mid-decrypt. Only the app's own open builds them.
        apply_local_schema(&conn)?;
        ensure_receipt_owed_headless(&conn, data_dir, lock)?;
        Ok(Self { conn })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        // Must precede table creation.
        conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        apply_local_schema(&conn)?;
        crate::commands::messages::ensure_receipt_owed(&conn)?;
        apply_message_indexes(&conn)?;
        Ok(Self { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }
}

// Local eviction keeps the file bounded; the window is device-only in `ui_state` and never touches remote data.

/// Plaintext SQLite's header; SQLCipher encrypts it, so seeing it means no codec.
///
/// Pollis never sets `cipher_plaintext_header_size`; if it ever does, this check must change.
const SQLITE_PLAINTEXT_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// SQLite sidecars; a plaintext `-wal` holds message bodies.
const DB_SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Whether the linked `sqlite3` is SQLCipher, i.e. whether `PRAGMA key` works.
///
/// Always true in shipped builds ([`tests::sqlcipher_is_the_sqlite_we_actually_linked`]); asked at runtime for binaries linking a second sqlite3.
///
/// Only the `src-tauri/tests/flows` harness does (in-process DS pulls libsql); its client DB is plaintext.
///
/// Asked on a caller's connection: an in-memory one would initialise sqlite3 and libsql would panic.
fn sqlcipher_is_linked(conn: &Connection) -> bool {
    match conn.query_row("PRAGMA cipher_version", [], |row| row.get::<_, String>(0)) {
        Ok(v) => !v.trim().is_empty(),
        // Stock SQLite answers no rows: "no codec".
        Err(rusqlite::Error::QueryReturnedNoRows) => false,
        // Can't ask ⇒ "no codec" (safe direction), but loudly.
        Err(e) => {
            crate::diag!(
                "[db] could not ask whether SQLCipher is linked (`PRAGMA cipher_version`: {e}); \
                 assuming it is not, so a plaintext database at this path is left in place \
                 rather than destroyed."
            );
            false
        }
    }
}

// #2233, at build time: the transparency verifier's database reader brings libsql's sqlite3,
// which takes the link from SQLCipher. Its features are off by default; this stops a cargo
// command that also builds them (`--features verifiable-log-serve/live`) from producing a client.
const _: () = assert!(
    !verifiable_log_serve::READS_A_DATABASE,
    "pollis-core is being built with verifiable-log-serve's `live` or verifiable-log-builder's \
     `db-source` feature on, which links libsql's SQLite in place of SQLCipher (#2233). Build the \
     client and those operator binaries in separate cargo commands."
);

/// Set only by the test harnesses that run the DS in-process, whose libsql sqlite3 wins the symbols (#2233).
#[cfg(feature = "test-harness")]
static UNENCRYPTED_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Let this process open a local database without SQLCipher. Only the in-process-DS harnesses
/// call it (`src-tauri/tests/flows`, `vault_soak`, `pollis-tui/tests`): they link libsql beside
/// SQLCipher, and `linked_sqlite.rs` pins that their files are unencrypted. Off by default, so a
/// `test-harness` build that never asks still refuses.
#[cfg(feature = "test-harness")]
pub fn allow_unencrypted_local_db_for_test_harness(allowed: bool) {
    UNENCRYPTED_ALLOWED.store(allowed, std::sync::atomic::Ordering::SeqCst);
}

fn unencrypted_allowed() -> bool {
    #[cfg(feature = "test-harness")]
    {
        UNENCRYPTED_ALLOWED.load(std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(feature = "test-harness"))]
    {
        false
    }
}

/// Refuse to run when the linked `sqlite3` is not SQLCipher (#2233).
///
/// Every local open calls it first, so a mislinked build creates and opens no unencrypted
/// database; the desktop, CLI and mobile entry points call it at startup so such a build fails
/// loudly before anything else. The answer is a property of the binary, asked once on an
/// in-memory connection (the harnesses that link libsql are exempted before that could matter).
pub fn require_sqlcipher() -> Result<()> {
    static LINKED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if unencrypted_allowed() {
        return Ok(());
    }
    let linked = *LINKED.get_or_init(|| match Connection::open_in_memory() {
        Ok(conn) => sqlcipher_is_linked(&conn),
        Err(e) => {
            crate::diag!("[db] could not open an in-memory database to ask for SQLCipher: {e}");
            false
        }
    });
    if linked {
        return Ok(());
    }
    crate::diag!(
        "[db] this binary's sqlite3 is not SQLCipher, so it refuses to create or open a local \
         database (it would be unencrypted). A second sqlite3 won the link; see #2233."
    );
    Err(Error::Other(anyhow::anyhow!(
        "this build links a SQLite without SQLCipher, so its local database would be unencrypted; \
         refusing to create or open it. Rebuild the client on its own (`cargo build -p pollis-tui`, \
         `-p pollis`), not in one cargo command with a crate that links libsql"
    )))
}

/// Destroy `db_path` if — and only if — it is an unencrypted SQLite database.
///
/// **Recreate empty, not migrate**: no Windows user base to preserve, and it leaves no plaintext.
///
/// Idempotent for anything that is not a plaintext SQLite DB; read failures propagate.
///
/// Returns whether it destroyed anything (see [`dispose`] for the zero-length case).
///
/// Gated on [`sqlcipher_is_linked`]: without a codec it would destroy-and-recreate forever under other clients' connections.
fn destroy_plaintext_database(db_path: &std::path::Path) -> Result<bool> {
    // ONE path resolution, every destructive step on its handle (#1000), so a planted symlink can't redirect the zeroing.
    let (mut file, meta) = match open_regular_no_follow(db_path)? {
        Target::Missing => return Ok(false),
        Target::NotRegular => {
            // Never write through or unlink it: nothing shows it is a plaintext DB.
            crate::diag!(
                "[db] {db_path:?} is not a regular file (a symlink, or something stranger), so \
                 the plaintext-database check is skipped rather than aimed at whatever it \
                 points to."
            );
            return Ok(false);
        }
        Target::Regular(f, m) => (f, m),
    };

    if !starts_with_plaintext_header(&mut file, db_path)? {
        return Ok(false);
    }

    // A property of the binary, not the file.
    let probe = Connection::open(db_path)?;
    let encrypts = sqlcipher_is_linked(&probe);
    drop(probe);

    if !encrypts {
        // Only reachable with a second sqlite3 that won the symbols.
        crate::diag!(
            "[db] {db_path:?} is an UNENCRYPTED database and this binary has no SQLCipher \
             (`PRAGMA cipher_version` answers nothing), so the file is left alone — replacing \
             it would only produce another plaintext one. Something in this link is shipping a \
             second sqlite3 amalgamation; see db::local::sqlcipher_is_linked."
        );
        return Ok(false);
    }

    dispose(db_path, file, &meta, Zero::Yes)?;
    // Sidecars by path; the `-wal` holds plaintext pages.
    for suffix in DB_SIDECAR_SUFFIXES {
        dispose_path(&sidecar_path(db_path, suffix), Zero::Yes)?;
    }
    Ok(true)
}

/// Remove an unusable DB (wrong key, no `kv` row, old [`LOCAL_SCHEMA_VERSION`]) and its sidecars.
///
/// Zeroes plaintext first: a codec-less build lands plaintext here via `NotADatabase`.
fn destroy_unusable_database(db_path: &std::path::Path) -> Result<()> {
    let zero = match open_regular_no_follow(db_path)? {
        Target::Regular(mut file, meta) => {
            let zero = if starts_with_plaintext_header(&mut file, db_path)? {
                Zero::Yes
            } else {
                Zero::No
            };
            dispose(db_path, file, &meta, zero)?;
            zero
        }
        // A symlink is unlinked (the link, not its target) and never written through.
        Target::NotRegular => {
            crate::diag!(
                "[db] {db_path:?} is not a regular file; removing the entry at that path \
                 (never following it) so a fresh encrypted database can take its place."
            );
            std::fs::remove_file(db_path).map_err(|e| {
                Error::Other(anyhow::anyhow!("remove stale db {db_path:?}: {e}"))
            })?;
            Zero::No
        }
        Target::Missing => Zero::No,
    };

    for suffix in DB_SIDECAR_SUFFIXES {
        dispose_path(&sidecar_path(db_path, suffix), zero)?;
    }
    Ok(())
}

/// Delete a user's database and its sidecars, best-effort: `logout(delete_data)` and
/// `delete_account`. Every local table goes with it, the caches included (#1894).
pub fn remove_user_database(data_dir: &std::path::Path, user_id: &str) {
    let Ok(db_path) = user_db_path(data_dir, user_id) else {
        return;
    };
    let _ = std::fs::remove_file(&db_path);
    for suffix in DB_SIDECAR_SUFFIXES {
        let _ = std::fs::remove_file(sidecar_path(&db_path, suffix));
    }
}

/// Tighten the database file and its WAL sidecars to owner-only.
///
/// The VFS creates these, so [`crate::private_fs`] never sees them. Best-effort; no-op on Windows.
fn restrict_database_files(db_path: &std::path::Path) {
    let mut paths = vec![db_path.to_path_buf()];
    paths.extend(DB_SIDECAR_SUFFIXES.iter().map(|s| sidecar_path(db_path, s)));
    for path in paths {
        if let Err(e) = crate::private_fs::restrict_existing(&path) {
            crate::diag!("[db] could not restrict permissions on {path:?}: {e}");
        }
    }
}

fn sidecar_path(db_path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut sidecar = db_path.as_os_str().to_owned();
    sidecar.push(suffix);
    std::path::PathBuf::from(sidecar)
}

/// Whether [`dispose`] overwrites a file's bytes before unlinking it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Zero {
    Yes,
    No,
}

/// What a path turned out to be, from exactly one `open`.
enum Target {
    Missing,
    /// Not a regular file (symlink, directory, device). Never written through.
    NotRegular,
    /// A read/write handle plus metadata read FROM it.
    Regular(std::fs::File, std::fs::Metadata),
}

/// Open `path` read/write without traversing a symlink at the final component,
/// and only hand back a handle when what opened is a regular file.
///
/// `O_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT`, with `symlink_metadata` and `is_file()` as the portable floor.
fn open_regular_no_follow(path: &std::path::Path) -> Result<Target> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Open the reparse point itself (no `windows-sys` dep).
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Target::Missing),
        Err(e) => {
            // A symlink or directory is untouchable, not an error.
            if matches!(std::fs::symlink_metadata(path), Ok(m) if !m.file_type().is_file()) {
                return Ok(Target::NotRegular);
            }
            return Err(Error::Other(anyhow::anyhow!("open local db {path:?}: {e}")));
        }
    };
    let meta = file
        .metadata()
        .map_err(|e| Error::Other(anyhow::anyhow!("stat local db {path:?}: {e}")))?;
    if !meta.file_type().is_file() {
        return Ok(Target::NotRegular);
    }
    Ok(Target::Regular(file, meta))
}

/// Plaintext magic, read through the handle; cursor left at 0.
fn starts_with_plaintext_header(
    file: &mut std::fs::File,
    path: &std::path::Path,
) -> Result<bool> {
    use std::io::{Read, Seek, SeekFrom};

    let mut header = [0u8; SQLITE_PLAINTEXT_HEADER.len()];
    let read = match file.read_exact(&mut header) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => false,
        Err(e) => {
            return Err(Error::Other(anyhow::anyhow!("probe local db {path:?}: {e}")));
        }
    };
    file.seek(SeekFrom::Start(0))
        .map_err(|e| Error::Other(anyhow::anyhow!("rewind local db {path:?}: {e}")))?;
    Ok(read && &header == SQLITE_PLAINTEXT_HEADER)
}

/// [`dispose`] by path, for sidecars; a missing one is fine.
fn dispose_path(path: &std::path::Path, zero: Zero) -> Result<()> {
    match open_regular_no_follow(path)? {
        Target::Missing => Ok(()),
        Target::NotRegular => {
            crate::diag!("[db] {path:?} is not a regular file; leaving it alone.");
            Ok(())
        }
        Target::Regular(file, meta) => dispose(path, file, &meta, zero),
    }
}

/// Overwrite an open file's bytes (when `zero` says so), truncate it, then
/// unlink the path — but only while the path still names the same file the
/// handle does.
///
/// Best-effort overwrite: CoW and SSDs may keep old blocks, but the path no longer reads plaintext.
///
/// **A failed unlink after zeroing is tolerated** (Windows VFS lacks `FILE_SHARE_DELETE`); the empty file reopens fresh.
fn dispose(
    path: &std::path::Path,
    mut file: std::fs::File,
    meta: &std::fs::Metadata,
    zero: Zero,
) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};

    if zero == Zero::Yes {
        let len = meta.len();
        file.seek(SeekFrom::Start(0))
            .map_err(|e| Error::Other(anyhow::anyhow!("rewind {path:?}: {e}")))?;
        let zeros = [0u8; 64 * 1024];
        let mut written = 0u64;
        while written < len {
            let chunk = std::cmp::min(zeros.len() as u64, len - written) as usize;
            file.write_all(&zeros[..chunk])
                .map_err(|e| Error::Other(anyhow::anyhow!("shred {path:?}: {e}")))?;
            written += chunk as u64;
        }
        file.sync_all()
            .map_err(|e| Error::Other(anyhow::anyhow!("sync {path:?}: {e}")))?;
        // Truncate via the handle, so a stuck unlink leaves an EMPTY file, not one SQLite rejects forever.
        file.set_len(0)
            .map_err(|e| Error::Other(anyhow::anyhow!("truncate {path:?}: {e}")))?;
    }
    drop(file);

    match remove_if_unchanged(path, meta) {
        Ok(()) => Ok(()),
        Err(e) if zero == Zero::Yes => {
            crate::diag!(
                "[db] {path:?} was overwritten and emptied but could not be unlinked ({e}); \
                 continuing — the bytes are gone and the empty file opens as a fresh database."
            );
            Ok(())
        }
        Err(e) => Err(Error::Other(anyhow::anyhow!("remove {path:?}: {e}"))),
    }
}

/// Unlink `path`, unless something moved a different file (or a symlink) into
/// it since the handle was opened.
///
/// Exact (device, inode) on unix; elsewhere the path must still be a regular file.
fn remove_if_unchanged(path: &std::path::Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    let now = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let same = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            now.file_type().is_file() && now.dev() == meta.dev() && now.ino() == meta.ino()
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            now.file_type().is_file()
        }
    };
    if !same {
        return Err(std::io::Error::other(
            "the path no longer names the file that was opened; refusing to unlink it",
        ));
    }
    std::fs::remove_file(path)
}

/// `ui_state` key holding the retention window in days (text integer).
const RETENTION_KEY: &str = "message_retention_days";

/// Retention windows in days; `0` is Forever. Only these are accepted.
pub const ALLOWED_RETENTION_DAYS: [i64; 4] = [0, 30, 90, 365];

/// Columns added to EXISTING tables since a database was first created.
///
/// `CREATE TABLE IF NOT EXISTS` can't widen a table, and a version bump would wipe history, so additive columns land here.
///
/// Each entry must be nullable or carry a DEFAULT, so existing rows stay valid
/// without a backfill.
const ADDITIVE_COLUMNS: &[(&str, &str, &str)] = &[
    ("message", "thread_id", "ALTER TABLE message ADD COLUMN thread_id TEXT"),
    // Must stay identical to the column in `local_schema.sql`.
    (
        "message",
        "undecryptable",
        "ALTER TABLE message ADD COLUMN undecryptable TEXT CHECK (
            undecryptable IS NULL
            OR (undecryptable IN ('stranded', 'failed', 'lineage') AND content IS NULL)
        )",
    ),
    // The durable outbox (#1335). Must match `local_schema.sql`.
    (
        "message",
        "send_state",
        "ALTER TABLE message ADD COLUMN send_state TEXT CHECK (
            send_state IS NULL
            OR (send_state IN ('pending', 'failed', 'rejected') AND undecryptable IS NULL AND content IS NOT NULL)
        )",
    ),
    // The deletion capability hash of an unsent row, kept so it can be sent while the app is
    // locked. Must match `local_schema.sql`.
    ("message", "delete_hash", "ALTER TABLE message ADD COLUMN delete_hash TEXT"),
    // History transfer (#1735). Must match `local_schema.sql`.
    (
        "message",
        "origin",
        "ALTER TABLE message ADD COLUMN origin TEXT CHECK (origin IS NULL OR origin = 'transfer')",
    ),
    // Sensitive media (#1568). Must match `local_schema.sql`.
    (
        "outbox_attachment",
        "sensitive",
        "ALTER TABLE outbox_attachment ADD COLUMN sensitive INTEGER NOT NULL DEFAULT 0 CHECK (sensitive IN (0, 1))",
    ),
    // Video posters (#1837). Must match `local_schema.sql`.
    (
        "outbox_attachment",
        "poster",
        "ALTER TABLE outbox_attachment ADD COLUMN poster TEXT",
    ),
    // Link previews (#1987). Must match `local_schema.sql`.
    ("message", "link_preview", "ALTER TABLE message ADD COLUMN link_preview TEXT"),
    (
        "outbox_attachment",
        "link_preview",
        "ALTER TABLE outbox_attachment ADD COLUMN link_preview INTEGER NOT NULL DEFAULT 0 CHECK (link_preview IN (0, 1))",
    ),
    ("outbox_edit", "link_preview", "ALTER TABLE outbox_edit ADD COLUMN link_preview TEXT"),
    // Forwarded messages (#1180). Must match `local_schema.sql`.
    ("message", "forward_origin", "ALTER TABLE message ADD COLUMN forward_origin TEXT"),
    ("message", "origin_source_id", "ALTER TABLE message ADD COLUMN origin_source_id TEXT"),
    // Sender display names on message rows (#2085). Must match `local_schema.sql`.
    ("user_cache", "preferred_name", "ALTER TABLE user_cache ADD COLUMN preferred_name TEXT"),
];

/// Apply [`ADDITIVE_COLUMNS`] to a database that predates them.
///
/// Idempotent on every open. Two failures are tolerated:
///
/// * **"duplicate column name"**: already there.
/// * **"no such table"**: a fresh DB; the schema batch creates it.
///
/// Anything else is surfaced.
fn add_missing_columns(conn: &Connection) -> Result<()> {
    for (table, column, stmt) in ADDITIVE_COLUMNS {
        match conn.execute(stmt, []) {
            Ok(_) => {}
            Err(rusqlite::Error::SqliteFailure(_, Some(ref msg)))
                if msg.contains("duplicate column name")
                    || msg.starts_with("no such table") => {}
            Err(e) => {
                return Err(Error::Other(anyhow::anyhow!(
                    "add column {table}.{column}: {e}"
                )))
            }
        }
    }
    Ok(())
}

fn ensure_incremental_auto_vacuum(conn: &Connection) -> Result<()> {
    // 0 = NONE, 1 = FULL, 2 = INCREMENTAL.
    let mode: i64 = conn.query_row("PRAGMA auto_vacuum;", [], |row| row.get(0))?;
    if mode == 0 {
        conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; VACUUM;")?;
    }
    Ok(())
}

/// Free every free page and truncate the WAL so the file actually shrinks.
///
/// For a user's own action (a retention change); unlock drains in chunks instead
/// ([`reclaim_free_pages`] from the spawned maintenance task, #2176).
pub fn reclaim(conn: &Connection) -> Result<()> {
    reclaim_free_pages(conn, None)?;
    checkpoint_truncate(conn)
}

/// Free pages per step of the background drain (#2176): ~10 ms a step on desktop and ~5 ms on
/// the arm64 emulator, so a local-DB mutex hold stays short on a slower phone too.
pub const RECLAIM_CHUNK: u32 = 250;

/// Hand up to `max_pages` free pages (all of them for `None`) back to the file system, under
/// `auto_vacuum=INCREMENTAL`. Returns how many were freed.
///
/// `incremental_vacuum` frees ONE page per step and reports each as a row, so the statement is
/// stepped to the end; `execute_batch` steps it once, which is why the file never shrank (#2176).
/// In WAL mode the file itself only shrinks at the next [`checkpoint_truncate`].
pub fn reclaim_free_pages(conn: &Connection, max_pages: Option<u32>) -> Result<u64> {
    let sql = match max_pages {
        Some(n) => format!("PRAGMA incremental_vacuum({n})"),
        None => "PRAGMA incremental_vacuum".to_string(),
    };
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut freed = 0u64;
    while rows.next()?.is_some() {
        freed += 1;
    }
    Ok(freed)
}

/// Move the WAL into the main file and truncate both, so freed pages leave the disk.
pub fn checkpoint_truncate(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(())
}

/// Pages on the freelist: what [`reclaim_free_pages`] can still give back.
pub fn free_page_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?)
}

/// Read the device-local retention window in days. Absent or `"0"` => `0`
/// (Forever — no eviction).
pub fn get_message_retention_days(conn: &Connection) -> Result<i64> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM ui_state WHERE key = ?1",
            rusqlite::params![RETENTION_KEY],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0))
}

/// Set the retention window (one of [`ALLOWED_RETENTION_DAYS`]) and sweep immediately.
pub fn set_message_retention_days(conn: &Connection, days: i64) -> Result<()> {
    if !ALLOWED_RETENTION_DAYS.contains(&days) {
        return Err(Error::Other(anyhow::anyhow!(
            "invalid message_retention_days {days}: must be one of {ALLOWED_RETENTION_DAYS:?}"
        )));
    }
    conn.execute(
        "INSERT INTO ui_state (key, value, updated_at) VALUES (?1, ?2, datetime('now')) \
         ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = datetime('now')",
        rusqlite::params![RETENTION_KEY, days.to_string()],
    )?;
    evict_old_messages(conn)?;
    // The user asked for the space back; Settings shows a busy state until it is.
    reclaim(conn)
}

/// Delete messages past the window; `0` is a no-op. Never touches `mls_kv`.
///
/// Leaves the freed pages on the freelist: unlock's spawned maintenance task hands them back in
/// [`RECLAIM_CHUNK`]s, and a retention change drains them at once ([`reclaim`]).
pub fn evict_old_messages(conn: &Connection) -> Result<usize> {
    let days = get_message_retention_days(conn)?;
    if days <= 0 {
        return Ok(0);
    }
    // `received_at` is `datetime('now')` format, which compares correctly.
    let modifier = format!("-{days} days");
    // An unsent message (#1335) is the only copy; never evicted.
    let deleted = conn.execute(
        "DELETE FROM message WHERE received_at < datetime('now', ?1) AND send_state IS NULL",
        rusqlite::params![modifier],
    )?;
    // #1735: a change waiting for a target past the window would only ever
    // apply to a row this device no longer keeps.
    conn.execute(
        "DELETE FROM pending_message_change WHERE recorded_at < datetime('now', ?1)",
        rusqlite::params![modifier],
    )?;
    if deleted > 0 {
        crate::diag!("[db] retention ({days} days) removed {deleted} message(s) from this device");
    }
    Ok(deleted)
}

/// `kv` flag recording that the one-time FTS backfill has finished.
///
/// Without it the backfill would rescan every start; a flag since absence means "not done", never "wipe".
const SEARCH_BACKFILL_KEY: &str = "search_index_backfilled";

/// Rows per backfill step, so the DB mutex is never held long enough to block sends.
const BACKFILL_CHUNK: i64 = 2_000;

/// Whether the backfill still has work to do.
pub fn search_backfill_pending(conn: &Connection) -> Result<bool> {
    Ok(kv_get(conn, SEARCH_BACKFILL_KEY)?.as_deref() != Some("1"))
}

/// Index one chunk of messages the FTS table does not hold yet.
///
/// Rows indexed; `0` means done, then run [`finish_search_backfill`].
///
/// **Resumable**: the work set comes from FTS5's `message_fts_docsize`, not a stored cursor.
pub fn backfill_search_index_chunk(conn: &Connection) -> Result<usize> {
    let indexed = conn.execute(
        "INSERT INTO message_fts (rowid, body)
         SELECT rowid, pollis_search_text(content)
         FROM message
         WHERE content IS NOT NULL
           AND deleted_at IS NULL
           AND rowid NOT IN (SELECT rowid FROM message_fts_docsize)
         LIMIT ?1",
        rusqlite::params![BACKFILL_CHUNK],
    )?;
    Ok(indexed)
}

/// Merge the b-tree the backfill just built and record that it is done.
pub fn finish_search_backfill(conn: &Connection) -> Result<()> {
    conn.execute_batch("INSERT INTO message_fts(message_fts) VALUES('optimize');")?;
    conn.execute(
        "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, '1')",
        rusqlite::params![SEARCH_BACKFILL_KEY],
    )?;
    Ok(())
}

/// Is the index internally consistent?
///
/// Checks FTS5's own structures only; row counts cover drift (`tests::the_search_index_cannot_drift`).
pub fn search_index_is_healthy(conn: &Connection) -> bool {
    conn.execute_batch("INSERT INTO message_fts(message_fts) VALUES('integrity-check');")
        .is_ok()
}

/// Throw the index away and rebuild it from `message`.
///
/// From Settings' "Rebuild search index" and the open-path auto-repair.
pub fn rebuild_search_index(conn: &Connection) -> Result<()> {
    reset_search_index(conn)?;
    while backfill_search_index_chunk(conn)? > 0 {}
    finish_search_backfill(conn)?;
    Ok(())
}

/// Empty the index and re-arm the backfill, recording that what gets indexed from here on is
/// [`SEARCH_TEXT_VERSION`]'s output. The backfill then refills it in chunks.
fn reset_search_index(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("INSERT INTO message_fts(message_fts) VALUES('delete-all');")?;
    tx.execute(
        "DELETE FROM kv WHERE key = ?1",
        rusqlite::params![SEARCH_BACKFILL_KEY],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
        rusqlite::params![SEARCH_TEXT_VERSION_KEY, SEARCH_TEXT_VERSION.to_string()],
    )?;
    tx.commit()?;
    Ok(())
}

/// `kv`: the [`SEARCH_TEXT_VERSION`] the index was built with. Absent = unknown, so rebuilt.
const SEARCH_TEXT_VERSION_KEY: &str = "search_text_version";

/// `kv`: the build that last found the index sound, by a passing check or a finished rebuild.
const SEARCH_CHECKED_BUILD_KEY: &str = "search_checked_build";

/// This binary's identity for [`SEARCH_CHECKED_BUILD_KEY`]: the crate version does not move
/// between releases, so the commit is part of it.
pub fn search_build_id() -> String {
    format!(
        "{}+{}",
        env!("CARGO_PKG_VERSION"),
        option_env!("POLLIS_GIT_COMMIT").unwrap_or("unknown")
    )
}

/// What the unlock-time upkeep did to the search index (#2175).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchUpkeep {
    /// Nothing: this build has already found the index sound. Only `kv` was read.
    Skipped,
    /// First open of this build: `integrity-check` passed.
    Checked,
    /// `integrity-check` failed, so the index was rebuilt.
    Repaired,
    /// The stored transform version differs from [`SEARCH_TEXT_VERSION`]: the index was emptied
    /// and the backfill re-armed. Call [`record_search_checked`] once the backfill finishes.
    Reset,
}

/// One `kv` value, or `None`.
pub(crate) fn kv_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM kv WHERE key = ?1", rusqlite::params![key], |row| {
            row.get(0)
        })
        .optional()?)
}

/// Write one `kv` value, replacing any earlier one.
pub(crate) fn kv_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

/// The unlock-time search-index upkeep, run under the local-DB mutex.
///
/// - A changed transform version always resets: deletes the old transform indexed would no
///   longer match, and a check at this launch could not see drift that happens after it.
/// - Otherwise `integrity-check` (which reads the whole index) runs once per build, and a
///   failure rebuilds. Every later unlock of the same build is a `kv` read.
pub fn search_index_upkeep(conn: &Connection, build: &str) -> Result<SearchUpkeep> {
    let version = kv_get(conn, SEARCH_TEXT_VERSION_KEY)?;
    if version.as_deref() != Some(SEARCH_TEXT_VERSION.to_string().as_str()) {
        reset_search_index(conn)?;
        return Ok(SearchUpkeep::Reset);
    }
    if kv_get(conn, SEARCH_CHECKED_BUILD_KEY)?.as_deref() == Some(build) {
        return Ok(SearchUpkeep::Skipped);
    }
    let upkeep = if search_index_is_healthy(conn) {
        SearchUpkeep::Checked
    } else {
        rebuild_search_index(conn)?;
        SearchUpkeep::Repaired
    };
    record_search_checked(conn, build)?;
    Ok(upkeep)
}

/// Record that `build` found the index sound; only after a passing check or a finished rebuild,
/// so a crash part-way re-checks on the next open.
pub fn record_search_checked(conn: &Connection, build: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
        rusqlite::params![SEARCH_CHECKED_BUILD_KEY, build],
    )?;
    Ok(())
}

/// In-process data-dir override; `None` (production) resolves from `POLLIS_DATA_DIR` / the platform default.
///
/// Not `set_var`: swapping env vars under live threads is a data race (#923). This cell is the locked equivalent.
static DATA_DIR: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

/// Point every data-dir-derived path at `dir` for this process, overriding `POLLIS_DATA_DIR`.
///
/// For test rigs; production leaves it unset.
pub fn set_data_dir(dir: impl Into<std::path::PathBuf>) {
    *DATA_DIR.write().expect("data-dir lock") = Some(dir.into());
}

/// A host-chosen RELOCATION of the data dir (#1599): moves every path, but is not an "explicit" dir,
/// so the keystore namespace (`keystore::namespace_prefix`) does not change with it.
///
/// The iOS host points it at the App Group container so the Notification Service Extension can
/// read the same state; renaming the keystore namespace there would orphan every key.
static DATA_DIR_OVERRIDE: std::sync::RwLock<Option<std::path::PathBuf>> =
    std::sync::RwLock::new(None);

/// Relocate the data dir without changing the keystore namespace. See [`DATA_DIR_OVERRIDE`].
///
/// Call before `init_pollis`; the iOS init then migrates the old directory into it once.
pub fn set_data_dir_override(dir: impl Into<std::path::PathBuf>) {
    *DATA_DIR_OVERRIDE.write().expect("data-dir lock") = Some(dir.into());
}

/// The relocation set by [`set_data_dir_override`] (or, on iOS, `POLLIS_DATA_DIR`), if any.
pub fn data_dir_override() -> Option<std::path::PathBuf> {
    if let Some(dir) = DATA_DIR_OVERRIDE.read().expect("data-dir lock").clone() {
        return Some(dir);
    }
    // iOS never set POLLIS_DATA_DIR before #1599, so there it means a relocation: honouring it as
    // an explicit dir would rename the keystore namespace and lose the identity.
    #[cfg(target_os = "ios")]
    {
        if let Ok(dir) = std::env::var("POLLIS_DATA_DIR") {
            if !dir.is_empty() {
                return Some(dir.into());
            }
        }
    }
    None
}

/// The explicitly chosen data dir, or `None` (shipped desktop); keyring namespacing keys off this, not [`dirs_path`].
pub(crate) fn explicit_data_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = DATA_DIR.read().expect("data-dir lock").clone() {
        return Some(dir);
    }
    // For a second dev instance without overriding $HOME, and the Android sandbox. Not iOS: see `data_dir_override`.
    #[cfg(not(target_os = "ios"))]
    {
        std::env::var("POLLIS_DATA_DIR").ok().map(Into::into)
    }
    #[cfg(target_os = "ios")]
    {
        None
    }
}

/// The data dir of the server this install talks to (#2399): [`base_dirs_path`] for Pollis cloud,
/// `<base>/servers/<slug>` once [`set_server_slug`] has named a self-hosted one. Every
/// per-install file (accounts, databases, keystore file, logs) lives under it, so a self-hosted
/// server's data never mixes with the cloud's and the cloud's paths never change.
pub fn dirs_path() -> std::path::PathBuf {
    let base = base_dirs_path();
    match SERVER_SLUG.read().expect("server-slug lock").as_deref() {
        Some(slug) => base.join(SERVERS_DIR).join(slug),
        None => base,
    }
}

/// Where self-hosted servers' data dirs live, under [`base_dirs_path`].
pub const SERVERS_DIR: &str = "servers";

/// The self-hosted server this process talks to (#2399), as a directory-safe slug; `None` is
/// Pollis cloud. Set once at startup by [`crate::server::activate`], before any path is read.
static SERVER_SLUG: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Move every data-dir-derived path, and the keystore namespace, to a self-hosted server's own.
/// Only [`crate::server`] calls it, with a slug from [`crate::server::ServerUrl::slug`].
pub(crate) fn set_server_slug(slug: Option<String>) {
    *SERVER_SLUG.write().expect("server-slug lock") = slug;
}

/// The active self-hosted server's slug, `None` for Pollis cloud.
pub(crate) fn server_slug() -> Option<String> {
    SERVER_SLUG.read().expect("server-slug lock").clone()
}

/// The install's own data dir, whichever server it talks to: where `server.json` lives, and the
/// Pollis cloud data dir. Everything else should use [`dirs_path`].
pub fn base_dirs_path() -> std::path::PathBuf {
    if let Some(dir) = explicit_data_dir() {
        return dir;
    }
    if let Some(dir) = data_dir_override() {
        return dir;
    }

    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        std::path::PathBuf::from(home)
            .join("Library/Application Support/com.pollis.app")
    }
    #[cfg(target_os = "linux")]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        std::path::PathBuf::from(home).join(".local/share/pollis")
    }
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var("APPDATA").unwrap_or_default();
        std::path::PathBuf::from(appdata).join("pollis")
    }
    // iOS: Application Support, never tmp/ — the system may purge tmp/ (#1306).
    #[cfg(target_os = "ios")]
    {
        crate::ios_storage::data_dir()
    }
    // Android: only reached before `init_pollis` exports POLLIS_DATA_DIR.
    #[cfg(target_os = "android")]
    {
        std::env::temp_dir().join("pollis")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> LocalDb {
        LocalDb::open_in_memory().expect("in-memory db")
    }

    /// At-rest encryption assumes our `sqlite3_*` symbols are SQLCipher's; a second sqlite3 winning them makes `PRAGMA key` a silent no-op.
    ///
    /// `PRAGMA cipher_version` exists only in SQLCipher, and since #992 it must hold on EVERY platform, no `cfg`.
    ///
    /// Necessary, not sufficient; see [`the_local_database_file_is_encrypted_at_rest`].
    #[test]
    fn sqlcipher_is_the_sqlite_we_actually_linked() {
        let conn = Connection::open_in_memory().expect("open");
        let version = conn
            .query_row("PRAGMA cipher_version", [], |row| row.get::<_, String>(0))
            .optional()
            .expect("query cipher_version");

        let linked = version
            .as_deref()
            .map(str::trim)
            .is_some_and(|v| !v.is_empty());

        assert!(
            linked,
            "`PRAGMA cipher_version` answered nothing ({version:?}): the linked sqlite3 is NOT \
             SQLCipher. `PRAGMA key` is being silently ignored and pollis_<user>.db is PLAINTEXT \
             on this platform. Check what else in the dependency graph ships an sqlite3 \
             amalgamation and is winning the `sqlite3_*` symbols."
        );
    }

    /// RUSTSEC-2026-0459 / CVE-2026-119375 (#1797): SQLite before 3.54.0 can hand back uninitialized page-cache memory.
    ///
    /// It needs a database opened beside a `-wal` whose page size differs. `libsqlite3-sys` 0.40 builds
    /// `bundled-sqlcipher` from `sqlcipher-src` 420 (SQLite 3.54.1). This asks the library that actually linked, on
    /// every platform, so a dependency change that brings back an older SQLite fails here.
    #[test]
    fn the_linked_sqlite_has_the_wal_page_size_fix() {
        let conn = Connection::open_in_memory().expect("open");
        let sqlite: String = conn
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
            .expect("sqlite_version()");
        let parts: Vec<u32> = sqlite
            .split('.')
            .map(|p| p.parse().expect("numeric version"))
            .collect();
        assert!(
            parts.as_slice() >= [3, 54, 0].as_slice(),
            "linked SQLite is {sqlite}, older than 3.54.0 (RUSTSEC-2026-0459). Did `libsqlite3-sys` \
             or `sqlcipher-src` move back?"
        );
        assert!(rusqlite::version_number() >= 3_054_000, "sqlite3_libversion_number() disagrees");
    }

    /// Existing users' databases were written by SQLCipher 4.6.1, and the upgrade must not strand them.
    ///
    /// The `pollis-sqlcipher` interop fixtures are exactly such files, written by this module's SQLCipher before #1797.
    /// Reading them back proves the new build still opens the old format, with the raw-key shape `open` uses.
    #[test]
    fn a_database_written_by_the_previous_sqlcipher_still_opens() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pollis-sqlcipher/tests/fixtures");
        for (name, key_pragma) in [
            ("openssl-passphrase.db", format!("PRAGMA key = '{FIXTURE_PASSPHRASE}'")),
            (
                "openssl-rawkey.db",
                format!("PRAGMA key = \"x'{}'\"", hex::encode(FIXTURE_RAW_KEY)),
            ),
        ] {
            // SQLCipher journals even on reads, so work on a copy.
            let path = dir.path().join(name);
            std::fs::copy(fixtures.join(name), &path).expect("copy fixture");
            let conn = Connection::open(&path).expect("open fixture");
            conn.execute_batch(&key_pragma).expect("apply key");
            let count: i64 = conn
                .query_row("SELECT count(*) FROM interop", [], |row| row.get(0))
                .unwrap_or_else(|e| panic!("{name}: the upgraded SQLCipher cannot read it: {e}"));
            assert_eq!(count, FIXTURE_ROWS, "{name}");
            let last: String = conn
                .query_row("SELECT body FROM interop WHERE id = ?1", [FIXTURE_ROWS], |row| row.get(0))
                .expect("read last row");
            assert_eq!(last, fixture_body(FIXTURE_ROWS), "{name}");
            let check: String = conn
                .query_row("PRAGMA cipher_integrity_check", [], |row| row.get(0))
                .optional()
                .expect("cipher_integrity_check")
                .unwrap_or_else(|| "ok".to_owned());
            assert_eq!(check, "ok", "{name}: page HMACs do not verify");
        }
    }

    /// The whitepaper's §7.0 provider table is a build outcome; on macOS an `OPENSSL_DIR` silently switches CommonCrypto to OpenSSL.
    ///
    /// Ask `PRAGMA cipher_provider`, so the documented and compiled providers agree.
    ///
    /// It answers only once the connection is keyed.
    #[test]
    fn the_crypto_provider_is_the_one_this_platform_documents() {
        let expected = if cfg!(any(target_os = "windows", target_os = "android")) {
            // `pollis-sqlcipher` (LibTomCrypt build over RustCrypto) reports upstream's name.
            "libtomcrypt"
        } else if cfg!(any(target_os = "macos", target_os = "ios")) {
            "commoncrypto"
        } else {
            "openssl"
        };

        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\"", hex::encode(TEST_KEY)))
            .expect("apply key");
        let provider: String = conn
            .query_row("PRAGMA cipher_provider", [], |row| row.get(0))
            .expect("query cipher_provider");
        let provider = provider.trim();

        assert_eq!(
            provider, expected,
            "SQLCipher was compiled against the `{provider}` crypto provider, but \
             docs/security-whitepaper.md §7.0 documents `{expected}` for this platform. Either \
             the build environment changed which provider libsqlite3-sys selected (an OPENSSL_* \
             variable on the build machine does exactly this on macOS), or §7.0 is now wrong."
        );
    }

    /// Where `pollis-core` is the only sqlite3, `sqlcipher_is_linked` must never switch encryption off.
    #[test]
    fn the_plaintext_gate_is_open_in_this_build() {
        let conn = Connection::open_in_memory().expect("open");
        assert!(
            sqlcipher_is_linked(&conn),
            "`sqlcipher_is_linked()` is false in pollis-core's own test binary, so \
             `destroy_plaintext_database` would decline to act. Nothing here links a second \
             sqlite3; if that changed, the local database is no longer encrypted either."
        );
    }

    /// #2233: pollis-core's own test binary links only SQLCipher, so the startup gate is open.
    #[test]
    fn require_sqlcipher_passes_where_sqlcipher_is_linked() {
        require_sqlcipher().expect("SQLCipher is the linked sqlite3 here");
    }

    /// Through [`LocalDb::open_for_user`], the real app path.
    ///
    /// `set_data_dir` is process-global: one shared dir, separated by user id.
    fn scratch_data_dir() -> &'static std::path::Path {
        static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let dir = crate::util::process_temp_dir("pollis-local-db");
            set_data_dir(&dir);
            dir
        })
    }

    fn db_file(user_id: &str) -> std::path::PathBuf {
        scratch_data_dir().join(format!("pollis_{user_id}.db"))
    }

    /// Every byte the database and its sidecars have on disk right now.
    fn on_disk_bytes(user_id: &str) -> Vec<u8> {
        let base = db_file(user_id);
        let mut bytes = std::fs::read(&base).expect("read database file");
        for suffix in DB_SIDECAR_SUFFIXES {
            let mut sidecar = base.as_os_str().to_owned();
            sidecar.push(suffix);
            if let Ok(extra) = std::fs::read(std::path::Path::new(&sidecar)) {
                bytes.extend_from_slice(&extra);
            }
        }
        bytes
    }

    const TEST_KEY: &[u8; 32] = b"pollis-local-db-test-key-32bytes";
    const WRONG_KEY: &[u8; 32] = b"pollis-local-db-test-key-32byteS";

    /// #1599: a stale notification-key escrow must fail the extension, not cost the history.
    #[test]
    fn a_headless_open_refuses_a_wrong_key_and_never_wipes() {
        let dir = tempfile::tempdir().expect("tempdir");
        const USER: &str = "headless-open";
        {
            let db = LocalDb::open_for_user_in(dir.path(), USER, TEST_KEY).expect("create");
            db.conn()
                .execute(
                    "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at)
                     VALUES ('m1', 'c1', 'u1', X'00', 'kept', '2024-01-01T00:00:00Z')",
                    [],
                )
                .expect("insert");
        }
        let wrong = [0x5Au8; 32];
        match LocalDb::open_existing_for_user_in(dir.path(), USER, &wrong, &per_section_lock()) {
            Err(Error::Database(rusqlite::Error::SqliteFailure(f, _))) => {
                assert_eq!(f.code, rusqlite::ErrorCode::NotADatabase);
            }
            Err(e) => panic!("expected NotADatabase, got {e}"),
            Ok(_) => panic!("a wrong key opened the database"),
        }
        assert!(
            LocalDb::open_existing_for_user_in(dir.path(), "nobody-here", TEST_KEY, &per_section_lock()).is_err(),
            "a missing database is an error, never created"
        );
        assert!(!dir.path().join("pollis_nobody-here.db").exists());
        let db = LocalDb::open_existing_for_user_in(dir.path(), USER, TEST_KEY, &per_section_lock()).expect("right key");
        let kept: String = db
            .conn()
            .query_row("SELECT content FROM message WHERE id = 'm1'", [], |r| r.get(0))
            .expect("history survives");
        assert_eq!(kept, "kept");
    }

    /// The whitepaper §7 claim, checked against the bytes.
    ///
    /// A pragma only proves the library; before #992 Windows wrote plaintext with every call succeeding.
    #[test]
    fn the_local_database_file_is_encrypted_at_rest() {
        const USER: &str = "encrypted-at-rest";
        const MARKER: &str = "TOP-SECRET-PLAINTEXT-MARKER-4f2a91";
        // Before the open: run alone (one process per test), nothing else has set the data dir yet.
        scratch_data_dir();

        {
            let db = LocalDb::open_for_user(USER, TEST_KEY).expect("open");
            db.conn()
                .execute(
                    "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at)
                     VALUES ('m1', 'c1', 'u1', X'00', ?1, '2024-01-01T00:00:00Z')",
                    rusqlite::params![MARKER],
                )
                .expect("insert");
            // Checkpoint the WAL so "on disk" means it.
            reclaim(db.conn()).expect("checkpoint");
        }

        let bytes = on_disk_bytes(USER);
        assert!(!bytes.is_empty(), "the database file is empty");

        assert!(
            !bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()),
            "the message body appears verbatim in {} bytes of pollis_{USER}.db — the local \
             database is NOT encrypted at rest",
            bytes.len()
        );

        let header = std::fs::read(db_file(USER)).expect("read database file");
        assert_ne!(
            &header[..16],
            SQLITE_PLAINTEXT_HEADER,
            "pollis_{USER}.db begins with the plaintext SQLite magic — `PRAGMA key` did nothing"
        );

        // The key must be what unlocks it.
        let unkeyed = Connection::open(db_file(USER)).expect("open unkeyed");
        assert!(
            unkeyed.query_row("SELECT count(*) FROM message", [], |r| r.get::<_, i64>(0)).is_err(),
            "an unkeyed connection read the message table"
        );
        drop(unkeyed);

        let wrong = Connection::open(db_file(USER)).expect("open");
        wrong
            .execute_batch(&format!("PRAGMA key = \"x'{}'\"", hex::encode(WRONG_KEY)))
            .expect("apply key");
        assert!(
            wrong.query_row("SELECT count(*) FROM message", [], |r| r.get::<_, i64>(0)).is_err(),
            "a connection with the wrong key read the message table"
        );
        drop(wrong);

        // The right key still works: encryption, not corruption.
        let reopened = LocalDb::open_for_user(USER, TEST_KEY).expect("reopen");
        let stored: String = reopened
            .conn()
            .query_row("SELECT content FROM message WHERE id = 'm1'", [], |row| row.get(0))
            .expect("message survived the round trip");
        assert_eq!(stored, MARKER);
    }

    /// #992: a plaintext DB left by an old build is destroyed on the next open.
    #[test]
    fn a_plaintext_database_is_destroyed_not_opened() {
        const USER: &str = "plaintext-legacy";
        const MARKER: &str = "LEGACY-PLAINTEXT-MARKER-8b3c07";

        std::fs::create_dir_all(scratch_data_dir()).expect("data dir");
        let path = db_file(USER);

        // A pre-#992 Windows DB: SQLCipher linked, never keyed.
        {
            let plain = Connection::open(&path).expect("create plaintext db");
            plain.execute_batch("CREATE TABLE kv (key TEXT PRIMARY KEY, value TEXT)").unwrap();
            plain
                .execute("INSERT INTO kv (key, value) VALUES ('secret', ?1)", rusqlite::params![
                    MARKER
                ])
                .unwrap();
        }
        assert!(is_plaintext_sqlite(&path).unwrap(), "the fixture is not a plaintext database");

        let db = LocalDb::open_for_user(USER, TEST_KEY).expect("open over a plaintext database");
        db.conn()
            .execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, sent_at)
                 VALUES ('m1', 'c1', 'u1', X'00', '2024-01-01T00:00:00Z')",
                [],
            )
            .expect("the recreated database is usable");
        reclaim(db.conn()).expect("checkpoint");
        drop(db);

        assert!(!is_plaintext_sqlite(&path).unwrap(), "the database is still plaintext");
        let bytes = on_disk_bytes(USER);
        assert!(
            !bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()),
            "the old plaintext row is still readable on disk"
        );

        // Idempotent on an encrypted DB.
        let again = LocalDb::open_for_user(USER, TEST_KEY).expect("reopen");
        let count: i64 =
            again.conn().query_row("SELECT count(*) FROM message", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1, "the second open wiped a perfectly good encrypted database");
    }

    /// The disposal helper on its own, over the cases `open_at` hands it.
    #[test]
    fn destroying_a_plaintext_database_is_narrow_and_idempotent() {
        let dir = tempfile::Builder::new().prefix("plaintext-probe").tempdir().unwrap();

        let missing = dir.path().join("absent.db");
        destroy_plaintext_database(&missing).expect("absent file");
        assert!(!missing.exists());

        let stub = dir.path().join("stub.db");
        std::fs::write(&stub, b"SQLite").unwrap();
        destroy_plaintext_database(&stub).expect("short file");
        assert!(stub.exists(), "a file too short to be a database was deleted");

        let other = dir.path().join("notes.txt");
        std::fs::write(&other, b"this is not a database, it is a note about one").unwrap();
        destroy_plaintext_database(&other).expect("non-database");
        assert!(other.exists(), "an unrelated file was deleted");

        let plain = dir.path().join("plain.db");
        std::fs::write(&plain, {
            let mut bytes = SQLITE_PLAINTEXT_HEADER.to_vec();
            bytes.extend_from_slice(b"pages full of message bodies");
            bytes
        })
        .unwrap();
        let wal = dir.path().join("plain.db-wal");
        std::fs::write(&wal, b"recently written pages, also in the clear").unwrap();
        destroy_plaintext_database(&plain).expect("plaintext database");
        assert!(!plain.exists(), "the plaintext database survived");
        assert!(!wal.exists(), "the plaintext WAL survived");
        destroy_plaintext_database(&plain).expect("second run must be a no-op");
    }

    /// #825: gaining `message.thread_id` must NOT cost the user their history.
    /// Runs `open_at`'s upgrade steps on the pre-thread shape; a version bump instead would fail this.
    #[test]
    fn additive_column_preserves_existing_history() {
        let conn = Connection::open_in_memory().expect("open");

        conn.execute_batch(
            "CREATE TABLE message (
                 id TEXT PRIMARY KEY,
                 conversation_id TEXT NOT NULL,
                 sender_id TEXT NOT NULL,
                 ciphertext BLOB NOT NULL,
                 content TEXT,
                 reply_to_id TEXT,
                 sent_at TEXT NOT NULL,
                 received_at TEXT NOT NULL DEFAULT (datetime('now')),
                 delivered INTEGER NOT NULL DEFAULT 0,
                 edited_at TEXT,
                 deleted_at TEXT
             );
             CREATE TABLE mls_kv (k TEXT PRIMARY KEY, v BLOB NOT NULL);",
        )
        .expect("legacy schema");

        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at)
             VALUES ('old1', 'conv1', 'user1', X'deadbeef', 'from before threads', '2024-01-01T00:00:00Z')",
            [],
        )
        .expect("seed history");
        conn.execute(
            "INSERT INTO mls_kv (k, v) VALUES ('group_state', X'c0ffee')",
            [],
        )
        .expect("seed mls state");

        add_missing_columns(&conn).expect("additive columns");
        apply_local_schema(&conn).expect("schema batch");

        let (content, thread_id): (String, Option<String>) = conn
            .query_row(
                "SELECT content, thread_id FROM message WHERE id = 'old1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("pre-existing message still present");
        assert_eq!(content, "from before threads");
        assert_eq!(thread_id, None, "pre-thread messages are not in a thread");

        // MLS state survived too.
        let mls: Vec<u8> = conn
            .query_row("SELECT v FROM mls_kv WHERE k = 'group_state'", [], |row| {
                row.get(0)
            })
            .expect("mls state still present");
        assert_eq!(mls, vec![0xc0, 0xff, 0xee]);

        // Usable, and re-running is a no-op.
        add_missing_columns(&conn).expect("second run must be idempotent");
        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, thread_id, sent_at)
             VALUES ('new1', 'conv1', 'user1', X'01', 'reply', 'old1', '2024-01-02T00:00:00Z')",
            [],
        )
        .expect("thread_id is writable");

        // #1335: existing history reads as delivered.
        let send_state: Option<String> = conn
            .query_row("SELECT send_state FROM message WHERE id = 'old1'", [], |row| row.get(0))
            .expect("send_state is readable on an upgraded DB");
        assert_eq!(send_state, None, "pre-outbox history is delivered history");
        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, send_state)
             VALUES ('new2', 'conv1', 'user1', X'', 'queued', '2024-01-03T00:00:00Z', 'pending')",
            [],
        )
        .expect("send_state is writable on an upgraded DB");
    }

    /// #1335: an unsent row is always a real message of ours with content.
    #[test]
    fn send_state_admits_only_unsent_real_messages() {
        let db = db();
        let conn = db.conn();
        let insert = |id: &str, content: Option<&str>, undecryptable: Option<&str>, state: Option<&str>| {
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, undecryptable, send_state)
                 VALUES (?1, 'c1', 'u1', X'', ?2, '2024-01-01T00:00:00Z', ?3, ?4)",
                rusqlite::params![id, content, undecryptable, state],
            )
        };
        insert("ok-pending", Some("hi"), None, Some("pending")).expect("pending is admitted");
        insert("ok-failed", Some("hi"), None, Some("failed")).expect("failed is admitted");
        insert("ok-sent", Some("hi"), None, None).expect("delivered is admitted");
        assert!(insert("bad-state", Some("hi"), None, Some("sending")).is_err(), "unknown state");
        assert!(insert("bad-empty", None, None, Some("pending")).is_err(), "no content to send");
        assert!(
            insert("bad-placeholder", None, Some("failed"), Some("pending")).is_err(),
            "a placeholder is never ours to send"
        );
    }

    /// #1335: retention never evicts a message that is still waiting to send.
    #[test]
    fn eviction_spares_unsent_messages() {
        let db = db();
        let conn = db.conn();
        for (id, state) in [("old-sent", None), ("old-unsent", Some("failed"))] {
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, received_at, send_state)
                 VALUES (?1, 'c1', 'u1', X'', 'x', '2020-01-01T00:00:00Z', '2020-01-01 00:00:00', ?2)",
                rusqlite::params![id, state],
            )
            .unwrap();
        }
        set_message_retention_days(conn, 30).expect("set retention");
        let left: Vec<String> = conn
            .prepare("SELECT id FROM message ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(left, vec!["old-unsent".to_string()]);
    }

    /// #1568: a pre-sensitive outbox attachment upgrades as not sensitive; only 0 and 1 allowed.
    #[test]
    fn outbox_attachment_gains_sensitive_without_losing_queued_bytes() {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "CREATE TABLE outbox_attachment (
                 message_id   TEXT NOT NULL,
                 position     INTEGER NOT NULL CHECK (position >= 0),
                 filename     TEXT NOT NULL,
                 content_type TEXT NOT NULL,
                 data         BLOB NOT NULL,
                 blurhash     TEXT,
                 width        INTEGER,
                 height       INTEGER,
                 PRIMARY KEY (message_id, position)
             );",
        )
        .expect("legacy schema");
        conn.execute(
            "INSERT INTO outbox_attachment (message_id, position, filename, content_type, data)
             VALUES ('m1', 0, 'a.png', 'image/png', X'01')",
            [],
        )
        .expect("seed a queued attachment");

        add_missing_columns(&conn).expect("additive columns");
        apply_local_schema(&conn).expect("schema batch");
        add_missing_columns(&conn).expect("second run must be idempotent");

        let (data, sensitive): (Vec<u8>, bool) = conn
            .query_row(
                "SELECT data, sensitive FROM outbox_attachment WHERE message_id = 'm1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("queued bytes still present");
        assert_eq!(data, vec![0x01]);
        assert!(!sensitive, "an attachment queued before #1568 is not sensitive");
        let insert = |pos: i64, sensitive: i64| {
            conn.execute(
                "INSERT INTO outbox_attachment (message_id, position, filename, content_type, data, sensitive)
                 VALUES ('m1', ?1, 'b.png', 'image/png', X'02', ?2)",
                rusqlite::params![pos, sensitive],
            )
        };
        insert(1, 1).expect("sensitive is writable on an upgraded DB");
        assert!(insert(2, 2).is_err(), "sensitive is a boolean");
    }

    /// #1837: a queued attachment from before posters upgrades with no poster and keeps its bytes.
    #[test]
    fn outbox_attachment_gains_poster_without_losing_queued_bytes() {
        let conn = Connection::open_in_memory().expect("open");
        conn.execute_batch(
            "CREATE TABLE outbox_attachment (
                 message_id   TEXT NOT NULL,
                 position     INTEGER NOT NULL CHECK (position >= 0),
                 filename     TEXT NOT NULL,
                 content_type TEXT NOT NULL,
                 data         BLOB NOT NULL,
                 blurhash     TEXT,
                 width        INTEGER,
                 height       INTEGER,
                 sensitive    INTEGER NOT NULL DEFAULT 0 CHECK (sensitive IN (0, 1)),
                 PRIMARY KEY (message_id, position)
             );
             INSERT INTO outbox_attachment (message_id, position, filename, content_type, data)
             VALUES ('m1', 0, 'v.mp4', 'video/mp4', X'01');",
        )
        .expect("pre-poster schema");

        add_missing_columns(&conn).expect("additive columns");
        apply_local_schema(&conn).expect("schema batch");
        add_missing_columns(&conn).expect("second run must be idempotent");

        let (data, poster): (Vec<u8>, Option<String>) = conn
            .query_row(
                "SELECT data, poster FROM outbox_attachment WHERE message_id = 'm1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("the queued row survives");
        assert_eq!(data, vec![1]);
        assert_eq!(poster, None);
    }

    /// A fresh DB has no `message` table yet; that is not an error.
    #[test]
    fn additive_columns_tolerate_a_fresh_database() {
        let conn = Connection::open_in_memory().expect("open");
        add_missing_columns(&conn).expect("no such table must be tolerated");
        apply_local_schema(&conn).expect("schema batch");
        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, thread_id, sent_at)
             VALUES ('m1', 'c1', 'u1', X'00', 't1', '2024-01-01T00:00:00Z')",
            [],
        )
        .expect("fresh db has thread_id");
    }

    #[test]
    fn migration_creates_tables() {
        let db = db();
        let conn = db.conn();

        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, sent_at)
             VALUES ('m1', 'conv1', 'user1', X'deadbeef', '2024-01-01T00:00:00Z')",
            [],
        ).expect("message table exists");

        conn.execute(
            "INSERT INTO dm_conversation (id, peer_user_id) VALUES ('dm1', 'user2')",
            [],
        ).expect("dm_conversation table exists");

        // The Signal Protocol tables went in migration 000009.
    }

    #[test]
    fn message_insert_and_query_by_conversation() {
        let db = db();
        let conn = db.conn();

        for i in 1..=3u32 {
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at)
                 VALUES (?1, 'conv-a', 'sender1', X'00', ?2, ?3)",
                rusqlite::params![
                    format!("msg-{i}"),
                    format!("hello {i}"),
                    format!("2024-01-01T00:00:0{i}Z"),
                ],
            ).unwrap();
        }

        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, sent_at)
             VALUES ('other', 'conv-b', 'sender2', X'00', '2024-01-01T00:00:00Z')",
            [],
        ).unwrap();

        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM message WHERE conversation_id = 'conv-a'",
            [],
            |row| row.get(0),
        ).unwrap();

        assert_eq!(count, 3);
    }

    #[test]
    fn message_content_roundtrip() {
        let db = db();
        let conn = db.conn();
        let content = "Hello, world!";

        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at)
             VALUES ('m1', 'conv1', 'user1', X'00', ?1, '2024-01-01T00:00:00Z')",
            rusqlite::params![content],
        ).unwrap();

        let stored: String = conn.query_row(
            "SELECT content FROM message WHERE id = 'm1'",
            [],
            |row| row.get(0),
        ).unwrap();

        assert_eq!(stored, content);
    }

    #[test]
    fn dm_conversation_peer_must_be_unique() {
        let db = db();
        let conn = db.conn();

        conn.execute(
            "INSERT INTO dm_conversation (id, peer_user_id) VALUES ('dm1', 'peer-a')",
            [],
        ).unwrap();

        let result = conn.execute(
            "INSERT INTO dm_conversation (id, peer_user_id) VALUES ('dm2', 'peer-a')",
            [],
        );

        assert!(result.is_err(), "duplicate peer_user_id should violate UNIQUE constraint");
    }

    /// Insert with `received_at_sql` spliced as SQL (e.g. `datetime('now','-100 days')`).
    fn insert_message(conn: &Connection, id: &str, received_at_sql: &str) {
        conn.execute(
            &format!(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, sent_at, received_at)
                 VALUES (?1, 'conv-a', 'sender1', X'00', '2024-01-01T00:00:00Z', {received_at_sql})"
            ),
            rusqlite::params![id],
        )
        .unwrap();
    }

    fn message_ids(conn: &Connection) -> Vec<String> {
        let mut stmt = conn.prepare("SELECT id FROM message ORDER BY id").unwrap();
        let ids = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        ids
    }

    #[test]
    fn evicts_old_messages_keeps_recent() {
        let db = db();
        let conn = db.conn();
        insert_message(conn, "old", "datetime('now','-100 days')");
        insert_message(conn, "recent", "datetime('now','-1 day')");

        set_message_retention_days(conn, 30).unwrap();

        // An explicit sweep confirms idempotence.
        let deleted = evict_old_messages(conn).unwrap();
        assert_eq!(deleted, 0, "second sweep finds nothing new to delete");
        assert_eq!(message_ids(conn), vec!["recent".to_string()]);
    }

    #[test]
    fn retention_zero_is_no_op() {
        let db = db();
        let conn = db.conn();
        insert_message(conn, "old", "datetime('now','-1000 days')");

        assert_eq!(get_message_retention_days(conn).unwrap(), 0);
        assert_eq!(evict_old_messages(conn).unwrap(), 0);
        assert_eq!(message_ids(conn), vec!["old".to_string()]);
    }

    #[test]
    fn set_retention_triggers_immediate_sweep() {
        let db = db();
        let conn = db.conn();
        insert_message(conn, "old", "datetime('now','-100 days')");
        insert_message(conn, "recent", "datetime('now','-1 day')");

        // Setting the window evicts immediately.
        set_message_retention_days(conn, 90).unwrap();
        assert_eq!(get_message_retention_days(conn).unwrap(), 90);
        assert_eq!(message_ids(conn), vec!["recent".to_string()]);
    }

    #[test]
    fn set_retention_rejects_invalid_values() {
        let db = db();
        let conn = db.conn();
        assert!(set_message_retention_days(conn, 45).is_err());
        assert!(set_message_retention_days(conn, -1).is_err());
        for days in ALLOWED_RETENTION_DAYS {
            set_message_retention_days(conn, days).unwrap();
        }
    }

    /// The honest count: FTS5's per-document shadow table.
    fn fts_row_count(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM message_fts_docsize", [], |r| r.get(0))
            .expect("count message_fts_docsize")
    }

    /// Rows that SHOULD be indexed, by the definition the triggers encode.
    fn indexable_row_count(conn: &Connection) -> i64 {
        conn.query_row(
            "SELECT count(*) FROM message WHERE content IS NOT NULL AND deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .expect("count indexable messages")
    }

    /// Assert the invariant this whole design exists to make unbreakable.
    fn assert_index_matches(conn: &Connection, after: &str) {
        conn.execute_batch("INSERT INTO message_fts(message_fts) VALUES('integrity-check');")
            .unwrap_or_else(|e| panic!("integrity-check failed after {after}: {e}"));
        assert_eq!(
            fts_row_count(conn),
            indexable_row_count(conn),
            "index drifted after {after}"
        );
    }

    fn insert_indexable(conn: &Connection, id: &str, content: &str) {
        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, received_at)
             VALUES (?1, 'conv-fts', 'sender-1', X'00', ?2, '2026-01-01T00:00:00Z', datetime('now'))",
            rusqlite::params![id, content],
        )
        .expect("insert message");
    }

    /// **The invariant: the index cannot drift.**
    ///
    /// After EVERY write shape, FTS5 is consistent AND holds exactly the rows it should.
    ///
    /// The shapes: insert, edit, soft delete, moderator delete, retention eviction (the only hard DELETE).
    ///
    /// A future write path can't avoid the triggers, which is why indexing lives in the DB.
    #[test]
    fn the_search_index_cannot_drift() {
        let db = db();
        let conn = db.conn();
        assert_index_matches(conn, "an empty database");

        // 1. Insert.
        insert_indexable(conn, "m-1", "the quarterly budget review");
        insert_indexable(conn, "m-2", "lunch plans");
        insert_indexable(
            conn,
            "m-3",
            r#"{"_att":[{"key":"media/abc","url":"https://r2/abc","name":"deck.pdf"}],"_txt":"slides"}"#,
        );
        assert_index_matches(conn, "insert");

        // A row inserted already deleted never enters the index.
        conn.execute(
            "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, received_at, deleted_at)
             VALUES ('m-dead', 'conv-fts', 'sender-1', X'00', 'gone', '2026-01-01T00:00:00Z', datetime('now'), '2026-01-02T00:00:00Z')",
            [],
        )
        .expect("insert pre-deleted message");
        assert_index_matches(conn, "insert of an already-deleted message");

        // 2. Edit.
        conn.execute(
            "UPDATE message SET content = ?1, edited_at = ?2 WHERE id = ?3 AND deleted_at IS NULL",
            rusqlite::params!["the annual budget review", "2026-01-03T00:00:00Z", "m-1"],
        )
        .expect("edit");
        assert_index_matches(conn, "edit");
        // The old term must be GONE.
        let stale: i64 = conn
            .query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH 'quarterly'",
                [],
                |r| r.get(0),
            )
            .expect("match query");
        assert_eq!(stale, 0, "an edited-away term is still indexed");

        // 3. Soft delete — `content` set to NULL.
        conn.execute(
            "UPDATE message SET content = NULL, deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL",
            rusqlite::params!["2026-01-04T00:00:00Z", "m-2"],
        )
        .expect("soft delete");
        assert_index_matches(conn, "soft delete");

        // 4. Moderator delete, including a replayed double-delete.
        conn.execute(
            "UPDATE message SET content = NULL, deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL",
            rusqlite::params!["2026-01-05T00:00:00Z", "m-3"],
        )
        .expect("moderator delete");
        conn.execute(
            "UPDATE message SET content = NULL, deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL",
            rusqlite::params!["2026-01-06T00:00:00Z", "m-3"],
        )
        .expect("replayed moderator delete");
        assert_index_matches(conn, "moderator delete");

        // 5. Retention eviction, over indexed and un-indexed rows.
        insert_indexable(conn, "m-old", "ancient history worth finding");
        conn.execute(
            "UPDATE message SET received_at = datetime('now', '-400 days')",
            [],
        )
        .expect("age every row");
        assert_index_matches(conn, "ageing rows");
        set_message_retention_days(conn, 30).expect("set retention");
        assert_eq!(indexable_row_count(conn), 0, "eviction should have emptied the table");
        assert_index_matches(conn, "retention eviction");
    }

    /// The backfill must converge on the same invariant.
    ///
    /// Triggers dropped while inserting: every pre-#850 DB's first open.
    #[test]
    fn the_backfill_reaches_the_same_invariant() {
        let db = db();
        let conn = db.conn();
        conn.execute_batch(
            "DROP TRIGGER message_fts_ai; DROP TRIGGER message_fts_au; DROP TRIGGER message_fts_ad;",
        )
        .expect("drop triggers");

        for i in 0..50 {
            insert_indexable(conn, &format!("pre-{i}"), &format!("historic message {i}"));
        }
        assert_eq!(fts_row_count(conn), 0, "premise: nothing indexed yet");
        assert!(search_backfill_pending(conn).expect("pending"));

        conn.execute_batch(super::schema_sql())
            .expect("re-apply schema, restoring the triggers");
        while backfill_search_index_chunk(conn).expect("backfill chunk") > 0 {}
        finish_search_backfill(conn).expect("finish");

        assert!(!search_backfill_pending(conn).expect("pending"));
        assert_index_matches(conn, "backfill");
        let hits: i64 = conn
            .query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH 'historic'",
                [],
                |r| r.get(0),
            )
            .expect("match");
        assert_eq!(hits, 50);
    }

    /// Before backfill reaches a row, a contentless delete of it is SQLITE_CORRUPT, hence the docsize guard; eviction, edit and redaction must all succeed.
    #[test]
    fn pre_backfill_writes_do_not_corrupt_the_index() {
        let db = db();
        let conn = db.conn();
        conn.execute_batch(
            "DROP TRIGGER message_fts_ai; DROP TRIGGER message_fts_au; DROP TRIGGER message_fts_ad;",
        )
        .expect("drop triggers");
        for i in 0..10 {
            insert_indexable(conn, &format!("pre-{i}"), &format!("historic message {i}"));
        }
        conn.execute_batch(super::schema_sql())
            .expect("re-apply schema, restoring the triggers");
        assert_eq!(fts_row_count(conn), 0, "premise: index empty, rows unindexed");

        // Eviction over a fully-unindexed table (first post-upgrade open).
        conn.execute(
            "UPDATE message SET received_at = datetime('now', '-400 days') WHERE id = 'pre-0'",
            [],
        )
        .expect("age one row");
        set_message_retention_days(conn, 30).expect("eviction sweep over unindexed rows");
        // Only consistency holds until the backfill finishes.
        conn.execute_batch("INSERT INTO message_fts(message_fts) VALUES('integrity-check');")
            .expect("index consistent after pre-backfill eviction");

        // Edit of an unbackfilled row: the delete-half no-ops.
        conn.execute(
            "UPDATE message SET content = 'edited before backfill', edited_at = '2026-01-03T00:00:00Z'
             WHERE id = 'pre-1' AND deleted_at IS NULL",
            [],
        )
        .expect("pre-backfill edit");

        // Soft delete (and replay) of an unbackfilled row.
        for _ in 0..2 {
            conn.execute(
                "UPDATE message SET content = NULL, deleted_at = '2026-01-04T00:00:00Z'
                 WHERE id = 'pre-2' AND deleted_at IS NULL",
                [],
            )
            .expect("pre-backfill soft delete");
        }
        conn.execute("DELETE FROM message WHERE id = 'pre-3'", [])
            .expect("pre-backfill hard delete");
        conn.execute_batch("INSERT INTO message_fts(message_fts) VALUES('integrity-check');")
            .expect("index consistent after pre-backfill writes");

        while backfill_search_index_chunk(conn).expect("backfill chunk") > 0 {}
        finish_search_backfill(conn).expect("finish");
        assert_index_matches(conn, "backfill after pre-backfill writes");
        let edited: i64 = conn
            .query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH 'edited'",
                [],
                |r| r.get(0),
            )
            .expect("match");
        assert_eq!(edited, 1, "the pre-backfill edit must be indexed exactly once");
    }

    /// Damage the FTS5 structure so `integrity-check` fails, as a torn write would.
    fn corrupt_search_index(conn: &Connection) {
        conn.execute(
            "UPDATE message_fts_data SET block = X'00112233445566778899' WHERE id > 10",
            [],
        )
        .expect("corrupt fts data");
        assert!(!search_index_is_healthy(conn), "premise: the index is damaged");
    }

    fn kv_value(conn: &Connection, key: &str) -> Option<String> {
        super::kv_get(conn, key).expect("kv read")
    }

    /// #2175: a transform version other than this build's (or none recorded) always resets the
    /// index, whatever `integrity-check` would say, and the backfill refills it.
    #[test]
    fn a_changed_search_text_version_reindexes() {
        for stored in [None, Some("0")] {
            let db = db();
            let conn = db.conn();
            insert_indexable(conn, "m-1", "findable words");
            insert_indexable(conn, "m-2", "more findable words");
            finish_search_backfill(conn).expect("finish");
            match stored {
                Some(v) => {
                    conn.execute(
                        "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
                        rusqlite::params![super::SEARCH_TEXT_VERSION_KEY, v],
                    )
                    .expect("store old version");
                }
                None => {
                    conn.execute(
                        "DELETE FROM kv WHERE key = ?1",
                        rusqlite::params![super::SEARCH_TEXT_VERSION_KEY],
                    )
                    .expect("forget version");
                }
            }
            record_search_checked(conn, "build-a").expect("record");
            assert!(search_index_is_healthy(conn), "premise: a check would pass");

            let upkeep = search_index_upkeep(conn, "build-a").expect("upkeep");
            assert_eq!(upkeep, SearchUpkeep::Reset, "stored version {stored:?}");
            assert_eq!(
                kv_value(conn, super::SEARCH_TEXT_VERSION_KEY),
                Some(SEARCH_TEXT_VERSION.to_string())
            );
            assert_eq!(fts_row_count(conn), 0, "the old index is dropped");
            assert!(search_backfill_pending(conn).expect("pending"));

            while backfill_search_index_chunk(conn).expect("backfill chunk") > 0 {}
            finish_search_backfill(conn).expect("finish");
            assert_index_matches(conn, "a version reset and backfill");
            assert_eq!(
                search_index_upkeep(conn, "build-a").expect("upkeep"),
                SearchUpkeep::Skipped,
                "the reset is one-off"
            );
        }
    }

    /// #2175: `integrity-check` runs on the first open of each build only; a later open of the
    /// same build does not run it (a damaged index goes unseen), and the next build's does.
    #[test]
    fn the_integrity_check_runs_once_per_build() {
        let db = db();
        let conn = db.conn();
        insert_indexable(conn, "m-1", "findable");
        assert_eq!(search_index_upkeep(conn, "build-a").expect("upkeep"), SearchUpkeep::Reset);
        while backfill_search_index_chunk(conn).expect("backfill chunk") > 0 {}
        finish_search_backfill(conn).expect("finish");

        assert_eq!(search_index_upkeep(conn, "build-a").expect("upkeep"), SearchUpkeep::Checked);
        assert_eq!(kv_value(conn, super::SEARCH_CHECKED_BUILD_KEY).as_deref(), Some("build-a"));
        assert_eq!(search_index_upkeep(conn, "build-a").expect("upkeep"), SearchUpkeep::Skipped);

        // Damage the index: the same build doesn't look, which is what proves no check ran.
        corrupt_search_index(conn);
        assert_eq!(search_index_upkeep(conn, "build-a").expect("upkeep"), SearchUpkeep::Skipped);

        // A new build checks, finds the damage and repairs it.
        assert_eq!(search_index_upkeep(conn, "build-b").expect("upkeep"), SearchUpkeep::Repaired);
        assert_index_matches(conn, "auto-repair");
        assert_eq!(kv_value(conn, super::SEARCH_CHECKED_BUILD_KEY).as_deref(), Some("build-b"));
        assert_eq!(search_index_upkeep(conn, "build-b").expect("upkeep"), SearchUpkeep::Skipped);
    }

    /// #2175: the build is recorded only after a pass or a rebuild; a failed check that could
    /// not be repaired leaves it unrecorded, so the next open checks again.
    #[test]
    fn a_failed_check_is_never_recorded_as_passed() {
        let db = db();
        let conn = db.conn();
        insert_indexable(conn, "m-1", "findable");
        search_index_upkeep(conn, "build-a").expect("reset");
        while backfill_search_index_chunk(conn).expect("backfill chunk") > 0 {}
        finish_search_backfill(conn).expect("finish");
        corrupt_search_index(conn);

        // The rebuild cannot run: the table its backfill reads is gone.
        conn.execute_batch("DROP TABLE message_fts_docsize")
            .expect("break the rebuild");
        assert!(search_index_upkeep(conn, "build-a").is_err());
        assert_eq!(kv_value(conn, super::SEARCH_CHECKED_BUILD_KEY), None);
    }

    /// The build id changes with the commit, not only the crate version (which releases don't bump).
    #[test]
    fn the_build_id_names_the_commit() {
        let id = search_build_id();
        assert!(id.starts_with(concat!(env!("CARGO_PKG_VERSION"), "+")), "{id}");
        if let Some(commit) = option_env!("POLLIS_GIT_COMMIT") {
            assert!(id.ends_with(commit), "{id}");
        }
    }

    /// Rebuild must be safe at any time, even on a healthy index.
    #[test]
    fn rebuilding_the_index_is_idempotent() {
        let db = db();
        let conn = db.conn();
        insert_indexable(conn, "m-1", "findable");
        assert!(search_index_is_healthy(conn));

        super::rebuild_search_index(conn).expect("rebuild");
        assert_index_matches(conn, "rebuild");

        super::rebuild_search_index(conn).expect("second rebuild");
        assert_index_matches(conn, "a second rebuild");

        let hits: i64 = conn
            .query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH 'findable'",
                [],
                |r| r.get(0),
            )
            .expect("match");
        assert_eq!(hits, 1);
    }

    /// End to end: proves the scalar function is registered where the triggers run.
    #[test]
    fn the_indexed_body_is_the_transformed_one() {
        let db = db();
        let conn = db.conn();
        insert_indexable(
            conn,
            "m-att",
            r#"{"_att":[{"key":"media/9f3c1a2b","url":"https://r2/9f3c1a2b","name":"Q3-budget.xlsx","hash":"deadbeef"}],"_txt":"here you go"}"#,
        );

        let matches = |expr: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH ?1",
                rusqlite::params![expr],
                |r| r.get(0),
            )
            .expect("match query")
        };
        assert_eq!(matches("\"Q3-budget.xlsx\""), 1, "filename should be findable");
        assert_eq!(matches("\"9f3c1a2b\""), 0, "R2 key must not be findable");
        assert_eq!(matches("\"deadbeef\""), 0, "content hash must not be findable");
        assert_eq!(matches("\"zzpollisatt\""), 1, "has:attachment sentinel");
    }

    #[test]
    fn auto_vacuum_in_place_upgrade() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA auto_vacuum=NONE;").unwrap();
        apply_local_schema(&conn).unwrap();
        let before: i64 = conn
            .query_row("PRAGMA auto_vacuum;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(before, 0, "starts as NONE");

        ensure_incremental_auto_vacuum(&conn).unwrap();

        let after: i64 = conn
            .query_row("PRAGMA auto_vacuum;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(after, 2, "converted to INCREMENTAL (2)");
    }

    #[test]
    fn reclaim_runs_after_delete() {
        let db = db();
        let conn = db.conn();
        insert_message(conn, "m1", "datetime('now','-100 days')");
        conn.execute("DELETE FROM message", []).unwrap();
        reclaim(conn).expect("reclaim should succeed after a delete");
    }

    /// Rows big enough to span many pages, received `age_days` ago.
    fn insert_bulky_messages(conn: &Connection, prefix: &str, n: usize, age_days: i64) {
        for i in 0..n {
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at, received_at)
                 VALUES (?1, 'conv-a', 'sender1', zeroblob(3000), ?2, '2024-01-01T00:00:00Z', datetime('now', ?3))",
                rusqlite::params![format!("{prefix}-{i}"), "x".repeat(500), format!("-{age_days} days")],
            )
            .unwrap();
        }
    }

    fn pages(conn: &Connection) -> (i64, i64) {
        (
            conn.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap(),
            free_page_count(conn).unwrap(),
        )
    }

    /// #2176: `reclaim` used `execute_batch`, which steps `incremental_vacuum` once and so freed
    /// ONE page. Every free page must go, and the database must get that much smaller.
    #[test]
    fn reclaim_frees_every_free_page() {
        let db = db();
        let conn = db.conn();
        insert_bulky_messages(conn, "old", 400, 100);
        conn.execute("DELETE FROM message", []).unwrap();
        let (before_pages, before_free) = pages(conn);
        assert!(before_free > 100, "premise: the delete left many free pages ({before_free})");

        reclaim(conn).unwrap();
        let (after_pages, after_free) = pages(conn);
        assert_eq!(after_free, 0, "free pages left behind");
        assert_eq!(after_pages, before_pages - before_free, "the database did not shrink");
    }

    /// #2176: the bounded form frees exactly its chunk, so unlock's drain has a known cost per step.
    #[test]
    fn a_bounded_reclaim_frees_exactly_its_chunk() {
        let db = db();
        let conn = db.conn();
        insert_bulky_messages(conn, "old", 400, 100);
        conn.execute("DELETE FROM message", []).unwrap();
        let (_, free) = pages(conn);
        assert!(free > 30, "premise: more free pages than one chunk");

        assert_eq!(reclaim_free_pages(conn, Some(25)).unwrap(), 25);
        assert_eq!(pages(conn).1, free - 25);
        let rest = reclaim_free_pages(conn, None).unwrap();
        assert_eq!(rest as i64, free - 25);
        assert_eq!(pages(conn).1, 0);
        assert_eq!(reclaim_free_pages(conn, Some(25)).unwrap(), 0, "nothing left to free");
    }

    /// #2176: unlock's sweep only deletes (the drain runs later, in chunks, off the unlock path);
    /// a retention change drains at once. Neither touches `mls_kv`.
    #[test]
    fn eviction_defers_the_drain_and_a_retention_change_does_not() {
        let db = db();
        let conn = db.conn();
        for k in 0..20 {
            conn.execute(
                "INSERT INTO mls_kv (scope, key, value) VALUES ('s', ?1, zeroblob(2000))",
                rusqlite::params![format!("k{k}").into_bytes()],
            )
            .unwrap();
        }
        let mls_rows = |c: &Connection| -> i64 { c.query_row("SELECT count(*) FROM mls_kv", [], |r| r.get(0)).unwrap() };
        insert_bulky_messages(conn, "old", 300, 100);
        insert_bulky_messages(conn, "new", 20, 1);
        conn.execute(
            "INSERT INTO ui_state (key, value, updated_at) VALUES (?1, '30', datetime('now'))",
            rusqlite::params![RETENTION_KEY],
        )
        .unwrap();

        assert_eq!(evict_old_messages(conn).unwrap(), 300);
        assert!(pages(conn).1 > 100, "the unlock sweep must leave the drain to the background");
        assert_eq!(message_ids(conn).len(), 20);
        assert_eq!(mls_rows(conn), 20);

        insert_bulky_messages(conn, "old2", 300, 100);
        set_message_retention_days(conn, 30).unwrap();
        assert_eq!(pages(conn).1, 0, "a retention change hands the space back before returning");
        assert_eq!(message_ids(conn).len(), 20);
        assert_eq!(mls_rows(conn), 20);
    }

    /// #2176: on a real file, the drain plus the WAL truncate makes the file on disk smaller.
    #[test]
    fn the_database_file_shrinks_after_retention() {
        let dir = tempfile::tempdir().expect("tempdir");
        const USER: &str = "shrink";
        let db = LocalDb::open_for_user_in(dir.path(), USER, TEST_KEY).expect("create");
        let conn = db.conn();
        insert_bulky_messages(conn, "old", 600, 100);
        insert_bulky_messages(conn, "new", 50, 1);
        checkpoint_truncate(conn).unwrap();
        let path = dir.path().join(format!("pollis_{USER}.db"));
        let full = std::fs::metadata(&path).unwrap().len();

        set_message_retention_days(conn, 30).unwrap();
        let after = std::fs::metadata(&path).unwrap().len();
        assert!(after * 3 < full, "file {full} B -> {after} B: retention did not shrink it");
        assert_eq!(message_ids(conn).len(), 50);
    }

    /// Test-only path-based mirror; production resolves a path once.
    fn is_plaintext_sqlite(path: &std::path::Path) -> Result<bool> {
        match open_regular_no_follow(path)? {
            Target::Regular(mut f, _) => starts_with_plaintext_header(&mut f, path),
            _ => Ok(false),
        }
    }

    /// A symlink planted at the database path must not aim the shredder at
    /// whatever it points to.
    ///
    /// The old path followed a symlink for find/zero/truncate but not for delete, destroying the target.
    #[test]
    #[cfg(unix)]
    fn a_symlink_at_the_database_path_never_reaches_its_target() {
        const USER: &str = "symlink-victim";
        let dir = scratch_data_dir();
        let victim = dir.join("someone-elses-notes.db");

        // A plaintext SQLite file, so only the symlink check protects it.
        let mut bytes = SQLITE_PLAINTEXT_HEADER.to_vec();
        bytes.extend_from_slice(b"pages the user cares about");
        std::fs::write(&victim, &bytes).expect("write victim");

        let link = db_file(USER);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&victim, &link).expect("plant symlink");

        assert!(
            !destroy_plaintext_database(&link).expect("disposal must not fail"),
            "the disposal path acted on a symlink"
        );
        assert_eq!(
            std::fs::read(&victim).expect("victim still readable"),
            bytes,
            "the shredder followed a symlink and destroyed its target"
        );

        // The open path may remove the LINK, but the target must come through byte-identical.
        let db = LocalDb::open_for_user(USER, TEST_KEY).expect("open over a planted symlink");
        drop(db);
        assert_eq!(
            std::fs::read(&victim).expect("victim still readable"),
            bytes,
            "opening the local database destroyed the symlink's target"
        );
        assert!(
            !std::fs::symlink_metadata(&link).expect("db path exists").is_symlink(),
            "the database path is still a symlink, so the next open writes through it"
        );
    }

    /// A directory (or anything else that is not a regular file) at the
    /// database path is left alone by the narrow disposal helper too.
    #[test]
    fn a_directory_at_the_database_path_is_left_alone() {
        let dir = scratch_data_dir().join("not-a-file.db");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create directory");
        assert!(!destroy_plaintext_database(&dir).expect("must not fail"));
        assert!(dir.is_dir(), "a directory at the database path was removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Windows half-state, exercised where it can be provoked.
    ///
    /// The Windows VFS can fail the unlink after zeroing; a read-only parent dir reproduces it on unix.
    #[test]
    #[cfg(unix)]
    fn an_unlink_that_fails_after_the_shred_is_tolerated() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch_data_dir().join("readonly-parent");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("pollis_locked.db");
        let mut bytes = SQLITE_PLAINTEXT_HEADER.to_vec();
        bytes.extend_from_slice(b"message bodies, in the clear");
        std::fs::write(&path, &bytes).expect("write plaintext db");

        // Deny unlink on the dir while the file stays writable.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))
            .expect("chmod dir");
        // Root ignores the mode; skip.
        let root_ignores_the_mode = std::fs::write(dir.join("probe"), b"x").is_ok();
        if root_ignores_the_mode {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let destroyed = destroy_plaintext_database(&path)
            .expect("a failed unlink after a successful shred must not be an error");
        assert!(destroyed, "the caller must be told the database is gone");
        assert_eq!(
            std::fs::metadata(&path).expect("file still there").len(),
            0,
            "the plaintext must be gone even when the file could not be unlinked"
        );

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `sqlcipher_is_linked`-declined fallback: `open_at` reaches
    /// `NotADatabase`, wipes, and must take the sidecars with it.
    ///
    /// It used to remove only the main file, leaving a plaintext `-wal` beside the new DB.
    #[test]
    fn wiping_an_unusable_database_takes_the_sidecars_with_it() {
        const USER: &str = "unusable-with-sidecars";
        let path = db_file(USER);
        let _ = std::fs::remove_file(&path);

        // Undecryptable under our key, so the version probe hits `NotADatabase`.
        std::fs::write(&path, b"not a database under any key at all").expect("write");
        let wal = std::path::PathBuf::from({
            let mut s = path.as_os_str().to_owned();
            s.push("-wal");
            s
        });
        const MARKER: &str = "WAL-PLAINTEXT-MARKER-6c1d40";
        std::fs::write(&wal, MARKER).expect("write wal");

        let db = LocalDb::open_for_user(USER, TEST_KEY).expect("open replaces the unusable file");
        drop(db);

        let leftover = std::fs::read(&wal).unwrap_or_default();
        assert!(
            !leftover.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()),
            "the stale plaintext WAL survived the wipe"
        );
    }

    /// SQLite's own files: `open_at` is the only place to tighten them.
    #[test]
    #[cfg(unix)]
    fn the_database_and_its_sidecars_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        const USER: &str = "owner-only-db";
        // Before the open: run alone (one process per test), nothing else has set the data dir yet.
        scratch_data_dir();
        let db = LocalDb::open_for_user(USER, TEST_KEY).expect("open");
        db.conn()
            .execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, sent_at)
                 VALUES ('m1', 'c1', 'u1', X'00', '2024-01-01T00:00:00Z')",
                [],
            )
            .expect("insert so the WAL exists");

        let base = db_file(USER);
        let mut checked = 0;
        let mut paths = vec![base.clone()];
        paths.extend(DB_SIDECAR_SUFFIXES.iter().map(|s| sidecar_path(&base, s)));
        for path in paths {
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            assert_eq!(
                meta.permissions().mode() & 0o777,
                0o600,
                "{path:?} is readable by other local users"
            );
            checked += 1;
        }
        assert!(
            checked >= 2,
            "expected the database and at least one sidecar to exist, checked {checked}"
        );

        assert_eq!(
            std::fs::symlink_metadata(scratch_data_dir())
                .expect("data dir")
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "the data directory itself is traversable by other local users"
        );
    }

    /// The passphrase for `openssl-passphrase.db`; duplicated in `pollis-sqlcipher/tests/sqlcipher.rs`.
    const FIXTURE_PASSPHRASE: &str = "pollis-interop-fixture-passphrase";
    /// The raw key for `openssl-rawkey.db`, as [`LocalDb::open_for_user`] uses.
    const FIXTURE_RAW_KEY: &[u8; 32] = b"pollis-interop-fixture-key-32byt";
    /// Enough rows to span several pages.
    const FIXTURE_ROWS: i64 = 64;

    /// Deterministic, so the reader asserts exact values.
    fn fixture_body(id: i64) -> String {
        format!("interop-row-{id:03}-{}", "ab".repeat(96))
    }

    /// Regenerates the cross-provider fixtures that
    /// `pollis-sqlcipher/tests/sqlcipher.rs` reads.
    ///
    /// # Why this lives here and not in `pollis-sqlcipher`
    ///
    /// A **different implementation** must write it: a self-generated round trip would hide a wrong KDF.
    ///
    /// Here SQLCipher uses system OpenSSL/CommonCrypto, an independent implementation.
    ///
    /// # Regenerating
    ///
    /// Ignored: it writes into the source tree. Re-run only if the fixtures deliberately change:
    ///
    /// ```text
    /// cargo test -p pollis-core --lib --no-default-features \
    ///     -- --ignored db::local::tests::regenerate_the_cross_provider_fixtures --nocapture
    /// ```
    ///
    /// Not on Windows, where `pollis-core` links `pollis-sqlcipher` itself and would self-check.
    #[test]
    #[cfg(not(target_os = "windows"))]
    #[ignore = "writes fixtures into the source tree; run deliberately"]
    fn regenerate_the_cross_provider_fixtures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../pollis-sqlcipher/tests/fixtures");
        std::fs::create_dir_all(&dir).expect("create fixtures dir");

        for (name, key_pragma) in [
            ("openssl-passphrase.db", format!("PRAGMA key = '{FIXTURE_PASSPHRASE}'")),
            (
                "openssl-rawkey.db",
                format!("PRAGMA key = \"x'{}'\"", hex::encode(FIXTURE_RAW_KEY)),
            ),
        ] {
            let path = dir.join(name);
            let _ = std::fs::remove_file(&path);

            let conn = Connection::open(&path).expect("open fixture");
            conn.execute_batch(&key_pragma).expect("apply key");
            // Rollback journal, so the fixture is one self-contained file.
            conn.execute_batch("PRAGMA journal_mode = DELETE").expect("journal mode");
            conn.execute_batch(
                "CREATE TABLE interop (id INTEGER PRIMARY KEY, body TEXT NOT NULL)",
            )
            .expect("create table");
            for id in 1..=FIXTURE_ROWS {
                conn.execute(
                    "INSERT INTO interop (id, body) VALUES (?1, ?2)",
                    rusqlite::params![id, fixture_body(id)],
                )
                .expect("insert");
            }
            drop(conn);

            let bytes = std::fs::read(&path).expect("read fixture");
            assert_ne!(
                &bytes[..16],
                SQLITE_PLAINTEXT_HEADER,
                "{name} was written in plaintext — this build's SQLCipher is not encrypting"
            );
            println!("wrote {} ({} bytes)", path.display(), bytes.len());
        }
    }
}

/// #2171 / #2172: the message indexes are built by the app's own open only, under the state
/// lock, best-effort, create first and drop last.
#[cfg(test)]
mod message_index_tests {
    use super::*;
    use crate::notify::lock::{tests::GATE_TESTS, StateLock};

    const USER: &str = "index-user";
    const KEY: &[u8; 32] = b"pollis-index-upgrade-test-key-32";
    const OLD_INDEX_DDL: &str =
        "CREATE INDEX IF NOT EXISTS idx_message_conversation ON message(conversation_id, sent_at)";

    fn names(db: &LocalDb) -> Vec<String> {
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'message' ORDER BY 1",
            )
            .unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    }

    fn has(db: &LocalDb, name: &str) -> bool {
        names(db).iter().any(|n| n == name)
    }

    /// A database as the build before this change left it: the old conversation index, none of
    /// the new ones, and some messages.
    fn pre_upgrade_db(dir: &std::path::Path) {
        let db = LocalDb::open_for_user_in(dir, USER, KEY).expect("create");
        let conn = db.conn();
        for (name, _) in MESSAGE_INDEXES {
            conn.execute_batch(&format!("DROP INDEX IF EXISTS {name}")).unwrap();
        }
        conn.execute_batch(OLD_INDEX_DDL).unwrap();
        for i in 0..50 {
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, thread_id, sent_at)
                 VALUES (?1, ?2, 'u', X'00', 'x', ?3, '2026-01-01T00:00:00Z')",
                rusqlite::params![
                    format!("m{i:02}"),
                    format!("c{}", i % 3),
                    (i % 7 == 0).then_some("m00")
                ],
            )
            .unwrap();
        }
    }

    fn assert_pre_upgrade(db: &LocalDb) {
        assert!(has(db, RETIRED_MESSAGE_INDEX), "{:?}", names(db));
        for (name, _) in MESSAGE_INDEXES {
            assert!(!has(db, name), "{name} built: {:?}", names(db));
        }
    }

    fn assert_upgraded(db: &LocalDb) {
        for retired in RETIRED_MESSAGE_INDEXES {
            assert!(!has(db, retired), "{retired} kept: {:?}", names(db));
        }
        for (name, _) in MESSAGE_INDEXES {
            assert!(has(db, name), "{name} missing: {:?}", names(db));
        }
    }

    #[test]
    fn a_fresh_app_open_builds_the_indexes_and_retires_the_old_one() {
        let _serial = GATE_TESTS.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
        assert_upgraded(&db);
    }

    /// The headless readers (notification and share extensions, the resume reopen) never build.
    #[test]
    fn a_headless_open_never_builds_an_index() {
        let _serial = GATE_TESTS.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        pre_upgrade_db(dir.path());
        let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock()).unwrap();
        assert_pre_upgrade(&db);
        drop(db);
        let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
        assert_upgraded(&db);
    }

    /// A headless holder of the state lock and an upgrading open exclude each other: with the
    /// extension holding it the build is skipped (and the open still succeeds); during the build
    /// the app holds it, so the extension cannot start.
    #[test]
    fn the_build_and_a_headless_lock_holder_are_mutually_exclusive() {
        let _serial = GATE_TESTS.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        pre_upgrade_db(dir.path());

        let headless = StateLock::try_acquire_in(dir.path()).unwrap().expect("headless holds it");
        let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).expect("the unlock is never refused");
        assert_pre_upgrade(&db);
        drop(db);
        drop(headless);

        let path = dir.path().to_path_buf();
        let saw = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = saw.clone();
        DURING_INDEX_BUILD.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                assert!(
                    StateLock::try_acquire_in(&path).unwrap().is_none(),
                    "an extension could take the state lock during the build"
                );
                seen.set(true);
            }))
        });
        let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
        DURING_INDEX_BUILD.with(|h| *h.borrow_mut() = None);
        assert!(saw.get(), "the build ran without the hook");
        assert_upgraded(&db);
        drop(db);
        assert!(
            StateLock::try_acquire_in(dir.path()).unwrap().is_some(),
            "the lock is released after the build"
        );
    }

    /// A failed build (here: the name is taken, as a full disk or a busy file would fail it) is
    /// logged and skipped: the unlock opens, the old index stays, and the next open finishes.
    #[test]
    fn a_failed_build_never_blocks_the_open_and_keeps_the_old_index() {
        let _serial = GATE_TESTS.blocking_lock();
        for (blocked, _) in MESSAGE_INDEXES {
            let dir = tempfile::tempdir().unwrap();
            pre_upgrade_db(dir.path());
            {
                let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock()).unwrap();
                db.conn()
                    .execute_batch(&format!("CREATE VIEW {blocked} AS SELECT 1"))
                    .unwrap();
            }
            let db =
                LocalDb::open_for_user_in(dir.path(), USER, KEY).expect("the unlock is never refused");
            assert!(
                has(&db, RETIRED_MESSAGE_INDEX),
                "old index dropped after a failed build: {:?}",
                names(&db)
            );
            assert!(!has(&db, blocked));
            db.conn().execute_batch(&format!("DROP VIEW {blocked}")).unwrap();
            drop(db);
            let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
            assert_upgraded(&db);
        }
    }

    /// A database the previous build upgraded (#2171's order index, without `origin_source_id`)
    /// gets the #2429 order index on the next open, and the old one is dropped after it.
    #[test]
    fn the_order_index_without_the_origin_column_is_replaced() {
        let _serial = GATE_TESTS.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        {
            let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
            let conn = db.conn();
            conn.execute_batch("DROP INDEX IF EXISTS idx_message_conversation_order_v2").unwrap();
            conn.execute_batch(
                "CREATE INDEX idx_message_conversation_order
                     ON message(conversation_id, sent_at, id, sender_id, deleted_at)",
            )
            .unwrap();
        }
        let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
        assert_upgraded(&db);
    }

    /// Killed after a CREATE and before the DROP (or between the two CREATEs): the old index is
    /// still there, and the next open finishes the job.
    #[test]
    fn a_crash_between_create_and_drop_is_harmless() {
        let _serial = GATE_TESTS.blocking_lock();
        for done in 1..=MESSAGE_INDEXES.len() {
            let dir = tempfile::tempdir().unwrap();
            pre_upgrade_db(dir.path());
            {
                let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock()).unwrap();
                for (_, create) in &MESSAGE_INDEXES[..done] {
                    db.conn().execute_batch(create).unwrap();
                }
                assert!(has(&db, RETIRED_MESSAGE_INDEX));
            }
            let db = LocalDb::open_for_user_in(dir.path(), USER, KEY).unwrap();
            assert_upgraded(&db);
        }
    }
}

/// The owed-receipt table on a headless open (`ensure_receipt_owed_headless`).
#[cfg(test)]
mod receipt_owed_open_tests {
    use super::*;
    use crate::commands::messages::owed_table_exists;
    use crate::notify::lock::tests::{ProcessHold, GATE_TESTS};
    use crate::notify::lock::{LockPolicy, SharedStateLock};

    const USER: &str = "owed-user";
    const KEY: &[u8; 32] = b"pollis-owed-receipt-test-key-32b";

    /// A file the app last opened before the upgrade: no owed-receipt table.
    fn pre_upgrade_db(dir: &std::path::Path) {
        let db = LocalDb::open_for_user_in(dir, USER, KEY).expect("create");
        db.conn().execute_batch("DROP TABLE receipt_owed").unwrap();
    }

    fn owed(db: &LocalDb) -> i64 {
        db.conn()
            .query_row("SELECT COUNT(*) FROM receipt_owed", [], |r| r.get(0))
            .unwrap()
    }

    /// The notification extension's open (it already holds the state lock) and the share
    /// extension's (it takes it) both create the table, so what they store owes its receipt.
    #[test]
    fn a_headless_open_creates_the_table() {
        let _serial = GATE_TESTS.blocking_lock();
        for policy in [LockPolicy::HeldByCaller, LockPolicy::PerSection] {
            let dir = tempfile::tempdir().unwrap();
            pre_upgrade_db(dir.path());
            // The fetch's hold is a real second process. Before the open that takes the lock, one
            // takes it and lets go: its `flock` waits out `pre_upgrade_db`'s in-process hold, which
            // can outlive its drop while a concurrently running test forks (see `ProcessHold`).
            let held = ProcessHold::take(dir.path());
            let held = match policy {
                LockPolicy::HeldByCaller => Some(held),
                LockPolicy::PerSection => {
                    drop(held);
                    None
                }
            };
            let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &SharedStateLock::new(policy))
                .unwrap();
            assert!(owed_table_exists(db.conn()), "{policy:?}");
            db.conn()
                .execute(
                    "INSERT INTO receipt_owed (conversation_id, message_id, kind, at)
                     VALUES ('dm1', 'm1', 'delivered', 't0')",
                    [],
                )
                .unwrap();
            assert_eq!(owed(&db), 1, "{policy:?}");
            drop(held);
        }
    }

    /// Another process holds the state lock: the open goes on without the table (the store
    /// creates it), and the next open creates it.
    ///
    /// The app is a real second process: an in-process hold's lock can outlive its drop while a
    /// concurrently running test forks, which made the open after it miss the lock now and then.
    #[test]
    fn a_headless_open_never_waits_for_the_state_lock() {
        let _serial = GATE_TESTS.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        pre_upgrade_db(dir.path());
        let app = ProcessHold::take(dir.path());
        let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock())
            .expect("the open is never refused");
        assert!(!owed_table_exists(db.conn()));
        drop(db);
        drop(app);
        let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock()).unwrap();
        assert!(owed_table_exists(db.conn()));
    }

    /// The database is busy at the `CREATE` (the app mid-write): the open neither fails nor
    /// waits out its 5 s busy timeout, and keeps that timeout for everything after.
    #[test]
    fn a_busy_database_never_fails_or_stalls_a_headless_open() {
        let _serial = GATE_TESTS.blocking_lock();
        let dir = tempfile::tempdir().unwrap();
        pre_upgrade_db(dir.path());
        let path = user_db_path(dir.path(), USER).unwrap();
        let writer: std::rc::Rc<std::cell::RefCell<Option<Connection>>> = Default::default();
        let holds = writer.clone();
        DURING_RECEIPT_OWED_CREATE.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                let conn = Connection::open(&path).unwrap();
                conn.execute_batch(&format!("PRAGMA key = \"x'{}'\"; BEGIN IMMEDIATE", hex::encode(KEY)))
                    .unwrap();
                *holds.borrow_mut() = Some(conn);
            }))
        });
        let started = std::time::Instant::now();
        let opened = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock());
        DURING_RECEIPT_OWED_CREATE.with(|h| *h.borrow_mut() = None);
        let db = opened.expect("a busy CREATE never fails the open");
        assert!(writer.borrow().is_some(), "the hook ran");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(BUSY_TIMEOUT_MS / 2),
            "the open waited {:?}",
            started.elapsed()
        );
        assert!(!owed_table_exists(db.conn()));
        let timeout_ms: i64 = db.conn().query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
        assert_eq!(timeout_ms, BUSY_TIMEOUT_MS as i64, "the open's own busy timeout is restored");
        writer.borrow_mut().take();
        drop(db);
        let db = LocalDb::open_existing_for_user_in(dir.path(), USER, KEY, &per_section_lock()).unwrap();
        assert!(owed_table_exists(db.conn()), "the next open creates it");
    }
}
