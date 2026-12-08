//! Which server this install talks to (#2399); the logic is [`crate::server`].

use std::sync::Arc;

use crate::error::Result;
use crate::server::ServerInfo;
use crate::state::AppState;

/// The server this process runs against.
pub async fn get_server(_state: &Arc<AppState>) -> Result<ServerInfo> {
    Ok(crate::server::current())
}

/// Make `url` this install's server from the next start. Signed out only; the server must answer.
/// `cert_sha256` pins its certificate (from a join link, #2400), trusted alongside what the OS
/// trusts.
pub async fn choose_server(state: &Arc<AppState>, url: &str, cert_sha256: Option<&str>) -> Result<ServerInfo> {
    crate::server::choose(state, url, cert_sha256).await
}

/// Make Pollis cloud this install's server from the next start. Signed out only.
pub async fn use_pollis_cloud(state: &Arc<AppState>) -> Result<ServerInfo> {
    crate::server::use_cloud(state).await
}
