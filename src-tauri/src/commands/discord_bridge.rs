//! Discord forwarding setup (#1180): thin shims over `pollis_core::commands::discord_bridge`.

use std::sync::Arc;

use pollis_core::commands::discord_bridge::{
    self as core, DiscordBridgeApplyInput, DiscordBridgeApplyResult, DiscordBridgePreview, DiscordBridgeStatus,
    DiscordLinkSession,
};
use pollis_core::error::Result;
use pollis_core::state::AppState;
use tauri::State;

#[tauri::command]
pub async fn discord_bridge_available(state: State<'_, Arc<AppState>>) -> Result<bool> {
    Ok(core::discord_bridge_available(&state).await)
}

#[tauri::command]
pub async fn discord_bridge_status(group_id: String, state: State<'_, Arc<AppState>>) -> Result<DiscordBridgeStatus> {
    core::discord_bridge_status(&state, group_id).await
}

#[tauri::command]
pub async fn discord_bridge_begin(
    group_id: String,
    channel_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<DiscordLinkSession> {
    core::discord_bridge_begin(&state, group_id, channel_id).await
}

#[tauri::command]
pub async fn discord_bridge_preview(group_id: String, state: State<'_, Arc<AppState>>) -> Result<DiscordBridgePreview> {
    core::discord_bridge_preview(&state, group_id).await
}

#[tauri::command]
pub async fn discord_bridge_apply(
    group_id: String,
    input: DiscordBridgeApplyInput,
    state: State<'_, Arc<AppState>>,
) -> Result<DiscordBridgeApplyResult> {
    core::discord_bridge_apply(&state, group_id, input).await
}

#[tauri::command]
pub async fn discord_bridge_unlink(group_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    core::discord_bridge_unlink(&state, group_id).await
}

#[tauri::command]
pub async fn discord_bridge_reset(group_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    core::discord_bridge_reset(&state, group_id).await
}
