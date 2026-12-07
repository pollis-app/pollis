//! Forwarded messages (#1180): a message a bot posts for someone outside
//! Pollis carries a [`MessageOrigin`] in its `0xFA` trailer (`framing`).
//!
//! Locally the origin is kept on the row as `forward_origin` (its JSON) and
//! `origin_source_id` (the source's message id), so a forwarded reply can find
//! the message it answers, and the bot can find the message it forwarded when
//! the source edits or deletes it.

use std::sync::Arc;

use rusqlite::OptionalExtension;

pub use pollis_app_manifest::origin::{MessageOrigin, OriginError, OriginReaction};

use crate::error::Result;
use crate::state::AppState;

/// The source message id of a stored origin's JSON, if it is a valid origin.
pub(super) fn source_id_of(origin_json: Option<&str>) -> Option<String> {
    origin_json
        .and_then(|json| MessageOrigin::from_json(json.as_bytes()))
        .map(|o| o.message_id)
}

/// A received origin trailer, as stored: `(forward_origin, origin_source_id)`.
/// A malformed origin is dropped, so the message shows as its sender's.
pub(super) fn stored_from_trailer(bytes: Option<&[u8]>) -> (Option<String>, Option<String>) {
    match bytes.and_then(MessageOrigin::from_json) {
        Some(origin) => {
            let source_id = origin.message_id.clone();
            (Some(origin.to_json()), Some(source_id))
        }
        None => (None, None),
    }
}

/// The stored origin JSON back to an origin (re-validated on every read).
pub(super) fn from_stored(json: Option<String>) -> Option<MessageOrigin> {
    json.and_then(|j| MessageOrigin::from_json(j.as_bytes()))
}

/// The local message in `conversation_id` forwarded from source message
/// `source_id` by `sender_id`, not deleted. The newest wins if a source
/// message was ever forwarded twice.
pub(super) fn forwarded_message_on(
    conn: &rusqlite::Connection,
    conversation_id: &str,
    source_id: &str,
    sender_id: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT id FROM message
         WHERE conversation_id = ?1 AND origin_source_id = ?2
           AND (?3 IS NULL OR sender_id = ?3) AND deleted_at IS NULL
         ORDER BY sent_at DESC, id DESC LIMIT 1",
        rusqlite::params![conversation_id, source_id, sender_id],
        |r| r.get(0),
    )
    .optional()
}

/// A forwarded reply's `reply_to_id` (#1180): the message's own when it has
/// one, else the local message in the same conversation forwarded from the
/// source message it replied to, from the same sender.
pub(super) fn resolve_reply_on(
    conn: &rusqlite::Connection,
    conversation_id: &str,
    sender_id: &str,
    reply_to_id: Option<String>,
    origin_json: Option<&str>,
) -> Option<String> {
    if reply_to_id.is_some() {
        return reply_to_id;
    }
    let reply_to = origin_json
        .and_then(|json| MessageOrigin::from_json(json.as_bytes()))
        .and_then(|o| o.reply_to)?;
    forwarded_message_on(conn, conversation_id, &reply_to, Some(sender_id))
        .ok()
        .flatten()
}

/// The id of the message `sender_id` forwarded into `conversation_id` from
/// source message `origin_source_id`, if this device holds it and it is not
/// deleted. The bot runtime resolves `edit-forwarded` and `delete-forwarded`
/// through this, on the bot's own store.
pub async fn find_forwarded_message(
    conversation_id: String,
    origin_source_id: String,
    sender_id: String,
    state: &Arc<AppState>,
) -> Result<Option<String>> {
    let guard = state.local_db.lock().await;
    let Some(db) = guard.as_ref() else {
        return Err(crate::error::Error::Other(anyhow::anyhow!("Not signed in")));
    };
    Ok(forwarded_message_on(
        db.conn(),
        &conversation_id,
        &origin_source_id,
        Some(&sender_id),
    )?)
}
