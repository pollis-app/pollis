//! A moved group's Discord reactions (#1180): each copied message shows the reaction counts it
//! has on Discord, merged with its Pollis reactions (one pill per emoji).
//!
//! Most Discord reactors are not Pollis users, so a reaction is not moved as a person's: the
//! relay writes a snapshot of a message's counts (`{ emoji, count }` per emoji, the server's
//! custom emoji already as the group's `<:shortcode:hash>` tokens) when it copies the message,
//! and again whenever they change while the move is live. Each snapshot is sealed and signed as
//! any record. The DS keeps the newest per message on a stream of its own, apart from the record
//! stream an older app reads; the catch-up head says how far it goes (`IngestHead::reactions`),
//! and every member's device reads it past its own cursor, opens each snapshot as it opens any
//! record (kept for later when it cannot yet, as a record is) and stores the counts locally
//! (`imported_reaction`). An older snapshot than the one shown changes nothing.
//!
//! Reading reactions adds these counts to the message's Pollis ones
//! ([`crate::commands::messages::reactions`]): a Pollis member reacting with the same emoji
//! simply adds their own reaction.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;

use pollis_api::ingest::{IngestKind, IngestReactionsBody, IngestReactionsResponse, IngestRecordWire, MAX_REACTIONS_FETCH, MAX_REACTION_EMOJI};

use super::ingest::{self, Opened};
use super::keys;
use crate::error::{Error, Result};
use crate::state::AppState;

/// The longest emoji string kept (a custom `<:shortcode:hash>` token is about 100 bytes).
const MAX_EMOJI_BYTES: usize = 200;

#[derive(Debug, Deserialize)]
struct Count {
    emoji: String,
    count: u32,
}

/// What a reactions record holds: the message's whole snapshot (empty: none left).
#[derive(Debug, Deserialize)]
struct ReactionsBody {
    v: u8,
    #[serde(default)]
    reactions: Vec<Count>,
}

/// A snapshot's counts, in Discord's order, each emoji once (repeats summed), bounded.
fn counts_of(plain: &[u8]) -> Result<Vec<(String, u32)>> {
    let body: ReactionsBody =
        serde_json::from_slice(plain).map_err(|e| Error::Other(anyhow::anyhow!("reactions body: {e}")))?;
    if body.v != 1 {
        return Err(Error::Other(anyhow::anyhow!("unknown reactions version {}", body.v)));
    }
    let mut out: Vec<(String, u32)> = Vec::new();
    for c in body.reactions {
        let emoji = c.emoji.trim();
        if emoji.is_empty() || emoji.len() > MAX_EMOJI_BYTES || c.count == 0 {
            continue;
        }
        if let Some((_, n)) = out.iter_mut().find(|(e, _)| e == emoji) {
            *n = n.saturating_add(c.count);
        } else if out.len() < MAX_REACTION_EMOJI {
            out.push((emoji.to_string(), c.count));
        }
    }
    Ok(out)
}

