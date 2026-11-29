//! Delivery cursors owed to the DS (#2160).
//!
//! A catch-up pass that handled envelopes owes the DS the new cursor of each conversation it
//! read (#1087): the cursor decides what the next fetch returns, what retention may collect,
//! and (with its report time) whether this device still counts as live (#720). The pass used
//! to post each one to `/v1/watermarks/advance` before it returned, one more round trip on
//! every receive and on most sends.
//!
//! Now the pass records them here, in the same database as the rows it stored, and the NEXT
//! request that reaches the DS carries them: every catch-up read
//! ([`pollis_api::directory::CatchUpBody::advance`]) and every push fetch, so the send, the
//! receive, the open, the sweep, the realtime wake and the headless fetch all report the same
//! way. The DS applies each one exactly as the watermark endpoint does, before it reads the
//! envelopes, and says how many it processed; only those are cleared here. So:
//!
//! - no task outlives the pass that owes the cursor, and nothing is dropped with a process:
//!   the rows survive a lock, a kill or a restart and go out with the first request after it;
//! - the next fetch never re-reads what this device already stored (the cursor moves first);
//! - a cursor only ever moves forward, here (the `MAX` below) and on the DS (its `MAX` upsert);
//! - a DS that predates the field never acknowledges, so nothing is cleared and the pass falls
//!   back to posting them itself, as before ([`post_unacknowledged`]).
//!
//! Stored in `kv` (present in every local database, headless opens included), one row per
//! device and conversation, so a re-enrolled device never reports another device's cursor.

use std::sync::Arc;

use pollis_api::directory::{WatermarkAdvance, MAX_ADVANCES};

use crate::error::Result;
use crate::state::AppState;

/// `kv` keys are `<PREFIX><device_id>\u{1f}<conversation_id>`.
const PREFIX: &str = "cursor_owed\u{1f}";

fn key(device_id: &str, conversation_id: &str) -> String {
    format!("{PREFIX}{device_id}\u{1f}{conversation_id}")
}

/// Owe `cursors` (conversation, `seq`, `sent_at`) for `device_id`, each kept at the highest
/// `seq` ever owed until the DS takes it. One statement per row, so two writers (the app and a
/// notification extension) can never move one backwards.
pub(crate) fn owe(
    conn: &rusqlite::Connection,
    device_id: &str,
    cursors: &[(String, i64, String)],
) -> Result<()> {
    for (conversation_id, seq, sent_at) in cursors {
        let value = serde_json::json!({ "seq": seq, "at": sent_at }).to_string();
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value
             WHERE json_extract(excluded.value, '$.seq') > json_extract(kv.value, '$.seq')",
            rusqlite::params![key(device_id, conversation_id), value],
        )?;
    }
    Ok(())
}

