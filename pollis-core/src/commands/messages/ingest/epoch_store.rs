//! Storing one epoch's run of envelopes (#2174): the one helper the replay's per-epoch hook and
//! the committer's pre-merge sweep both store through, so receive, open, send catch-up, the cold
//! sweep, the notification fetch and the committer all store the same way.
//!
//! Each chunk of up to [`CHUNK`] envelopes is one write transaction (`BEGIN IMMEDIATE` …
//! `COMMIT`, one sync to disk) instead of one per envelope. Each envelope keeps its own nested
//! savepoint (#1524), so one that fails still rolls back alone, and the decrypt order is the
//! caller's (`into_sealing_order`). The failure path is part of the types:
//!
//! - [`txn::EpochTxn`] borrows the connection for one chunk, inside one hook call, and rolls back
//!   when dropped (a panic included). The shared connection is back in autocommit before the hook
//!   returns, and no transaction reaches a commit apply or a merge.
//! - A chunk's outcomes are buffered in the chunk and reach the caller only as a
//!   [`txn::CommittedChunk`], which only a successful `COMMIT` produces. An envelope counts as
//!   opened only once its row is durable.
//! - After every envelope, and before `COMMIT`, the transaction must still be open. SQLite can
//!   end it by itself (a full disk or an I/O error rolls the whole transaction back). An envelope
//!   that hits a storage error is rolled back too, rather than recorded as a loss. A chunk that
//!   fails in any of these ways is rolled back whole, which also rolls the ratchet back, and is
//!   re-run one envelope per transaction on a freshly loaded group.
//! - An envelope even that cannot make durable stops the run ([`EpochStore::Held`]). The replay
//!   holds at the epoch ([`crate::commands::mls::EpochFlow::Hold`]) and the sweep fails, so
//!   nothing merges over envelopes that are neither stored nor recorded, and the next pass
//!   retries them.

use super::{open_and_persist, EnvelopeRow, Ingested, OneEnvelope};
use crate::commands::mls::{DecryptFailure, DecryptFailureKind, MlsDecryptor, NoDecryptor};

/// Most envelopes one transaction stores. Keeps the write lock a notification extension waits on
/// (its `busy_timeout`) to tens of milliseconds. Only another process gets in between chunks: this
/// process's `local_db` lock is held for the whole epoch run.
pub(crate) const CHUNK: usize = 200;

/// Which caller is storing a run, for the log (and the harness's faults).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunSite {
    /// The catch-up replay's per-epoch hook.
    Replay,
    /// The committer's sweep of the epoch its won commit closes (#1041).
    PreMergeSweep,
}

/// One envelope of an epoch's run, as the caller indexes it.
pub(in crate::commands::messages) struct RunEnvelope<'a> {
    /// `(conversation, envelope)` in the caller's per-conversation listing.
    pub at: (usize, usize),
    pub conversation_id: &'a str,
    pub env: &'a EnvelopeRow,
    /// The ciphertext, hex-decoded once by the caller (#875).
    pub bytes: &'a [u8],
}

/// What storing one epoch's run came to.
pub(in crate::commands::messages) enum EpochStore {
    /// The group's rows cannot be read (#2158): nothing was tried and the epoch is not reached.
    Unreadable,
    /// No local group: nothing was tried; every envelope counts as failed (#1312).
    NoGroup,
    /// Every envelope is durable, or recorded in the run's failures.
    Stored(StoredRun),
    /// Some envelope is neither. What did commit is in the run; the caller must not move past
    /// this epoch.
    Held(StoredRun),
}

/// `(conversation, envelope)` in the caller's per-conversation listing.
pub(in crate::commands::messages) type At = (usize, usize);
/// New inbound messages, in run order.
pub(in crate::commands::messages) type Delivered = Vec<(At, String)>;
/// Envelopes tried and not opened, with why.
pub(in crate::commands::messages) type Failures = Vec<(At, DecryptFailure)>;

/// The outcomes of the chunks that committed.
#[derive(Default)]
pub(in crate::commands::messages) struct StoredRun {
    /// New inbound messages, in run order.
    delivered: Delivered,
    failed: Failures,
}

impl StoredRun {
    /// Take a committed chunk's outcomes. The only way a batched outcome gets here.
    fn absorb(&mut self, chunk: txn::CommittedChunk) {
        for (at, ingested) in chunk.into_outcomes() {
            self.take(at, ingested);
        }
    }

