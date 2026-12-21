//! Moving a group from Discord (#1180; contract and design: `docs/discord-move.md`).
//!
//! Pollis runs the Discord relay (`pollis-discord-relay/`), which writes into the group but
//! can never read it: it seals every Discord message to the group's ingest public key
//! ([`keys`], [`seal`]) and posts it through the DS. Members' devices fetch the records,
//! open them and store them as messages with their Discord origin ([`ingest`]).
//!
//! The admin's half lives here: start the move (a fresh ingest ring and the relay's Add to
//! server URL), review the channel matches, configure, remind, undo and finish. Every relay
//! call carries a short-lived ticket from the DS that says "this user is an admin of this
//! group"; the relay holds nothing else that ties it to a person.

pub(crate) mod alias;
pub mod authors;
pub(crate) mod channel_key;
pub mod emoji;
#[cfg(feature = "test-harness")]
pub mod dev_seed;
pub mod ingest;
pub mod keys;
pub mod pins;
pub mod profiles;
pub mod reactions;
pub mod seal;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use pollis_api::ingest::{MoveState, MoveStatusWire};

use crate::commands::groups::{self, GroupWithChannels};
use crate::error::{Error, Result, UserError};
use crate::state::AppState;

const PROD_RELAY: &str = "https://discord-relay.pollis.com";
const DEV_RELAY: &str = "https://discord-relay-dev.pollis.com";
/// Overrides the relay's base URL (tests, local `wrangler dev`).
pub const RELAY_URL_ENV: &str = "POLLIS_DISCORD_RELAY_URL";
const RELAY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Run `f` on the local DB.
pub(crate) async fn with_db<T>(state: &Arc<AppState>, f: impl FnOnce(&rusqlite::Connection) -> Result<T>) -> Result<T> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(UserError::NotSignedIn))?;
    f(db.conn())
}

/// Whether this server can move a group from Discord: Pollis's own DS (prod or dev), or a
/// local one in development. A self-hosted server has no relay of its own and the Pollis relay
/// writes only through Pollis's DS, so moves and claims answer `DiscordMoveNotAllowed` there.
pub(crate) fn moves_supported(state: &Arc<AppState>) -> bool {
    if std::env::var(RELAY_URL_ENV).is_ok_and(|v| !v.trim().is_empty()) {
        return true;
    }
    supported_ds(state.config.pollis_delivery_url.as_deref())
}

/// `ds`: the DS this build talks to (none: the built-in default, Pollis's own).
fn supported_ds(ds: Option<&str>) -> bool {
    let Some(ds) = ds else {
        return true;
    };
    match reqwest::Url::parse(ds.trim()).ok().and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase())) {
        Some(host) => matches!(host.as_str(), "api.pollis.com" | "api-dev.pollis.com" | "localhost" | "127.0.0.1"),
        None => false,
    }
}

pub(crate) fn require_supported(state: &Arc<AppState>) -> Result<()> {
    if moves_supported(state) {
        Ok(())
    } else {
        Err(Error::UserDetail(
            UserError::DiscordMoveNotAllowed,
            "moving from Discord works only with Pollis's own servers, not a self-hosted one".into(),
        ))
    }
}

/// The relay this DS's environment uses.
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
}

/// POST a JSON body to the relay; its error codes become the move's user errors.
/// POST to the relay: its status and JSON body, whatever the status (unreachable: an error).
pub(crate) async fn relay_post_raw(state: &Arc<AppState>, path: &str, body: serde_json::Value) -> Result<(u16, serde_json::Value)> {
    let url = format!("{}{path}", relay_base(state));
    let overlay = state.overlay_handle();
    let resp = crate::net::overlay::http_client(overlay.as_deref())
        .post(&url)
        .timeout(RELAY_TIMEOUT)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            crate::diag!("[discord_move] relay unreachable: {e}");
            Error::User(UserError::DiscordRelayUnreachable)
        })?;
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.map_err(|_| Error::User(UserError::DiscordRelayUnreachable))?;
    Ok((status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)))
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
            crate::diag!("[discord_move] relay unreachable: {e}");
            Error::User(UserError::DiscordRelayUnreachable)
        })?;
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(|_| Error::User(UserError::DiscordRelayUnreachable))?;
    if status.is_success() {
        return serde_json::from_slice(&bytes).map_err(|_| Error::User(UserError::DiscordRelayUnreachable));
    }
    let err: RelayError = serde_json::from_slice(&bytes).unwrap_or(RelayError { error: String::new() });
    crate::diag!("[discord_move] relay {path}: {} {}", status.as_u16(), err.error);
    Err(relay_error(&err.error, status.as_u16()))
}

