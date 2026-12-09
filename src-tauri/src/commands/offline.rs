// Generated shim file. Each #[tauri::command] forwards to pollis_core::commands::offline::*. Edit pollis-core, not here.

#![allow(unused_imports)]
use std::sync::Arc;
use tauri::State;

use crate::error::Result;
use crate::state::AppState;
use pollis_core::commands::offline::DsStatus;

/// Whether the last conversation-list or message read reached the Delivery Service (#2469).
#[tauri::command]
pub async fn ds_status(state: State<'_, Arc<AppState>>) -> Result<DsStatus> {
    pollis_core::commands::offline::ds_status(&state).await
}
