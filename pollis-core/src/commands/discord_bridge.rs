//! Setting up Discord forwarding for a group (#1180), from an admin's device.
//!
//! Forwarding itself is done by the group's Discord bridge **App** (a bot the
//! group runs, `apps/discord-bridge`), which pulls from the Pollis-run Discord
//! relay (`pollis-discord-relay/`) and posts into the group. This module is
//! the admin's half of the link handshake and the channel mapping:
//!
//! 1. [`discord_bridge_begin`] makes a random verifier, keeps it in the local
//!    (encrypted) store and sends the bot `/discord @bot link <SHA-256(verifier)>`.
//!    Only the hash travels through the group.
//! 2. The App asks the relay for a pending link bound to its installation and
//!    replies with Discord's "Add to server" URL, whose `state` is
//!    `<installation id>.<link id>`. [`discord_bridge_status`] finds that reply
//!    in the local store (only from the bridge bot, only to our command).
//! 3. After Discord's step, [`discord_bridge_preview`] reads the server's
//!    structure from the relay with the verifier, and plans it with the
//!    structure importer (`pollis-import`) against the group.
//! 4. [`discord_bridge_apply`] creates the missing categories and channels for
//!    the chosen Discord channels (matched by category and name, so a re-run
//!    creates nothing) and saves the channel map and backfill choice on the
//!    relay, again with the verifier.
//!
//! The relay learns which Discord channel goes to which Pollis channel id
//! (opaque ids) and nothing else about the group; it never sees Pollis content.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::commands::groups::{self, GroupWithChannels};
use crate::error::{Error, Result, UserError};
use crate::state::AppState;

/// The approved App's manifest name that marks a group's Discord bridge bot.
pub const BRIDGE_APP_NAME: &str = "discord-bridge";
/// Where Discord's "Add to server" screen lives; any other URL in a reply is ignored.
const AUTHORIZE_PREFIX: &str = "https://discord.com/oauth2/authorize?";
const PROD_RELAY: &str = "https://discord-relay.pollis.com";
const DEV_RELAY: &str = "https://discord-relay-dev.pollis.com";
/// Overrides the relay's base URL (tests, local `wrangler dev`).
pub const RELAY_URL_ENV: &str = "POLLIS_DISCORD_RELAY_URL";
const SESSION_KEY_PREFIX: &str = "discord_bridge_session:";
const RELAY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

