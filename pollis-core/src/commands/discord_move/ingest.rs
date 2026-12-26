//! Reading a moved group's imported records (#1180): fetch them from the DS past this device's
//! cursor, open each with the group's ingest key ring, and store it as a message with its
//! Discord origin, under its original time.
//!
//! - **Ordering.** A message's `sent_at` (and `received_at`, which retention counts from) is its
//!   original Discord time, so it sorts among the group's history by when it was written and
//!   a device's retention removes it by that time.
//! - **Quiet.** A backfilled message keeps its Discord id in `origin_source_id`, which keeps it
//!   out of unread counts and notifications (`read_state`). A message forwarded live does not,
//!   so it counts as new.
//! - **Edits and deletes** name their target's Pollis id; an edit keeps the files the message
//!   still has, a delete redacts it.
//! - **Undo.** The DS's reset counter moved: every imported row of the group goes, and the
//!   device reads again from the start.
//! - **Search** covers imported messages like any other: the full-text triggers index them.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;

use pollis_api::ingest::{IngestHead, IngestKind, IngestRecordWire, IMPORT_SENDER_ID, MAX_FETCH};

use zeroize::Zeroizing;

use super::keys;
use super::seal::{self, RecordFields};
use crate::commands::messages::{file_line, forwarded_edit_content, KeptFile, MessageOrigin};
use crate::error::{Error, Result};
use crate::state::AppState;

/// The head each group's catch-up read last reported.
static HEADS: LazyLock<Mutex<HashMap<String, IngestHead>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// One pull per group at a time.
static PULLS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// What a catch-up read said about a group's records.
pub(crate) fn note_head(group_id: &str, head: Option<IngestHead>) {
    let mut map = HEADS.lock().unwrap_or_else(|p| p.into_inner());
    match head {
        Some(h) => {
            map.insert(group_id.to_string(), h);
        }
        None => {
            map.remove(group_id);
        }
    }
}

fn noted_head(group_id: &str) -> Option<IngestHead> {
    HEADS.lock().unwrap_or_else(|p| p.into_inner()).get(group_id).copied()
}

pub(super) fn pull_lock(group_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    PULLS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(group_id.to_string())
        .or_default()
        .clone()
}