/// What `device_id` owes, oldest key first, at most [`MAX_ADVANCES`]: the list a request carries.
pub(crate) fn owed(conn: &rusqlite::Connection, device_id: &str) -> Result<Vec<WatermarkAdvance>> {
    let prefix = format!("{PREFIX}{device_id}\u{1f}");
    let mut stmt = conn.prepare(
        "SELECT substr(key, length(?1) + 1), json_extract(value, '$.seq'), json_extract(value, '$.at')
         FROM kv WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![prefix, MAX_ADVANCES as i64], |row| {
        Ok(WatermarkAdvance {
            conversation_id: row.get(0)?,
            // From the key: the device these rows were owed by, which the DS checks against
            // the signer (a re-enrolment between this read and the request is refused there).
            device_id: device_id.to_string(),
            last_seq: row.get(1)?,
            last_fetched_at: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Clear the first `processed` of `sent`, each only if nothing higher was owed since.
pub(crate) fn acknowledge(
    conn: &rusqlite::Connection,
    device_id: &str,
    sent: &[WatermarkAdvance],
    processed: u32,
) -> Result<()> {
    for advance in sent.iter().take(processed as usize) {
        conn.execute(
            "DELETE FROM kv WHERE key = ?1 AND json_extract(value, '$.seq') <= ?2",
            rusqlite::params![key(device_id, &advance.conversation_id), advance.last_seq],
        )?;
    }
    Ok(())
}

/// The cursors a request about to go out carries, read under the `local_db` guard. Empty when
/// signed out, on a database error (they stay owed), or with no device.
pub(crate) async fn to_carry(state: &Arc<AppState>) -> Vec<WatermarkAdvance> {
    let Some(device_id) = state.device_id.lock().await.clone() else {
        return Vec::new();
    };
    let guard = state.local_db.lock().await;
    let Some(db) = guard.as_ref() else {
        return Vec::new();
    };
    owed(db.conn(), &device_id).unwrap_or_else(|e| {
        crate::diag!("[watermark] owed cursors unreadable, carried next time: {e}");
        Vec::new()
    })
}

/// Clear what a DS answer says it processed (`None`: a DS that predates the field, nothing).
pub(crate) async fn carried(state: &Arc<AppState>, sent: &[WatermarkAdvance], processed: Option<u32>) {
    let Some(processed) = processed.filter(|n| *n > 0) else {
        return;
    };
    let Some(device_id) = state.device_id.lock().await.clone() else {
        return;
    };
    let guard = state.local_db.lock().await;
    if let Some(db) = guard.as_ref() {
        if let Err(e) = acknowledge(db.conn(), &device_id, sent, processed) {
            crate::diag!("[watermark] acknowledged cursors not cleared (sent again): {e}");
        }
    }
}

/// A DS that predates carried cursors (its answer had no `advanced`): post what is owed to
/// `/v1/watermarks/advance`, as every pass did before, and clear each one it took.
pub(crate) async fn post_unacknowledged(state: &Arc<AppState>, user_id: &str) {
    let owed = to_carry(state).await;
    let posts = owed.iter().map(|advance| {
        async move {
            let body = pollis_api::messages::WatermarkBody {
                conversation_id: advance.conversation_id.clone(),
                user_id: Some(user_id.to_string()),
                device_id: advance.device_id.clone(),
                last_seq: Some(advance.last_seq),
                last_fetched_at: advance.last_fetched_at.clone(),
            };
            match crate::commands::mls::ds_post_ok(state, &body).await {
                Ok(()) => Some(advance.clone()),
                Err(e) => {
                    crate::diag!(
                        "[watermark] DS advance failed for {} (still owed): {e}",
                        advance.conversation_id
                    );
                    None
                }
            }
        }
    });
    let taken: Vec<WatermarkAdvance> = futures_util::future::join_all(posts).await.into_iter().flatten().collect();
    carried(state, &taken, Some(taken.len() as u32)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        conn
    }

    fn c(conversation_id: &str, seq: i64) -> (String, i64, String) {
        (conversation_id.to_string(), seq, format!("t{seq}"))
    }

    #[test]
    fn an_owed_cursor_only_moves_forward_and_is_per_device() {
        let conn = db();
        owe(&conn, "d1", &[c("a", 5), c("b", 2)]).unwrap();
        owe(&conn, "d1", &[c("a", 3)]).unwrap();
        owe(&conn, "d2", &[c("a", 9)]).unwrap();
        let mine = owed(&conn, "d1").unwrap();
        assert_eq!(
            mine.iter().map(|a| (a.conversation_id.as_str(), a.last_seq)).collect::<Vec<_>>(),
            [("a", 5), ("b", 2)],
            "never backwards, and never another device's"
        );
        assert_eq!(mine[0].last_fetched_at, "t5");
        assert!(mine.iter().all(|a| a.device_id == "d1"), "each cursor names the device that owes it");
        assert_eq!(owed(&conn, "d2").unwrap()[0].last_seq, 9);
        // A device id that prefixes another's sees only its own.
        owe(&conn, "d", &[c("z", 1)]).unwrap();
        assert_eq!(owed(&conn, "d").unwrap().len(), 1);
    }

    /// Only what the DS processed is cleared, and a cursor owed again while the request was in
    /// flight survives the acknowledgement of the older one.
    #[test]
    fn acknowledging_clears_only_what_was_taken() {
        let conn = db();
        owe(&conn, "d1", &[c("a", 5), c("b", 2), c("c", 1)]).unwrap();
        let sent = owed(&conn, "d1").unwrap();
        // Meanwhile, a later pass owes more on `a`.
        owe(&conn, "d1", &[c("a", 7)]).unwrap();
        // The DS processed the first two.
        acknowledge(&conn, "d1", &sent, 2).unwrap();
        let left = owed(&conn, "d1").unwrap();
        assert_eq!(
            left.iter().map(|a| (a.conversation_id.as_str(), a.last_seq)).collect::<Vec<_>>(),
            [("a", 7), ("c", 1)]
        );
        // Nothing processed: nothing cleared.
        acknowledge(&conn, "d1", &left, 0).unwrap();
        assert_eq!(owed(&conn, "d1").unwrap().len(), 2);
    }

    #[test]
    fn a_request_carries_at_most_the_cap() {
        let conn = db();
        let many: Vec<_> = (0..MAX_ADVANCES + 10).map(|i| c(&format!("conv{i:03}"), 1)).collect();
        owe(&conn, "d1", &many).unwrap();
        assert_eq!(owed(&conn, "d1").unwrap().len(), MAX_ADVANCES);
    }
}