/// Store one opened snapshot: it replaces the message's imported counts, unless an equal or
/// newer one (by its signed time) is shown already, or the message was deleted on Discord.
pub(super) fn apply_snapshot(conn: &rusqlite::Connection, group_id: &str, rec: &IngestRecordWire, plain: &[u8]) -> Result<()> {
    use rusqlite::OptionalExtension as _;
    let target = rec.target_id.as_deref().unwrap_or_default();
    if target.is_empty() {
        return Ok(());
    }
    let counts = counts_of(plain)?;
    let tombstoned = conn
        .query_row("SELECT 1 FROM ingest_tombstone WHERE target_id = ?1", rusqlite::params![target], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some();
    if tombstoned {
        return Ok(());
    }
    let seen: Option<i64> = conn
        .query_row("SELECT at_ms FROM imported_reaction_seen WHERE message_id = ?1", rusqlite::params![target], |r| r.get(0))
        .optional()?;
    if seen.is_some_and(|at| at >= rec.sent_at_ms) {
        return Ok(());
    }
    conn.execute("DELETE FROM imported_reaction WHERE message_id = ?1", rusqlite::params![target])?;
    for (i, (emoji, count)) in counts.iter().enumerate() {
        conn.execute(
            "INSERT INTO imported_reaction (message_id, group_id, emoji, count, position) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![target, group_id, emoji, count, i as i64],
        )?;
    }
    conn.execute(
        "INSERT INTO imported_reaction_seen (message_id, group_id, at_ms) VALUES (?1, ?2, ?3) \
         ON CONFLICT(message_id) DO UPDATE SET at_ms = excluded.at_ms",
        rusqlite::params![target, group_id, rec.sent_at_ms],
    )?;
    Ok(())
}

/// A message deleted on Discord: its imported counts go with it.
pub(super) fn drop_for(conn: &rusqlite::Connection, message_id: &str) -> Result<()> {
    conn.execute("DELETE FROM imported_reaction WHERE message_id = ?1", rusqlite::params![message_id])?;
    Ok(())
}

/// Every imported count of the group goes (Undo), and its stream is read again from the start.
pub(super) fn purge(conn: &rusqlite::Connection, group_id: &str) -> Result<()> {
    conn.execute("DELETE FROM imported_reaction WHERE group_id = ?1", rusqlite::params![group_id])?;
    conn.execute("DELETE FROM imported_reaction_seen WHERE group_id = ?1", rusqlite::params![group_id])?;
    reread(conn, group_id)
}

/// Read the group's reaction stream again from the start (a secret channel joined, #2555).
pub(super) fn reread(conn: &rusqlite::Connection, group_id: &str) -> Result<()> {
    conn.execute("DELETE FROM ingest_reaction_cursor WHERE group_id = ?1", rusqlite::params![group_id])?;
    Ok(())
}

pub(super) fn cursor(conn: &rusqlite::Connection, group_id: &str) -> Result<i64> {
    use rusqlite::OptionalExtension as _;
    Ok(conn
        .query_row("SELECT seq FROM ingest_reaction_cursor WHERE group_id = ?1", rusqlite::params![group_id], |r| r.get(0))
        .optional()?
        .unwrap_or(0))
}

fn set_cursor(conn: &rusqlite::Connection, group_id: &str, seq: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO ingest_reaction_cursor (group_id, seq) VALUES (?1, ?2) \
         ON CONFLICT(group_id) DO UPDATE SET seq = excluded.seq",
        rusqlite::params![group_id, seq],
    )?;
    Ok(())
}

/// Read the group's reaction snapshots past this device's cursor, open and store each. Run
/// after the record pull, under the same lock, so the Undo counter it checks is current: an
/// answer from another run than the device holds is left for the next pull, which purges first.
pub(super) async fn pull(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    let lock = ingest::pull_lock(group_id);
    let _held = lock.lock().await;
    let prod = state.config.ds_is_prod();
    let endpoint = state.config.r2_endpoint.trim_end_matches('/').to_string();
    let mut ring: Option<keys::Ring> = None;
    let mut refreshed = false;
    loop {
        let (after, reset) = super::with_db(state, |conn| Ok((cursor(conn, group_id)?, ingest::cursor(conn, group_id)?.1))).await?;
        let body = IngestReactionsBody { group_id: group_id.to_string(), after_seq: after, user_id: Some(user_id.to_string()) };
        let resp: IngestReactionsResponse = crate::commands::mls::ds_post_json(state, &body).await?;
        if resp.reset != reset {
            return Ok(());
        }
        let records: Vec<IngestRecordWire> = resp.records.into_iter().filter(|r| r.kind == IngestKind::Reactions).collect();
        if records.is_empty() {
            if resp.next_seq > after {
                super::with_db(state, |conn| set_cursor(conn, group_id, resp.next_seq)).await?;
            }
            return Ok(());
        }
        if ring.is_none() {
            ring = keys::ring_caught_up(state, group_id, user_id).await?;
        }
        if !refreshed && records.iter().any(|rec| !rec.channel_key && ring.as_ref().is_none_or(|r| r.secret(rec.key_id).is_none())) {
            refreshed = true;
            if let Some(fresh) = keys::refresh(state, group_id, user_id).await? {
                ring = Some(fresh);
            }
        }
        let channel = ingest::channel_keys_for(state, user_id, records.iter()).await;
        let full = records.len() >= MAX_REACTIONS_FETCH as usize;
        let outcomes: Vec<(IngestRecordWire, Opened)> = records
            .into_iter()
            .map(|rec| {
                let o = ingest::try_open(group_id, &rec, ring.as_ref(), &channel, reset, prod);
                (rec, o)
            })
            .collect();
        let ring_version = ring.as_ref().map(|r| r.version()).unwrap_or(0);
        let next = resp.next_seq.max(after);
        super::with_db(state, |conn| {
            let tx = conn.unchecked_transaction()?;
            // A snapshot that does not open yet is kept and opened again as a record would be.
            ingest::store_outcomes(&tx, group_id, &outcomes, &endpoint, ingest::now_ms(), ring_version)?;
            set_cursor(&tx, group_id, next)?;
            tx.commit()?;
            Ok(())
        })
        .await?;
        if !full || next <= after {
            return Ok(());
        }
    }
}

