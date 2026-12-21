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

/// An origin as the renderers get it (#1180): the source's own fields, plus who the author's
/// messages are attributed to in the group (an accepted claim, else an admin's assignment) and
/// whether that member is still in the group. Renderers label every such message "from
/// Discord" and add "not on Pollis" when `on_pollis` is false.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DisplayOrigin {
    #[serde(flatten)]
    pub origin: MessageOrigin,
    #[serde(default)]
    pub claimed_user_id: Option<String>,
    #[serde(default)]
    pub on_pollis: bool,
    /// A moved group's history: the author's picture in the Discord server, stored in Pollis
    /// (`discord_move::profiles`). Their name there is `author_name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_avatar: Option<crate::commands::discord_move::profiles::AuthorAvatar>,
}

impl From<MessageOrigin> for DisplayOrigin {
    fn from(origin: MessageOrigin) -> Self {
        DisplayOrigin { origin, claimed_user_id: None, on_pollis: false, author_avatar: None }
    }
}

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
pub(super) fn from_stored(json: Option<String>) -> Option<DisplayOrigin> {
    json.and_then(|j| MessageOrigin::from_json(j.as_bytes())).map(DisplayOrigin::from)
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

/// The line a file a forward could not carry becomes (#2462): `Attachment:
/// <name> (<size>)`, sizes as the Discord bridge App writes them ("512 B",
/// "1.2 KB", "3.4 MB").
pub fn file_line(name: &str, size: u64) -> String {
    let size = if size < 1024 {
        format!("{size} B")
    } else {
        let mut value = size as f64 / 1024.0;
        let mut unit = 0;
        let units = ["KB", "MB", "GB"];
        while value >= 1024.0 && unit < units.len() - 1 {
            value /= 1024.0;
            unit += 1;
        }
        format!("{value:.1} {}", units[unit])
    };
    format!("Attachment: {name} ({size})")
}

/// A file a forwarded message keeps through an edit (#2462): named by the
/// file name and size its source gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptFile {
    pub name: String,
    pub size: u64,
}