// --- Wire types for the renderer -------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeBot {
    pub user_id: String,
    pub username: String,
    pub channels: Vec<BridgeChannel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeChannel {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscordBridgeStatus {
    pub bot: Option<BridgeBot>,
    pub session: Option<DiscordLinkSession>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    WaitingForBot,
    ReadyToAuthorize,
    Configured,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscordLinkSession {
    pub state: SessionState,
    pub channel_id: String,
    pub command_message_id: String,
    pub link_id: Option<String>,
    pub authorize_url: Option<String>,
    pub guild_name: Option<String>,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DiscordBackfill {
    All,
    Since {
        #[serde(rename = "sinceMs")]
        since_ms: i64,
    },
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscordPreviewChannel {
    pub discord_channel_id: String,
    pub name: String,
    pub category: Option<String>,
    pub private_on_discord: bool,
    pub pollis_channel_id: Option<String>,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscordGuild {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscordBridgePreview {
    /// `pending` (Discord's step not done yet), `linked` or `configured`.
    pub status: String,
    pub guild: Option<DiscordGuild>,
    pub channels: Vec<DiscordPreviewChannel>,
    pub backfill: Option<DiscordBackfill>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordBridgeApplyInput {
    pub channels: Vec<String>,
    pub backfill: DiscordBackfill,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MappedChannel {
    pub discord_channel_id: String,
    pub pollis_channel_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ApplyFailure {
    pub kind: String,
    pub name: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DiscordBridgeApplyResult {
    pub categories_created: u32,
    pub channels_created: u32,
    pub mapped: Vec<MappedChannel>,
    pub failures: Vec<ApplyFailure>,
}

// --- Local session ---------------------------------------------------------------------------

/// What this device keeps for its link, in the encrypted local store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct StoredSession {
    verifier: String,
    channel_id: String,
    command_message_id: String,
    bot_user_id: String,
    installation_id: Option<String>,
    link_id: Option<String>,
    authorize_url: Option<String>,
    guild_name: Option<String>,
    configured: bool,
    started_at: String,
}

impl StoredSession {
    fn view(&self) -> DiscordLinkSession {
        let state = if self.configured {
            SessionState::Configured
        } else if self.authorize_url.is_some() {
            SessionState::ReadyToAuthorize
        } else {
            SessionState::WaitingForBot
        };
        DiscordLinkSession {
            state,
            channel_id: self.channel_id.clone(),
            command_message_id: self.command_message_id.clone(),
            link_id: self.link_id.clone(),
            authorize_url: self.authorize_url.clone(),
            guild_name: self.guild_name.clone(),
            started_at: self.started_at.clone(),
        }
    }

    fn link(&self) -> Result<(&str, &str)> {
        match (self.installation_id.as_deref(), self.link_id.as_deref()) {
            (Some(i), Some(l)) => Ok((i, l)),
            _ => Err(Error::User(UserError::DiscordLinkNotFound)),
        }
    }
}

pub(crate) async fn with_db<T>(state: &Arc<AppState>, f: impl FnOnce(&rusqlite::Connection) -> Result<T>) -> Result<T> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(UserError::NotSignedIn))?;
    f(db.conn())
}

async fn load_session(state: &Arc<AppState>, group_id: &str) -> Result<Option<StoredSession>> {
    let key = format!("{SESSION_KEY_PREFIX}{group_id}");
    with_db(state, move |conn| {
        use rusqlite::OptionalExtension as _;
        let raw: Option<String> = conn
            .query_row("SELECT value FROM kv WHERE key = ?1", rusqlite::params![key], |r| r.get(0))
            .optional()?;
        Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
    })
    .await
}

async fn save_session(state: &Arc<AppState>, group_id: &str, session: &StoredSession) -> Result<()> {
    let key = format!("{SESSION_KEY_PREFIX}{group_id}");
    let value = serde_json::to_string(session)?;
    with_db(state, move |conn| {
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            rusqlite::params![key, value],
        )?;
        Ok(())
    })
    .await
}

async fn forget_session(state: &Arc<AppState>, group_id: &str) -> Result<()> {
    let key = format!("{SESSION_KEY_PREFIX}{group_id}");
    with_db(state, move |conn| {
        conn.execute("DELETE FROM kv WHERE key = ?1", rusqlite::params![key])?;
        Ok(())
    })
    .await
}

// --- Pure helpers ----------------------------------------------------------------------------

/// A fresh verifier and its challenge (PKCE S256 shape: base64url, no padding).
fn new_verifier() -> (String, String) {
    use rand::RngCore as _;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let challenge = challenge_of(&verifier);
    (verifier, challenge)
}

fn challenge_of(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The command the bot receives. Naming the bot routes it to that bot alone;
/// `dev` tells it to use the dev relay, as a client on the dev DS does.
fn link_command(bot_username: &str, challenge: &str, dev: bool) -> String {
    let relay = if dev { " dev" } else { "" };
    format!("/discord @{bot_username} link {challenge}{relay}")
}

/// Discord's authorize URL in the bot's reply, with the `(installation id, link id)`
/// its `state` names. Anything else in the reply is ignored, and only a
/// `https://discord.com/oauth2/authorize?` URL is ever returned (the page opens it).
fn authorize_url_in(text: &str) -> Option<(String, String, String)> {
    text.split_whitespace().find_map(|word| {
        let word = word.trim_end_matches(['.', ',', ')', '>']).trim_start_matches(['(', '<']);
        if !word.starts_with(AUTHORIZE_PREFIX) {
            return None;
        }
        let url = url::Url::parse(word).ok()?;
        if url.scheme() != "https" || url.host_str() != Some("discord.com") || url.path() != "/oauth2/authorize" {
            return None;
        }
        let state = url.query_pairs().find(|(k, _)| k == "state")?.1.into_owned();
        let (installation, link) = state.split_once('.')?;
        let ok = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !ok(installation) || !ok(link) {
            return None;
        }
        Some((url.to_string(), installation.to_string(), link.to_string()))
    })
}

/// `(lower-cased category name, lower-cased channel name)` → Pollis channel id.
fn channel_index(g: &GroupWithChannels) -> BTreeMap<(Option<String>, String), String> {
    let names: BTreeMap<&str, &str> = g.categories.iter().map(|k| (k.id.as_str(), k.name.as_str())).collect();
    let mut out = BTreeMap::new();
    for c in g.channels.iter().filter(|c| c.channel_type == "text") {
        let cat = c.category_id.as_deref().and_then(|id| names.get(id)).map(|n| n.to_lowercase());
        out.entry((cat, c.name.to_lowercase())).or_insert_with(|| c.id.clone());
    }
    out
}

fn plan_for(export: &pollis_import::model::Export, g: &GroupWithChannels) -> pollis_import::plan::ImportPlan {
    let names: BTreeMap<&str, &str> = g.categories.iter().map(|k| (k.id.as_str(), k.name.as_str())).collect();
    let options = pollis_import::plan::ImportOptions {
        existing_categories: g.categories.iter().map(|k| k.name.clone()).collect(),
        existing_channels: g
            .channels
            .iter()
            .map(|c| pollis_import::plan::ExistingChannel {
                category: c.category_id.as_deref().and_then(|id| names.get(id)).map(|n| n.to_string()),
                name: c.name.clone(),
            })
            .collect(),
        ..Default::default()
    };
    pollis_import::plan::plan(export, &options)
}

/// The text channels of the plan, in Discord's order, each with the Pollis
/// channel it maps to (if the group has it already) and whether it is chosen.
/// Discord channels whose messages the relay can read: text and announcement
/// (a forum or media channel holds posts, which are threads; voice text chat is
/// left out with its voice channel).
fn forwardable(export: &pollis_import::model::Export) -> BTreeSet<String> {
    use pollis_import::model::ChannelKind;
    export
        .channels
        .iter()
        .filter(|c| matches!(c.kind, ChannelKind::Text | ChannelKind::Announcement))
        .map(|c| c.id.clone())
        .collect()
}

fn preview_channels(
    plan: &pollis_import::plan::ImportPlan,
    forwardable: &BTreeSet<String>,
    g: &GroupWithChannels,
    configured: Option<&BTreeSet<String>>,
) -> Vec<DiscordPreviewChannel> {
    let index = channel_index(g);
    plan.channels
        .iter()
        .filter(|c| c.kind == pollis_import::plan::TargetKind::Text && forwardable.contains(&c.source_id))
        .map(|c| {
            let key = (c.category.as_ref().map(|k| k.to_lowercase()), c.name.to_lowercase());
            DiscordPreviewChannel {
                discord_channel_id: c.source_id.clone(),
                name: c.name.clone(),
                category: c.category.clone(),
                private_on_discord: c.private,
                pollis_channel_id: index.get(&key).cloned(),
                selected: match configured {
                    Some(set) => set.contains(&c.source_id),
                    None => !c.private,
                },
            }
        })
        .collect()
}

// --- Relay -----------------------------------------------------------------------------------

pub(crate) fn relay_base(state: &Arc<AppState>) -> String {
    if let Ok(url) = std::env::var(RELAY_URL_ENV) {
        if !url.trim().is_empty() {
            return url.trim().trim_end_matches('/').to_string();
        }
    }
    if state.config.ds_is_prod() {
        PROD_RELAY.to_string()
    } else {
        DEV_RELAY.to_string()
    }
}

#[derive(Debug, Deserialize)]
struct RelayError {
    #[serde(default)]
    error: String,
    #[serde(default)]
    message: String,
}

async fn relay_post(state: &Arc<AppState>, path: &str, body: serde_json::Value) -> Result<serde_json::Value> {
    let url = format!("{}{path}", relay_base(state));
    let overlay = state.overlay_handle();
    let resp = crate::net::overlay::http_client(overlay.as_deref())
        .post(&url)
        .timeout(RELAY_TIMEOUT)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            crate::diag!("[discord_bridge] relay unreachable: {e}");
            Error::User(UserError::DiscordRelayUnreachable)
        })?;
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(|_| Error::User(UserError::DiscordRelayUnreachable))?;
    if status.is_success() {
        return serde_json::from_slice(&bytes).map_err(|_| Error::User(UserError::DiscordRelayUnreachable));
    }
    let err: RelayError = serde_json::from_slice(&bytes).unwrap_or(RelayError { error: String::new(), message: String::new() });
    crate::diag!("[discord_bridge] relay {path}: {} {} {}", status.as_u16(), err.error, err.message);
    Err(match status.as_u16() {
        // 403: wrong verifier (a link this device did not start); 404: unknown or expired link.
        403 | 404 => Error::User(UserError::DiscordLinkNotFound),
        410 => Error::User(UserError::DiscordLinkExpired),
        _ if err.error.contains("expired") => Error::User(UserError::DiscordLinkExpired),
        _ if err.error.contains("not_found") || err.error.contains("unknown") => Error::User(UserError::DiscordLinkNotFound),
        _ => Error::User(UserError::DiscordRelayUnreachable),
    })
}

#[derive(Debug, Deserialize)]
struct RelayPreview {
    status: String,
    #[serde(default)]
    guild: Option<serde_json::Value>,
    #[serde(default)]
    channels: Option<serde_json::Value>,
    #[serde(default)]
    config: Option<RelayConfig>,
}

#[derive(Debug, Deserialize)]
struct RelayConfig {
    #[serde(default)]
    channels: Vec<RelayConfigChannel>,
    #[serde(default)]
    backfill: Option<DiscordBackfillWire>,
}

#[derive(Debug, Deserialize)]
struct RelayConfigChannel {
    discord_channel_id: String,
}

/// The relay's spelling of a backfill choice (snake_case `since_ms`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum DiscordBackfillWire {
    All,
    Since { since_ms: i64 },
    None,
}

impl From<&DiscordBackfill> for DiscordBackfillWire {
    fn from(b: &DiscordBackfill) -> Self {
        match b {
            DiscordBackfill::All => DiscordBackfillWire::All,
            DiscordBackfill::Since { since_ms } => DiscordBackfillWire::Since { since_ms: *since_ms },
            DiscordBackfill::None => DiscordBackfillWire::None,
        }
    }
}

impl From<DiscordBackfillWire> for DiscordBackfill {
    fn from(b: DiscordBackfillWire) -> Self {
        match b {
            DiscordBackfillWire::All => DiscordBackfill::All,
            DiscordBackfillWire::Since { since_ms } => DiscordBackfill::Since { since_ms },
            DiscordBackfillWire::None => DiscordBackfill::None,
        }
    }
}

// --- Group helpers ---------------------------------------------------------------------------

async fn admin_group(state: &Arc<AppState>, user_id: &str, group_id: &str) -> Result<GroupWithChannels> {
    let g = groups::list_user_groups_with_channels(user_id.to_string(), state)
        .await?
        .into_iter()
        .find(|g| g.id == group_id)
        .ok_or(Error::User(UserError::NotGroupMember))?;
    if g.current_user_role != "admin" {
        return Err(Error::UserDetail(
            UserError::GroupAdminOnly,
            "only group admins can bring in a Discord server".into(),
        ));
    }
    Ok(g)
}

async fn find_bot(state: &Arc<AppState>, user_id: &str, group_id: &str) -> Result<Option<BridgeBot>> {
    let apps = crate::commands::bots::list_group_apps(state, group_id.to_string()).await?;
    let Some(app) = apps.into_iter().find(|a| a.manifest.name == BRIDGE_APP_NAME) else {
        return Ok(None);
    };
    let members = groups::get_group_members(group_id.to_string(), user_id.to_string(), state).await?;
    let Some(username) = members
        .iter()
        .find(|m| m.user_id == app.bot_user_id)
        .and_then(|m| m.username.clone())
    else {
        return Ok(None);
    };
    Ok(Some(BridgeBot {
        user_id: app.bot_user_id,
        username,
        channels: app
            .grants
            .channels
            .into_iter()
            .map(|c| BridgeChannel { id: c.id, name: c.name })
            .collect(),
    }))
}

/// The bridge bot's reply to our command, from the local store.
async fn bot_reply(state: &Arc<AppState>, session: &StoredSession) -> Result<Option<String>> {
    let (conv, reply_to, sender) = (
        session.channel_id.clone(),
        session.command_message_id.clone(),
        session.bot_user_id.clone(),
    );
    with_db(state, move |conn| {
        let mut stmt = conn.prepare(
            "SELECT content FROM message WHERE conversation_id = ?1 AND reply_to_id = ?2 AND sender_id = ?3 \
             AND deleted_at IS NULL AND content IS NOT NULL ORDER BY sent_at",
        )?;
        let rows = stmt.query_map(rusqlite::params![conv, reply_to, sender], |r| r.get::<_, String>(0))?;
        for row in rows {
            let text = row?;
            if authorize_url_in(&text).is_some() {
                return Ok(Some(text));
            }
        }
        Ok(None)
    })
    .await
}

// --- Commands --------------------------------------------------------------------------------

/// Whether Discord forwarding can be offered at all: the relay for this DS answers its
/// health check (deployed, with its Discord application configured). The apps show
/// "Bring in a Discord server" only when this is true, so nobody meets a dead feature.
/// Any failure (unreachable, not configured, timeout) is `false`, never an error.
pub async fn discord_bridge_available(state: &Arc<AppState>) -> bool {
    let url = format!("{}/v1/health", relay_base(state));
    let overlay = state.overlay_handle();
    let ok = crate::net::overlay::http_client(overlay.as_deref())
        .get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);
    if !ok {
        crate::diag!("[discord_bridge] relay not available; the setup entry stays hidden");
    }
    ok
}

/// The group's bridge bot (if any) and this device's link.
pub async fn discord_bridge_status(state: &Arc<AppState>, group_id: String) -> Result<DiscordBridgeStatus> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    let bot = find_bot(state, &user_id, &group_id).await?;
    let mut session = load_session(state, &group_id).await?;
    if let Some(s) = session.as_mut() {
        if s.authorize_url.is_none() {
            if let Some(text) = bot_reply(state, s).await? {
                if let Some((url, installation, link)) = authorize_url_in(&text) {
                    s.authorize_url = Some(url);
                    s.installation_id = Some(installation);
                    s.link_id = Some(link);
                    save_session(state, &group_id, s).await?;
                }
            }
        }
    }
    Ok(DiscordBridgeStatus {
        bot,
        session: session.map(|s| s.view()),
    })
}

/// Start a link: ask the bridge bot, in `channel_id`, for Discord's "Add to server" URL.
pub async fn discord_bridge_begin(
    state: &Arc<AppState>,
    group_id: String,
    channel_id: String,
) -> Result<DiscordLinkSession> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    admin_group(state, &user_id, &group_id).await?;
    let bot = find_bot(state, &user_id, &group_id)
        .await?
        .ok_or(Error::User(UserError::DiscordBridgeNoBot))?;
    if !bot.channels.iter().any(|c| c.id == channel_id) {
        return Err(Error::User(UserError::ChannelGone));
    }
    let (verifier, challenge) = new_verifier();
    let sent = crate::commands::messages::send_message(
        channel_id.clone(),
        user_id,
        link_command(&bot.username, &challenge, !state.config.ds_is_prod()),
        None,
        None,
        None,
        state,
    )
    .await?;
    let session = StoredSession {
        verifier,
        channel_id,
        command_message_id: sent.id,
        bot_user_id: bot.user_id,
        installation_id: None,
        link_id: None,
        authorize_url: None,
        guild_name: None,
        configured: false,
        started_at: chrono::Utc::now().to_rfc3339(),
    };
    save_session(state, &group_id, &session).await?;
    Ok(session.view())
}

async fn fetch_preview(
    state: &Arc<AppState>,
    session: &StoredSession,
) -> Result<(RelayPreview, Option<pollis_import::model::Export>)> {
    let (installation_id, link_id) = session.link()?;
    let raw = relay_post(
        state,
        &format!("/v1/links/{link_id}/preview"),
        serde_json::json!({ "installation_id": installation_id, "verifier": session.verifier }),
    )
    .await?;
    let preview: RelayPreview = serde_json::from_value(raw).map_err(|_| Error::User(UserError::DiscordRelayUnreachable))?;
    let export = match (&preview.guild, &preview.channels) {
        (Some(g), Some(c)) => Some(
            pollis_import::discord::snapshot::export_from_api(g.clone(), c.clone())
                .map_err(|e| Error::Other(anyhow::anyhow!("discord structure: {e}")))?,
        ),
        _ => None,
    };
    Ok((preview, export))
}

/// The signed-in admin, the group, and this device's link for it.
async fn admin_with_session(state: &Arc<AppState>, group_id: &str) -> Result<(String, GroupWithChannels, StoredSession)> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    let g = admin_group(state, &user_id, group_id).await?;
    let session = load_session(state, group_id)
        .await?
        .ok_or(Error::User(UserError::DiscordLinkNotFound))?;
    Ok((user_id, g, session))
}

