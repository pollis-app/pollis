use std::sync::Arc;

use rusqlite::OptionalExtension;

use crate::error::Result;
use crate::state::AppState;


use super::ingest::{ingest_channel_envelopes_inner, ingest_dm_envelopes_inner};
use super::types::{
    ChannelMessage, Message, MessageCursor, MessagePage, ThreadSummary,
};

pub async fn list_messages(
    conversation_id: String,
    limit: Option<i64>,
    before_id: Option<String>,
    state: &Arc<AppState>,
) -> Result<Vec<Message>> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
    let limit = limit.unwrap_or(50);

    let messages = if let Some(before) = before_id {
        let before_time: String = db.conn().query_row(
            "SELECT sent_at FROM message WHERE id = ?1",
            rusqlite::params![before],
            |row| row.get(0),
        ).unwrap_or_else(|_| chrono::Utc::now().to_rfc3339());

        let mut stmt = db.conn().prepare(
            "SELECT id, conversation_id, sender_id, content, reply_to_id, thread_id, sent_at
             FROM message
             WHERE conversation_id = ?1 AND sent_at < ?2
             ORDER BY sent_at DESC LIMIT ?3"
        )?;

        let rows = stmt.query_map(
            rusqlite::params![conversation_id, before_time, limit],
            row_to_message,
        )?;

        rows.filter_map(|r| r.ok()).collect()
    } else {
        let mut stmt = db.conn().prepare(
            "SELECT id, conversation_id, sender_id, content, reply_to_id, thread_id, sent_at
             FROM message
             WHERE conversation_id = ?1
             ORDER BY sent_at DESC LIMIT ?2"
        )?;

        let rows = stmt.query_map(rusqlite::params![conversation_id, limit], row_to_message)?;

        rows.filter_map(|r| r.ok()).collect()
    };

    Ok(messages)
}

/// Fetch a page of messages for a channel the user is a member of.
///
/// Omit `cursor` for the newest page; pass `next_cursor` back to walk older. Newest-first.
/// When the DS cannot be reached, the stored page (#2469).
pub async fn get_channel_messages(
    user_id: String,
    channel_id: String,
    limit: Option<i64>,
    cursor: Option<MessageCursor>,
    state: &Arc<AppState>,
) -> Result<MessagePage> {
    let limit = limit.unwrap_or(50);

    catch_up_or_read_stored(state, ingest_channel_envelopes_inner(state, &user_id, &channel_id).await)?;

    read_local_page(state, &channel_id, &cursor, limit).await
}

/// The ingest before a page read: a DS that cannot be reached leaves the stored history to be
/// read as it is (#2469); any other failure is the read's.
fn catch_up_or_read_stored(state: &Arc<AppState>, ingested: Result<()>) -> Result<()> {
    crate::commands::offline::note(state, &ingested);
    match ingested {
        Err(e) if crate::commands::offline::is_unreachable(&e) => {
            crate::diag!("[offline] DS unreachable; reading the stored page");
            Ok(())
        }
        other => other,
    }
}

/// A local page of `conversation_id` with sender names hydrated, plus the cursor to the
/// next (older) page when this one came back full.
async fn read_local_page(
    state: &Arc<AppState>,
    conversation_id: &str,
    cursor: &Option<MessageCursor>,
    limit: i64,
) -> Result<MessagePage> {
    let mut messages = read_local_channel_page(state, conversation_id, cursor, limit).await?;
    hydrate_rows(state, &mut messages).await?;

    let next_cursor = if messages.len() == limit as usize {
        messages.last().map(|m| MessageCursor {
            sent_at: m.sent_at.clone(),
            id: m.id.clone(),
        })
    } else {
        None
    };

    Ok(MessagePage { messages, next_cursor })
}

/// Map a `message` row selected as
/// `id, conversation_id, sender_id, content, reply_to_id, thread_id, sent_at` to a [`Message`].
fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        sender_id: row.get(2)?,
        content: row.get(3)?,
        reply_to_id: row.get(4)?,
        thread_id: row.get(5)?,
        sent_at: row.get(6)?,
    })
}

