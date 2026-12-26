// Generated shim file. Each #[tauri::command] forwards to pollis_core::commands::messages::*. Edit pollis-core, not here.

#![allow(unused_imports)]
use std::sync::Arc;
use tauri::State;

use crate::error::Result;
use crate::state::AppState;
pub use pollis_core::commands::messages::*;

#[tauri::command]
pub async fn list_messages(conversation_id: String, limit: Option<i64>, before_id: Option<String>, state: State<'_, Arc<AppState>>) -> Result<Vec<Message>> {
    pollis_core::commands::messages::list_messages(conversation_id, limit, before_id, &state).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn send_message(conversation_id: String, sender_id: String, content: String, reply_to_id: Option<String>, thread_id: Option<String>, sender_username: Option<String>, message_id: Option<String>, attachments: Option<Vec<OutgoingAttachment>>, link_preview: Option<pollis_core::commands::link_preview::LinkPreviewDraft>, scope: State<'_, crate::pathscope::PathScope>, state: State<'_, Arc<AppState>>) -> Result<Message> {
    // The outbox reads attachment files itself (#1335), so gate them as every path-taking command is.
    let attachments = attachments.unwrap_or_default();
    for att in &attachments {
        if let Some(path) = &att.path {
            scope.require(std::path::Path::new(path), "send_message")?;
        }
    }
    pollis_core::commands::messages::send_message_with_preview(message_id, conversation_id, sender_id, content, attachments, link_preview, reply_to_id, thread_id, sender_username, &state).await
}

#[tauri::command]
pub async fn new_message_id() -> Result<String> {
    Ok(pollis_core::commands::messages::new_message_id())
}

#[tauri::command]
pub async fn retry_message(message_id: String, state: State<'_, Arc<AppState>>) -> Result<Message> {
    pollis_core::commands::messages::retry_message(message_id, &state).await
}

#[tauri::command]
pub async fn discard_unsent_message(message_id: String, state: State<'_, Arc<AppState>>) -> Result<bool> {
    pollis_core::commands::messages::discard_unsent_message(message_id, &state).await
}

#[tauri::command]
pub async fn flush_outbox(state: State<'_, Arc<AppState>>) -> Result<OutboxReport> {
    pollis_core::commands::messages::flush_outbox(&state).await
}

#[tauri::command]
pub async fn get_channel_messages(user_id: String, channel_id: String, limit: Option<i64>, cursor: Option<MessageCursor>, state: State<'_, Arc<AppState>>) -> Result<MessagePage> {
    pollis_core::commands::messages::get_channel_messages(user_id, channel_id, limit, cursor, &state).await
}

#[tauri::command]
pub async fn get_dm_messages(user_id: String, dm_channel_id: String, limit: Option<i64>, cursor: Option<MessageCursor>, state: State<'_, Arc<AppState>>) -> Result<MessagePage> {
    pollis_core::commands::messages::get_dm_messages(user_id, dm_channel_id, limit, cursor, &state).await
}

#[tauri::command]
pub async fn read_channel_messages(channel_id: String, limit: Option<i64>, cursor: Option<MessageCursor>, state: State<'_, Arc<AppState>>) -> Result<MessagePage> {
    pollis_core::commands::messages::read_channel_messages(channel_id, limit, cursor, &state).await
}

#[tauri::command]
pub async fn read_dm_messages(dm_channel_id: String, limit: Option<i64>, cursor: Option<MessageCursor>, state: State<'_, Arc<AppState>>) -> Result<MessagePage> {
    pollis_core::commands::messages::read_dm_messages(dm_channel_id, limit, cursor, &state).await
}

#[tauri::command]
pub async fn read_last_messages(conversation_ids: Vec<String>, state: State<'_, Arc<AppState>>) -> Result<Vec<ChannelMessage>> {
    pollis_core::commands::messages::read_last_messages(conversation_ids, &state).await
}

#[tauri::command]
pub async fn read_thread_messages(thread_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<ChannelMessage>> {
    pollis_core::commands::messages::read_thread_messages(thread_id, &state).await
}

#[tauri::command]
pub async fn list_thread_summaries(conversation_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<ThreadSummary>> {
    pollis_core::commands::messages::list_thread_summaries(conversation_id, &state).await
}

#[tauri::command]
pub async fn ingest_channel_envelopes(user_id: String, channel_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<ChannelMessage>> {
    pollis_core::commands::messages::ingest_channel_envelopes(user_id, channel_id, &state).await
}

#[tauri::command]
pub async fn ingest_missed_channel_envelopes(user_id: String, channel_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<pollis_core::commands::messages::MissedNews>> {
    pollis_core::commands::messages::ingest_missed_channel_envelopes(user_id, channel_id, &state).await
}

#[tauri::command]
pub async fn ingest_dm_envelopes(user_id: String, dm_channel_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<ChannelMessage>> {
    pollis_core::commands::messages::ingest_dm_envelopes(user_id, dm_channel_id, &state).await
}

#[tauri::command]
pub async fn search_messages(query: String, conversation_id: Option<String>, group_id: Option<String>, sort: Option<SearchSort>, limit: Option<i64>, cursor: Option<SearchCursor>, state: State<'_, Arc<AppState>>) -> Result<SearchPage> {
    pollis_core::commands::messages::search_messages(query, conversation_id, group_id, sort, limit, cursor, &state).await
}

#[tauri::command]
pub async fn rebuild_search_index(state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::rebuild_search_index(&state).await
}

#[tauri::command]
pub async fn read_messages_around(conversation_id: String, message_id: String, limit: Option<i64>, state: State<'_, Arc<AppState>>) -> Result<MessagePage> {
    pollis_core::commands::messages::read_messages_around(conversation_id, message_id, limit, &state).await
}

#[tauri::command]
pub async fn read_messages_after(conversation_id: String, cursor: MessageCursor, limit: Option<i64>, state: State<'_, Arc<AppState>>) -> Result<MessagePage> {
    pollis_core::commands::messages::read_messages_after(conversation_id, cursor, limit, &state).await
}

#[tauri::command]
pub async fn add_reaction(message_id: String, user_id: String, emoji: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::add_reaction(message_id, user_id, emoji, &state).await
}

#[tauri::command]
pub async fn remove_reaction(message_id: String, user_id: String, emoji: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::remove_reaction(message_id, user_id, emoji, &state).await
}

#[tauri::command]
pub async fn get_reactions(message_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<Reaction>> {
    pollis_core::commands::messages::get_reactions(message_id, &state).await
}

#[tauri::command]
pub async fn get_reactions_for_messages(message_ids: Vec<String>, state: State<'_, Arc<AppState>>) -> Result<std::collections::HashMap<String, Vec<Reaction>>> {
    pollis_core::commands::messages::get_reactions_for_messages(message_ids, &state).await
}

/// #2531: what a reaction notification may quote of the reacted message (local DB only).
#[tauri::command]
pub async fn get_reacted_message(conversation_id: String, message_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<pollis_core::commands::messages::ReactedMessage> {
    pollis_core::commands::messages::get_reacted_message(conversation_id, message_id, user_id, &state).await
}

#[tauri::command]
pub async fn mark_messages_read(conversation_id: String, user_id: String, message_ids: Vec<String>, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::mark_messages_read(conversation_id, user_id, message_ids, &state).await
}

#[tauri::command]
pub async fn get_unread_counts(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<UnreadCount>> {
    pollis_core::commands::messages::get_unread_counts(user_id, &state).await
}

#[tauri::command]
pub async fn mark_conversation_read(conversation_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<bool> {
    pollis_core::commands::messages::mark_conversation_read(conversation_id, user_id, &state).await
}

#[tauri::command]
pub async fn refresh_read_cursors(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<String>> {
    pollis_core::commands::messages::refresh_read_cursors(user_id, &state).await
}

/// #2056: this desktop is, or is no longer, in use; the DS holds phone pushes while it is.
#[tauri::command]
pub async fn report_push_activity(user_id: String, active: bool, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::push::report_push_activity(user_id, active, &state).await
}

#[tauri::command]
pub async fn get_conversation_receipts(conversation_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<MessageReceipts>> {
    pollis_core::commands::messages::get_conversation_receipts(conversation_id, &state).await
}

#[tauri::command]
pub async fn delete_message(message_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::delete_message(message_id, user_id, &state).await
}

#[tauri::command]
pub async fn edit_message(conversation_id: String, message_id: String, user_id: String, new_content: String, link_preview: Option<pollis_core::commands::link_preview::LinkPreviewDraft>, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::edit_message_with_preview(conversation_id, message_id, user_id, new_content, link_preview, &state).await
}

#[tauri::command]
pub async fn get_message_retention(state: State<'_, Arc<AppState>>) -> Result<i64> {
    pollis_core::commands::messages::get_message_retention(&state).await
}

#[tauri::command]
pub async fn set_message_retention(days: i64, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::messages::set_message_retention(days, &state).await
}