/// What the linked server holds and how it maps onto the group.
pub async fn discord_bridge_preview(state: &Arc<AppState>, group_id: String) -> Result<DiscordBridgePreview> {
    let (_, g, mut session) = admin_with_session(state, &group_id).await?;
    let (preview, export) = fetch_preview(state, &session).await?;
    let Some(export) = export else {
        return Ok(DiscordBridgePreview {
            status: "pending".into(),
            guild: None,
            channels: Vec::new(),
            backfill: None,
        });
    };
    let plan = plan_for(&export, &g);
    let configured: Option<BTreeSet<String>> = preview
        .config
        .as_ref()
        .map(|c| c.channels.iter().map(|ch| ch.discord_channel_id.clone()).collect());
    let channels = preview_channels(&plan, &forwardable(&export), &g, configured.as_ref());
    let guild = DiscordGuild { id: export.community.id.clone(), name: export.community.name.clone() };
    if session.guild_name.as_deref() != Some(guild.name.as_str()) {
        session.guild_name = Some(guild.name.clone());
        save_session(state, &group_id, &session).await?;
    }
    Ok(DiscordBridgePreview {
        status: preview.status,
        guild: Some(guild),
        channels,
        backfill: preview.config.and_then(|c| c.backfill).map(Into::into),
    })
}