/// Map a `message` row to a [`ChannelMessage`].
///
/// Shared by the channel/DM page reads and the thread read (#825), so every
/// caller must SELECT the same column order:
/// `id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at,
///  edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin`.
fn row_to_channel_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelMessage> {
    let ct: Vec<u8> = row.get(3)?;
    let content: Option<String> = row.get(4)?;
    let deleted_at: Option<String> = row.get(8)?;
    // Soft-deleted messages mask content to None regardless of cache.
    let content_shown = if deleted_at.is_some() { None } else { content };
    Ok(ChannelMessage {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        sender_id: row.get(2)?,
        sender_username: None,
        sender_display_name: None,
        ciphertext: format!("mls:{}", hex::encode(&ct)),
        content: content_shown.clone(),
        reply_to_id: row.get(5)?,
        thread_id: row.get(9)?,
        sent_at: row.get(6)?,
        edited_at: row.get(7)?,
        deleted_at,
        undecryptable: row.get::<_, Option<String>>(10)?.is_some(),
        send_state: row.get(11)?,
        edit_state: None,
        // Re-checked against the text on every read (#1987); masked with it when deleted.
        link_preview: match (&content_shown, row.get::<_, Option<String>>(12)?) {
            (Some(text), Some(json)) => crate::commands::link_preview::wire::from_stored(&json, text),
            _ => None,
        },
        // #1180: re-validated on every read; none for a deleted message.
        origin: match &content_shown {
            Some(_) => super::origin::from_stored(row.get(13)?),
            None => None,
        },
    })
}

/// Read a newest-first page for a conversation from the local `message` table.
async fn read_local_channel_page(
    state: &Arc<AppState>,
    conversation_id: &str,
    cursor: &Option<MessageCursor>,
    limit: i64,
) -> Result<Vec<ChannelMessage>> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;

    let mut rows: Vec<ChannelMessage> = Vec::new();
    match cursor {
        None => {
            let mut stmt = db.conn().prepare(
                "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
                 FROM message
                 WHERE conversation_id = ?1
                 ORDER BY sent_at DESC, id DESC
                 LIMIT ?2"
            )?;
            let mapped = stmt.query_map(rusqlite::params![conversation_id, limit], row_to_channel_message)?;
            for m in mapped.flatten() {
                rows.push(m);
            }
        }
        Some(c) => {
            let mut stmt = db.conn().prepare(
                "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
                 FROM message
                 WHERE conversation_id = ?1
                   AND (sent_at < ?2 OR (sent_at = ?2 AND id < ?3))
                 ORDER BY sent_at DESC, id DESC
                 LIMIT ?4"
            )?;
            let mapped = stmt.query_map(rusqlite::params![conversation_id, c.sent_at, c.id, limit], row_to_channel_message)?;
            for m in mapped.flatten() {
                rows.push(m);
            }
        }
    }

    Ok(rows)
}

/// Finish a page: overlay unconfirmed edits (#1555), then attach sender names, handle and display name (`user_cache`, refreshing misses and stale rows once).
async fn hydrate_rows(
    state: &Arc<AppState>,
    messages: &mut [ChannelMessage],
) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    {
        let guard = state.local_db.lock().await;
        let db = guard.as_ref().ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        super::edit_outbox::overlay_pending_edits(db.conn(), messages)?;
    }

    let ids: Vec<String> = messages.iter().map(|m| m.sender_id.clone()).collect();
    // #2084: fresh cache, else one DS batch; a stale name only when that read fails.
    let found = crate::commands::user_cache::names(state, &ids, None).await;

    for m in messages.iter_mut() {
        let name = found.get(&m.sender_id);
        m.sender_username = name.map(|n| n.username.clone());
        // #2085: the display name rides with the row, beside the handle.
        m.sender_display_name = name.and_then(|n| n.display_name.clone());
    }
    attribute_origins(state, messages).await;
    Ok(())
}

/// Who each imported message's author is in the group (#1180), once per group on the page.
/// Best effort: without it the messages show as their source author's.
async fn attribute_origins(state: &Arc<AppState>, messages: &mut [ChannelMessage]) {
    let Ok(user_id) = crate::commands::mls::current_user_id(state).await else {
        return;
    };
    let mut by_group: std::collections::HashMap<String, Option<crate::commands::discord_move::authors::Attribution>> =
        std::collections::HashMap::new();
    for m in messages.iter_mut() {
        let Some(origin) = m.origin.as_mut() else {
            continue;
        };
        let Some(group) = super::cached_channel_group(&m.conversation_id) else {
            continue;
        };
        if !by_group.contains_key(&group) {
            let a = crate::commands::discord_move::authors::attribution(state, &group, &user_id).await.ok();
            by_group.insert(group.clone(), a);
        }
        if let Some(Some(a)) = by_group.get(&group) {
            if let Some((member, _)) = a.of(&origin.origin.source, &origin.origin.author_id) {
                origin.on_pollis = a.is_member(member);
                origin.claimed_user_id = Some(member.clone());
            }
        }
    }
    overlay_profiles(state, messages).await;
}