    fn take(&mut self, at: (usize, usize), ingested: Ingested) {
        match ingested {
            Ingested::Opened(Some(id)) => self.delivered.push((at, id)),
            Ingested::Opened(None) => {}
            Ingested::Failed(why) => self.failed.push((at, why)),
        }
    }

    pub(in crate::commands::messages) fn into_parts(self) -> (Delivered, Failures) {
        (self.delivered, self.failed)
    }
}

/// Store one epoch's run: every envelope, in the order given, decrypted at the group's current
/// epoch and persisted. Call it with the connection of the `local_db` guard the caller holds.
pub(in crate::commands::messages) fn store_epoch_run(
    conn: &rusqlite::Connection,
    mls_group_id: &str,
    run: &[RunEnvelope<'_>],
    user_id: &str,
    is_dm: bool,
    site: RunSite,
) -> EpochStore {
    if entry(conn) == Entry::InsideTransaction {
        // Never expected: every caller hands over the shared connection between statements. A
        // nested batch would commit only with whoever opened the outer transaction, so this keeps
        // the per-envelope path exactly as it was.
        debug_assert!(false, "an epoch run was entered inside an open transaction");
        crate::diag!(
            "[ingest] ERROR {mls_group_id} ({site:?}): the local DB is inside an open \
             transaction at the start of an epoch run — storing this run one envelope at a time, \
             without batching (#2174)"
        );
        return unbatched(conn, mls_group_id, run, user_id, is_dm);
    }
    let mut stored = StoredRun::default();
    // Whether any chunk committed, even one whose envelopes were all already held (and so added
    // nothing to `stored`): after that, a group that stops loading holds the epoch.
    let mut committed_any = false;
    let chunk_len = chunk_len();
    for chunk in run.chunks(chunk_len) {
        match run_chunk(conn, mls_group_id, chunk, user_id, is_dm, site) {
            ChunkRun::Committed(committed) => {
                committed_any = true;
                stored.absorb(committed);
                note_stored(chunk);
            }
            // Only the first chunk can find these: the group cannot change under the guard.
            ChunkRun::Unreadable if !committed_any => return EpochStore::Unreadable,
            ChunkRun::NoGroup if !committed_any => return EpochStore::NoGroup,
            ChunkRun::Unreadable | ChunkRun::NoGroup => {
                crate::diag!(
                    "[ingest] ERROR {mls_group_id} ({site:?}): the group stopped loading mid-run \
                     — holding the epoch"
                );
                return EpochStore::Held(stored);
            }
            ChunkRun::Failed(why) => {
                crate::diag!(
                    "[ingest] {mls_group_id} ({site:?}): a chunk of {} envelope(s) did not commit \
                     ({why}) — rolled back, storing it one envelope at a time",
                    chunk.len()
                );
                for one in chunk.chunks(1) {
                    match run_chunk(conn, mls_group_id, one, user_id, is_dm, site) {
                        ChunkRun::Committed(committed) => {
                            committed_any = true;
                            stored.absorb(committed);
                            note_stored(one);
                        }
                        failure => {
                            let why = match failure {
                                ChunkRun::Failed(why) => why,
                                _ => "the group stopped loading".to_string(),
                            };
                            let id = &one[0].env.0;
                            crate::diag!(
                                "[ingest] ERROR {mls_group_id} ({site:?}): envelope {id} could \
                                 not be stored on its own either ({why}) — holding the epoch; \
                                 the next pass retries it"
                            );
                            stored.failed.push((
                                one[0].at,
                                DecryptFailure {
                                    kind: DecryptFailureKind::Storage,
                                    sealed_at: None,
                                    group_at: None,
                                },
                            ));
                            return EpochStore::Held(stored);
                        }
                    }
                }
            }
        }
    }
    EpochStore::Stored(stored)
}

/// Whether a run may batch: only from an autocommit connection, so its `COMMIT` is the one that
/// makes the rows durable.
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Autocommit,
    InsideTransaction,
}

fn entry(conn: &rusqlite::Connection) -> Entry {
    if conn.is_autocommit() {
        Entry::Autocommit
    } else {
        Entry::InsideTransaction
    }
}

fn chunk_len() -> usize {
    #[cfg(feature = "test-harness")]
    if let Some(n) = faults::chunk_override() {
        return n.max(1);
    }
    CHUNK
}