/// Create what the chosen channels need and start forwarding them.
pub async fn discord_bridge_apply(
    state: &Arc<AppState>,
    group_id: String,
    input: DiscordBridgeApplyInput,
) -> Result<DiscordBridgeApplyResult> {
    let (user_id, g, mut session) = admin_with_session(state, &group_id).await?;
    // Re-read and re-plan: a choice from the renderer is never trusted beyond its ids.
    let (_, export) = fetch_preview(state, &session).await?;
    let export = export.ok_or(Error::User(UserError::DiscordLinkNotFound))?;
    let plan = plan_for(&export, &g);
    let chosen: BTreeSet<&str> = input.channels.iter().map(String::as_str).collect();
    let readable = forwardable(&export);
    let wanted: Vec<&pollis_import::plan::ChannelPlan> = plan
        .channels
        .iter()
        .filter(|c| {
            c.kind == pollis_import::plan::TargetKind::Text
                && chosen.contains(c.source_id.as_str())
                && readable.contains(&c.source_id)
        })
        .collect();

    let mut failures = Vec::new();
    let mut categories_created = 0u32;
    let mut channels_created = 0u32;
    let mut category_ids: BTreeMap<String, String> =
        g.categories.iter().map(|k| (k.name.to_lowercase(), k.id.clone())).collect();
    let mut index = channel_index(&g);
    for c in &wanted {
        let key = (c.category.as_ref().map(|k| k.to_lowercase()), c.name.to_lowercase());
        if index.contains_key(&key) {
            continue;
        }
        let category_id = match &c.category {
            None => None,
            Some(name) => match category_ids.get(&name.to_lowercase()) {
                Some(id) => Some(id.clone()),
                None => match groups::create_channel_category(group_id.clone(), name.clone(), user_id.clone(), state).await {
                    Ok(created) => {
                        categories_created += 1;
                        category_ids.insert(name.to_lowercase(), created.id.clone());
                        Some(created.id)
                    }
                    Err(e) => {
                        failures.push(ApplyFailure { kind: "category".into(), name: name.clone(), error: e.wire() });
                        continue;
                    }
                },
            },
        };
        match groups::create_channel(
            group_id.clone(),
            c.name.clone(),
            c.description.clone(),
            Some("text".to_string()),
            user_id.clone(),
            category_id,
            state,
        )
        .await
        {
            Ok(created) => {
                channels_created += 1;
                index.insert(key, created.id);
            }
            Err(e) => failures.push(ApplyFailure { kind: "channel".into(), name: c.name.clone(), error: e.wire() }),
        }
    }

    let mapped: Vec<MappedChannel> = wanted
        .iter()
        .filter_map(|c| {
            let key = (c.category.as_ref().map(|k| k.to_lowercase()), c.name.to_lowercase());
            index.get(&key).map(|id| MappedChannel {
                discord_channel_id: c.source_id.clone(),
                pollis_channel_id: id.clone(),
                name: c.name.clone(),
            })
        })
        .collect();

    // The bot may post only in channels its approval grants: grant it every
    // channel it now forwards into (the admin signs the next approval).
    if let Err(e) = grant_channels(state, &group_id, &session.bot_user_id, &mapped).await {
        failures.push(ApplyFailure { kind: "grant".into(), name: "discord-bridge".into(), error: e.wire() });
    }

    let (installation_id, link_id) = session.link()?;
    relay_post(
        state,
        &format!("/v1/links/{link_id}/config"),
        serde_json::json!({
            "installation_id": installation_id,
            "verifier": session.verifier,
            "channels": mapped.iter().map(|m| serde_json::json!({
                "discord_channel_id": m.discord_channel_id,
                "pollis_channel_id": m.pollis_channel_id,
            })).collect::<Vec<_>>(),
            "backfill": DiscordBackfillWire::from(&input.backfill),
        }),
    )
    .await?;
    session.configured = true;
    session.guild_name = Some(export.community.name.clone());
    save_session(state, &group_id, &session).await?;
    crate::diag!(
        "[discord_bridge] {group_id}: {} channels forwarded, +{categories_created} categories, +{channels_created} channels, {} failures",
        mapped.len(),
        failures.len()
    );
    Ok(DiscordBridgeApplyResult { categories_created, channels_created, mapped, failures })
}

