//! Thin libsql wrapper. The Delivery Service is the *sole writer* to the MLS
//! control-plane tables (`mls_commit_log`, `mls_group_info`, `mls_welcome`,
//! `mls_key_package`), so all writes funnel through one place — here.
//!
//! ## Why connections are pooled (#777)
//!
//! A `Connection` carries a hrana stream; reusing one saves opening another.
//! The TCP + TLS socket under it is not the connection's: every connection of
//! one [`Db`] sends through that database's one keep-alive pool
//! (`patches/libsql`, #2179), so a socket outlives the 3 s a stream may idle.
//!
//! Reuse is safe because:
//!
//! 1. **Checkout is exclusive.** No two callers hold one `Connection` (per-connection state, one stream).
//! 2. **Parked connections are bounded in age** since last *use* ([`DEFAULT_MAX_IDLE`], #1500).
//! 3. **A connection that saw a transport failure is never parked** ([`note_transport_fault`]).
//! 4. **A socket that saw one is never reused** (#2179): libsql drops a
//!    database's pooled sockets itself after a failed exchange or a 5xx, and
//!    every [`Db`] drops its own again on the first checkout or statement after
//!    any [`note_transport_fault`].
//!
//! Transactions get their own hrana stream, so pooling never shares statement context.

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use libsql::{Builder, Connection, Database};

/// How long a connection may sit parked; comfortably under the hrana stream idle timeout.
pub const DEFAULT_MAX_IDLE: Duration = Duration::from_secs(3);

/// Upper bound on parked connections; extras are dropped, as checkout must never block.
const MAX_PARKED: usize = 16;

struct Parked {
    conn: Connection,
    /// When the connection was last used — not when it was parked.
    since: Instant,
}

/// Transient database failures recorded since start ([`note_transport_fault`]).
/// A checkout remembers the value it saw; one that changed while it was out is
/// not parked again.
static TRANSPORT_FAULTS: AtomicU64 = AtomicU64::new(0);

/// Record a transient database failure (#1500): connections checked out now are dropped on release,
/// and every [`Db`] opens new sockets for its next request (#2179).
///
/// Coarse on purpose: dropping a healthy one only costs a reconnect.
pub fn note_transport_fault() {
    TRANSPORT_FAULTS.fetch_add(1, Ordering::SeqCst);
}

fn transport_faults() -> u64 {
    TRANSPORT_FAULTS.load(Ordering::SeqCst)
}

/// Parked connections, most recently used last.
#[derive(Default)]
struct Pool {
    parked: Mutex<Vec<Parked>>,
}

impl Pool {
    /// Take the freshest parked connection, or `None` if the pool is empty or
    /// everything in it has gone stale.
    fn take(&self, max_idle: Duration) -> Option<Parked> {
        let mut parked = self.parked.lock().unwrap();
        let entry = parked.pop()?;
        if entry.since.elapsed() < max_idle {
            return Some(entry);
        }
        // Entries are kept in last-used order, so everything still in the vec is
        // older than the one we just rejected. Drop the lot.
        parked.clear();
        None
    }

    fn park(&self, conn: Connection, since: Instant) {
        // A connection left mid-transaction must never be handed on.
        if !conn.is_autocommit() {
            return;
        }
        let mut parked = self.parked.lock().unwrap();
        if parked.len() >= MAX_PARKED {
            return;
        }
        // Kept in last-used order, which `take` relies on.
        let at = parked.partition_point(|p| p.since <= since);
        parked.insert(at, Parked { conn, since });
    }
}

/// An exclusively checked-out connection. Derefs to [`libsql::Connection`], and
/// returns it to the pool on drop.
pub struct ConnGuard {
    /// `Some` for the guard's whole life; `Drop` takes it to park it.
    conn: Option<Connection>,
    /// The database it came from, for its pool and its sockets.
    db: Db,
    /// When a parked connection was last used before this checkout; `None` for
    /// a new one, which has no stream to go stale.
    last_used: Option<Instant>,
    /// When the latest statement through this guard started; `None` while
    /// untouched, so an untouched guard keeps its old age.
    ///
    /// Stamped as each statement starts, before its request goes out, never
    /// at release: a guard that ran a statement and then sat idle while still
    /// checked out must not park as fresh (#2179), and an age counted from
    /// before the request can only err older.
    last_touch: Mutex<Option<Instant>>,
    /// [`TRANSPORT_FAULTS`] at checkout.
    faults_at_checkout: u64,
}