fn relay_error(code: &str, status: u16) -> Error {
    Error::User(match code {
        "server_taken" => UserError::DiscordMoveServerTaken,
        "in_progress" => UserError::DiscordMoveInProgress,
        "not_started" | "not_found" | "not_linked" => UserError::DiscordMoveNotStarted,
        "remind_too_soon" => UserError::DiscordMoveRemindTooSoon,
        "not_allowed" => UserError::DiscordMoveNotAllowed,
        "rate_limited" | "busy" => UserError::DiscordRelayUnreachable,
        _ if status >= 500 => UserError::DiscordRelayUnreachable,
        _ => UserError::DiscordMoveFailed,
    })
}

/// A ticket for the relay: this user is an admin of `group_id`, for a few minutes.
async fn ticket(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<String> {
    ticket_for(state, group_id, user_id, pollis_api::ingest::TicketPurpose::Admin).await
}

/// A ticket for `purpose` (`Key`: any member, to report a rotation).
pub(crate) async fn ticket_for(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    purpose: pollis_api::ingest::TicketPurpose,
) -> Result<String> {
    let body = pollis_api::ingest::MoveTicketBody {
        group_id: group_id.to_string(),
        actor_id: Some(user_id.to_string()),
        purpose: (purpose != pollis_api::ingest::TicketPurpose::Admin).then_some(purpose),
    };
    let pollis_api::ingest::MoveTicketResponse::Ok { ticket } = crate::commands::mls::ds_post_json(state, &body)
        .await
        .map_err(|e| match ds_status(&e) {
            Some(403) => Error::UserDetail(UserError::GroupAdminOnly, "only group admins can move a Discord server".into()),
            Some(503) => Error::User(UserError::DiscordRelayUnreachable),
            _ => e,
        })?;
    Ok(ticket)
}

pub(crate) fn ds_status(e: &Error) -> Option<u16> {
    match e {
        Error::Other(inner) => inner
            .downcast_ref::<crate::commands::mls::ds_client::DsRefused>()
            .map(|r| r.status.as_u16()),
        _ => None,
    }
}

async fn admin_group(state: &Arc<AppState>, user_id: &str, group_id: &str) -> Result<GroupWithChannels> {
    let g = groups::list_user_groups_with_channels(user_id.to_string(), state)
        .await?
        .into_iter()
        .find(|g| g.id == group_id)
        .ok_or(Error::User(UserError::NotGroupMember))?;
    if g.current_user_role != "admin" {
        return Err(Error::UserDetail(UserError::GroupAdminOnly, "only group admins can move a Discord server".into()));
    }
    Ok(g)
}

// --- Wire types for the renderers -----------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveSource {
    pub id: String,
    /// `live` (through the relay) or `file` (the on-device import).
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveBegin {
    pub authorize_url: String,
}

/// A move into a group made for it ([`discord_move_begin_new_group`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveBeginNewGroup {
    pub group_id: String,
    pub authorize_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveServer {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Proposed {
    Merge { pollis_channel_id: String },
    Create,
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreviewChannel {
    pub discord_id: String,
    pub name: String,
    pub slug: String,
    pub category: Option<String>,
    pub private: bool,
    pub proposed: Proposed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MovePreview {
    pub server: MoveServer,
    pub retention_warning: Option<String>,
    pub channels: Vec<PreviewChannel>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MappingAction {
    Merge,
    Create,
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MappingEntry {
    pub discord_id: String,
    pub action: MappingAction,
    #[serde(default)]
    pub pollis_channel_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Count {
    pub done: i64,
    pub total: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Channels {
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct People {
    pub moved: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MoveStatus {
    /// `none`, `linking`, `review`, `copying`, `live` or `finished`.
    pub state: String,
    pub server_name: Option<String>,
    pub server_id: Option<String>,
    pub channels: Channels,
    pub messages: Count,
    pub files: Count,
    pub eta_seconds: Option<i64>,
    pub people: People,
    pub invite_pinned: bool,
    pub lock_channels: Option<bool>,
    /// Why Discord's step failed, while `linking` (#2545): `access_denied`, `not_allowed`,
    /// `server_taken`, `expired`, `busy` or `failed`.
    pub link_error: Option<String>,
}

impl MoveStatus {
    fn none() -> MoveStatus {
        MoveStatus {
            state: "none".into(),
            server_name: None,
            server_id: None,
            channels: Channels { done: 0, total: 0 },
            messages: Count { done: 0, total: None },
            files: Count { done: 0, total: None },
            eta_seconds: None,
            people: People { moved: 0, total: 0 },
            invite_pinned: false,
            lock_channels: None,
            link_error: None,
        }
    }
}

// --- Commands ----------------------------------------------------------------------------

/// Where history can come from: Discord through the relay (only while the relay answers its
/// health check), the others through the on-device file import.
pub async fn move_sources(state: &Arc<AppState>) -> Vec<MoveSource> {
    let mut out = Vec::new();
    if moves_supported(state) && relay_available(state).await {
        out.push(MoveSource { id: "discord".into(), kind: "live".into() });
    }
    for id in ["slack", "telegram", "matrix"] {
        out.push(MoveSource { id: id.into(), kind: "file".into() });
    }
    out
}

/// Whether the relay for this DS is deployed with its Discord application configured.
pub async fn relay_available(state: &Arc<AppState>) -> bool {
    let url = format!("{}/v1/health", relay_base(state));
    let overlay = state.overlay_handle();
    crate::net::overlay::http_client(overlay.as_deref())
        .get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

/// Start (or restart, while still linking) the group's move: the ingest key ring, then the
/// relay's Add to server URL.
pub async fn discord_move_begin(state: &Arc<AppState>, group_id: String) -> Result<MoveBegin> {
    require_supported(state)?;
    let user_id = crate::commands::mls::current_user_id(state).await?;
    begin(state, &group_id, &user_id, false).await
}

/// Start a move into a new group (#2545): the group is made with `provisional_name` and no
/// channels (the move brings Discord's in), and takes the Discord server's name when the
/// server is linked (the DS renames it, with the slug collision rule). If the move cannot
/// start, the group is deleted again.
pub async fn discord_move_begin_new_group(state: &Arc<AppState>, provisional_name: String) -> Result<MoveBeginNewGroup> {
    require_supported(state)?;
    let user_id = crate::commands::mls::current_user_id(state).await?;
    let name = provisional_name.trim().to_string();
    if !pollis_api::profile::is_valid_display_name(&name) {
        return Err(Error::User(UserError::DiscordMoveFailed));
    }
    let group = groups::create_group(name, None, user_id.clone(), Some(false), state).await?;
    match begin(state, &group.id, &user_id, true).await {
        Ok(MoveBegin { authorize_url }) => Ok(MoveBeginNewGroup { group_id: group.id, authorize_url }),
        Err(e) => {
            if let Err(del) = groups::delete_group(group.id.clone(), user_id.clone(), state).await {
                crate::diag!("[discord_move] begin_new_group: removing {} after a failed begin: {del}", group.id);
            }
            Err(e)
        }
    }
}

async fn begin(state: &Arc<AppState>, group_id: &str, user_id: &str, name_from_server: bool) -> Result<MoveBegin> {
    let (group_id, user_id) = (group_id.to_string(), user_id.to_string());
    admin_group(state, &user_id, &group_id).await?;
    if let Some(m) = read_move(state, &group_id, &user_id).await? {
        if m.state != MoveState::Linking {
            return Err(Error::User(UserError::DiscordMoveInProgress));
        }
    }
    keys::ring_caught_up(state, &group_id, &user_id).await?;
    let Some(ring) = keys::ensure_ring(state, &group_id, &user_id, true).await? else {
        // The group's MLS state is not on this device yet.
        return Err(Error::User(UserError::DiscordMoveFailed));
    };
    // The relay learns the key from this device, never from the DS: it pins it with the
    // Discord step this admin's browser is about to complete.
    let key = ring.relay_key(ring.version()).ok_or(Error::User(UserError::DiscordMoveFailed))?;
    let ticket = ticket(state, &group_id, &user_id).await?;
    // `return: "page"` (#2545): Discord's step ends on the relay's own page, opened in any
    // browser; the app learns the outcome from the move's status, not from a redirect.
    let resp = relay_post(
        state,
        "/v1/moves/begin",
        serde_json::json!({
            "group_id": group_id,
            "ticket": ticket,
            "key": key,
            "return": "page",
            "name_from_server": name_from_server,
        }),
    )
    .await?;
    let authorize_url = resp
        .get("authorize_url")
        .and_then(|v| v.as_str())
        .filter(|u| {
            u.starts_with("https://discord.com/oauth2/authorize?")
                // The dev relay's Add Test Server page, never against the prod DS.
                || (!state.config.ds_is_prod() && u.starts_with("https://discord-relay-dev.pollis.com/test-signin/add?"))
                || cfg!(feature = "test-harness")
        })
        .ok_or(Error::User(UserError::DiscordMoveFailed))?
        .to_string();
    Ok(MoveBegin { authorize_url })
}

/// Where Discord's step stands (#2545). The apps call it whenever the group's
/// `discord_move_status` event arrives, when the window or app comes back to the front, and
/// with the query of a `pollis://discord-move?…` link if one arrives (`params` may be empty).
///
/// State `linking`: still waiting on Discord. `review` (or later): linked. Discord's step
/// failed (an `error` param, or the failure the relay recorded): the matching error.
pub async fn discord_move_complete(
    state: &Arc<AppState>,
    group_id: String,
    params: HashMap<String, String>,
) -> Result<MoveStatus> {
    if params.get("group").is_some_and(|g| g != &group_id) {
        return Err(Error::User(UserError::DiscordMoveFailed));
    }
    if let Some(code) = params.get("error").filter(|e| !e.is_empty()) {
        return Err(link_error(code));
    }
    let status = discord_move_status(state, group_id).await?;
    if status.state == "none" {
        return Err(Error::User(UserError::DiscordMoveNotStarted));
    }
    if status.state == "linking" {
        if let Some(code) = status.link_error.as_deref() {
            return Err(link_error(code));
        }
    }
    Ok(status)
}

/// How Discord's Add to server failed, as the relay names it.
fn link_error(code: &str) -> Error {
    Error::User(match code {
        "access_denied" => UserError::DiscordMoveCancelled,
        "not_allowed" => UserError::DiscordMoveNotAllowed,
        "server_taken" => UserError::DiscordMoveServerTaken,
        "busy" => UserError::DiscordRelayUnreachable,
        _ => UserError::DiscordMoveFailed,
    })
}

async fn read_move(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<Option<MoveStatusWire>> {
    let body = pollis_api::ingest::MoveStatusBody { group_id: group_id.to_string(), user_id: Some(user_id.to_string()) };
    let resp: pollis_api::ingest::MoveStatusResponse = crate::commands::mls::ds_post_json(state, &body).await?;
    Ok(resp.status)
}

/// The group's move. Any member may read it.
pub async fn discord_move_status(state: &Arc<AppState>, group_id: String) -> Result<MoveStatus> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    let Some(m) = read_move(state, &group_id, &user_id).await? else {
        return Ok(MoveStatus::none());
    };
    let people = authors::people(state, &group_id, &user_id).await.unwrap_or(People { moved: 0, total: 0 });
    if matches!(m.state, MoveState::Copying | MoveState::Live) {
        refetch_once(state, &group_id);
    }
    Ok(MoveStatus {
        state: m.state.as_str().into(),
        server_name: m.server_name,
        server_id: m.guild_id,
        channels: Channels { done: m.channels_done, total: m.channels_total },
        messages: Count { done: m.messages_done, total: m.messages_total },
        files: Count { done: m.files_done, total: m.files_total },
        eta_seconds: m.eta_seconds,
        people,
        invite_pinned: m.invite_pinned,
        lock_channels: m.lock_channels,
        link_error: m.link_error.map(|e| e.as_str().to_string()),
    })
}

#[derive(Debug, Deserialize)]
struct RelayPreview {
    guild: serde_json::Value,
    channels: serde_json::Value,
}

/// A Discord snowflake's time, unix ms.
fn snowflake_ms(id: &str) -> Option<i64> {
    id.parse::<u64>().ok().map(|v| ((v >> 22) + 1_420_070_400_000) as i64)
}

/// The retention warning: this device removes messages older than its window, measured from
/// each imported message's original time, and the server is older than that.
fn retention_warning(days: i64, server_id: &str, now_ms: i64) -> Option<String> {
    let created = snowflake_ms(server_id)?;
    (days > 0 && created < now_ms - days * 86_400_000).then(|| {
        format!(
            "Messages are kept for {days} days here, counted from when they were first written, so Discord history older than that will not stay."
        )
    })
}

/// The review: each Discord channel the relay can read, matched to the group's channels by
/// slug. A channel private on Discord proposes a new secret channel (#2555): only the people
/// who could view it there read it here, each added as they claim their account.
pub async fn discord_move_preview(state: &Arc<AppState>, group_id: String) -> Result<MovePreview> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    let g = admin_group(state, &user_id, &group_id).await?;
    let ticket = ticket(state, &group_id, &user_id).await?;
    let raw = relay_post(state, "/v1/moves/preview", serde_json::json!({ "group_id": group_id, "ticket": ticket })).await?;
    let preview: RelayPreview = serde_json::from_value(raw).map_err(|_| Error::User(UserError::DiscordMoveFailed))?;
    let export = pollis_import::discord::snapshot::export_from_api(preview.guild, preview.channels)
        .map_err(|e| Error::Other(anyhow::anyhow!("discord structure: {e}")))?;
    let days = with_db(state, crate::db::local::get_message_retention_days).await.unwrap_or(0);
    Ok(build_preview(&export, &g, days, chrono::Utc::now().timestamp_millis()))
}

fn channel_slug_of(c: &groups::Channel) -> String {
    c.slug.clone().unwrap_or_else(|| pollis_api::channel_slug::derive_channel_slug(&c.name))
}

fn build_preview(export: &pollis_import::model::Export, g: &GroupWithChannels, days: i64, now_ms: i64) -> MovePreview {
    use pollis_import::model::ChannelKind;
    // A public Discord channel merges by slug into a public channel only: a secret one would
    // hide its history from the group's other members.
    let by_slug: BTreeMap<String, String> = g
        .channels
        .iter()
        .filter(|c| c.visibility == pollis_api::directory::CHANNEL_PUBLIC)
        .map(|c| (channel_slug_of(c), c.id.clone()))
        .collect();
    // Discord says a channel is private only through its overwrites, which the plan reads.
    let plan = pollis_import::plan::plan(export, &pollis_import::plan::ImportOptions::default());
    let private_of: BTreeMap<&str, bool> = plan.channels.iter().map(|c| (c.source_id.as_str(), c.private)).collect();
    let mut channels: Vec<&pollis_import::model::Channel> = export
        .channels
        .iter()
        // One channel kind (#2557): a voice or stage channel comes across as an ordinary
        // channel, its text chat with it.
        .filter(|c| {
            matches!(
                c.kind,
                ChannelKind::Text | ChannelKind::Announcement | ChannelKind::Voice | ChannelKind::Stage
            )
        })
        .collect();
    // Discord's order: by category, text-like before voice-like within one, then by position.
    channels.sort_by_key(|c| {
        (
            c.category.as_ref().and_then(|k| k.position).unwrap_or(-1),
            matches!(c.kind, ChannelKind::Voice | ChannelKind::Stage),
            c.position.unwrap_or(0),
        )
    });
    MovePreview {
        server: MoveServer { id: export.community.id.clone(), name: export.community.name.clone() },
        retention_warning: retention_warning(days, &export.community.id, now_ms),
        channels: channels
            .into_iter()
            .map(|c| {
                let slug = pollis_api::channel_slug::derive_channel_slug(&c.name);
                let private = c.private || private_of.get(c.id.as_str()).copied().unwrap_or(false);
                let proposed = if private {
                    Proposed::Create
                } else {
                    match by_slug.get(&slug) {
                        Some(id) => Proposed::Merge { pollis_channel_id: id.clone() },
                        None => Proposed::Create,
                    }
                };
                PreviewChannel {
                    discord_id: c.id.clone(),
                    name: c.name.clone(),
                    slug,
                    category: c.category.as_ref().map(|k| k.name.clone()),
                    private,
                    proposed,
                }
            })
            .collect(),
    }
}

/// Create the chosen channels, make the group's Discord invite, give the relay the channel
/// map and start the copy.
pub async fn discord_move_configure(state: &Arc<AppState>, group_id: String, mapping: Vec<MappingEntry>) -> Result<MoveStatus> {
    Ok(configure_inner(state, group_id, mapping).await?.0)
}

/// [`discord_move_configure`], also answering the token of the group's Discord invite.
pub(crate) async fn configure_inner(
    state: &Arc<AppState>,
    group_id: String,
    mapping: Vec<MappingEntry>,
) -> Result<(MoveStatus, String)> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    let g = admin_group(state, &user_id, &group_id).await?;
    match read_move(state, &group_id, &user_id).await? {
        Some(m) if m.state == MoveState::Review => {}
        Some(_) => return Err(Error::User(UserError::DiscordMoveInProgress)),
        None => return Err(Error::User(UserError::DiscordMoveNotStarted)),
    }
    let ticket_now = ticket(state, &group_id, &user_id).await?;
    // The structure again, from the relay: a choice is trusted no further than its ids.
    let raw = relay_post(state, "/v1/moves/preview", serde_json::json!({ "group_id": group_id, "ticket": ticket_now })).await?;
    let preview: RelayPreview = serde_json::from_value(raw).map_err(|_| Error::User(UserError::DiscordMoveFailed))?;
    // The server's roles, for the group's roles (#294).
    let roles: Vec<groups::DiscordRole> = preview
        .guild
        .get("roles")
        .cloned()
        .and_then(|r| serde_json::from_value(r).ok())
        .unwrap_or_default();
    let export = pollis_import::discord::snapshot::export_from_api(preview.guild, preview.channels)
        .map_err(|e| Error::Other(anyhow::anyhow!("discord structure: {e}")))?;
    let planned = build_preview(&export, &g, 0, 0);
    let by_id: BTreeMap<&str, &PreviewChannel> = planned.channels.iter().map(|c| (c.discord_id.as_str(), c)).collect();

    let mut taken: Vec<String> = g.channels.iter().map(channel_slug_of).collect();
    let mut category_ids: BTreeMap<String, String> =
        g.categories.iter().map(|k| (k.name.to_lowercase(), k.id.clone())).collect();
    let mut mapped: Vec<serde_json::Value> = Vec::new();
    for entry in &mapping {
        let Some(c) = by_id.get(entry.discord_id.as_str()) else {
            continue;
        };
        // A channel private on Discord: its secret channel's own ingest key (#2555).
        let mut channel_key: Option<serde_json::Value> = None;
        let pollis_channel_id = match entry.action {
            MappingAction::Skip => continue,
            MappingAction::Merge => {
                let id = entry.pollis_channel_id.clone().ok_or(Error::User(UserError::DiscordMoveFailed))?;
                if !g.channels.iter().any(|ch| ch.id == id) {
                    return Err(Error::User(UserError::ChannelGone));
                }
                // Private on Discord comes across as a new secret channel only: never into one the
                // whole group reads, nor into an existing secret channel, which a claim must not
                // open to the people who could view the Discord one (#2555).
                if c.private {
                    return Err(Error::User(UserError::DiscordMoveFailed));
                }
                id
            }
            MappingAction::Create => {
                // Never a name that collides: the next free slug.
                let name = pollis_api::channel_slug::unique_channel_slug(&c.slug, |s| taken.iter().any(|t| t == s));
                let category_id = match &c.category {
                    None => None,
                    Some(cat) => match category_ids.get(&cat.to_lowercase()) {
                        Some(id) => Some(id.clone()),
                        None => {
                            let created =
                                groups::create_channel_category(group_id.clone(), cat.clone(), user_id.clone(), state).await?;
                            category_ids.insert(cat.to_lowercase(), created.id.clone());
                            Some(created.id)
                        }
                    },
                };
                // Private on Discord: a secret channel (#2555). The admin moving it starts it; the
                // people who could view it on Discord join as each claims their account.
                let visibility = c.private.then(|| pollis_api::directory::CHANNEL_SECRET.to_string());
                let created = groups::create_channel_for(
                    group_id.clone(),
                    name.clone(),
                    None,
                    user_id.clone(),
                    category_id,
                    visibility,
                    None,
                    None,
                    c.private,
                    state,
                )
                .await?;
                taken.push(created.slug.clone().unwrap_or(name));
                if c.private {
                    channel_key = Some(register_channel_key(state, &group_id, &created.id, &user_id).await?);
                }
                created.id
            }
        };
        let mut entry = serde_json::json!({ "discord_id": c.discord_id, "pollis_channel_id": pollis_channel_id, "name": c.name });
        if let Some(key) = channel_key {
            entry["key"] = key;
        }
        mapped.push(entry);
    }
    if mapped.is_empty() {
        return Err(Error::User(UserError::DiscordMoveFailed));
    }

    // The invite the bot pins: admits only through Connect Discord.
    let link = groups::create_group_invite_link_gated(group_id.clone(), user_id.clone(), state).await?;
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::ingest::MoveInviteBody {
            group_id: group_id.clone(),
            invite_link_id: link.id.clone(),
            actor_id: Some(user_id.clone()),
        },
    )
    .await?;

    // The server's custom emoji become the group's; the relay writes them into the moved text.
    let moved_emoji = emoji::bring(state, &group_id, &user_id, emoji::server_emoji(&export)).await;

    // The server's roles become the group's roles (#294), before anyone can claim: each claim's
    // proof then puts its holder in the roles made from the Discord roles they hold.
    groups::seed_from_discord_roles(state, &group_id, &user_id, &export.community.id, roles).await;

    let ticket_now = ticket(state, &group_id, &user_id).await?;
    relay_post(
        state,
        "/v1/moves/configure",
        serde_json::json!({
            "group_id": group_id,
            "ticket": ticket_now,
            "channels": mapped,
            "invite_url": link.url,
            "group_name": g.name,
            "emoji": moved_emoji.iter().map(emoji::Mapped::to_json).collect::<Vec<_>>(),
        }),
    )
    .await?;
    Ok((discord_move_status(state, group_id).await?, link.token))
}

/// Derive a new secret channel's own ingest key from its file key ring (#2555), register its
/// public half with the DS (once) and answer what the relay pins: `{key_id, public_key}`.
async fn register_channel_key(
    state: &Arc<AppState>,
    group_id: &str,
    channel_id: &str,
    user_id: &str,
) -> Result<serde_json::Value> {
    let (version, file_key) = crate::commands::file_keys::upload_key(state, channel_id, user_id).await?;
    let secret = channel_key::secret(&file_key[..], channel_id, version);
    let public = crate::util::b64(&channel_key::public(&secret)?);
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::ingest::RegisterChannelKeyBody {
            group_id: group_id.to_string(),
            channel_id: channel_id.to_string(),
            key_id: version,
            public_key: public.clone(),
            actor_id: Some(user_id.to_string()),
        },
    )
    .await?;
    Ok(serde_json::json!({ "key_id": version, "public_key": public }))
}

async fn simple_action(state: &Arc<AppState>, group_id: &str, path: &str, extra: serde_json::Value) -> Result<String> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    admin_group(state, &user_id, group_id).await?;
    let ticket = ticket(state, group_id, &user_id).await?;
    let mut body = serde_json::json!({ "group_id": group_id, "ticket": ticket });
    if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    relay_post(state, path, body).await?;
    Ok(user_id)
}

/// Ask the relay to bring in the files this move named as missing (#2545). It re-reads the
/// copied channels and adds what it brings to each message; it does nothing when no file has
/// been missed since the last time. `true`: a re-fetch is running.
pub async fn discord_move_refetch_files(state: &Arc<AppState>, group_id: String) -> Result<bool> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    admin_group(state, &user_id, &group_id).await?;
    let ticket = ticket(state, &group_id, &user_id).await?;
    let resp = relay_post(state, "/v1/moves/refetch", serde_json::json!({ "group_id": group_id, "ticket": ticket })).await?;
    // Counts only (brought, too_large, download_4xx, …): what became of the move's files.
    if let Some(outcomes) = resp.get("file_outcomes") {
        crate::diag!("[discord_move] a move's files: {outcomes}");
    }
    Ok(resp.get("running").and_then(|v| v.as_bool()).unwrap_or(false))
}

/// Once per run of the app and group, an admin's device asks for a re-fetch when it reads a
/// copying or live move: a move from before #2545 brought no files, and this brings them in
/// without anyone starting over. In the background; a member's device is refused quietly.
fn refetch_once(state: &Arc<AppState>, group_id: &str) {
    static ASKED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::LazyLock::new(Default::default);
    if !ASKED.lock().unwrap_or_else(|p| p.into_inner()).insert(group_id.to_string()) {
        return;
    }
    let (state, group_id) = (state.clone(), group_id.to_string());
    tokio::spawn(async move {
        let user_id = match crate::commands::mls::current_user_id(&state).await {
            Ok(u) => u,
            Err(_) => return,
        };
        if !matches!(groups::authz::group_role(&state, &group_id, &user_id).await, Ok(Some(r)) if r.is_admin()) {
            return;
        }
        if let Err(e) = discord_move_refetch_files(&state, group_id.clone()).await {
            // Asked once per run either way: a failing ask is not repeated on every read.
            crate::diag!("[discord_move] a re-fetch was not asked for: {e}");
        }
    });
}

/// The bot posts a reminder with the invite in each mapped channel (at most once an hour).
pub async fn discord_move_remind(state: &Arc<AppState>, group_id: String) -> Result<()> {
    // How many have moved is known only inside the group (claims are end-to-end encrypted),
    // so the admin's device says it; the relay only prints it.
    let user_id = crate::commands::mls::current_user_id(state).await?;
    let people = authors::people(state, &group_id, &user_id).await.unwrap_or(People { moved: 0, total: 0 });
    simple_action(state, &group_id, "/v1/moves/remind", serde_json::json!({ "moved": people.moved, "total": people.total }))
        .await?;
    Ok(())
}

/// Delete the history the move copied into Pollis, on the DS and on this device, and send the bot
/// away. Nothing on Discord is deleted.
/// Every other member's device follows the DS's reset counter.
pub async fn discord_move_undo(state: &Arc<AppState>, group_id: String) -> Result<MoveStatus> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    admin_group(state, &user_id, &group_id).await?;
    match read_move(state, &group_id, &user_id).await? {
        Some(m) if m.state == MoveState::Finished => return Err(Error::User(UserError::DiscordMoveInProgress)),
        Some(_) => {
            // The relay stops first, so nothing lands after the DS forgets the move. Asked up
            // to three times; if it still cannot be reached, the DS undo below revokes its
            // writer, and the relay stops itself (and the bot leaves) at its next write.
            let mut last = None;
            for attempt in 0..3u64 {
                let ticket = ticket(state, &group_id, &user_id).await?;
                match relay_post(state, "/v1/moves/undo", serde_json::json!({ "group_id": group_id, "ticket": ticket })).await {
                    Ok(_) | Err(Error::User(UserError::DiscordMoveNotStarted)) => {
                        last = None;
                        break;
                    }
                    Err(e) => last = Some(e),
                }
                tokio::time::sleep(std::time::Duration::from_millis(500 * (attempt + 1))).await;
            }
            if let Some(e) = last {
                crate::diag!("[discord_move] relay undo for {group_id} did not answer; its writer is revoked next: {e}");
            }
        }
        None => {}
    }
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::ingest::MoveUndoBody { group_id: group_id.clone(), actor_id: Some(user_id.clone()) },
    )
    .await?;
    ingest::purge_local(state, &group_id).await?;
    if let Err(e) = crate::commands::livekit::publish_new_message_to_room(state, &group_id, None, None).await {
        crate::diag!("[discord_move] wake {group_id}: {e}");
    }
    discord_move_status(state, group_id).await
}

/// Stop forwarding; optionally lock the Discord channels; the bot leaves. History stays.
pub async fn discord_move_finish(state: &Arc<AppState>, group_id: String, lock_channels: bool) -> Result<MoveStatus> {
    simple_action(state, &group_id, "/v1/moves/finish", serde_json::json!({ "lock_channels": lock_channels })).await?;
    discord_move_status(state, group_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_retention_warning_counts_from_the_servers_age() {
        // A server made 2016-01-01; now 2026-12-12.
        let id = (((1_451_606_400_000i64 - 1_420_070_400_000) as u64) << 22).to_string();
        let now = 1_797_000_000_000;
        assert!(retention_warning(365, &id, now).is_some());
        assert!(retention_warning(0, &id, now).is_none(), "Forever keeps everything");
        assert!(retention_warning(10_000, &id, now).is_none());
    }

    fn discord_channel(id: &str, name: &str, kind: pollis_import::model::ChannelKind, position: i64) -> pollis_import::model::Channel {
        pollis_import::model::Channel {
            id: id.into(),
            name: name.into(),
            kind,
            topic: None,
            category: None,
            parent_id: None,
            position: Some(position),
            overwrites: Vec::new(),
            private: false,
            archived: false,
            members: Vec::new(),
            messages: Vec::new(),
            file: None,
        }
    }

    /// #2557: one channel kind. A Discord voice or stage channel comes across as an ordinary
    /// channel (its text chat with it), after the text channels as Discord draws them, and one
    /// whose name a Pollis channel has, a former voice channel included, merges into it.
    #[test]
    fn voice_and_stage_channels_move_as_ordinary_channels() {
        use pollis_import::model::ChannelKind;
        let export = pollis_import::model::Export {
            source: pollis_import::model::Source::DiscordApi,
            community: pollis_import::model::Community { id: "1".into(), name: "Den".into(), icon: None },
            channels: vec![
                discord_channel("v1", "lounge", ChannelKind::Voice, 0),
                discord_channel("t1", "general", ChannelKind::Text, 1),
                discord_channel("s1", "stage", ChannelKind::Stage, 2),
                discord_channel("f1", "forum", ChannelKind::Forum, 3),
            ],
            categories: Vec::new(),
            people: Default::default(),
            emoji: Default::default(),
            roles: Vec::new(),
            owner_id: None,
            user_groups: Vec::new(),
            has_snapshot: true,
            warnings: Vec::new(),
        };
        let lounge = groups::Channel {
            id: "p-lounge".into(),
            group_id: "g".into(),
            name: "lounge".into(),
            description: None,
            slug: Some("lounge".into()),
            category_id: None,
            visibility: "public".into(),
        };
        let g = GroupWithChannels {
            id: "g".into(),
            name: "Den".into(),
            description: None,
            owner_id: "me".into(),
            created_at: "t".into(),
            current_user_role: "admin".into(),
            channels: vec![lounge],
            categories: Vec::new(),
            hidden_secret_channels: Vec::new(),
        };
        let preview = build_preview(&export, &g, 0, 0);
        let got: Vec<(&str, &Proposed)> = preview.channels.iter().map(|c| (c.discord_id.as_str(), &c.proposed)).collect();
        assert_eq!(
            got,
            vec![
                ("t1", &Proposed::Create),
                ("v1", &Proposed::Merge { pollis_channel_id: "p-lounge".into() }),
                ("s1", &Proposed::Create),
            ],
            "text first, then voice-like, each an ordinary channel; a forum has no chat to move"
        );
    }

    #[test]
    fn relay_codes_become_the_moves_errors() {
        assert!(matches!(relay_error("server_taken", 409), Error::User(UserError::DiscordMoveServerTaken)));
        assert!(matches!(relay_error("remind_too_soon", 429), Error::User(UserError::DiscordMoveRemindTooSoon)));
        assert!(matches!(relay_error("", 502), Error::User(UserError::DiscordRelayUnreachable)));
    }
}

#[cfg(test)]
mod supported_tests {
    use super::*;

    #[test]
    fn only_pollis_s_own_servers_move_from_discord() {
        assert!(supported_ds(None));
        assert!(supported_ds(Some("https://api.pollis.com")));
        assert!(supported_ds(Some("https://api-dev.pollis.com/")));
        assert!(supported_ds(Some("http://127.0.0.1:8787")));
        assert!(!supported_ds(Some("https://pollis.example.org")));
        assert!(!supported_ds(Some("https://api.pollis.com.example.org")));
        assert!(!supported_ds(Some("not a url")));
    }
}
