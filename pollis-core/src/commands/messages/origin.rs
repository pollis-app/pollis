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

/// A message id derived from where its content came from: a ULID with the
/// source message's time and 80 bits of `SHA-256(tag, parts…)`, each part
/// length-prefixed. The same parts always give the same id, so a repeat send
/// answers the earlier delivery instead of posting again.
pub(crate) fn derived_message_id(tag: &[u8], parts: &[&str], sent_at_ms: u64) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(tag);
    for part in parts {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    let digest = h.finalize();
    let mut random = [0u8; 16];
    random[6..].copy_from_slice(&digest[..10]);
    // A ULID's time is 48 bits; anything beyond it is not a real time.
    let ms = sent_at_ms.min((1 << 48) - 1);
    ulid::Ulid::from_parts(ms, u128::from_be_bytes(random)).to_string()
}

/// The id of the message `sender_id` forwards into `conversation_id` from
/// `origin` (#2432): derived from the source message alone, never from the
/// job that forwards it, so forwarding the same source message again (a
/// second pull that sees it, a re-run of a schedule slot, another host of the
/// bot) answers the earlier delivery instead of posting a second copy.
pub fn forwarded_message_id(sender_id: &str, conversation_id: &str, origin: &MessageOrigin) -> String {
    derived_message_id(
        b"pollis-forward-v1",
        &[sender_id, conversation_id, &origin.source, &origin.message_id],
        origin.sent_at.max(0) as u64,
    )
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(message_id: &str) -> MessageOrigin {
        MessageOrigin {
            source: "discord".into(),
            author_id: "1".into(),
            author_name: "Ash".into(),
            author_username: None,
            author_is_bot: false,
            message_id: message_id.into(),
            sent_at: 1_793_491_200_000,
            edited_at: None,
            reply_to: None,
            thread_parent: None,
            reactions: Vec::new(),
        }
    }

    #[test]
    fn a_forwards_id_is_its_source_message_per_bot_and_channel() {
        let a = forwarded_message_id("BOT", "C1", &origin("1001"));
        // Whatever else the forward carries, the same source message is the same id.
        let mut edited = origin("1001");
        edited.author_name = "Ash K".into();
        edited.edited_at = Some(1_793_491_260_000);
        assert_eq!(a, forwarded_message_id("BOT", "C1", &edited));
        assert_ne!(a, forwarded_message_id("BOT", "C2", &origin("1001")));
        assert_ne!(a, forwarded_message_id("BOT2", "C1", &origin("1001")));
        assert_ne!(a, forwarded_message_id("BOT", "C1", &origin("1002")));
        let parsed = ulid::Ulid::from_string(&a).expect("a ULID the outbox accepts");
        assert_eq!(parsed.timestamp_ms(), 1_793_491_200_000);
    }

    #[test]
    fn an_imported_messages_id_is_unchanged_by_the_shared_helper() {
        // Pinned from the importer's own derivation before it moved here: a different id
        // would post an already imported history a second time.
        let id = derived_message_id(
            b"pollis-import-history-v1",
            &["slack", "G1", "C1", "1704704400.000200"],
            1_704_704_400_000,
        );
        assert_eq!(id, "01HKM4SPM0P5WV8SFDYBBA9QGD");
    }
}