/// A moved group's imported messages (#1180) show their author's newest server profile: the
/// name and picture Discord shows for them there, whatever the message carried when copied.
async fn overlay_profiles(state: &Arc<AppState>, messages: &mut [ChannelMessage]) {
    use crate::commands::discord_move::profiles;
    let guard = state.local_db.lock().await;
    let Some(db) = guard.as_ref() else {
        return;
    };
    let mut held: std::collections::HashMap<(String, String), Option<profiles::Profile>> = std::collections::HashMap::new();
    for m in messages.iter_mut() {
        if m.sender_id != pollis_api::ingest::IMPORT_SENDER_ID {
            continue;
        }
        let Some(origin) = m.origin.as_mut() else {
            continue;
        };
        if origin.origin.author_name == crate::commands::discord_move::ingest::DELETED_USER {
            continue;
        }
        let key = (m.conversation_id.clone(), origin.origin.author_id.clone());
        let profile = held
            .entry(key)
            .or_insert_with(|| profiles::in_conversation(db.conn(), &m.conversation_id, &origin.origin.author_id).ok().flatten());
        if let Some(p) = profile {
            origin.origin.author_name = p.name.clone();
            origin.author_avatar = p.avatar.clone();
        }
    }
}

/// Local-only read of a channel page; does not trigger ingest.
pub async fn read_channel_messages(
    channel_id: String,
    limit: Option<i64>,
    cursor: Option<MessageCursor>,
    state: &Arc<AppState>,
) -> Result<MessagePage> {
    let limit = limit.unwrap_or(50);
    read_local_page(state, &channel_id, &cursor, limit).await
}

/// Local-only read of a DM page. Mirrors `read_channel_messages`.
pub async fn read_dm_messages(
    dm_channel_id: String,
    limit: Option<i64>,
    cursor: Option<MessageCursor>,
    state: &Arc<AppState>,
) -> Result<MessagePage> {
    let limit = limit.unwrap_or(50);
    read_local_page(state, &dm_channel_id, &cursor, limit).await
}

/// The newest message in one conversation (`?1`), by the key `read_local_channel_page` orders on.
///
/// One indexed `LIMIT 1` on `idx_message_conversation_order_v2` (#2171): it reads the last index
/// entry and one table row, where a window over the conversation sorted every row of it.
pub(crate) const LAST_MESSAGE_SQL: &str =
    "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
     FROM message
     WHERE conversation_id = ?1
     ORDER BY sent_at DESC, id DESC
     LIMIT 1";

/// The newest message in each of `ids`, in input order; a conversation with none is absent.
pub(crate) fn last_messages_on(conn: &rusqlite::Connection, ids: &[String]) -> Result<Vec<ChannelMessage>> {
    let mut stmt = conn.prepare_cached(LAST_MESSAGE_SQL)?;
    let mut out: Vec<ChannelMessage> = Vec::with_capacity(ids.len());
    for id in ids {
        // A row that fails to map is skipped, as a page read skips it.
        if let Some(m) = stmt
            .query_map(rusqlite::params![id], row_to_channel_message)?
            .flatten()
            .next()
        {
            out.push(m);
        }
    }
    Ok(out)
}

/// The rows [`super::read_state::newest_unread_of`] picks from what an ingest stored,
/// hydrated like any page (#1628): what a realtime wake may announce.
pub(crate) async fn fresh_unread_messages(
    state: &Arc<AppState>,
    user_id: &str,
    stored: &[(String, Vec<String>)],
) -> Result<Vec<ChannelMessage>> {
    if stored.is_empty() {
        return Ok(Vec::new());
    }
    let mut messages: Vec<ChannelMessage> = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        let ids = super::read_state::newest_unread_of(db.conn(), user_id, stored)?;
        let mut out: Vec<ChannelMessage> = Vec::with_capacity(ids.len());
        for id in &ids {
            let row = db
                .conn()
                .query_row(
                    "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
                     FROM message WHERE id = ?1",
                    rusqlite::params![id],
                    row_to_channel_message,
                )
                .optional()?;
            if let Some(m) = row {
                out.push(m);
            }
        }
        out
    };
    hydrate_rows(state, &mut messages).await?;
    Ok(messages)
}