/// Extend the bridge bot's approved channel grants to `mapped`, keeping
/// everything else of the approval as it is. Nothing to do when they are
/// already granted.
async fn grant_channels(state: &Arc<AppState>, group_id: &str, bot_user_id: &str, mapped: &[MappedChannel]) -> Result<()> {
    use crate::commands::bots::apps::{approve_bot_app, get_bot_app, ApproveBotAppInput};
    let view = get_bot_app(state, group_id.to_string(), bot_user_id.to_string()).await?;
    let approved = view.approved.ok_or(Error::User(UserError::DiscordBridgeNoBot))?;
    let mut grants = approved.grants.clone();
    let mut added = false;
    for m in mapped {
        if !grants.channels.iter().any(|c| c.id == m.pollis_channel_id) {
            grants.channels.push(pollis_app_manifest::ChannelGrant { id: m.pollis_channel_id.clone(), name: m.name.clone() });
            added = true;
        }
    }
    if !added {
        return Ok(());
    }
    approve_bot_app(
        state,
        ApproveBotAppInput {
            group_id: group_id.to_string(),
            bot_user_id: bot_user_id.to_string(),
            development: approved.development,
            app_hash: approved.app_hash,
            developer_key: approved.developer_key,
            manifest_hash: approved.manifest_hash,
            grants,
            auto_update: approved.auto_update,
        },
    )
    .await?;
    Ok(())
}

