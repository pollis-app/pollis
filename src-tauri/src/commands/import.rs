// Generated shim file. Each #[tauri::command] forwards to pollis_core::commands::import::*. Edit pollis-core, not here.

#![allow(unused_imports)]
use std::sync::Arc;
use tauri::State;

use crate::error::Result;
use crate::pathscope::PathScope;
use crate::state::AppState;
pub use pollis_core::commands::import::*;

// `path` is read and its images go to a public bucket, so it must be user-chosen (`crate::pathscope`).
#[tauri::command]
pub async fn import_preview(source: SourceKind, path: String, user_id: String, target: Option<String>, include_archived: Option<bool>, scope: State<'_, PathScope>, state: State<'_, Arc<AppState>>) -> Result<ImportPreview> {
    scope.require(std::path::Path::new(&path), "import_preview")?;
    pollis_core::commands::import::import_preview(source, path, user_id, target, include_archived, &state).await
}

#[tauri::command]
pub async fn import_apply(source: SourceKind, path: String, user_id: String, target: Option<String>, options: Option<ImportApplyOptions>, scope: State<'_, PathScope>, state: State<'_, Arc<AppState>>) -> Result<ImportResult> {
    scope.require(std::path::Path::new(&path), "import_apply")?;
    pollis_core::commands::import::import_apply(source, path, user_id, target, options, &state).await
}

// Slack history (#1179): one batch of one channel. The export's file links are fetched only from Slack's hosts.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn import_channel_history(source: SourceKind, path: String, user_id: String, group_id: String, channel: String, limit: Option<u32>, standard_emoji: Option<std::collections::BTreeMap<String, String>>, scope: State<'_, PathScope>, state: State<'_, Arc<AppState>>) -> Result<HistoryBatch> {
    scope.require(std::path::Path::new(&path), "import_channel_history")?;
    pollis_core::commands::import::import_channel_history(source, path, user_id, group_id, channel, limit, standard_emoji, &state).await
}
