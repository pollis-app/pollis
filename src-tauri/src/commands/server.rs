// Generated shim file. Each #[tauri::command] forwards to pollis_core::commands::server::*. Edit pollis-core, not here.

use std::sync::Arc;
use tauri::State;

use crate::error::Result;
use crate::state::AppState;
use pollis_core::join_link::JoinLinkInfo;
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

/// What a join link names, before joining (#2401).
#[tauri::command]
pub async fn parse_join_link(link: String) -> Result<JoinLinkInfo> {
    pollis_core::commands::server::parse_join_link(&link)
}

/// Join the server a join link names, from the next start; signed out only (#2401).
#[tauri::command]
pub async fn join_server(state: State<'_, Arc<AppState>>, link: String) -> Result<ServerInfo> {
    pollis_core::commands::server::join_server(&state, &link).await
}

/// The join link the app was opened with, once (#2401); `None` when there is none waiting.
#[cfg(feature = "native-shell")]
#[tauri::command]
pub fn take_join_link(
    pending: State<'_, crate::join_links::PendingJoinLink>,
) -> Option<crate::join_links::ReceivedJoinLink> {
    pending.take()
}

/// The token of the invite link the app was opened with, once; `None` when there is none waiting.
#[cfg(feature = "native-shell")]
#[tauri::command]
pub fn take_invite_link(
    pending: State<'_, crate::join_links::PendingInviteLink>,
) -> Option<crate::join_links::InviteToken> {
    pending.take()
}

/// The Discord result link (`pollis://discord-move?…`, `pollis://discord-claim?n=…`) the app was
/// opened with, once (#2545); `None` when there is none waiting.
#[cfg(feature = "native-shell")]
#[tauri::command]
pub fn take_discord_link(
    pending: State<'_, crate::join_links::PendingDiscordLink>,
) -> Option<crate::join_links::DiscordResultLink> {
    pending.take()
}
