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

fn pull_lock(group_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    PULLS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(group_id.to_string())
        .or_default()
        .clone()
}

fn cursor(conn: &rusqlite::Connection, group_id: &str) -> Result<(i64, i64)> {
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
        return;
    };
    let behind = super::with_db(state, |conn| cursor(conn, group_id))
        .await
        .map(|(seq, reset)| head.seq > seq || head.reset != reset)
        .unwrap_or(false);
    if !behind {
        return;
    }
    if let Err(e) = pull(state, group_id, user_id).await {
        crate::diag!("[discord_move] pull for {group_id}: {e}");
    }
}

/// Read every record of `group_id` past this device's cursor.
///
/// - A record without the relay's valid signature is dropped: the DS cannot forge imports.
/// - A record this device cannot open yet (a key its ring lacks, or a ring being repaired) is
///   kept in `ingest_pending` and opened again on every later pull, so nothing is lost while
///   the cursor moves on; edits and deletes of a kept record are kept with it, in order.
/// - A record sealed to the ring's own newest key that does not open means the relay seals to
///   a key that is not this ring's: the ring rotates to repair it.
pub async fn pull(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    let lock = pull_lock(group_id);
    let _held = lock.lock().await;
    let prod = state.config.ds_is_prod();
    let endpoint = state.config.r2_endpoint.trim_end_matches('/').to_string();
    let mut ring: Option<keys::Ring> = None;
    let mut repair = false;
    loop {
        let (seq, reset) = super::with_db(state, |conn| cursor(conn, group_id)).await?;
        let body = pollis_api::ingest::IngestFetchBody {
            group_id: group_id.to_string(),
            after_seq: seq,
            limit: Some(MAX_FETCH),
            user_id: Some(user_id.to_string()),
        };
        let resp: pollis_api::ingest::IngestFetchResponse = crate::commands::mls::ds_post_json(state, &body).await?;
        if resp.reset != reset {
            purge_local(state, group_id).await?;
            super::with_db(state, |conn| set_cursor(conn, group_id, 0, resp.reset)).await?;
            continue;
        }
        if resp.records.is_empty() {
            break;
        }
        if ring.is_none() {
            ring = keys::ring_caught_up(state, group_id, user_id).await?;
        }
        if resp.records.iter().any(|rec| ring.as_ref().is_none_or(|r| r.secret(rec.key_id).is_none())) {
            if let Some(fresh) = keys::refresh(state, group_id, user_id).await? {
                ring = Some(fresh);
            }
        }
        let outcomes: Vec<(IngestRecordWire, Opened)> = resp
            .records
            .into_iter()
            .map(|rec| {
                let o = try_open(group_id, &rec, ring.as_ref(), prod);
                (rec, o)
            })
            .collect();
        if let Some(r) = ring.as_ref() {
            repair |= outcomes.iter().any(|(rec, o)| matches!(o, Opened::Unopened) && rec.key_id == r.version());
        }
        let last = outcomes.last().map(|(r, _)| r.seq).unwrap_or(seq);
        let live = super::with_db(state, |conn| {
            let tx = conn.unchecked_transaction()?;
            let live = store_outcomes(&tx, group_id, &outcomes, &endpoint)?;
            set_cursor(&tx, group_id, last, reset)?;
            tx.commit()?;
            Ok(live)
        })
        .await?;
        record_news(state, group_id, &live);
    }
    retry_pending(state, group_id, user_id, ring, prod, &endpoint).await?;
    if repair {
        keys::request_repair(state, group_id, user_id).await;
    }
    Ok(())
}

/// What became of one fetched record.
enum Opened {
    Plain(Vec<u8>),
    /// Not the relay's (no valid signature): dropped for good.
    Forged,
    /// The relay's, but this device cannot open it yet.
    Unopened,
}

/// The relay's signature over `rec` verifies against a key this environment accepts.
fn signed_by_relay(group_id: &str, rec: &IngestRecordWire, prod: bool) -> bool {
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
        &ciphertext,
    );
    pollis_api::discord_claim::verify_record_sig(kid, &message, sig, prod)
}

