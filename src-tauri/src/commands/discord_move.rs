//! Moving a group from Discord (#1180): thin shims over `pollis_core::commands::discord_move`.

use std::collections::HashMap;
use std::sync::Arc;

use pollis_core::commands::discord_move::{
    self as core,
    authors::{self, ImportedAuthor},
    MappingEntry, MoveBegin, MoveBeginNewGroup, MovePreview, MoveSource, MoveStatus,
};
use pollis_core::error::Result;
use pollis_core::state::AppState;
use tauri::State;

#[tauri::command]
pub async fn move_sources(state: State<'_, Arc<AppState>>) -> Result<Vec<MoveSource>> {
    Ok(core::move_sources(&state).await)
}

#[tauri::command]
pub async fn discord_move_begin(group_id: String, state: State<'_, Arc<AppState>>) -> Result<MoveBegin> {
    core::discord_move_begin(&state, group_id).await
}

#[tauri::command]
pub async fn discord_move_begin_new_group(
    provisional_name: String,
    state: State<'_, Arc<AppState>>,
) -> Result<MoveBeginNewGroup> {
    core::discord_move_begin_new_group(&state, provisional_name).await
}

#[tauri::command]
pub async fn discord_move_complete(
    group_id: String,
    params: HashMap<String, String>,
    state: State<'_, Arc<AppState>>,
) -> Result<MoveStatus> {
    core::discord_move_complete(&state, group_id, params).await
}

#[tauri::command]
pub async fn discord_move_preview(group_id: String, state: State<'_, Arc<AppState>>) -> Result<MovePreview> {
    core::discord_move_preview(&state, group_id).await
}

#[tauri::command]
pub async fn discord_move_configure(
    group_id: String,
    mapping: Vec<MappingEntry>,
    state: State<'_, Arc<AppState>>,
) -> Result<MoveStatus> {
    core::discord_move_configure(&state, group_id, mapping).await
}

#[tauri::command]
pub async fn discord_move_status(group_id: String, state: State<'_, Arc<AppState>>) -> Result<MoveStatus> {
    core::discord_move_status(&state, group_id).await
}

#[tauri::command]
pub async fn discord_move_remind(group_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    core::discord_move_remind(&state, group_id).await
}

#[tauri::command]
pub async fn discord_move_undo(group_id: String, state: State<'_, Arc<AppState>>) -> Result<MoveStatus> {
    core::discord_move_undo(&state, group_id).await
}

#[tauri::command]
pub async fn discord_move_finish(
    group_id: String,
    lock_channels: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<MoveStatus> {
    core::discord_move_finish(&state, group_id, lock_channels).await
}

#[tauri::command]
pub async fn imported_authors(group_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<ImportedAuthor>> {
    authors::imported_authors(&state, group_id).await
}

#[tauri::command]
pub async fn assign_imported_author(
    group_id: String,
    source: String,
    external_id: String,
    user_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<()> {
    authors::assign_imported_author(&state, group_id, source, external_id, user_id).await
}