/// The newest message in each of `conversation_ids`, in ONE call (#874), under one lock.
/// Conversations with no local messages are absent from the result.
pub async fn read_last_messages(
    conversation_ids: Vec<String>,
    state: &Arc<AppState>,
) -> Result<Vec<ChannelMessage>> {
    if conversation_ids.is_empty() {
        return Ok(Vec::new());
    }

    // De-duplicate.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let ids: Vec<String> = conversation_ids
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect();

    // Scoped block: rusqlite statements are not `Send`, and `drop()` alone doesn't help.
    let mut messages: Vec<ChannelMessage> = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;

        last_messages_on(db.conn(), &ids)?
    };

    hydrate_rows(state, &mut messages).await?;
    Ok(messages)
}

/// Fetch a page of messages for a DM channel the user is a member of.
/// Results are ordered newest-first.
pub async fn get_dm_messages(
    user_id: String,
    dm_channel_id: String,
    limit: Option<i64>,
    cursor: Option<MessageCursor>,
    state: &Arc<AppState>,
) -> Result<MessagePage> {
    let limit = limit.unwrap_or(50);

    catch_up_or_read_stored(state, ingest_dm_envelopes_inner(state, &user_id, &dm_channel_id).await)?;

    read_local_page(state, &dm_channel_id, &cursor, limit).await
}

/// A page of a conversation centred on one message (#850).
/// Anchored on `(sent_at, id)`; a message this device does not hold yields an empty page.
pub async fn read_messages_around(
    conversation_id: String,
    message_id: String,
    limit: Option<i64>,
    state: &Arc<AppState>,
) -> Result<MessagePage> {
    let limit = limit.unwrap_or(25).clamp(1, 200);

    let mut messages: Vec<ChannelMessage> = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;

        let anchor: Option<(String, String)> = db
            .conn()
            .query_row(
                "SELECT sent_at, id FROM message WHERE id = ?1 AND conversation_id = ?2",
                rusqlite::params![message_id, conversation_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let Some((anchor_at, anchor_id)) = anchor else {
            return Ok(MessagePage { messages: Vec::new(), next_cursor: None });
        };

        let mut stmt = db.conn().prepare(
            "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
             FROM message
             WHERE conversation_id = ?1
               AND (sent_at < ?2 OR (sent_at = ?2 AND id <= ?3))
             ORDER BY sent_at DESC, id DESC
             LIMIT ?4",
        )?;
        let mut out: Vec<ChannelMessage> = stmt
            .query_map(
                rusqlite::params![conversation_id, anchor_at, anchor_id, limit],
                row_to_channel_message,
            )?
            .flatten()
            .collect();

        let mut stmt_newer = db.conn().prepare(
            "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
             FROM message
             WHERE conversation_id = ?1
               AND (sent_at > ?2 OR (sent_at = ?2 AND id > ?3))
             ORDER BY sent_at ASC, id ASC
             LIMIT ?4",
        )?;
        let newer: Vec<ChannelMessage> = stmt_newer
            .query_map(
                rusqlite::params![conversation_id, anchor_at, anchor_id, limit],
                row_to_channel_message,
            )?
            .flatten()
            .collect();

        // `newer` came back oldest-first; the page as a whole is newest-first.
        let mut page: Vec<ChannelMessage> = newer.into_iter().rev().collect();
        page.append(&mut out);
        page
    };

    hydrate_rows(state, &mut messages).await?;

    // The cursor points at the oldest row returned.
    let next_cursor = messages.last().map(|m| MessageCursor {
        sent_at: m.sent_at.clone(),
        id: m.id.clone(),
    });

    Ok(MessagePage { messages, next_cursor })
}

/// The `limit` OLDEST messages strictly newer than `cursor`, newest-first, as
/// a `(rows, next_cursor)` pair (#1039). See [`read_messages_after`].
pub(crate) fn read_after_on(
    conn: &rusqlite::Connection,
    conversation_id: &str,
    cursor: &MessageCursor,
    limit: i64,
) -> rusqlite::Result<(Vec<ChannelMessage>, Option<MessageCursor>)> {
    let mut stmt = conn.prepare(
        "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
         FROM message
         WHERE conversation_id = ?1
           AND (sent_at > ?2 OR (sent_at = ?2 AND id > ?3))
         ORDER BY sent_at ASC, id ASC
         LIMIT ?4",
    )?;
    let oldest_first: Vec<ChannelMessage> = stmt
        .query_map(
            rusqlite::params![conversation_id, cursor.sent_at, cursor.id, limit],
            row_to_channel_message,
        )?
        .flatten()
        .collect();

    // A full page may have more; the cursor points at the newest row returned.
    let next_cursor = if oldest_first.len() == limit as usize {
        oldest_first.last().map(|m| MessageCursor {
            sent_at: m.sent_at.clone(),
            id: m.id.clone(),
        })
    } else {
        None
    };

    // Newest-first, like every other page, so one renderer path handles it.
    let messages: Vec<ChannelMessage> = oldest_first.into_iter().rev().collect();
    Ok((messages, next_cursor))
}

/// A page of a conversation NEWER than a cursor — the forward read (#1039).
/// `cursor` is exclusive; `next_cursor` is `None` once a page comes back short (caught up).
pub async fn read_messages_after(
    conversation_id: String,
    cursor: MessageCursor,
    limit: Option<i64>,
    state: &Arc<AppState>,
) -> Result<MessagePage> {
    let limit = limit.unwrap_or(50).clamp(1, 200);

    let (mut messages, next_cursor) = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        read_after_on(db.conn(), &conversation_id, &cursor, limit)?
    };

    hydrate_rows(state, &mut messages).await?;

    Ok(MessagePage { messages, next_cursor })
}