impl ConnGuard {
    /// When this connection was last used, as the pool counts its age.
    fn age_from(&mut self) -> Instant {
        let touched = *self.last_touch.get_mut().unwrap_or_else(|e| e.into_inner());
        match (touched, self.last_used) {
            (Some(at), _) => at,
            (None, Some(last_used)) => last_used,
            (None, None) => Instant::now(),
        }
    }
}

impl Deref for ConnGuard {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        *self.last_touch.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        // A statement is about to go out: on sockets no fault has touched.
        self.db.refresh_sockets_after_fault();
        self.conn
            .as_ref()
            .expect("connection is only taken in Drop")
    }
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let since = self.age_from();
        let Some(conn) = self.conn.take() else {
            return;
        };
        if transport_faults() != self.faults_at_checkout {
            return;
        }
        self.db.pool.park(conn, since);
    }
}

/// Per-connection PRAGMAs a [`Db`] stamps on EVERY connection it builds (#919).
///
/// Per-connection PRAGMAs go on every connection, or nested checkouts get libsql's defaults.
///
/// Issued with `query`, not `execute`: several PRAGMAs return a row.
type PerConnPragmas = &'static [&'static str];

/// Production (remote Turso). PRAGMAs are the server's business, and each entry
/// here would cost a network round trip per new connection.
const REMOTE_PRAGMAS: PerConnPragmas = &[];

/// A local file opened by this crate — `pollis-delivery`'s own test DBs.
///
/// `busy_timeout` so concurrent submitters serialize without "database is locked".
///
/// **`foreign_keys=OFF` is production parity**: Turso doesn't enforce FKs, so local tests mustn't.
///
/// `journal_mode=WAL` is per file, set in [`Db::connect_local`].
const LOCAL_PRAGMAS: PerConnPragmas = &["PRAGMA busy_timeout=5000", "PRAGMA foreign_keys=OFF"];

/// `Clone` is shallow: clones share the `Database`, its sockets and the pool.
#[derive(Clone)]
pub struct Db {
    db: Arc<Database>,
    pool: Arc<Pool>,
    max_idle: Duration,
    /// Stamped on every connection this `Db` builds — see [`PerConnPragmas`].
    pragmas: PerConnPragmas,
    /// [`TRANSPORT_FAULTS`] when this database's sockets were last dropped (#2179).
    sockets_fresh_at: Arc<AtomicU64>,
}

impl Db {
    /// Connect to a remote Turso database (production).
    pub async fn connect_remote(url: &str, token: &str) -> Result<Self> {
        // libsql is built without its own `tls` feature (#1303), so without a
        // connector this would panic on the first query. See
        // `pollis-libsql-connector` for why it is not hyper-rustls.
        let db = Builder::new_remote(url.to_string(), token.to_string())
            .connector(pollis_libsql_connector::Connector::new())
            .build()
            .await?;
        Ok(Self::wrap(Arc::new(db), REMOTE_PRAGMAS))
    }

    /// Connect to a local libsql file. Tests only.
    pub async fn connect_local(path: &str) -> Result<Self> {
        let db = Builder::new_local(path).build().await?;
        let me = Self::wrap(Arc::new(db), LOCAL_PRAGMAS);
        // `journal_mode` is a property of the FILE, so unlike [`LOCAL_PRAGMAS`]
        // it is set once here rather than per connection.
        me.conn().await?.execute_batch("PRAGMA journal_mode=WAL;").await?;
        Ok(me)
    }

    /// The common tail of [`Self::connect_remote`] and [`Self::connect_local`]:
    /// an empty pool plus the per-connection pragmas that backend needs.
    fn wrap(db: Arc<Database>, pragmas: PerConnPragmas) -> Self {
        Self {
            db,
            pool: Arc::new(Pool::default()),
            max_idle: DEFAULT_MAX_IDLE,
            pragmas,
            sockets_fresh_at: Arc::new(AtomicU64::new(transport_faults())),
        }
    }