/// The content an edit of a forwarded message gives it (#2462). `text`
/// replaces the words; the message's files stay, all of them (`keep` absent)
/// or only those `keep` names, each entry matching one file by name and size.
/// A file `keep` names that the message does not carry (it was never attached:
/// too large, or its download failed) is named by a line ([`file_line`]) after
/// the words, as when it was forwarded, so an edit never loses it. With no
/// file left it is plain text, as a forward with no files is.
pub fn forwarded_edit_content(current: &str, text: &str, keep: Option<&[KeptFile]>) -> String {
    use serde_json::{Map, Value};
    let files = current
        .starts_with('{')
        .then(|| serde_json::from_str::<Value>(current).ok())
        .flatten()
        .and_then(|v| match v {
            Value::Object(mut env) => match env.remove("_att") {
                Some(Value::Array(files)) => Some(files),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or_default();
    let (kept, missing): (Vec<Value>, Vec<&KeptFile>) = match keep {
        None => (files, Vec::new()),
        Some(keep) => {
            let mut wanted: Vec<&KeptFile> = keep.iter().collect();
            let kept = files
                .into_iter()
                .filter(|f| {
                    let name = f.get("name").and_then(Value::as_str).unwrap_or_default();
                    let size = f.get("size").and_then(Value::as_u64);
                    match wanted.iter().position(|k| k.name == name && Some(k.size) == size) {
                        Some(i) => {
                            wanted.remove(i);
                            true
                        }
                        None => false,
                    }
                })
                .collect();
            (kept, wanted)
        }
    };
    let text = std::iter::once(text.to_string())
        .chain(missing.iter().map(|k| file_line(&k.name, k.size)))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if kept.is_empty() {
        return text;
    }
    let mut env = Map::new();
    env.insert("_att".into(), Value::Array(kept));
    // Omitted, not `""`, when there is no caption, as a send writes it.
    if !text.is_empty() {
        env.insert("_txt".into(), Value::String(text));
    }
    Value::Object(env).to_string()
}

/// Edit a message `user_id` forwarded (#2462): its words become `text`, and it
/// keeps its files ([`forwarded_edit_content`]); a file the edit removes is
/// released at the DS once the edit lands. Through the edit outbox, as every
/// edit. Refused when nothing would be left: no words and no files.
pub async fn edit_forwarded_message(
    conversation_id: String,
    message_id: String,
    user_id: String,
    text: String,
    keep: Option<Vec<KeptFile>>,
    state: &Arc<AppState>,
) -> Result<()> {
    let current: Option<String> = {
        let guard = state.local_db.lock().await;
        let Some(db) = guard.as_ref() else {
            return Err(crate::error::Error::Other(anyhow::anyhow!("Not signed in")));
        };
        db.conn()
            .query_row(
                "SELECT content FROM message WHERE id = ?1 AND sender_id = ?2 AND deleted_at IS NULL",
                rusqlite::params![message_id, user_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten()
    };
    let content = forwarded_edit_content(current.as_deref().unwrap_or_default(), &text, keep.as_deref());
    if content.trim().is_empty() {
        return Err(crate::error::Error::Other(anyhow::anyhow!(
            "the edit would leave the message with no text and no files"
        )));
    }
    super::edit_delete::edit_message(conversation_id, message_id, user_id, content, state).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_line_reads_as_the_bridge_writes_it() {
        assert_eq!(file_line("a.png", 512), "Attachment: a.png (512 B)");
        assert_eq!(file_line("a.png", 1234), "Attachment: a.png (1.2 KB)");
        assert_eq!(file_line("film.mkv", 200 * 1024 * 1024), "Attachment: film.mkv (200.0 MB)");
        assert_eq!(file_line("big", 3 * 1024 * 1024 * 1024), "Attachment: big (3.0 GB)");
    }

    #[test]
    fn an_edit_keeps_a_forwarded_messages_files_or_the_ones_it_names() {
        let current = r#"{"_att":[{"key":"k1","name":"a.png","size":4,"hash":"h1"},{"key":"k2","name":"a.png","size":4,"hash":"h2"},{"key":"k3","name":"b.txt","size":9,"hash":"h3"}],"_txt":"old"}"#;
        let parse = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
        let hashes = |s: &str| -> Vec<String> {
            parse(s)["_att"].as_array().unwrap().iter().map(|f| f["hash"].as_str().unwrap().to_string()).collect()
        };
        // No list: every file stays, the words change.
        let all = forwarded_edit_content(current, "new", None);
        assert_eq!(hashes(&all), ["h1", "h2", "h3"]);
        assert_eq!(parse(&all)["_txt"], "new");
        // Each kept entry matches one file: one of the two same-named files goes.
        let keep = [KeptFile { name: "a.png".into(), size: 4 }, KeptFile { name: "b.txt".into(), size: 9 }];
        assert_eq!(hashes(&forwarded_edit_content(current, "new", Some(&keep))), ["h1", "h3"]);
        // A name with another size is another file: never attached, so it is a line.
        let other = [KeptFile { name: "b.txt".into(), size: 10 }];
        assert_eq!(forwarded_edit_content(current, "new", Some(&other)), "new\nAttachment: b.txt (10 B)");
        // No words: no `_txt`, as a send writes it.
        assert!(parse(&forwarded_edit_content(current, "", None)).get("_txt").is_none());
        // A message whose files never came across keeps their lines through an edit.
        assert_eq!(
            forwarded_edit_content("just words\nAttachment: a.png (4 B)", "edited", Some(&keep)),
            "edited\nAttachment: a.png (4 B)\nAttachment: b.txt (9 B)"
        );
        assert_eq!(forwarded_edit_content("just words", "edited", Some(&[])), "edited");
        assert_eq!(forwarded_edit_content("{not json", "edited", None), "edited");
    }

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