pub(super) fn cursor(conn: &rusqlite::Connection, group_id: &str) -> Result<(i64, i64)> {
    use rusqlite::OptionalExtension as _;
    Ok(conn
        .query_row("SELECT seq, reset FROM ingest_cursor WHERE group_id = ?1", rusqlite::params![group_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .unwrap_or((0, 0)))
}

fn set_cursor(conn: &rusqlite::Connection, group_id: &str, seq: i64, reset: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_cursor (group_id, seq, reset) VALUES (?1, ?2, ?3) \
         ON CONFLICT(group_id) DO UPDATE SET seq = excluded.seq, reset = excluded.reset",
        rusqlite::params![group_id, seq, reset],
    )?;
    Ok(())
}

/// Pull when the last catch-up said the group has records this device has not read.
pub(crate) async fn pull_if_behind(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let Some(head) = noted_head(group_id) else {
        crate::diag!("[discord_move] {group_id}: no ingest head noted (no imported records, or none reported)");
        return;
    };
    let behind = super::with_db(state, |conn| cursor(conn, group_id))
        .await
        .map(|(seq, reset)| head.seq > seq || head.reset != reset)
        .unwrap_or(false);
    if behind {
        if let Err(e) = pull(state, group_id, user_id).await {
            crate::diag!("[discord_move] pull for {group_id}: {e}");
        }
    } else if has_pending(state, group_id).await {
        // Read already, but kept unopened (a joiner before any member wrapped the ring at its
        // epoch): open them once the ring has what they need, without new records to fetch.
        if let Err(e) = retry_kept(state, group_id, user_id).await {
            crate::diag!("[discord_move] retry of kept records for {group_id}: {e}");
        }
    }
    // The Discord reaction counts of the records read (#1180), on their own stream.
    super::reactions::pull_if_behind(state, group_id, user_id, head.reactions).await;
    // Discord pins this member should apply (#1180), once the records they name are read.
    if head.pins {
        super::pins::apply_if_owed(state, group_id, user_id).await;
    }
    // A claim or assignment of this member's Discord identity owes their alias from Discord.
    super::alias::apply_owed(state, group_id, user_id).await;
    if registration_check_due(group_id, user_id) {
        // A move can stall on a key nobody can use, with nothing new to read: read the ring's
        // registration again (at most every few minutes), which repairs it when it is not ours.
        keys::check_registration(state, group_id, user_id).await;
    }
}

async fn has_pending(state: &Arc<AppState>, group_id: &str) -> bool {
    use rusqlite::OptionalExtension as _;
    super::with_db(state, |conn| {
        Ok(conn
            .query_row("SELECT 1 FROM ingest_pending WHERE group_id = ?1 LIMIT 1", rusqlite::params![group_id], |r| r.get::<_, i64>(0))
            .optional()?
            .is_some())
    })
    .await
    .unwrap_or(false)
}

/// How often kept records make a device read the ring again, with nothing new to fetch.
const KEPT_REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

static KEPT_REFRESHES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(Default::default);

fn kept_refresh_due(group_id: &str, user_id: &str) -> bool {
    let mut checks = KEPT_REFRESHES.lock().unwrap_or_else(|p| p.into_inner());
    let now = std::time::Instant::now();
    let key = format!("{user_id}\0{group_id}");
    match checks.get(&key) {
        Some(at) if now.duration_since(*at) < KEPT_REFRESH_EVERY => false,
        _ => {
            checks.insert(key, now);
            true
        }
    }
}

/// Open kept records again: the ring is read again (at most every [`KEPT_REFRESH_EVERY`]), and
/// a record is due once the ring has grown since it was kept, or its backoff has passed.
async fn retry_kept(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    let lock = pull_lock(group_id);
    let _held = lock.lock().await;
    let prod = state.config.ds_is_prod();
    let endpoint = state.config.r2_endpoint.trim_end_matches('/').to_string();
    let (_, reset) = super::with_db(state, |conn| cursor(conn, group_id)).await?;
    let ring = if kept_refresh_due(group_id, user_id) {
        keys::refresh(state, group_id, user_id).await?
    } else {
        keys::ensure_ring(state, group_id, user_id, false).await?
    };
    retry_pending(state, group_id, user_id, ring, true, reset, prod, &endpoint).await
}

/// How often a device with nothing new to read checks the ring's registration.
const REGISTRATION_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(10 * 60);

static REGISTRATION_CHECKS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, std::time::Instant>>> =
    std::sync::LazyLock::new(Default::default);

fn registration_check_due(group_id: &str, user_id: &str) -> bool {
    let mut checks = REGISTRATION_CHECKS.lock().unwrap_or_else(|p| p.into_inner());
    let now = std::time::Instant::now();
    let key = format!("{user_id}\0{group_id}");
    match checks.get(&key) {
        Some(at) if now.duration_since(*at) < REGISTRATION_CHECK_EVERY => false,
        _ => {
            checks.insert(key, now);
            true
        }
    }
}

/// Read every record of `group_id` past this device's cursor.
///
/// - A record without the relay's valid signature for this run (the group's Undo counter is
///   signed in) is dropped: the DS can neither forge imports nor bring back undone ones.
/// - A record this device cannot open yet (a key its ring lacks, or a ring being repaired) is
///   kept in `ingest_pending`, bounded ([`PENDING_CAP`], [`PENDING_MAX_AGE_MS`]), and opened
///   again with a backoff, or at once when the ring has grown, so the cursor moves on; edits
///   and deletes of a kept record are kept with it, in order.
/// - A record sealed to the ring's own newest key that does not open means the relay seals to
///   a key that is not this ring's: the ring rotates to repair it (at most hourly).
pub async fn pull(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    let lock = pull_lock(group_id);
    let _held = lock.lock().await;
    let prod = state.config.ds_is_prod();
    let endpoint = state.config.r2_endpoint.trim_end_matches('/').to_string();
    let mut ring: Option<keys::Ring> = None;
    let mut refreshed = false;
    let mut repair = false;
    let mut run_reset;
    loop {
        let (seq, reset) = super::with_db(state, |conn| cursor(conn, group_id)).await?;
        run_reset = reset;
        let body = pollis_api::ingest::IngestFetchBody {
            group_id: group_id.to_string(),
            after_seq: seq,
            limit: Some(MAX_FETCH),
            user_id: Some(user_id.to_string()),
        };
        let resp: pollis_api::ingest::IngestFetchResponse = crate::commands::mls::ds_post_json(state, &body).await?;
        match reset_step(reset, resp.reset) {
            ResetStep::Same => {}
            ResetStep::Purge => {
                purge_local(state, group_id).await?;
                super::with_db(state, |conn| set_cursor(conn, group_id, 0, resp.reset)).await?;
                continue;
            }
            ResetStep::Refuse => {
                // The Undo counter only grows: a lower one would bring undone history back.
                crate::diag!("[discord_move] {group_id}: the server's Undo counter went backwards; not read");
                return Err(Error::Other(anyhow::anyhow!("ingest reset went backwards")));
            }
        }
        if resp.records.is_empty() {
            break;
        }
        if ring.is_none() {
            ring = keys::ring_caught_up(state, group_id, user_id).await?;
        }
        if !refreshed && resp.records.iter().any(|rec| ring.as_ref().is_none_or(|r| r.secret(rec.key_id).is_none())) {
            refreshed = true;
            if let Some(fresh) = keys::refresh(state, group_id, user_id).await? {
                ring = Some(fresh);
            }
        }
        let channel = channel_keys_for(state, user_id, resp.records.iter()).await;
        let outcomes: Vec<(IngestRecordWire, Opened)> = resp
            .records
            .into_iter()
            .map(|rec| {
                let o = try_open(group_id, &rec, ring.as_ref(), &channel, reset, prod);
                (rec, o)
            })
            .collect();
        if let Some(r) = ring.as_ref() {
            repair |= outcomes.iter().any(|(rec, o)| matches!(o, Opened::Unopened) && rec.key_id == r.version());
        }
        let last = outcomes.last().map(|(r, _)| r.seq).unwrap_or(seq);
        let ring_version = ring.as_ref().map(|r| r.version()).unwrap_or(0);
        let live = super::with_db(state, |conn| {
            let tx = conn.unchecked_transaction()?;
            let live = store_outcomes(&tx, group_id, &outcomes, &endpoint, now_ms(), ring_version)?;
            set_cursor(&tx, group_id, last, reset)?;
            tx.commit()?;
            Ok(live)
        })
        .await?;
        record_news(state, group_id, &live);
    }
    retry_pending(state, group_id, user_id, ring, refreshed, run_reset, prod, &endpoint).await?;
    if repair {
        keys::request_repair(state, group_id, user_id).await;
    } else {
        // A repair the ring read marked (a registration that is not the ring's).
        keys::settle_owed(state, group_id, user_id).await;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum ResetStep {
    Same,
    Purge,
    Refuse,
}

/// The DS's Undo counter against the one this device holds: higher purges, lower is refused.
fn reset_step(held: i64, got: i64) -> ResetStep {
    match got.cmp(&held) {
        std::cmp::Ordering::Equal => ResetStep::Same,
        std::cmp::Ordering::Greater => ResetStep::Purge,
        std::cmp::Ordering::Less => ResetStep::Refuse,
    }
}

pub(super) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The most records kept unopened per group; the oldest beyond it are dropped.
pub(crate) const PENDING_CAP: i64 = 5_000;
/// A record kept unopened this long is dropped.
pub(crate) const PENDING_MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// When a kept record is next opened again: 30 s, doubling, at most 6 h.
pub(super) fn next_try_ms(now: i64, tries: i64) -> i64 {
    let step = 30_000i64.saturating_mul(1i64 << tries.clamp(0, 20));
    now + step.min(6 * 60 * 60 * 1000)
}

/// What became of one fetched record.
pub(super) enum Opened {
    Plain(Vec<u8>),
    /// Not the relay's (no valid signature for this run): dropped for good.
    Forged,
    /// The relay's, but this device cannot open it yet.
    Unopened,
}

/// The relay's signature over `rec`, for the run that began at Undo counter `reset`, verifies
/// against a key this environment accepts.
fn signed_by_relay(group_id: &str, rec: &IngestRecordWire, reset: i64, prod: bool) -> bool {
    let (Some(sig), Some(kid)) = (rec.sig.as_deref(), rec.sig_kid.as_deref()) else {
        return false;
    };
    let Ok(ciphertext) = crate::commands::ds_reads::decode_b64("ingest record", &rec.ciphertext) else {
        return false;
    };
    let message = pollis_api::discord_claim::record_sig_message(
        group_id,
        &rec.id,
        &rec.conversation_id,
        rec.kind.as_str(),
        rec.target_id.as_deref(),
        rec.quiet,
        rec.sent_at_ms,
        rec.key_id,
        reset,
        &ciphertext,
    );
    pollis_api::discord_claim::verify_record_sig(kid, &message, sig, prod)
}

/// The secret channels' own ingest keys a batch needs (#2555), by `(channel, key id)`.
pub(super) type ChannelKeys = HashMap<(String, i64), Zeroizing<Vec<u8>>>;

/// The channel keys `records` are sealed to, each derived from its secret channel's file key
/// ring (so only the channel's members hold it). One this device cannot reach yet is absent, and
/// its records wait as any unopenable record does.
pub(super) async fn channel_keys_for<'a>(
    state: &Arc<AppState>,
    user_id: &str,
    records: impl Iterator<Item = &'a IngestRecordWire>,
) -> ChannelKeys {
    let mut out = ChannelKeys::new();
    let wanted: std::collections::BTreeSet<(String, i64)> =
        records.filter(|r| r.channel_key).map(|r| (r.conversation_id.clone(), r.key_id)).collect();
    for (channel, version) in wanted {
        match crate::commands::file_keys::key_at_version(state, &channel, user_id, version).await {
            Ok(file_key) => {
                out.insert((channel.clone(), version), super::channel_key::secret(&file_key[..], &channel, version));
            }
            Err(e) => crate::diag!("[discord_move] a secret channel's ingest key is not here yet: {e}"),
        }
    }
    out
}

pub(super) fn try_open(
    group_id: &str,
    rec: &IngestRecordWire,
    ring: Option<&keys::Ring>,
    channel: &ChannelKeys,
    reset: i64,
    prod: bool,
) -> Opened {
    if !signed_by_relay(group_id, rec, reset, prod) {
        return Opened::Forged;
    }
    // A secret channel's record opens only with that channel's key, never the group's (#2555).
    let secret = if rec.channel_key {
        channel.get(&(rec.conversation_id.clone(), rec.key_id)).cloned()
    } else {
        ring.and_then(|r| r.secret(rec.key_id))
    };
    let Some(secret) = secret else {
        return Opened::Unopened;
    };
    match open_record(group_id, rec, &secret) {
        Some(plain) => Opened::Plain(plain),
        None => Opened::Unopened,
    }
}

fn is_pending(conn: &rusqlite::Connection, record_id: &str) -> Result<bool> {
    use rusqlite::OptionalExtension as _;
    Ok(conn
        .query_row("SELECT 1 FROM ingest_pending WHERE record_id = ?1", rusqlite::params![record_id], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some())
}

fn keep_pending(conn: &rusqlite::Connection, group_id: &str, rec: &IngestRecordWire, now: i64, ring_version: i64) -> Result<()> {
    let json = serde_json::to_string(rec).map_err(|e| Error::Other(anyhow::anyhow!("pending record: {e}")))?;
    conn.execute(
        "INSERT INTO ingest_pending (record_id, group_id, seq, record, tries, added_at_ms, next_try_ms, tried_ring) \
         VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7) \
         ON CONFLICT(record_id) DO UPDATE SET tries = tries + 1, \
             next_try_ms = ?5 + MIN(30000 * (1 << MIN(tries + 1, 20)), 21600000), tried_ring = ?7",
        rusqlite::params![rec.id, group_id, rec.seq, json, now, next_try_ms(now, 0), ring_version],
    )?;
    Ok(())
}

/// Drop kept records past the age bound, then the oldest past the count bound. Counts only
/// are noted.
fn bound_pending(conn: &rusqlite::Connection, group_id: &str, now: i64) -> Result<usize> {
    let aged = conn.execute(
        "DELETE FROM ingest_pending WHERE group_id = ?1 AND added_at_ms < ?2",
        rusqlite::params![group_id, now - PENDING_MAX_AGE_MS],
    )?;
    let over = conn.execute(
        "DELETE FROM ingest_pending WHERE group_id = ?1 AND record_id NOT IN \
             (SELECT record_id FROM ingest_pending WHERE group_id = ?1 ORDER BY seq DESC LIMIT ?2)",
        rusqlite::params![group_id, PENDING_CAP],
    )?;
    if aged + over > 0 {
        crate::diag!("[discord_move] {group_id}: dropped {} unopened imported records ({aged} too old, {over} over the cap)", aged + over);
    }
    Ok(aged + over)
}

/// Apply the opened records in order and keep the rest; the live messages stored, per channel.
pub(super) fn store_outcomes(
    conn: &rusqlite::Connection,
    group_id: &str,
    outcomes: &[(IngestRecordWire, Opened)],
    endpoint: &str,
    now: i64,
    ring_version: i64,
) -> Result<HashMap<String, Vec<String>>> {
    let mut live: HashMap<String, Vec<String>> = HashMap::new();
    let mut kept = false;
    for (rec, o) in outcomes {
        match o {
            Opened::Forged => {
                crate::diag!("[discord_move] {group_id}: a record that is not the relay's was dropped");
                conn.execute("DELETE FROM ingest_pending WHERE record_id = ?1", rusqlite::params![rec.id])?;
            }
            Opened::Unopened => {
                keep_pending(conn, group_id, rec, now, ring_version)?;
                kept = true;
            }
            Opened::Plain(bytes) => {
                // An edit or delete of a record still kept waits with it, so it lands after it.
                // A reactions snapshot needs no message stored (its counts are kept by message
                // id), and its seq is of another stream, so it never waits.
                let waits = rec.kind != IngestKind::Reactions
                    && rec.target_id.as_deref().map(|t| is_pending(conn, t)).transpose()?.unwrap_or(false);
                if waits {
                    keep_pending(conn, group_id, rec, now, ring_version)?;
                    kept = true;
                    continue;
                }
                if let Err(e) = apply(conn, group_id, rec, bytes, endpoint) {
                    crate::diag!("[discord_move] {group_id}: record {} not applied: {e}", rec.id);
                } else if rec.kind == IngestKind::Message && !rec.quiet {
                    live.entry(rec.conversation_id.clone()).or_default().push(rec.id.clone());
                }
                conn.execute("DELETE FROM ingest_pending WHERE record_id = ?1", rusqlite::params![rec.id])?;
            }
        }
    }
    if kept {
        let unopened: Vec<i64> = outcomes.iter().filter(|(_, o)| matches!(o, Opened::Unopened)).map(|(r, _)| r.key_id).collect();
        if !unopened.is_empty() {
            let current = crate::commands::file_keys::current_kek(conn, group_id).map(|k| k.position());
            crate::diag!(
                "[discord_move] {group_id}: kept {} records unopened (keys {:?}), no key at epoch {:?}",
                unopened.len(),
                { let mut k = unopened.clone(); k.sort_unstable(); k.dedup(); k },
                current
            );
        }
        bound_pending(conn, group_id, now)?;
    }
    Ok(live)
}

fn record_news(state: &Arc<AppState>, group_id: &str, live: &HashMap<String, Vec<String>>) {
    if !live.is_empty() {
        crate::commands::messages::news::record(state, group_id, live.iter().map(|(c, ids)| (c.as_str(), ids.as_slice())));
    }
}

/// The kept records due to be opened again: past their backoff, or kept before the ring grew.
fn due_pending(conn: &rusqlite::Connection, group_id: &str, now: i64, ring_version: i64) -> Result<Vec<IngestRecordWire>> {
    let mut stmt = conn.prepare(
        "SELECT record FROM ingest_pending WHERE group_id = ?1 AND (next_try_ms <= ?2 OR tried_ring < ?3) ORDER BY seq",
    )?;
    let rows = stmt.query_map(rusqlite::params![group_id, now, ring_version], |r| r.get::<_, String>(0))?;
    let kept = rows.collect::<std::result::Result<Vec<String>, _>>()?;
    Ok(kept.iter().filter_map(|j| serde_json::from_str(j).ok()).collect())
}

/// Open the due kept records again, oldest first. The ring is read again at most once per
/// pull (not when the pull already did).
#[allow(clippy::too_many_arguments)]
async fn retry_pending(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    mut ring: Option<keys::Ring>,
    refreshed: bool,
    reset: i64,
    prod: bool,
    endpoint: &str,
) -> Result<()> {
    let now = now_ms();
    let version = |r: &Option<keys::Ring>| r.as_ref().map(|r| r.version()).unwrap_or(0);
    let mut records = super::with_db(state, |conn| {
        bound_pending(conn, group_id, now)?;
        due_pending(conn, group_id, now, version(&ring))
    })
    .await?;
    if records.is_empty() {
        return Ok(());
    }
    if !refreshed && records.iter().any(|rec| ring.as_ref().is_none_or(|r| r.secret(rec.key_id).is_none())) {
        if let Ok(Some(r)) = keys::refresh(state, group_id, user_id).await {
            ring = Some(r);
            records = super::with_db(state, |conn| due_pending(conn, group_id, now, version(&ring))).await?;
        }
    }
    let channel = channel_keys_for(state, user_id, records.iter()).await;
    let outcomes: Vec<(IngestRecordWire, Opened)> = records
        .into_iter()
        .map(|rec| {
            let o = try_open(group_id, &rec, ring.as_ref(), &channel, reset, prod);
            (rec, o)
        })
        .collect();
    let ring_version = version(&ring);
    let live = super::with_db(state, |conn| {
        let tx = conn.unchecked_transaction()?;
        // Applied ones leave the table in `store_outcomes`; the rest stay with a longer backoff.
        let live = store_outcomes(&tx, group_id, &outcomes, endpoint, now, ring_version)?;
        tx.commit()?;
        Ok(live)
    })
    .await?;
    record_news(state, group_id, &live);
    Ok(())
}

fn open_record(group_id: &str, rec: &IngestRecordWire, secret: &[u8]) -> Option<Vec<u8>> {
    let sealed = crate::commands::ds_reads::decode_b64("ingest record", &rec.ciphertext).ok()?;
    let f = RecordFields {
        group_id,
        record_id: &rec.id,
        conversation_id: &rec.conversation_id,
        kind: rec.kind.as_str(),
        target_id: rec.target_id.as_deref(),
        quiet: rec.quiet,
        sent_at_ms: rec.sent_at_ms,
    };
    seal::open(secret, rec.key_id, &f, &sealed).ok()
}

// --- What a record holds -----------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct Author {
    id: String,
    name: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    bot: bool,
    #[serde(default)]
    deleted: bool,
    /// When the relay read the author's server profile (`name` and `avatar`); absent from an
    /// older relay, and when it could not: the profile held then stands.
    #[serde(default)]
    profile_at: Option<i64>,
    /// Their picture in the server, a shared object the relay stored.
    #[serde(default)]
    avatar: Option<super::profiles::AvatarRef>,
}

/// A file the relay stored as a shared object (#2109).
#[derive(Debug, Deserialize)]
struct FileRef {
    id: String,
    sha256: String,
    name: String,
    size: u64,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

/// A file the relay could not bring (too large, or its download failed).
#[derive(Debug, Deserialize)]
struct Missing {
    name: String,
    size: u64,
}

#[derive(Debug, Deserialize)]
struct MessageBody {
    v: u8,
    discord_message_id: String,
    author: Author,
    sent_at: i64,
    #[serde(default)]
    edited_at: Option<i64>,
    #[serde(default)]
    content: String,
    /// The Discord id of the message it answers, and its Pollis id.
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    reply_to_id: Option<String>,
    #[serde(default)]
    attachments: Vec<FileRef>,
    #[serde(default)]
    missing: Vec<Missing>,
    #[serde(default)]
    stickers: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct EditBody {
    v: u8,
    #[serde(default)]
    edited_at: Option<i64>,
    #[serde(default)]
    content: String,
    /// The files the message still has, by name and size; `None` keeps them all.
    #[serde(default)]
    keep: Option<Vec<Missing>>,
    /// A re-fetch (#2545): files brought in now that the message named as missing. Its words
    /// and its edit time stay as they are.
    #[serde(default)]
    files: Option<Vec<FileRef>>,
}

/// The name Discord gives an account deleted before the copy.
pub const DELETED_USER: &str = "Deleted User";

fn rfc3339(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339()
}

fn sqlite_time(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// The stored body: the text, then a line per sticker and per file not brought; the files the
/// relay stored as `_att` references (the shared-object form, `v: 2`).
fn content_of(body: &MessageBody, endpoint: &str) -> String {
    let mut text = body.content.clone();
    let mut lines: Vec<String> = body.stickers.iter().map(|s| format!("Sticker: {s}")).collect();
    lines.extend(body.missing.iter().map(|m| file_line(&m.name, m.size)));
    for line in lines {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    let files: Vec<serde_json::Value> = shared_files(&body.attachments, endpoint);
    if files.is_empty() {
        return text;
    }
    let mut env = serde_json::json!({ "_att": files });
    if !text.is_empty() {
        env["_txt"] = text.into();
    }
    env.to_string()
}

/// The `_att` entries of the relay's stored files (the shared-object form, `v: 2`).
fn shared_files(refs: &[FileRef], endpoint: &str) -> Vec<serde_json::Value> {
    refs.iter()
        .filter(|f| pollis_api::messages::is_shared_object_id(&f.id))
        .map(|f| {
            let key = pollis_api::messages::shared_object_key(&f.id);
            let ct = f
                .content_type
                .clone()
                .unwrap_or_else(|| crate::commands::r2::content_type_for_name(&f.name).to_string());
            let mut v = serde_json::json!({
                "key": key,
                "url": format!("{endpoint}/{key}"),
                "name": f.name,
                "ct": ct,
                "size": f.size,
                "hash": f.id,
                "v": crate::commands::r2::SHARED_ATTACHMENT_VERSION,
                "sha": f.sha256,
            });
            if let (Some(w), Some(h)) = (f.width, f.height) {
                v["w"] = w.into();
                v["h"] = h.into();
            }
            v
        })
        .collect()
}

/// A re-fetch's content (#2545): the message's words, the files it had, the files `brought`
/// now (each once, whatever `keep` says of their size), and a line for each other file of
/// `keep` still not there.
fn refetched_content(current: &str, text: &str, brought: &[FileRef], keep: Option<&[KeptFile]>, endpoint: &str) -> String {
    use serde_json::Value;
    let brought_files = shared_files(brought, endpoint);
    let is_brought = |f: &Value| brought_files.iter().any(|b| b.get("hash") == f.get("hash"));
    let existing: Vec<Value> = current
        .starts_with('{')
        .then(|| serde_json::from_str::<Value>(current).ok())
        .flatten()
        .and_then(|v| v.get("_att").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    // What `keep` says besides the files brought now (one entry each, by name).
    let rest: Option<Vec<KeptFile>> = keep.map(|k| {
        let mut rest: Vec<KeptFile> = k.iter().map(|f| KeptFile { name: f.name.clone(), size: f.size }).collect();
        for b in brought {
            if let Some(i) = rest.iter().position(|f| f.name == b.name) {
                rest.remove(i);
            }
        }
        rest
    });
    let others: Vec<Value> = existing.into_iter().filter(|f| !is_brought(f)).collect();
    let had_others = !others.is_empty();
    let others = if had_others { serde_json::json!({ "_att": others }).to_string() } else { String::new() };
    let base = forwarded_edit_content(&others, text, rest.as_deref());
    // An envelope only when some of the other files stayed (words alone may look like JSON).
    let parsed = had_others
        .then(|| serde_json::from_str::<Value>(&base).ok())
        .flatten()
        .filter(|v| v.get("_att").is_some_and(Value::is_array));
    let (mut files, words) = match parsed {
        Some(v) => (
            v.get("_att").and_then(Value::as_array).cloned().unwrap_or_default(),
            v.get("_txt").and_then(Value::as_str).unwrap_or_default().to_string(),
        ),
        None => (Vec::new(), base),
    };
    files.extend(brought_files);
    if files.is_empty() {
        return words;
    }
    let mut env = serde_json::json!({ "_att": files });
    if !words.is_empty() {
        env["_txt"] = words.into();
    }
    env.to_string()
}

fn origin_of(body: &MessageBody) -> Option<MessageOrigin> {
    let mut origin = MessageOrigin {
        source: "discord".into(),
        author_id: body.author.id.clone(),
        author_name: if body.author.deleted {
            DELETED_USER.to_string()
        } else {
            body.author.name.chars().take(pollis_app_manifest::origin::MAX_ORIGIN_NAME_CHARS).collect()
        },
        author_username: body.author.username.clone().filter(|u| !u.is_empty() && !body.author.deleted),
        author_is_bot: body.author.bot,
        message_id: body.discord_message_id.clone(),
        sent_at: body.sent_at,
        edited_at: body.edited_at,
        reply_to: body.reply_to.clone(),
        thread_parent: None,
        reactions: Vec::new(),
    };
    origin.fit_to_bound();
    origin.validate().ok()?;
    Some(origin)
}

fn tombstoned(conn: &rusqlite::Connection, id: &str) -> Result<bool> {
    use rusqlite::OptionalExtension as _;
    Ok(conn
        .query_row("SELECT 1 FROM ingest_tombstone WHERE target_id = ?1", rusqlite::params![id], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some())
}

fn last_edit(conn: &rusqlite::Connection, target: &str) -> Result<Option<i64>> {
    use rusqlite::OptionalExtension as _;
    Ok(conn
        .query_row("SELECT at_ms FROM ingest_edit_seen WHERE target_id = ?1", rusqlite::params![target], |r| r.get(0))
        .optional()?)
}

fn note_edit(conn: &rusqlite::Connection, group_id: &str, target: &str, at_ms: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_edit_seen (target_id, group_id, at_ms) VALUES (?1, ?2, ?3) \
         ON CONFLICT(target_id) DO UPDATE SET at_ms = MAX(at_ms, excluded.at_ms)",
        rusqlite::params![target, group_id, at_ms],
    )?;
    Ok(())
}

/// Store one opened record.
fn apply(conn: &rusqlite::Connection, group_id: &str, rec: &IngestRecordWire, plain: &[u8], endpoint: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO ingest_channel (group_id, conversation_id) VALUES (?1, ?2)",
        rusqlite::params![group_id, rec.conversation_id],
    )?;
    match rec.kind {
        IngestKind::Message => {
            let body: MessageBody = serde_json::from_slice(plain).map_err(|e| Error::Other(anyhow::anyhow!("record body: {e}")))?;
            if body.v != 1 {
                return Err(Error::Other(anyhow::anyhow!("unknown record version {}", body.v)));
            }
            let origin = origin_of(&body).ok_or_else(|| Error::Other(anyhow::anyhow!("record origin is invalid")))?;
            let content = content_of(&body, endpoint);
            // The author's server profile, newest first: every message of theirs shows it.
            if let (Some(at), false) = (body.author.profile_at, body.author.deleted) {
                super::profiles::note(conn, group_id, &body.author.id, &body.author.name, body.author.avatar.as_ref(), at)?;
            }
            // A delete that arrived first wins.
            if tombstoned(conn, &rec.id)? {
                return Ok(());
            }
            if let Some(at) = body.edited_at {
                note_edit(conn, group_id, &rec.id, at)?;
            }
            // Backfill is quiet: the source id keeps it out of unread counts and notifications.
            let quiet_source = rec.quiet.then(|| body.discord_message_id.clone());
            conn.execute(
                "INSERT OR IGNORE INTO message \
                     (id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, received_at, \
                      delivered, edited_at, forward_origin, origin_source_id) \
                 VALUES (?1, ?2, ?3, X'', ?4, ?5, ?6, ?7, 1, ?8, ?9, ?10)",
                rusqlite::params![
                    rec.id,
                    rec.conversation_id,
                    IMPORT_SENDER_ID,
                    content,
                    body.reply_to_id,
                    rfc3339(body.sent_at),
                    sqlite_time(body.sent_at),
                    body.edited_at.map(rfc3339),
                    origin.to_json(),
                    quiet_source,
                ],
            )?;
        }
        IngestKind::Edit => {
            let body: EditBody = serde_json::from_slice(plain).map_err(|e| Error::Other(anyhow::anyhow!("edit body: {e}")))?;
            if body.v != 1 {
                return Err(Error::Other(anyhow::anyhow!("unknown record version {}", body.v)));
            }
            let target = rec.target_id.as_deref().unwrap_or_default();
            // An edit older than one already shown (a replay, or out of order) changes nothing;
            // nor does one of a deleted message. Its time is signed (`sent_at_ms`).
            if tombstoned(conn, target)? || last_edit(conn, target)?.is_some_and(|at| at >= rec.sent_at_ms) {
                return Ok(());
            }
            use rusqlite::OptionalExtension as _;
            let current: Option<(Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT content, forward_origin FROM message WHERE id = ?1 AND sender_id = ?2 AND deleted_at IS NULL",
                    rusqlite::params![target, IMPORT_SENDER_ID],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((Some(content), origin)) = current else {
                return Ok(());
            };
            let keep: Option<Vec<KeptFile>> =
                body.keep.map(|k| k.into_iter().map(|f| KeptFile { name: f.name, size: f.size }).collect());
            if let Some(brought) = body.files.as_deref() {
                // A re-fetch: the files go in, the words stay, and so does the edit mark: the
                // message's own Discord edit time, when it has one, is kept (a member who read
                // only the re-fetch, not the edit it replaced on the server, still sees it).
                let refetched = refetched_content(&content, &body.content, brought, keep.as_deref(), endpoint);
                let origin = body.edited_at.and_then(|at| {
                    origin.and_then(|o| MessageOrigin::from_json(o.as_bytes())).map(|mut o| {
                        o.edited_at = Some(o.edited_at.map_or(at, |e| e.max(at)));
                        o.to_json()
                    })
                });
                conn.execute(
                    "UPDATE message SET content = ?2, edited_at = COALESCE(edited_at, ?3), \
                         forward_origin = COALESCE(?4, forward_origin) \
                     WHERE id = ?1 AND sender_id = ?5 AND deleted_at IS NULL",
                    rusqlite::params![target, refetched, body.edited_at.map(rfc3339), origin, IMPORT_SENDER_ID],
                )?;
                note_edit(conn, group_id, target, rec.sent_at_ms)?;
                return Ok(());
            }
            let edited = forwarded_edit_content(&content, &body.content, keep.as_deref());
            let origin = origin.and_then(|o| MessageOrigin::from_json(o.as_bytes())).map(|mut o| {
                o.edited_at = body.edited_at;
                o.to_json()
            });
            conn.execute(
                "UPDATE message SET content = ?2, edited_at = ?3, forward_origin = COALESCE(?4, forward_origin) \
                 WHERE id = ?1 AND sender_id = ?5 AND deleted_at IS NULL",
                rusqlite::params![
                    target,
                    edited,
                    body.edited_at.map(rfc3339).unwrap_or_else(|| rfc3339(rec.sent_at_ms)),
                    origin,
                    IMPORT_SENDER_ID
                ],
            )?;
            note_edit(conn, group_id, target, rec.sent_at_ms)?;
        }
        // Never in the record stream: a member's device applies pins apart (`super::pins`).
        IngestKind::Pin => {}
        // Read from their own stream (`super::reactions`); kept here when they did not open.
        IngestKind::Reactions => super::reactions::apply_snapshot(conn, group_id, rec, plain)?,
        IngestKind::Delete => {
            conn.execute(
                "INSERT OR IGNORE INTO ingest_tombstone (target_id, group_id) VALUES (?1, ?2)",
                rusqlite::params![rec.target_id, group_id],
            )?;
            if let Some(target) = rec.target_id.as_deref() {
                super::reactions::drop_for(conn, target)?;
            }
            conn.execute(
                "UPDATE message SET content = NULL, link_preview = NULL, deleted_at = ?2 \
                 WHERE id = ?1 AND sender_id = ?3 AND deleted_at IS NULL",
                rusqlite::params![rec.target_id, chrono::Utc::now().to_rfc3339(), IMPORT_SENDER_ID],
            )?;
        }
    }
    Ok(())
}

/// Read the group's imported records again from the first one (#2555): a secret channel's
/// records are served to its members only, so a device that just joined one is owed records it
/// passed over. Stored records are kept (each store is `INSERT OR IGNORE`).
pub(crate) async fn reread_from_start(state: &Arc<AppState>, group_id: &str) -> Result<()> {
    super::with_db(state, |conn| {
        conn.execute("UPDATE ingest_cursor SET seq = 0 WHERE group_id = ?1", rusqlite::params![group_id])?;
        super::reactions::reread(conn, group_id)?;
        Ok(())
    })
    .await
}

/// Test harness only (#2555): does any key of the GROUP's ingest ring this device holds open
/// `rec`, as if the DS had served it past its filter? A secret channel's record must not open.
#[cfg(feature = "test-harness")]
pub async fn test_opens_with_group_ring(state: &Arc<AppState>, group_id: &str, user_id: &str, rec: &IngestRecordWire) -> bool {
    let Ok(Some(ring)) = keys::ensure_ring(state, group_id, user_id, false).await else {
        return false;
    };
    ring.ids().into_iter().any(|id| ring.secret(id).is_some_and(|s| open_record(group_id, rec, &s).is_some()))
}

/// Remove every imported row of the group from this device (Undo, here or on another device).
pub(crate) async fn purge_local(state: &Arc<AppState>, group_id: &str) -> Result<()> {
    super::with_db(state, |conn| {
        conn.execute(
            "DELETE FROM message WHERE sender_id = ?2 \
               AND conversation_id IN (SELECT conversation_id FROM ingest_channel WHERE group_id = ?1)",
            rusqlite::params![group_id, IMPORT_SENDER_ID],
        )?;
        conn.execute("DELETE FROM ingest_channel WHERE group_id = ?1", rusqlite::params![group_id])?;
        conn.execute("DELETE FROM ingest_pending WHERE group_id = ?1", rusqlite::params![group_id])?;
        conn.execute("DELETE FROM ingest_tombstone WHERE group_id = ?1", rusqlite::params![group_id])?;
        conn.execute("DELETE FROM ingest_edit_seen WHERE group_id = ?1", rusqlite::params![group_id])?;
        super::profiles::purge(conn, group_id)?;
        conn.execute("UPDATE ingest_cursor SET seq = 0 WHERE group_id = ?1", rusqlite::params![group_id])?;
        super::reactions::purge(conn, group_id)?;
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(json: serde_json::Value) -> MessageBody {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_message_with_files_is_stored_as_shared_object_references() {
        let id = format!("v2-{}", "a".repeat(64));
        let b = body(serde_json::json!({
            "v": 1, "discord_message_id": "1001", "author": {"id": "7", "name": "Ash"},
            "sent_at": 1_600_000_000_000i64, "content": "look",
            "attachments": [{"id": id, "sha256": "b".repeat(64), "name": "cat.png", "size": 12, "content_type": "image/png"}],
            "missing": [{"name": "big.zip", "size": 2048}],
        }));
        let c: serde_json::Value = serde_json::from_str(&content_of(&b, "https://r2")).unwrap();
        assert_eq!(c["_att"][0]["v"], 2);
        assert_eq!(c["_att"][0]["hash"], id.as_str());
        assert!(c["_att"][0].get("kv").is_none());
        assert_eq!(c["_txt"], "look\nAttachment: big.zip (2.0 KB)");
    }

    #[test]
    fn a_deleted_discord_account_shows_as_deleted_user() {
        let b = body(serde_json::json!({
            "v": 1, "discord_message_id": "1001", "author": {"id": "456226577798135808", "name": "deleted_user_1", "deleted": true},
            "sent_at": 1, "content": "x",
        }));
        assert_eq!(origin_of(&b).unwrap().author_name, DELETED_USER);
    }

    #[test]
    fn imported_rows_sort_and_age_by_their_original_time() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let rec = |id: &str, ms: i64, quiet: bool| IngestRecordWire {
            id: id.into(),
            conversation_id: "c1".into(),
            seq: 1,
            kind: IngestKind::Message,
            target_id: None,
            key_id: 1,
            ciphertext: String::new(),
            quiet,
            sent_at_ms: ms,
            sig: None,
            sig_kid: None,
            channel_key: false,
        };
        let plain = |ms: i64| {
            serde_json::to_vec(&serde_json::json!({
                "v": 1, "discord_message_id": ms.to_string(), "author": {"id": "7", "name": "Ash"}, "sent_at": ms, "content": "hi"
            }))
            .unwrap()
        };
        apply(&conn, "g", &rec("m-new", 1_700_000_000_000, false), &plain(1_700_000_000_000), "e").unwrap();
        apply(&conn, "g", &rec("m-old", 1_500_000_000_000, true), &plain(1_500_000_000_000), "e").unwrap();
        let order: Vec<String> = conn
            .prepare("SELECT id FROM message ORDER BY sent_at")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(order, vec!["m-old", "m-new"]);
        let (received, quiet): (String, Option<String>) = conn
            .query_row("SELECT received_at, origin_source_id FROM message WHERE id = 'm-old'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert!(received.starts_with("2017-07-14"), "{received}");
        assert!(quiet.is_some(), "backfill is quiet");
        let live: Option<String> =
            conn.query_row("SELECT origin_source_id FROM message WHERE id = 'm-new'", [], |r| r.get(0)).unwrap();
        assert!(live.is_none(), "a live message counts as new");
        // Unread counts ignore the backfill and count the live message.
        let counts = crate::commands::messages::test_unread_counts(&conn, "u");
        assert_eq!(counts, vec![("c1".to_string(), 1)]);
    }

    fn signed(id: &str, kind: IngestKind, target: Option<&str>) -> IngestRecordWire {
        use base64::Engine as _;
        let ciphertext = base64::engine::general_purpose::STANDARD.encode(b"sealed");
        let mut r = IngestRecordWire {
            id: id.into(),
            conversation_id: "c1".into(),
            seq: 1,
            kind,
            target_id: target.map(Into::into),
            key_id: 1,
            ciphertext,
            quiet: true,
            sent_at_ms: 5,
            sig: None,
            sig_kid: None,
            channel_key: false,
        };
        let m = pollis_api::discord_claim::record_sig_message("g", &r.id, "c1", r.kind.as_str(), target, true, 5, 1, 0, b"sealed");
        r.sig = Some(pollis_api::discord_claim::test_key::sign_record(&m));
        r.sig_kid = Some(pollis_api::discord_claim::test_key::KID.into());
        r
    }

    #[test]
    fn only_records_the_relay_signed_are_accepted() {
        let good = signed("r1", IngestKind::Message, None);
        assert!(signed_by_relay("g", &good, 0, false));
        assert!(!signed_by_relay("other-group", &good, 0, false), "bound to the group");
        let mut unsigned = good.clone();
        unsigned.sig = None;
        assert!(!signed_by_relay("g", &unsigned, 0, false));
        let mut changed = good.clone();
        changed.quiet = false;
        assert!(!signed_by_relay("g", &changed, 0, false), "the DS cannot change a clear field");
        let mut swapped = good.clone();
        {
            use base64::Engine as _;
            swapped.ciphertext = base64::engine::general_purpose::STANDARD.encode(b"other!");
        }
        assert!(!signed_by_relay("g", &swapped, 0, false), "nor the ciphertext");
        assert!(!signed_by_relay("g", &good, 1, false), "a record from before an Undo does not verify after it");
        // A forged record is dropped for good, without trying to open it.
        assert!(matches!(try_open("g", &unsigned, None, &ChannelKeys::new(), 0, false), Opened::Forged));
        assert!(matches!(try_open("g", &good, None, &ChannelKeys::new(), 0, false), Opened::Unopened));
    }

    #[test]
    fn a_record_that_does_not_open_yet_is_kept_and_its_edits_wait_with_it() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let msg = signed("m1", IngestKind::Message, None);
        let mut edit = signed("e1", IngestKind::Edit, Some("m1"));
        edit.seq = 2;
        let outcomes = vec![
            (msg.clone(), Opened::Unopened),
            (edit.clone(), Opened::Plain(b"{}".to_vec())),
            (signed("x1", IngestKind::Message, None), Opened::Forged),
        ];
        store_outcomes(&conn, "g", &outcomes, "e", 1_000, 1).unwrap();
        let kept: Vec<String> = conn
            .prepare("SELECT record_id FROM ingest_pending ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(kept, vec!["m1", "e1"], "kept in order; the forged one is not");
        let back: IngestRecordWire = serde_json::from_str(
            &conn.query_row("SELECT record FROM ingest_pending WHERE record_id = 'm1'", [], |r| r.get::<_, String>(0)).unwrap(),
        )
        .unwrap();
        assert_eq!(back, msg, "kept whole, signature included, to open later");
    }

    fn msg_body(id: &str, content: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "v": 1, "discord_message_id": id, "author": {"id": "7", "name": "Ash"}, "sent_at": 5, "content": content
        }))
        .unwrap()
    }

    fn content(conn: &rusqlite::Connection, id: &str) -> Option<String> {
        use rusqlite::OptionalExtension as _;
        conn.query_row("SELECT content FROM message WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
            .optional()
            .unwrap()
            .flatten()
    }

    #[test]
    fn a_refetch_adds_the_files_a_message_missed_and_keeps_its_words_and_edit_time() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let missed = serde_json::to_vec(&serde_json::json!({
            "v": 1, "discord_message_id": "3", "author": {"id": "7", "name": "Ash"}, "sent_at": 5, "content": "look",
            "missing": [{"name": "images.jpg", "size": 44100}, {"name": "big.zip", "size": 99}]
        }))
        .unwrap();
        apply(&conn, "g", &signed("m3", IngestKind::Message, None), &missed, "https://e").unwrap();
        assert_eq!(content(&conn, "m3").unwrap(), format!("look\n{}\n{}", file_line("images.jpg", 44100), file_line("big.zip", 99)));
        let id = format!("v2-{}", "c".repeat(64));
        let mut e = signed("e3", IngestKind::Edit, Some("m3"));
        e.sent_at_ms = 6;
        let refetch = serde_json::to_vec(&serde_json::json!({
            "v": 1, "discord_message_id": "3", "edited_at": null, "content": "look",
            "keep": [{"name": "images.jpg", "size": 44100}, {"name": "big.zip", "size": 99}],
            "files": [{"id": id, "sha256": "d".repeat(64), "name": "images.jpg", "size": 44100, "content_type": "image/jpeg"}]
        }))
        .unwrap();
        apply(&conn, "g", &e, &refetch, "https://e").unwrap();
        let stored: serde_json::Value = serde_json::from_str(&content(&conn, "m3").unwrap()).unwrap();
        assert_eq!(stored["_att"].as_array().unwrap().len(), 1);
        assert_eq!(stored["_att"][0]["hash"], id.as_str());
        assert_eq!(stored["_att"][0]["ct"], "image/jpeg");
        // The one still missing keeps its line; the one brought in loses it.
        assert_eq!(stored["_txt"], format!("look\n{}", file_line("big.zip", 99)));
        let edited: Option<String> = conn.query_row("SELECT edited_at FROM message WHERE id = 'm3'", [], |r| r.get(0)).unwrap();
        assert_eq!(edited, None, "a re-fetch is not an edit");
        // Applied again (a replay): the file is not added twice.
        let mut again = signed("e3b", IngestKind::Edit, Some("m3"));
        again.sent_at_ms = 7;
        apply(&conn, "g", &again, &refetch, "https://e").unwrap();
        let stored: serde_json::Value = serde_json::from_str(&content(&conn, "m3").unwrap()).unwrap();
        assert_eq!(stored["_att"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_record_with_its_authors_server_profile_keeps_the_newest_for_every_message() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let pic = format!("v2-{}", "a".repeat(64));
        let rec = |n: &str, name: &str, at: Option<i64>, avatar: bool| {
            let mut author = serde_json::json!({"id": "7", "name": name});
            if let Some(at) = at {
                author["profile_at"] = at.into();
                author["avatar"] = if avatar {
                    serde_json::json!({"id": pic, "sha256": "b".repeat(64), "name": "avatar.png", "size": 9, "content_type": "image/png"})
                } else {
                    serde_json::Value::Null
                };
            }
            serde_json::to_vec(&serde_json::json!({"v": 1, "discord_message_id": n, "author": author, "sent_at": 5, "content": n})).unwrap()
        };
        apply(&conn, "g", &signed("m1", IngestKind::Message, None), &rec("1", "Ash in the Den", Some(200), true), "https://e").unwrap();
        // A record read earlier, or from an older relay (no profile), changes nothing.
        apply(&conn, "g", &signed("m2", IngestKind::Message, None), &rec("2", "Ash", Some(100), false), "https://e").unwrap();
        apply(&conn, "g", &signed("m3", IngestKind::Message, None), &rec("3", "ash_k", None, false), "https://e").unwrap();
        let p = super::super::profiles::in_group(&conn, "g", "7").unwrap().unwrap();
        assert_eq!(p.name, "Ash in the Den");
        assert_eq!(p.avatar.unwrap().content_hash, pic);
        // Each message keeps the name it was copied with; the renderers are given the profile.
        let names: Vec<String> = conn
            .prepare("SELECT json_extract(forward_origin, '$.author_name') FROM message ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(names, ["Ash in the Den", "Ash", "ash_k"]);
    }

    #[test]
    fn a_refetch_keeps_the_messages_discord_edit_time() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        // A member who never saw the Discord edit (the server replaced it by the re-fetch):
        // the re-fetch carries the message's edit time, so it still shows as edited.
        apply(&conn, "g", &signed("m4", IngestKind::Message, None), &msg_body("4", "edited words"), "https://e").unwrap();
        let mut e = signed("e4", IngestKind::Edit, Some("m4"));
        e.sent_at_ms = 901;
        let refetch = serde_json::to_vec(&serde_json::json!({
            "v": 1, "discord_message_id": "4", "edited_at": 900, "content": "edited words",
            "keep": [{"name": "a.png", "size": 3}],
            "files": [{"id": format!("v2-{}", "e".repeat(64)), "sha256": "f".repeat(64), "name": "a.png", "size": 3}]
        }))
        .unwrap();
        apply(&conn, "g", &e, &refetch, "https://e").unwrap();
        let (edited, origin): (Option<String>, String) =
            conn.query_row("SELECT edited_at, forward_origin FROM message WHERE id = 'm4'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(edited, Some(rfc3339(900)));
        assert_eq!(MessageOrigin::from_json(origin.as_bytes()).unwrap().edited_at, Some(900));
    }

    #[test]
    fn a_delete_that_arrives_first_wins_and_an_older_edit_changes_nothing() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        // The delete lands before its message: the message, arriving later, stays gone.
        apply(&conn, "g", &signed("d1", IngestKind::Delete, Some("m1")), b"{}", "e").unwrap();
        apply(&conn, "g", &signed("m1", IngestKind::Message, None), &msg_body("1", "hi"), "e").unwrap();
        assert_eq!(content(&conn, "m1"), None);
        // Edits apply in their signed time order: a replayed older one is ignored.
        apply(&conn, "g", &signed("m2", IngestKind::Message, None), &msg_body("2", "one"), "e").unwrap();
        let edit = |id: &str, at: i64, text: &str| {
            let mut e = signed(id, IngestKind::Edit, Some("m2"));
            e.sent_at_ms = at;
            (e, serde_json::to_vec(&serde_json::json!({"v": 1, "discord_message_id": "2", "edited_at": at, "content": text})).unwrap())
        };
        let (e2, b2) = edit("e2", 200, "two");
        let (e1, b1) = edit("e1", 100, "older");
        apply(&conn, "g", &e2, &b2, "e").unwrap();
        apply(&conn, "g", &e1, &b1, "e").unwrap();
        assert!(content(&conn, "m2").unwrap().contains("two"));
        let (e3, b3) = edit("e3", 300, "three");
        apply(&conn, "g", &e3, &b3, "e").unwrap();
        assert!(content(&conn, "m2").unwrap().contains("three"));
        // A late edit of a deleted message does not bring it back.
        apply(&conn, "g", &signed("d2", IngestKind::Delete, Some("m2")), b"{}", "e").unwrap();
        let (e4, b4) = edit("e4", 400, "four");
        apply(&conn, "g", &e4, &b4, "e").unwrap();
        assert_eq!(content(&conn, "m2"), None);
    }

    #[test]
    fn kept_records_are_bounded_and_retried_with_a_backoff_or_when_the_ring_grows() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let now = 10 * PENDING_MAX_AGE_MS;
        let mut old = signed("old", IngestKind::Message, None);
        old.seq = 1;
        keep_pending(&conn, "g", &old, now - PENDING_MAX_AGE_MS - 1, 1).unwrap();
        for i in 0..(PENDING_CAP + 3) {
            let mut r = signed(&format!("p{i}"), IngestKind::Message, None);
            r.seq = 10 + i;
            keep_pending(&conn, "g", &r, now, 1).unwrap();
        }
        assert_eq!(bound_pending(&conn, "g", now).unwrap(), 4, "the aged one and the three oldest over the cap");
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM ingest_pending WHERE group_id = 'g'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, PENDING_CAP);
        // Just kept: not due again until the backoff passes, unless the ring has grown.
        assert!(due_pending(&conn, "g", now, 1).unwrap().is_empty());
        assert_eq!(due_pending(&conn, "g", now + 30_000, 1).unwrap().len() as i64, PENDING_CAP);
        assert_eq!(due_pending(&conn, "g", now, 2).unwrap().len() as i64, PENDING_CAP);
        // Each failed try backs off further.
        let mut again = signed("p100", IngestKind::Message, None);
        again.seq = 110;
        keep_pending(&conn, "g", &again, now, 1).unwrap();
        let next: i64 = conn.query_row("SELECT next_try_ms FROM ingest_pending WHERE record_id = 'p100'", [], |r| r.get(0)).unwrap();
        assert_eq!(next, now + 60_000);
    }

    #[test]
    fn the_undo_counter_only_grows() {
        assert_eq!(reset_step(2, 2), ResetStep::Same);
        assert_eq!(reset_step(2, 3), ResetStep::Purge);
        assert_eq!(reset_step(2, 1), ResetStep::Refuse, "a rollback is refused, nothing purged");
    }
}