fn try_open(group_id: &str, rec: &IngestRecordWire, ring: Option<&keys::Ring>, prod: bool) -> Opened {
    if !signed_by_relay(group_id, rec, prod) {
        return Opened::Forged;
    }
    let Some(secret) = ring.and_then(|r| r.secret(rec.key_id)) else {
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

fn keep_pending(conn: &rusqlite::Connection, group_id: &str, rec: &IngestRecordWire) -> Result<()> {
    let json = serde_json::to_string(rec).map_err(|e| Error::Other(anyhow::anyhow!("pending record: {e}")))?;
    conn.execute(
        "INSERT INTO ingest_pending (record_id, group_id, seq, record) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(record_id) DO UPDATE SET tries = tries + 1",
        rusqlite::params![rec.id, group_id, rec.seq, json],
    )?;
    Ok(())
}

/// Apply the opened records in order and keep the rest; the live messages stored, per channel.
fn store_outcomes(
    conn: &rusqlite::Connection,
    group_id: &str,
    outcomes: &[(IngestRecordWire, Opened)],
    endpoint: &str,
) -> Result<HashMap<String, Vec<String>>> {
    let mut live: HashMap<String, Vec<String>> = HashMap::new();
    for (rec, o) in outcomes {
        match o {
            Opened::Forged => {
                crate::diag!("[discord_move] {group_id}: record {} is not the relay's; dropped", rec.id);
                conn.execute("DELETE FROM ingest_pending WHERE record_id = ?1", rusqlite::params![rec.id])?;
            }
            Opened::Unopened => keep_pending(conn, group_id, rec)?,
            Opened::Plain(bytes) => {
                // An edit or delete of a record still kept waits with it, so it lands after it.
                let waits = rec.target_id.as_deref().map(|t| is_pending(conn, t)).transpose()?.unwrap_or(false);
                if waits {
                    keep_pending(conn, group_id, rec)?;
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
    Ok(live)
}

fn record_news(state: &Arc<AppState>, group_id: &str, live: &HashMap<String, Vec<String>>) {
    if !live.is_empty() {
        crate::commands::messages::news::record(state, group_id, live.iter().map(|(c, ids)| (c.as_str(), ids.as_slice())));
    }
}

/// Open the kept records again, oldest first, after the ring may have changed.
async fn retry_pending(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    ring: Option<keys::Ring>,
    prod: bool,
    endpoint: &str,
) -> Result<()> {
    let kept: Vec<String> = super::with_db(state, |conn| {
        let mut stmt = conn.prepare("SELECT record FROM ingest_pending WHERE group_id = ?1 ORDER BY seq")?;
        let rows = stmt.query_map(rusqlite::params![group_id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    })
    .await?;
    if kept.is_empty() {
        return Ok(());
    }
    let ring = match keys::refresh(state, group_id, user_id).await {
        Ok(Some(r)) => Some(r),
        _ => ring,
    };
    let records: Vec<IngestRecordWire> = kept.iter().filter_map(|j| serde_json::from_str(j).ok()).collect();
    let outcomes: Vec<(IngestRecordWire, Opened)> = records
        .into_iter()
        .map(|rec| {
            let o = try_open(group_id, &rec, ring.as_ref(), prod);
            (rec, o)
        })
        .collect();
    let live = super::with_db(state, |conn| {
        let tx = conn.unchecked_transaction()?;
        // Each kept record is looked at afresh: take it out first, so `store_outcomes` keeps
        // again only what still does not open.
        for (rec, _) in &outcomes {
            tx.execute("DELETE FROM ingest_pending WHERE record_id = ?1", rusqlite::params![rec.id])?;
        }
        let live = store_outcomes(&tx, group_id, &outcomes, endpoint)?;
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
    let files: Vec<serde_json::Value> = body
        .attachments
        .iter()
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
        .collect();
    if files.is_empty() {
        return text;
    }
    let mut env = serde_json::json!({ "_att": files });
    if !text.is_empty() {
        env["_txt"] = text.into();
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
        }
        IngestKind::Delete => {
            conn.execute(
                "UPDATE message SET content = NULL, link_preview = NULL, deleted_at = ?2 \
                 WHERE id = ?1 AND sender_id = ?3 AND deleted_at IS NULL",
                rusqlite::params![rec.target_id, chrono::Utc::now().to_rfc3339(), IMPORT_SENDER_ID],
            )?;
        }
    }
    Ok(())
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
        conn.execute("UPDATE ingest_cursor SET seq = 0 WHERE group_id = ?1", rusqlite::params![group_id])?;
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
        };
        let m = pollis_api::discord_claim::record_sig_message("g", &r.id, "c1", r.kind.as_str(), target, true, 5, 1, b"sealed");
        r.sig = Some(pollis_api::discord_claim::test_key::sign_record(&m));
        r.sig_kid = Some(pollis_api::discord_claim::test_key::KID.into());
        r
    }

    #[test]
    fn only_records_the_relay_signed_are_accepted() {
        let good = signed("r1", IngestKind::Message, None);
        assert!(signed_by_relay("g", &good, false));
        assert!(!signed_by_relay("other-group", &good, false), "bound to the group");
        let mut unsigned = good.clone();
        unsigned.sig = None;
        assert!(!signed_by_relay("g", &unsigned, false));
        let mut changed = good.clone();
        changed.quiet = false;
        assert!(!signed_by_relay("g", &changed, false), "the DS cannot change a clear field");
        let mut swapped = good.clone();
        {
            use base64::Engine as _;
            swapped.ciphertext = base64::engine::general_purpose::STANDARD.encode(b"other!");
        }
        assert!(!signed_by_relay("g", &swapped, false), "nor the ciphertext");
        // A forged record is dropped for good, without trying to open it.
        assert!(matches!(try_open("g", &unsigned, None, false), Opened::Forged));
        assert!(matches!(try_open("g", &good, None, false), Opened::Unopened));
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
        store_outcomes(&conn, "g", &outcomes, "e").unwrap();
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
}