    /// #1500 extended to sockets (#2179): after any [`note_transport_fault`],
    /// the next request on this database opens a new TCP connection instead
    /// of reusing one the fault may have come from. Cheap when nothing failed.
    fn refresh_sockets_after_fault(&self) {
        let faults = transport_faults();
        if self.sockets_fresh_at.swap(faults, Ordering::SeqCst) != faults {
            self.db.reset_remote_http_pool();
        }
    }

    /// Shrink the window in which a parked connection may be reused. Tests only
    /// — production wants [`DEFAULT_MAX_IDLE`].
    #[doc(hidden)]
    pub fn with_max_idle(mut self, max_idle: Duration) -> Self {
        self.max_idle = max_idle;
        self
    }

    /// Check out a connection: a warm one from the pool, or a new one. The
    /// caller holds it exclusively until the guard drops.
    ///
    /// A *new* connection is stamped with this `Db`'s [`PerConnPragmas`] first (#919).
    ///
    /// Never blocks on the pool: an empty pool builds a connection.
    pub async fn conn(&self) -> Result<ConnGuard> {
        let faults_at_checkout = transport_faults();
        self.refresh_sockets_after_fault();
        let (conn, last_used) = match self.pool.take(self.max_idle) {
            Some(parked) => (parked.conn, Some(parked.since)),
            None => {
                let conn = self.db.connect()?;
                for pragma in self.pragmas {
                    conn.query(pragma, ()).await?;
                }
                (conn, None)
            }
        };
        Ok(ConnGuard {
            conn: Some(conn),
            db: self.clone(),
            last_used,
            last_touch: Mutex::new(None),
            faults_at_checkout,
        })
    }
}

/// Begin a transaction that writes: `BEGIN IMMEDIATE`, taking the write lock up front (#1890).
///
/// A deferred transaction that reads before it writes holds a read snapshot; if
/// any other writer commits in between (the spawned `last_seen` bump, another
/// request), the upgrade to a writer fails with `SQLITE_BUSY` at once, without
/// waiting out the busy timeout, and the request becomes a spurious 503.
/// `IMMEDIATE` waits for the lock instead and reads the state it then writes on.
///
/// Every DS write transaction opens through here; `clippy.toml` forbids the bare
/// `Connection::transaction`.
#[allow(clippy::disallowed_methods)]
pub async fn write_tx(conn: &Connection) -> Result<libsql::Transaction> {
    Ok(conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?)
}

/// Begin a READ-ONLY transaction: one consistent snapshot, no write lock.
///
/// Never write through it — that is [`write_tx`]'s job (see there for why).
#[allow(clippy::disallowed_methods)]
pub async fn read_tx(conn: &Connection) -> Result<libsql::Transaction> {
    Ok(conn
        .transaction_with_behavior(libsql::TransactionBehavior::Deferred)
        .await?)
}