/// Tell a waiting host the chunk's conversations have new rows (#1610), once they are durable.
fn note_stored(chunk: &[RunEnvelope<'_>]) {
    crate::commands::messages::persisted::note(
        chunk.iter().map(|e| e.conversation_id.to_string()),
    );
}

enum ChunkRun {
    Committed(txn::CommittedChunk),
    Unreadable,
    NoGroup,
    /// Rolled back whole; why.
    Failed(String),
}

/// One chunk in one transaction, on a group loaded inside it.
fn run_chunk(
    conn: &rusqlite::Connection,
    mls_group_id: &str,
    chunk: &[RunEnvelope<'_>],
    user_id: &str,
    is_dm: bool,
    site: RunSite,
) -> ChunkRun {
    // Opened before the group load, so the load and its ratchet writes are one transaction.
    let txn = match txn::EpochTxn::begin(conn) {
        Ok(txn) => txn,
        Err(e) => return ChunkRun::Failed(format!("BEGIN IMMEDIATE: {e}")),
    };
    let mut decryptor = match MlsDecryptor::open(conn, mls_group_id) {
        Ok(decryptor) => decryptor,
        Err(NoDecryptor::Unreadable) => return ChunkRun::Unreadable,
        Err(NoDecryptor::NoGroup) => return ChunkRun::NoGroup,
    };
    let mut outcomes = txn::ChunkOutcomes::with_capacity(chunk.len());
    for e in chunk {
        match persist_guarded(conn, &mut decryptor, e, user_id, is_dm, site, OnStorage::Fault) {
            Ok(ingested) => outcomes.push(e.at, ingested),
            Err(Unguarded::Storage) => {
                return ChunkRun::Failed(format!("{} would not store", e.env.0))
            }
            Err(Unguarded::NoSavepoint(err)) => {
                return ChunkRun::Failed(format!("SAVEPOINT for {}: {err}", e.env.0))
            }
            Err(Unguarded::NotReleased(err)) => {
                return ChunkRun::Failed(format!("RELEASE for {}: {err}", e.env.0))
            }
        }
        #[cfg(feature = "test-harness")]
        faults::after_envelope(conn, user_id, site);
        if !txn.is_open() {
            return ChunkRun::Failed(format!("the transaction ended after {}", e.env.0));
        }
    }
    #[cfg(feature = "test-harness")]
    faults::before_commit(conn, user_id, site);
    match txn.commit(outcomes) {
        Ok(committed) => ChunkRun::Committed(committed),
        Err(why) => ChunkRun::Failed(why),
    }
}

/// Why an envelope could not run inside its savepoint.
enum Unguarded {
    /// The savepoint would not open; nothing was tried.
    NoSavepoint(rusqlite::Error),
    /// It ran and its savepoint would not release; dropping the guard rolled it back.
    NotReleased(rusqlite::Error),
    /// It ran into a storage error ([`OnStorage::Fault`]); its savepoint was rolled back, so
    /// neither the ratchet step nor any row of it is kept.
    Storage,
}

/// What an envelope that hits a storage error (openmls could not write its ratchet, or the row
/// would not store) counts as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OnStorage {
    /// A failure of the chunk: the envelope is rolled back, still readable, and retried. The
    /// batched path: a full disk or an I/O error is never turned into a loss.
    Fault,
    /// A failed envelope (a loss to record), as every pass treated it before #2174.
    Record,
}

/// One envelope inside its own savepoint (#1524): the ratchet step and the row commit together.
fn persist_guarded(
    conn: &rusqlite::Connection,
    decryptor: &mut MlsDecryptor<'_>,
    e: &RunEnvelope<'_>,
    user_id: &str,
    is_dm: bool,
    #[allow(unused_variables)] site: RunSite,
    on_storage: OnStorage,
) -> Result<Ingested, Unguarded> {
    // #1629: one this device sealed or already opened cannot open again, so it is never tried.
    if crate::commands::messages::ingest_guard::already_held(conn, &e.env.0) {
        return Ok(Ingested::Opened(None));
    }
    #[cfg(feature = "test-harness")]
    crate::commands::messages::ingest_guard::note_attempt(&e.env.0);
    let mut one = OneEnvelope::begin(conn).map_err(Unguarded::NoSavepoint)?;
    let out = open_and_persist(conn, decryptor, e.conversation_id, e.env, e.bytes, user_id, is_dm);
    if on_storage == OnStorage::Fault
        && matches!(&out, Ingested::Failed(why) if why.kind == DecryptFailureKind::Storage)
    {
        // Dropping `one` rolls the envelope back.
        return Err(Unguarded::Storage);
    }
    #[cfg(feature = "test-harness")]
    faults::before_release(conn, user_id, site);
    one.release().map_err(Unguarded::NotReleased)?;
    Ok(out)
}

/// The run as every pass stored it before #2174: one envelope per savepoint on whatever
/// transaction the connection is in. Kept only for a run entered inside a transaction.
fn unbatched(
    conn: &rusqlite::Connection,
    mls_group_id: &str,
    run: &[RunEnvelope<'_>],
    user_id: &str,
    is_dm: bool,
) -> EpochStore {
    let mut decryptor = match MlsDecryptor::open(conn, mls_group_id) {
        Ok(decryptor) => decryptor,
        Err(NoDecryptor::Unreadable) => return EpochStore::Unreadable,
        Err(NoDecryptor::NoGroup) => return EpochStore::NoGroup,
    };
    let mut stored = StoredRun::default();
    for e in run {
        let ingested = match persist_guarded(
            conn,
            &mut decryptor,
            e,
            user_id,
            is_dm,
            RunSite::Replay,
            OnStorage::Record,
        ) {
            Ok(ingested) => ingested,
            // Not produced under `OnStorage::Record`.
            Err(Unguarded::Storage) => Ingested::Failed(DecryptFailure {
                kind: DecryptFailureKind::Storage,
                sealed_at: None,
                group_at: Some(decryptor.lineage()),
            }),
            // Not fatal here: the envelope is still opened, only without the guarantee — what
            // every pass did before #1524.
            Err(Unguarded::NoSavepoint(err)) => {
                crate::diag!("[ingest] could not open the per-envelope savepoint: {err}");
                open_and_persist(conn, &mut decryptor, e.conversation_id, e.env, e.bytes, user_id, is_dm)
            }
            // Rolled back, so not stored: never reported as opened.
            Err(Unguarded::NotReleased(err)) => {
                crate::diag!("[ingest] could not release the per-envelope savepoint for {}: {err}", e.env.0);
                Ingested::Failed(DecryptFailure {
                    kind: DecryptFailureKind::Storage,
                    sealed_at: None,
                    group_at: Some(decryptor.lineage()),
                })
            }
        };
        stored.take(e.at, ingested);
    }
    note_stored(run);
    EpochStore::Stored(stored)
}

/// The chunk transaction and the only constructor of a committed outcome.
mod txn {
    use super::Ingested;

    /// One chunk's write transaction. It borrows the connection, so it cannot outlive the
    /// `local_db` guard or the hook call it was opened in. Dropped without a commit (an early
    /// return, a panic), it rolls back.
    pub(super) struct EpochTxn<'c> {
        conn: &'c rusqlite::Connection,
        /// Cleared once `COMMIT` succeeds.
        open: bool,
    }

    impl<'c> EpochTxn<'c> {
        /// `IMMEDIATE`: take the write lock now, under `busy_timeout`, rather than on a read
        /// upgrade a notification extension could refuse with `SQLITE_BUSY_SNAPSHOT`.
        pub(super) fn begin(conn: &'c rusqlite::Connection) -> rusqlite::Result<Self> {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            Ok(Self { conn, open: true })
        }

        /// Whether the transaction is still the one this chunk opened. SQLite rolls a
        /// transaction back by itself on some errors, after which the connection is in
        /// autocommit again.
        pub(super) fn is_open(&self) -> bool {
            !self.conn.is_autocommit()
        }

        /// Commit, and only then hand back what the chunk did.
        pub(super) fn commit(
            mut self,
            outcomes: ChunkOutcomes,
        ) -> Result<CommittedChunk, String> {
            if !self.is_open() {
                self.open = false;
                return Err("the transaction ended before COMMIT".to_string());
            }
            match self.conn.execute_batch("COMMIT") {
                Ok(()) => {
                    self.open = false;
                    Ok(CommittedChunk {
                        outcomes: outcomes.0,
                    })
                }
                // Still open (`SQLITE_BUSY`) or already rolled back: the drop below settles it.
                Err(e) => Err(format!("COMMIT: {e}")),
            }
        }
    }

    impl Drop for EpochTxn<'_> {
        fn drop(&mut self) {
            if !self.open || self.conn.is_autocommit() {
                return;
            }
            if let Err(e) = self.conn.execute_batch("ROLLBACK") {
                crate::diag!("[ingest] ERROR could not roll back an ingest chunk: {e}");
            }
            if !self.conn.is_autocommit() {
                crate::diag!(
                    "[ingest] ERROR the local DB is still inside an ingest transaction after its \
                     rollback; later writes are not durable until it ends"
                );
            }
        }
    }

    /// A chunk's per-envelope outcomes, held in the chunk until its commit.
    pub(super) struct ChunkOutcomes(Vec<((usize, usize), Ingested)>);

    impl ChunkOutcomes {
        pub(super) fn with_capacity(n: usize) -> Self {
            Self(Vec::with_capacity(n))
        }

        pub(super) fn push(&mut self, at: (usize, usize), ingested: Ingested) {
            self.0.push((at, ingested));
        }
    }

    /// Outcomes whose rows are durable: only [`EpochTxn::commit`] makes one.
    pub(super) struct CommittedChunk {
        outcomes: Vec<((usize, usize), Ingested)>,
    }

    impl CommittedChunk {
        pub(super) fn into_outcomes(self) -> Vec<((usize, usize), Ingested)> {
            self.outcomes
        }
    }
}

