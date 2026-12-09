//! Which server this install talks to (#2399); the logic is [`crate::server`].

use std::sync::Arc;

use crate::error::Result;
use crate::join_link::{JoinLink, JoinLinkInfo};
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

/// What a join link names, for an app to show before joining (#2401); refuses anything that is
/// not a join link with `join_link_invalid`. Reads nothing and contacts nothing.
pub fn parse_join_link(link: &str) -> Result<JoinLinkInfo> {
    Ok(JoinLink::parse(link)?.info())
}

/// Join the server `link` names, from the next start; signed out only. The server must prove the
/// identity the link names and present a certificate the OS trusts or the link pins (#2401).
pub async fn join_server(state: &Arc<AppState>, link: &str) -> Result<ServerInfo> {
    crate::server::join(state, link).await
}