/// Run a write with `RETURNING`, `read` its first row, and read the reply to its end.
///
/// Every `RETURNING` statement in the DS goes through here (a test holds it to that). Turso
/// hands a connection its next stream id at the end of a write's reply; read only as far as
/// the first row, the connection keeps the old id, and its next statement fails with "stream
/// not found". That broke every new account's sign-in on api-dev (`verify-otp` writes the user
/// right after accepting the code), and a connection parked that way failed whoever drew it
/// next. `read` runs before the rest of the reply is read because a local libsql row reads
/// its statement's current step, which reading on moves past.
pub async fn returning_row<T>(
    conn: &Connection,
    sql: &str,
    params: impl libsql::params::IntoParams,
    read: impl FnOnce(&libsql::Row) -> Result<T>,
) -> Result<Option<T>> {
    let mut rows = conn.query(sql, params).await?;
    let first = match rows.next().await? {
        Some(row) => Some(read(&row)?),
        None => None,
    };
    while rows.next().await?.is_some() {}
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The write `revoke_device` lost in #1890.
    const BUMP: &str = "UPDATE conversation_membership_version SET version = version + 1 \
                        WHERE conversation_id = 'c'";

    /// Two connections on one WAL file and a row for both to update.
    async fn two_conns() -> (tempfile::TempDir, ConnGuard, ConnGuard) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::connect_local(dir.path().join("t.db").to_str().unwrap())
            .await
            .unwrap();
        let a = db.conn().await.unwrap();
        crate::db::apply_schema::single_db(&a).await.unwrap();
        a.execute(
            "INSERT INTO conversation_membership_version (conversation_id, version) VALUES ('c', 0)",
            (),
        )
        .await
        .unwrap();
        let b = db.conn().await.unwrap();
        (dir, a, b)
    }

    async fn read_n(conn: &Connection) -> i64 {
        let mut rows = conn
            .query(
                "SELECT version FROM conversation_membership_version WHERE conversation_id = 'c'",
                (),
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get(0).unwrap()
    }

    /// The #1890 race, pinned: another writer commits between a transaction's
    /// first read and its first write. Deferred, that transaction can no longer
    /// write at all, and the DS would answer with a spurious 503.
    #[tokio::test]
    #[allow(clippy::disallowed_methods)]
    async fn a_deferred_transaction_that_read_first_loses_to_a_concurrent_writer() {
        let (_dir, a, b) = two_conns().await;
        let tx = a.transaction().await.unwrap();
        read_n(&tx).await;
        b.execute(BUMP, ()).await.unwrap();
        let err = anyhow::Error::new(tx.execute(BUMP, ()).await.expect_err("stale snapshot"));
        assert!(crate::error::is_transient_db_error(&err));
    }

    /// [`write_tx`] holds the write lock from BEGIN, so no writer can commit
    /// between its read and its write: the other writer is the one kept waiting
    /// (here, with no busy timeout, refused outright), and the transaction lands.
    #[tokio::test]
    async fn a_write_tx_that_read_first_cannot_be_overtaken() {
        let (_dir, a, b) = two_conns().await;
        b.query("PRAGMA busy_timeout=0", ()).await.unwrap();
        let tx = write_tx(&a).await.unwrap();
        read_n(&tx).await;
        b.execute(BUMP, ())
            .await
            .expect_err("the write lock is the transaction's from BEGIN");
        tx.execute(BUMP, ()).await.expect("the write it read for");
        tx.commit().await.unwrap();
        b.execute(BUMP, ()).await.expect("the lock is free again");
        assert_eq!(read_n(&b).await, 2);
    }
}

/// Stamp a real connection with the real remote schema (`pollis_schema`'s scripts), for tests.
///
/// Here rather than in `pollis-schema` (#2213): pollis-core depends on that crate too, and a
/// libsql-using helper there reached pollis-core's test binary through feature unification.
pub mod apply_schema {
    use std::sync::atomic::{AtomicBool, Ordering};

    use libsql::{Connection, Error};

    /// Set by the DS tests' sqld mode (#2216): apply the schema without its `REFERENCES`
    /// clauses. Every deployment runs `foreign_keys=OFF`, which local files get from
    /// [`super::LOCAL_PRAGMAS`]. sqld enforces foreign keys and hrana cannot turn that off for
    /// good: an autocommit statement gets a fresh stream, so a per-connection PRAGMA is lost.
    static WITHOUT_FOREIGN_KEYS: AtomicBool = AtomicBool::new(false);

    /// Apply every later schema in this process without foreign keys. Tests only.
    #[doc(hidden)]
    pub fn without_foreign_keys() {
        WITHOUT_FOREIGN_KEYS.store(true, Ordering::SeqCst);
    }

    async fn run(conn: &Connection, scripts: Vec<&'static str>) -> Result<(), Error> {
        let strip = WITHOUT_FOREIGN_KEYS.load(Ordering::SeqCst);
        for sql in scripts {
            // Native batch: parses trigger bodies correctly, unlike a `;` split.
            if strip {
                conn.execute_batch(&strip_references(sql)).await?;
            } else {
                conn.execute_batch(sql).await?;
            }
        }
        Ok(())
    }