/// Pull when the catch-up head says the group's reaction stream is past this device's cursor.
pub(super) async fn pull_if_behind(state: &Arc<AppState>, group_id: &str, user_id: &str, head: i64) {
    if head <= 0 {
        return;
    }
    let behind = super::with_db(state, |conn| cursor(conn, group_id)).await.map(|seq| head > seq).unwrap_or(false);
    if behind {
        if let Err(e) = pull(state, group_id, user_id).await {
            crate::diag!("[discord_move] reactions for {group_id}: {e}");
        }
    }
}

/// The imported Discord counts of `message_ids` this device holds, per message, in Discord's order.
pub(crate) fn imported_for(conn: &rusqlite::Connection, message_ids: &[String]) -> Result<HashMap<String, Vec<(String, u32)>>> {
    let mut out: HashMap<String, Vec<(String, u32)>> = HashMap::new();
    if message_ids.is_empty() {
        return Ok(out);
    }
    let mut stmt = conn.prepare_cached(
        "SELECT emoji, count FROM imported_reaction WHERE message_id = ?1 ORDER BY position",
    )?;
    for id in message_ids {
        let rows = stmt.query_map(rusqlite::params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))?;
        let counts = rows.collect::<std::result::Result<Vec<_>, _>>()?;
        if !counts.is_empty() {
            out.insert(id.clone(), counts);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(target: &str, at: i64) -> IngestRecordWire {
        IngestRecordWire {
            id: format!("r-{at}"),
            conversation_id: "c1".into(),
            seq: 1,
            kind: IngestKind::Reactions,
            target_id: Some(target.into()),
            key_id: 1,
            ciphertext: String::new(),
            quiet: true,
            sent_at_ms: at,
            sig: None,
            sig_kid: None,
            channel_key: false,
        }
    }

    fn local() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        conn
    }

    fn counts(conn: &rusqlite::Connection, id: &str) -> Vec<(String, u32)> {
        imported_for(conn, &[id.to_string()]).unwrap().remove(id).unwrap_or_default()
    }

    #[test]
    fn the_newest_snapshot_replaces_the_counts_and_an_older_one_changes_nothing() {
        let conn = local();
        let body = |json: serde_json::Value| serde_json::to_vec(&json).unwrap();
        apply_snapshot(
            &conn,
            "g",
            &rec("m1", 10),
            &body(serde_json::json!({"v": 1, "discord_message_id": "9", "reactions": [
                {"emoji": "👍", "count": 3}, {"emoji": "<:party:abc>", "count": 1}, {"emoji": "👍", "count": 2},
                {"emoji": "", "count": 4}, {"emoji": "x", "count": 0}
            ]})),
        )
        .unwrap();
        assert_eq!(counts(&conn, "m1"), vec![("👍".to_string(), 5), ("<:party:abc>".to_string(), 1)]);
        // Older: nothing changes. Newer and empty (Discord's Remove All): none left.
        apply_snapshot(&conn, "g", &rec("m1", 5), &body(serde_json::json!({"v": 1, "reactions": []}))).unwrap();
        assert_eq!(counts(&conn, "m1").len(), 2);
        apply_snapshot(&conn, "g", &rec("m1", 20), &body(serde_json::json!({"v": 1, "reactions": []}))).unwrap();
        assert!(counts(&conn, "m1").is_empty());
        // An unknown version, or a body that is not one, is refused.
        assert!(apply_snapshot(&conn, "g", &rec("m1", 30), &body(serde_json::json!({"v": 2, "reactions": []}))).is_err());
        assert!(apply_snapshot(&conn, "g", &rec("m1", 30), b"garbage").is_err());
    }

    #[test]
    fn a_deleted_message_takes_no_reactions_and_undo_takes_them_all() {
        let conn = local();
        let body = serde_json::to_vec(&serde_json::json!({"v": 1, "reactions": [{"emoji": "🎉", "count": 2}]})).unwrap();
        conn.execute("INSERT INTO ingest_tombstone (target_id, group_id) VALUES ('gone', 'g')", []).unwrap();
        apply_snapshot(&conn, "g", &rec("gone", 10), &body).unwrap();
        assert!(counts(&conn, "gone").is_empty());
        apply_snapshot(&conn, "g", &rec("m2", 10), &body).unwrap();
        set_cursor(&conn, "g", 7).unwrap();
        purge(&conn, "g").unwrap();
        assert!(counts(&conn, "m2").is_empty());
        assert_eq!(cursor(&conn, "g").unwrap(), 0);
        // Undo forgot the snapshot's time too: the next run's snapshot of the message applies.
        apply_snapshot(&conn, "g", &rec("m2", 1), &body).unwrap();
        assert_eq!(counts(&conn, "m2"), vec![("🎉".to_string(), 2)]);
    }
}