/// One thread's replies, oldest-first (#825).
/// Purely local: `thread_id` lives inside the ciphertext. Excludes the root message.
pub async fn read_thread_messages(
    thread_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<ChannelMessage>> {
    // Scoped so the non-`Send` rusqlite statements drop before the `.await`.
    let mut messages: Vec<ChannelMessage> = {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;

        let mut stmt = db.conn().prepare(
            "SELECT id, conversation_id, sender_id, ciphertext, content, reply_to_id, sent_at, edited_at, deleted_at, thread_id, undecryptable, send_state, link_preview, forward_origin
             FROM message
             WHERE thread_id = ?1
             ORDER BY sent_at ASC, id ASC",
        )?;
        let mapped = stmt.query_map(rusqlite::params![thread_id], row_to_channel_message)?;
        mapped.filter_map(|r| r.ok()).collect()
    };

    hydrate_rows(state, &mut messages).await?;
    Ok(messages)
}

/// Reply counts per thread in one conversation (`?1`). Its plan reads only the partial
/// `idx_message_conversation_thread` (#2172), which holds thread replies alone and every column
/// used here, so a channel open no longer reads every row of the channel.
pub(crate) const THREAD_SUMMARIES_SQL: &str =
    "SELECT thread_id, COUNT(*) AS reply_count, MAX(sent_at) AS last_reply_at
     FROM message
     WHERE conversation_id = ?1
       AND thread_id IS NOT NULL
       AND deleted_at IS NULL
     GROUP BY thread_id";

/// [`list_thread_summaries`] on an open connection.
pub(crate) fn thread_summaries_on(
    conn: &rusqlite::Connection,
    conversation_id: &str,
) -> Result<Vec<ThreadSummary>> {
    let mut stmt = conn.prepare_cached(THREAD_SUMMARIES_SQL)?;
    let rows = stmt.query_map(rusqlite::params![conversation_id], |row| {
        Ok(ThreadSummary {
            thread_id: row.get(0)?,
            reply_count: row.get(1)?,
            last_reply_at: row.get(2)?,
        })
    })?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// Reply count and last-reply time for every thread in a conversation (#825).
/// Soft-deleted replies are excluded from the count.
pub async fn list_thread_summaries(
    conversation_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<ThreadSummary>> {
    let guard = state.local_db.lock().await;
    let db = guard
        .as_ref()
        .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
    thread_summaries_on(db.conn(), &conversation_id)
}