    /// `sql` with every column `REFERENCES t(c) [ON DELETE|UPDATE action]…` clause removed.
    /// Only the upper-case keyword followed by a table name and `(` counts, so comments that
    /// mention references are left alone; the schema declares no table-level `FOREIGN KEY`.
    pub(crate) fn strip_references(sql: &str) -> String {
        const ACTIONS: [&str; 5] = ["CASCADE", "SET NULL", "SET DEFAULT", "RESTRICT", "NO ACTION"];
        let mut out = String::with_capacity(sql.len());
        let mut rest = sql;
        while let Some(at) = rest.find("REFERENCES ") {
            let after = &rest[at + "REFERENCES ".len()..];
            let name_len = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after.len());
            let Some(cols) = after[name_len..].strip_prefix('(') else {
                out.push_str(&rest[..at + "REFERENCES ".len()]);
                rest = after;
                continue;
            };
            let Some(close) = cols.find(')') else {
                out.push_str(rest);
                return out;
            };
            out.push_str(rest[..at].trim_end_matches(' '));
            let mut tail = &cols[close + 1..];
            loop {
                let t = tail.trim_start_matches(' ');
                let Some(on) = t.strip_prefix("ON DELETE ").or_else(|| t.strip_prefix("ON UPDATE ")) else {
                    break;
                };
                let Some(action) = ACTIONS.iter().find(|a| on.starts_with(**a)) else {
                    break;
                };
                tail = &on[action.len()..];
            }
            rest = tail;
        }
        out.push_str(rest);
        out
    }

    /// The main Turso DB as production has it.
    pub async fn main_db(conn: &Connection) -> Result<(), Error> {
        run(conn, pollis_schema::main_scripts()).await
    }

    /// The separate commit-log DB as production has it.
    pub async fn log_db(conn: &Connection) -> Result<(), Error> {
        run(conn, pollis_schema::log_scripts()).await
    }

    /// Both, on one connection — the single-DB deploy shape.
    pub async fn single_db(conn: &Connection) -> Result<(), Error> {
        run(conn, pollis_schema::single_db_scripts()).await
    }

    #[cfg(test)]
    mod tests {
        use super::strip_references;

        #[test]
        fn strips_column_references_and_their_actions_only() {
            assert_eq!(
                strip_references("a TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,\n"),
                "a TEXT NOT NULL,\n"
            );
            assert_eq!(
                strip_references("ALTER TABLE c ADD COLUMN k TEXT REFERENCES cat(id) ON DELETE SET NULL;"),
                "ALTER TABLE c ADD COLUMN k TEXT;"
            );
            assert_eq!(strip_references("r TEXT REFERENCES users(id),"), "r TEXT,");
            assert_eq!(strip_references("u TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE ON UPDATE NO ACTION)"), "u TEXT PRIMARY KEY)");
            let comment = "-- other accounts' references were excluded\n";
            assert_eq!(strip_references(comment), comment);
        }

        /// Every shipped script, stripped, mentions no foreign key at all.
        #[test]
        fn the_stripped_schema_declares_no_foreign_key() {
            for sql in pollis_schema::single_db_scripts() {
                let stripped = strip_references(sql);
                for line in stripped.lines().filter(|l| !l.trim_start().starts_with("--")) {
                    assert!(!line.contains("REFERENCES "), "left a foreign key: {line}");
                    assert!(!line.contains("FOREIGN KEY"), "left a foreign key: {line}");
                }
            }
        }
    }

    /// A `RETURNING` write read short of its end breaks its connection on Turso (see
    /// [`returning_row`]), and a local libsql file never shows it, so no other test can catch a
    /// new one. Every source file names `returning_row` at least as often as it has a
    /// `RETURNING` statement.
    #[test]
    fn every_returning_statement_is_read_through_returning_row() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src];
        let mut unread = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") || path.ends_with("db.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.lines().filter(|l| !l.trim_start().starts_with("//"));
                let (mut statements, mut reads) = (0, 0);
                for line in code {
                    statements += line.matches("RETURNING ").count() + line.matches("RETURNING\"").count();
                    reads += line.matches("returning_row(").count();
                }
                if statements > reads {
                    unread.push(format!("{}: {statements} RETURNING, {reads} returning_row", path.display()));
                }
            }
        }
        assert!(unread.is_empty(), "read RETURNING statements with db::returning_row: {unread:?}");
    }
}