/// Test-harness faults for the batched store, each scoped to one user's runs at the sites armed.
#[cfg(feature = "test-harness")]
pub mod faults {
    use super::RunSite;
    use std::sync::Mutex;

    /// Where an injected fault ends the chunk's transaction under it, as SQLite does by itself on
    /// a full disk or an I/O error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TxnEnd {
        /// Inside an envelope, before its savepoint is released.
        BeforeRelease,
        /// After an envelope, before the next one starts.
        AfterEnvelope,
        /// After the last envelope, at `COMMIT`.
        AtCommit,
    }

    struct Armed {
        user_id: String,
        sites: Vec<RunSite>,
        at: TxnEnd,
        /// Envelopes (or commits, for `AtCommit`) to let through before the first fault.
        skip: usize,
        /// Faults left to inject.
        left: usize,
    }

    static ARMED: Mutex<Option<Armed>> = Mutex::new(None);
    static CHUNK: Mutex<Option<usize>> = Mutex::new(None);

    /// Make `user_id`'s runs at `site` end their transaction at `at`, `times` times, after
    /// letting `skip` such points through.
    pub fn end_ingest_transaction(user_id: &str, site: RunSite, at: TxnEnd, skip: usize, times: usize) {
        end_ingest_transaction_at(user_id, &[site], at, skip, times);
    }

    /// [`end_ingest_transaction`] at every site in `sites`, sharing one count: a fault that lasts
    /// through both the committer's sweep and the replay after it.
    pub fn end_ingest_transaction_at(user_id: &str, sites: &[RunSite], at: TxnEnd, skip: usize, times: usize) {
        *ARMED.lock().unwrap_or_else(|p| p.into_inner()) = Some(Armed {
            user_id: user_id.to_string(),
            sites: sites.to_vec(),
            at,
            skip,
            left: times,
        });
    }

    /// Faults armed and not yet injected.
    pub fn ingest_faults_left() -> usize {
        ARMED
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map_or(0, |a| a.left)
    }

    /// Disarm every ingest fault and restore the chunk size.
    pub fn clear_ingest_faults() {
        *ARMED.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *CHUNK.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Store in chunks of `n` instead of [`super::CHUNK`], so a short test crosses chunk
    /// boundaries.
    pub fn set_ingest_chunk(n: Option<usize>) {
        *CHUNK.lock().unwrap_or_else(|p| p.into_inner()) = n;
    }

    pub(super) fn chunk_override() -> Option<usize> {
        *CHUNK.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn fire(conn: &rusqlite::Connection, user_id: &str, site: RunSite, at: TxnEnd) {
        let mut armed = ARMED.lock().unwrap_or_else(|p| p.into_inner());
        let Some(a) = armed.as_mut() else {
            return;
        };
        if a.left == 0 || a.at != at || !a.sites.contains(&site) || a.user_id != user_id {
            return;
        }
        if a.skip > 0 {
            a.skip -= 1;
            return;
        }
        a.left -= 1;
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK");
        }
    }

    pub(super) fn before_release(conn: &rusqlite::Connection, user_id: &str, site: RunSite) {
        fire(conn, user_id, site, TxnEnd::BeforeRelease);
    }

    pub(super) fn after_envelope(conn: &rusqlite::Connection, user_id: &str, site: RunSite) {
        fire(conn, user_id, site, TxnEnd::AfterEnvelope);
    }

    pub(super) fn before_commit(conn: &rusqlite::Connection, user_id: &str, site: RunSite) {
        fire(conn, user_id, site, TxnEnd::AtCommit);
    }
}