/// Stop forwarding: the relay removes the bot from the Discord server and forgets the link.
pub async fn discord_bridge_unlink(state: &Arc<AppState>, group_id: String) -> Result<()> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    admin_group(state, &user_id, &group_id).await?;
    let session = load_session(state, &group_id)
        .await?
        .ok_or(Error::User(UserError::DiscordLinkNotFound))?;
    if let Ok((installation_id, link_id)) = session.link() {
        match relay_post(
            state,
            &format!("/v1/links/{link_id}/unlink"),
            serde_json::json!({ "installation_id": installation_id, "verifier": session.verifier }),
        )
        .await
        {
            Ok(_) | Err(Error::User(UserError::DiscordLinkNotFound | UserError::DiscordLinkExpired)) => {}
            Err(e) => return Err(e),
        }
    }
    forget_session(state, &group_id).await
}

/// Forget this device's unfinished link, to start over.
pub async fn discord_bridge_reset(state: &Arc<AppState>, group_id: String) -> Result<()> {
    forget_session(state, &group_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_the_s256_of_the_verifier() {
        // RFC 7636 appendix B.
        assert_eq!(
            challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (v, c) = new_verifier();
        assert_eq!(v.len(), 43);
        assert_eq!(challenge_of(&v), c);
    }

    #[test]
    fn the_command_names_the_bot() {
        assert_eq!(link_command("discord_bot", "abc", false), "/discord @discord_bot link abc");
        assert_eq!(link_command("discord_bot", "abc", true), "/discord @discord_bot link abc dev");
    }

    #[test]
    fn only_discord_s_authorize_url_is_taken_from_a_reply() {
        let good = "Add the Pollis relay to your Discord server: https://discord.com/oauth2/authorize?client_id=1&scope=bot%20identify&permissions=66560&response_type=code&redirect_uri=https%3A%2F%2Fdiscord-relay.pollis.com%2Foauth%2Fcallback&state=01JINST.01JLINK";
        let (url, inst, link) = authorize_url_in(good).unwrap();
        assert!(url.starts_with(AUTHORIZE_PREFIX));
        assert_eq!((inst.as_str(), link.as_str()), ("01JINST", "01JLINK"));
        // A trailing full stop is not part of the URL.
        assert!(authorize_url_in(&format!("{good}.")).is_some());

        for bad in [
            "https://evil.example/oauth2/authorize?state=a.b",
            "https://discord.com.evil.example/oauth2/authorize?state=a.b",
            "http://discord.com/oauth2/authorize?state=a.b",
            "https://discord.com/oauth2/authorize?client_id=1",
            "https://discord.com/oauth2/authorize?state=nodot",
            "https://discord.com/oauth2/authorize?state=a.b%20c",
            "no url here",
        ] {
            assert!(authorize_url_in(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn backfill_crosses_both_ways() {
        let renderer: DiscordBackfill = serde_json::from_str(r#"{"mode":"since","sinceMs":5}"#).unwrap();
        assert_eq!(renderer, DiscordBackfill::Since { since_ms: 5 });
        assert_eq!(
            serde_json::to_value(DiscordBackfillWire::from(&renderer)).unwrap(),
            serde_json::json!({"mode": "since", "since_ms": 5})
        );
        let all: DiscordBackfill = serde_json::from_str(r#"{"mode":"all"}"#).unwrap();
        assert_eq!(all, DiscordBackfill::All);
        assert_eq!(serde_json::to_value(&DiscordBackfill::None).unwrap(), serde_json::json!({"mode": "none"}));
    }

    fn group() -> GroupWithChannels {
        serde_json::from_value(serde_json::json!({
            "id": "g", "name": "Den", "description": null, "owner_id": "u", "created_at": "", "current_user_role": "admin",
            "categories": [{"id": "k1", "group_id": "g", "name": "Campaign", "position": 0}],
            "channels": [
                {"id": "p-general", "group_id": "g", "name": "general", "description": null, "channel_type": "text", "category_id": "k1"},
                {"id": "p-voice", "group_id": "g", "name": "table", "description": null, "channel_type": "voice", "category_id": "k1"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn a_preview_maps_existing_channels_and_suggests_public_ones() {
        let guild = serde_json::json!({
            "id": "100", "name": "Dragon's Den",
            "roles": [{"id": "100", "name": "@everyone", "permissions": "1024", "position": 0}]
        });
        let channels = serde_json::json!([
            {"id": "10", "type": 4, "name": "Campaign", "position": 0},
            {"id": "11", "type": 0, "name": "general", "position": 0, "parent_id": "10"},
            {"id": "12", "type": 0, "name": "gm-notes", "position": 1, "parent_id": "10",
             "permission_overwrites": [{"id": "100", "type": 0, "allow": "0", "deny": "1024"}]},
            {"id": "13", "type": 2, "name": "table", "position": 2, "parent_id": "10"},
            {"id": "14", "type": 0, "name": "off-topic", "position": 3},
            {"id": "15", "type": 15, "name": "help", "position": 4}
        ]);
        let export = pollis_import::discord::snapshot::export_from_api(guild, channels).unwrap();
        let g = group();
        let plan = plan_for(&export, &g);
        let list = preview_channels(&plan, &forwardable(&export), &g, None);
        let by_id: BTreeMap<&str, &DiscordPreviewChannel> =
            list.iter().map(|c| (c.discord_channel_id.as_str(), c)).collect();
        // Voice and forum channels are not forwarded.
        assert!(!by_id.contains_key("13"));
        assert!(!by_id.contains_key("15"));
        assert_eq!(by_id["11"].pollis_channel_id.as_deref(), Some("p-general"));
        assert!(by_id["11"].selected);
        assert!(by_id["12"].private_on_discord);
        assert!(!by_id["12"].selected, "private on Discord: off until chosen");
        assert_eq!(by_id["14"].pollis_channel_id, None, "created on apply");
        assert_eq!(by_id["14"].category, None);

        let configured: BTreeSet<String> = ["12".to_string()].into();
        let list = preview_channels(&plan, &forwardable(&export), &g, Some(&configured));
        assert!(list.iter().all(|c| c.selected == (c.discord_channel_id == "12")));
    }
}
