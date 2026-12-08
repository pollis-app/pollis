// Generated shim file. Each #[tauri::command] forwards to pollis_core::commands::server::*. Edit pollis-core, not here.

use std::sync::Arc;
use tauri::State;

use crate::error::Result;
use crate::state::AppState;
use pollis_core::server::ServerInfo;

/// The server this install runs against (#2399).
#[tauri::command]
pub async fn get_server(state: State<'_, Arc<AppState>>) -> Result<ServerInfo> {
    pollis_core::commands::server::get_server(&state).await
}

/// Choose a self-hosted server, from the next start; signed out only. `cert_sha256` pins its
/// certificate (#2400).
#[tauri::command]
pub async fn choose_server(
    state: State<'_, Arc<AppState>>,
    url: String,
    cert_sha256: Option<String>,
) -> Result<ServerInfo> {
    pollis_core::commands::server::choose_server(&state, &url, cert_sha256.as_deref()).await
}

/// Go back to Pollis cloud, from the next start; signed out only.
#[tauri::command]
pub async fn use_pollis_cloud(state: State<'_, Arc<AppState>>) -> Result<ServerInfo> {
    pollis_core::commands::server::use_pollis_cloud(&state).await
}