#[cfg(test)]
mod tests {
    use super::txn::{ChunkOutcomes, EpochTxn};
    use super::{entry, Entry, Ingested};

    fn conn() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().expect("open");
        conn.execute_batch("CREATE TABLE t (v INTEGER);").expect("schema");
        conn
    }

    fn rows(conn: &rusqlite::Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).expect("count")
    }

    /// A chunk that unwinds (the harness's `Crash::AfterDecrypt` is a panic) rolls back, and the
    /// connection is in autocommit again, so the next write is durable on its own.
    #[test]
    fn a_panicking_chunk_rolls_back_and_leaves_autocommit() {
        let conn = conn();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _txn = EpochTxn::begin(&conn).expect("begin");
            conn.execute("INSERT INTO t VALUES (1)", []).expect("insert");
            panic!("simulated process death");
        }));
        assert!(unwound.is_err());
        assert!(conn.is_autocommit(), "the panic left the connection inside the chunk's transaction");
        assert_eq!(rows(&conn), 0, "the unwound chunk's row survived");
        conn.execute("INSERT INTO t VALUES (2)", []).expect("insert");
        assert!(conn.is_autocommit());
        assert_eq!(rows(&conn), 1);
    }

    /// Outcomes come back only from a commit that succeeded.
    #[test]
    fn a_chunk_ended_under_it_hands_back_nothing() {
        let conn = conn();
        let txn = EpochTxn::begin(&conn).expect("begin");
        conn.execute("INSERT INTO t VALUES (1)", []).expect("insert");
        let mut outcomes = ChunkOutcomes::with_capacity(1);
        outcomes.push((0, 0), Ingested::Opened(Some("m1".to_string())));
        // What SQLite does by itself on a full disk.
        conn.execute_batch("ROLLBACK").expect("rollback");
        assert!(!txn.is_open());
        assert!(txn.commit(outcomes).is_err(), "a rolled-back chunk reported its outcomes");
        assert!(conn.is_autocommit());
        assert_eq!(rows(&conn), 0);
    }

    #[test]
    fn a_committed_chunk_is_durable_and_hands_back_its_outcomes() {
        let conn = conn();
        let txn = EpochTxn::begin(&conn).expect("begin");
        conn.execute("INSERT INTO t VALUES (1)", []).expect("insert");
        assert!(txn.is_open());
        let mut outcomes = ChunkOutcomes::with_capacity(1);
        outcomes.push((0, 3), Ingested::Opened(Some("m1".to_string())));
        let committed = txn.commit(outcomes).expect("commit");
        assert_eq!(committed.into_outcomes(), vec![((0, 3), Ingested::Opened(Some("m1".to_string())))]);
        assert!(conn.is_autocommit());
        assert_eq!(rows(&conn), 1);
    }

    /// A run batches only from autocommit; inside someone else's transaction it does not.
    #[test]
    fn a_run_batches_only_from_autocommit() {
        let conn = conn();
        assert_eq!(entry(&conn), Entry::Autocommit);
        conn.execute_batch("BEGIN").expect("begin");
        assert_eq!(entry(&conn), Entry::InsideTransaction);
        conn.execute_batch("SAVEPOINT s").expect("savepoint");
        assert_eq!(entry(&conn), Entry::InsideTransaction);
    }

    /// Entering a run inside an open transaction trips the debug assertion.
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "inside an open transaction")]
    fn a_run_entered_inside_a_transaction_asserts() {
        let conn = conn();
        conn.execute_batch("BEGIN").expect("begin");
        let _ = super::store_epoch_run(&conn, "g", &[], "u", false, super::RunSite::Replay);
    }

    /// Dropping an uncommitted chunk rolls it back.
    #[test]
    fn an_uncommitted_chunk_rolls_back_on_drop() {
        let conn = conn();
        {
            let _txn = EpochTxn::begin(&conn).expect("begin");
            conn.execute("INSERT INTO t VALUES (1)", []).expect("insert");
        }
        assert!(conn.is_autocommit());
        assert_eq!(rows(&conn), 0);
    }
}
