//! A moved group for device tests (#1180), without Discord: the device test peer
//! (`pollis-tui/examples/discord_move_peer.rs`) moves a group from the dev relay's **test
//! server** (`TEST_SIGNIN`, `pollis-discord-relay/worker/testsignin.ts`) through the real
//! commands: begin, the "Add Test Server" page, review, configure, and the relay's copy, until
//! the move is live. The relay seals and signs every record, as for a real server, so device
//! builds accept them. Test builds only.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{MappingAction, MappingEntry};
use crate::error::{Error, Result};
use crate::state::AppState;

/// The relay's own page links name its public origin; a local relay (tests) answers them.
fn local(state: &Arc<AppState>, url: &str) -> String {
    if std::env::var(super::RELAY_URL_ENV).is_err() {
        return url.to_string();
    }
    match reqwest::Url::parse(url) {
        Ok(u) => format!("{}{}{}", super::relay_base(state), u.path(), u.query().map(|q| format!("?{q}")).unwrap_or_default()),
        Err(_) => url.to_string(),
    }
}

fn fail(what: &str) -> Error {
    Error::Other(anyhow::anyhow!("test move: {what}"))
}

/// Move `group_id` (the caller is its admin) from a fresh test server, mapping its #general
/// into the group's channel `channel_id`. Returns the server's name and the token of the
/// group's Discord invite once the move is live.
pub async fn seed_test_move(state: &Arc<AppState>, group_id: &str, channel_id: &str) -> Result<(String, String)> {
    let begin = super::discord_move_begin(state, group_id.to_string()).await?;
    let page_url = reqwest::Url::parse(&local(state, &begin.authorize_url)).map_err(|_| fail("authorize url"))?;
    if page_url.path() != "/test-signin/add" {
        return Err(fail("the relay has no test servers (is this the dev relay?)"));
    }
    // The shared seam's builder (overlay, TLS roots), without following redirects: the
    // relay's answer is a redirect back to the app, which is read, not followed.
    let overlay = state.overlay_handle();
    let client = pollis_relay::http::http_client_builder(overlay.as_deref())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| fail(&e.to_string()))?;
    let page = client.get(page_url.clone()).send().await.map_err(|e| fail(&e.to_string()))?.text().await.unwrap_or_default();
    let confirm = page
        .split("href=\"")
        .find(|s| s.contains("/test-signin/add/confirm"))
        .and_then(|s| s.split('"').next())
        .map(|s| s.replace("&amp;", "&"))
        .ok_or_else(|| fail("no Add Test Server button"))?;
    let back = client.get(local(state, &confirm)).send().await.map_err(|e| fail(&e.to_string()))?;
    let location = back
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| fail("the relay did not send the app back"))?
        .to_string();
    let params = location
        .split_once('?')
        .map(|(_, q)| url::form_urlencoded::parse(q.as_bytes()).into_owned().collect())
        .unwrap_or_default();
    super::discord_move_complete(state, group_id.to_string(), params).await?;

    let preview = super::discord_move_preview(state, group_id.to_string()).await?;
    let general = preview.channels.iter().find(|c| c.name == "general").ok_or_else(|| fail("no #general"))?;
    let mapping = vec![MappingEntry {
        discord_id: general.discord_id.clone(),
        action: MappingAction::Merge,
        pollis_channel_id: Some(channel_id.to_string()),
    }];
    let (_, token) = super::configure_inner(state, group_id.to_string(), mapping).await?;

    let started = Instant::now();
    loop {
        let status = super::discord_move_status(state, group_id.to_string()).await?;
        if status.state == "live" {
            return Ok((status.server_name.unwrap_or_default(), token));
        }
        if started.elapsed() > Duration::from_secs(180) {
            return Err(fail("the copy did not finish within 3 minutes"));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
