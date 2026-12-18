//! Authorized-secrets broker (#393).
//!
//! Mints LiveKit tokens and presigns R2 URLs server-side, so those secrets never ship in the client.
//!
//! Both reuse device-signature auth; identity comes from the verified signer, never the body.
//!
//! ## Why R2 presign needs no per-object READ authz (but delete is gated)
//!
//! Media is sealed under keys the DS never holds (#1382), so a presign only exposes ciphertext.
//!
//! Writes to shared objects are gated: an attachment (`media/`) is never deleted
//! or overwritten through a presign, since the DS deletes attachments itself once
//! every message referring to them is deleted (#1881); an emoji only while no
//! group references it (#848).

use crate::error::Refusal;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use libsql::Connection;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AuthRejection};
use crate::writes::{bad_request, gate_and_parse, is_member, ok_response, Authed, RawRequest};
use crate::AppState;

// Request bodies live in `pollis-api`, shared with pollis-core.
pub use pollis_api::broker::*;

/// Secrets the broker needs, read from DS env in [`BrokerConfig::from_env`]. All
/// `Option`: a missing secret makes its endpoint answer 503 rather than fail startup.
#[derive(Clone, Default)]
pub struct BrokerConfig {
    /// LiveKit API key — the JWT `iss` claim (env `LIVEKIT_API_KEY`).
    pub livekit_api_key: Option<String>,
    /// LiveKit API secret — the HS256 signing key (env `LIVEKIT_API_SECRET`).
    /// NEVER logged. The LiveKit server holds it too, so it keys no pseudonym once
    /// `pseudonym_key` is set (#2311).
    pub livekit_api_secret: Option<String>,
    /// DS-only key for the LiveKit room and participant pseudonyms (env
    /// `POLLIS_PSEUDONYM_KEY`, #2311). Never sent to the LiveKit host. Unset → the
    /// legacy keying from `livekit_api_secret`. NEVER logged.
    pub pseudonym_key: Option<String>,
    /// The retired `POLLIS_PSEUDONYM_KEY` during a rotation of it (env
    /// `POLLIS_PSEUDONYM_KEY_PREVIOUS`). Unset → the previous keying is the legacy one.
    pub pseudonym_key_previous: Option<String>,
    /// End of the key-switch overlap, unix seconds (env `POLLIS_PSEUDONYM_OVERLAP_UNTIL`).
    /// Unset → open: the previous keying is addressed until this is set.
    pub pseudonym_overlap_until: Option<u64>,
    /// LiveKit ws URL handed back to the client (env `LIVEKIT_URL`).
    pub livekit_url: Option<String>,
    /// Optional base URL for the DS's own server-side LiveKit calls (Twirp
    /// `RoomService`, the health check, the probe), e.g. a Cloudflare Tunnel
    /// hostname (env `LIVEKIT_API_URL`). Unset → derived from `livekit_url`.
    /// Never handed to clients. See [`BrokerConfig::livekit_api_base`] (#1751).
    pub livekit_api_url: Option<String>,
    /// R2 S3 endpoint, e.g. `https://<acct>.r2.cloudflarestorage.com` (a trailing
    /// `/<bucket>` path segment is fine — the presigner uses only the host). Read
    /// from `R2_ENDPOINT`, falling back to the established `R2_S3_ENDPOINT`.
    pub r2_endpoint: Option<String>,
    /// R2 region — SigV4 scope; defaults to `auto` (env `R2_REGION`).
    pub r2_region: String,
    /// R2 bucket name (env `R2_BUCKET`).
    pub r2_bucket: Option<String>,
    /// R2 access key id (env `R2_ACCESS_KEY_ID`).
    pub r2_access_key_id: Option<String>,
    /// R2 secret access key — SigV4 signing secret. Read from
    /// `R2_SECRET_ACCESS_KEY`, falling back to the established `R2_SECRET_KEY`.
    /// NEVER logged.
    pub r2_secret_access_key: Option<String>,
}

impl BrokerConfig {
    /// Read every broker secret from the DS environment. Empty strings are
    /// treated as unset. `R2_REGION` defaults to `auto` (Cloudflare R2's region).
    pub fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
        Self {
            livekit_api_key: var("LIVEKIT_API_KEY"),
            livekit_api_secret: var("LIVEKIT_API_SECRET"),
            livekit_url: var("LIVEKIT_URL"),
            livekit_api_url: var("LIVEKIT_API_URL"),
            pseudonym_key: var("POLLIS_PSEUDONYM_KEY"),
            pseudonym_key_previous: var("POLLIS_PSEUDONYM_KEY_PREVIOUS"),
            pseudonym_overlap_until: var("POLLIS_PSEUDONYM_OVERLAP_UNTIL").and_then(|v| {
                let parsed = v.trim().parse::<u64>().ok();
                if parsed.is_none() {
                    tracing::warn!(
                        "POLLIS_PSEUDONYM_OVERLAP_UNTIL is not unix seconds; the overlap stays open"
                    );
                }
                parsed
            }),
            // Also accept the established client env names, reusing the same Doppler secrets.
            r2_endpoint: var("R2_ENDPOINT").or_else(|| var("R2_S3_ENDPOINT")),
            r2_region: var("R2_REGION").unwrap_or_else(|| "auto".to_string()),
            r2_bucket: var("R2_BUCKET"),
            r2_access_key_id: var("R2_ACCESS_KEY_ID"),
            r2_secret_access_key: var("R2_SECRET_ACCESS_KEY").or_else(|| var("R2_SECRET_KEY")),
        }
    }

    /// All three LiveKit fields present → the token endpoint can sign.
    pub(crate) fn livekit_ready(&self) -> Option<(&str, &str, &str)> {
        Some((
            self.livekit_api_key.as_deref()?,
            self.livekit_api_secret.as_deref()?,
            self.livekit_url.as_deref()?,
        ))
    }

    /// The LiveKit pseudonym keys in force (#2311); `None` exactly when
    /// [`Self::livekit_ready`] is. Falls back to the legacy keying from
    /// `LIVEKIT_API_SECRET` whenever `POLLIS_PSEUDONYM_KEY` is unset or unusable.
    pub fn pseudonyms(&self) -> Option<crate::pseudonym_key::PseudonymKeys> {
        let (_, api_secret, _) = self.livekit_ready()?;
        Some(crate::pseudonym_key::PseudonymKeys::resolve(
            api_secret,
            self.pseudonym_key.as_deref(),
            self.pseudonym_key_previous.as_deref(),
            self.pseudonym_overlap_until,
        ))
    }

    /// The base URL the DS's own server-side LiveKit calls go to, and which env
    /// var it came from. `None` exactly when [`Self::livekit_ready`] is `None`:
    /// `LIVEKIT_API_URL` alone never makes LiveKit "configured".
    pub(crate) fn livekit_api_base(&self) -> Option<(String, ApiBaseSource)> {
        let (_, _, url) = self.livekit_ready()?;
        Some(select_api_base(url, self.livekit_api_url.as_deref()))
    }

    /// All R2 fields present → the presign endpoint can sign.
    pub fn r2_ready(&self) -> Option<(&str, &str, &str, &str)> {
        Some((
            self.r2_endpoint.as_deref()?,
            self.r2_bucket.as_deref()?,
            self.r2_access_key_id.as_deref()?,
            self.r2_secret_access_key.as_deref()?,
        ))
    }
}

/// Resolve the user the broker acts as.
///
///   - auth ON  → the verified signer; any client-supplied identity is ignored
///     (the whole point — a signed request can only act as itself).
///   - auth OFF → the body's `user_id` (no signed identity on the no-auth path).
///     Missing/empty → 400. Mirrors [`crate::writes`]' resolvers.
// The `Err` is the axum `Response` handed straight back to the client; boxing it
// would only move those bytes to the heap on a path taken once per rejected
// request.
#[allow(clippy::result_large_err)]
fn resolve_user(authed: &Authed, body_user_id: Option<&str>) -> Result<String, Response> {
    match authed {
        Some(u) => Ok(u.clone()),
        None => match body_user_id {
            Some(b) if !b.is_empty() => Ok(b.to_string()),
            _ => Err(bad_request("user_id required when auth is disabled")),
        },
    }
}

fn not_configured(what: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(Refusal::UnavailableBecause(format!("{what} broker not configured")).body()),
    )
        .into_response()
}

/// LiveKit JWT claims; the shape is frozen by the LiveKit SFU.
#[derive(Serialize)]
struct LiveKitClaims {
    iss: String,
    sub: String,
    iat: u64,
    nbf: u64,
    exp: u64,
    name: String,
    video: VideoGrants,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VideoGrants {
    room: String,
    room_join: bool,
    can_publish: bool,
    can_subscribe: bool,
    can_publish_data: bool,
    /// #2110: a session sets its own `active` attribute (away), which LiveKit allows only with
    /// this grant. It also covers the session's own name and metadata, which Pollis leaves empty.
    /// Left out when false, so a view token is byte for byte what it was before.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    can_update_own_metadata: bool,
}

/// POST /v1/livekit/token — mint a LiveKit access token for the authenticated
/// user. Identity is derived SERVER-SIDE from the verified signer (a client
/// cannot mint a token as someone else). Authorizes the room: the user's own
/// inbox room (`inbox-<user_id>`) is always allowed; any other room requires
/// current membership.
///
/// #836: the identity is an opaque per-room pseudonym and the JWT carries no display name.
pub async fn livekit_token(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LivekitTokenBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    if parsed.room.trim().is_empty() {
        return Ok(bad_request("room required"));
    }

    // A clear 503 when the broker isn't configured.
    let (api_key, api_secret, url) = match state.broker.livekit_ready() {
        Some(t) => t,
        None => return Ok(not_configured("livekit")),
    };

    let user_id = match resolve_user(&authed, parsed.user_id.as_deref()) {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    if !authorize_room(&state, &authed, &parsed.room, &user_id).await? {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    // #2555: a secret channel's room (and its call) only for a device that can show it.
    if authed.is_some() {
        let conn = state.db.conn().await?;
        let device = req.headers.get("x-pollis-device").and_then(|v| v.to_str().ok()).unwrap_or("");
        if crate::directory::is_secret_channel(&conn, &parsed.room).await?
            && !crate::secret_channels::device_capable(&conn, &user_id, device).await?
        {
            return Ok(AuthRejection::Forbidden.into_response());
        }
    }
    // #2387: a bot listens for wake-ups in its group's room and its own inbox, and nothing else:
    // no call or voice room, and no audio or video, whatever its runtime asks for.
    let Some(bot_group) = bot_room_check(&state, &authed, &parsed.room, &user_id).await? else {
        return Ok(AuthRejection::Forbidden.into_response());
    };

    // Signed path: the header the signature was verified against; no-auth: the body.
    let device_id = if authed.is_some() {
        req.headers
            .get("x-pollis-device")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    } else {
        parsed.device_id.clone().unwrap_or_default()
    };
    // `view` = screenshare-receive (no data channel); the kind also picks the identity prefix.
    let kind = crate::participant_id::ParticipantKind::from_wire(parsed.kind.as_deref());
    let can_publish_data = kind != crate::participant_id::ParticipantKind::View;

    // #2311: minted under the CURRENT key only; the previous one is only ever addressed.
    let Some(keys) = state.broker.pseudonyms() else {
        return Ok(not_configured("livekit"));
    };
    let key = keys.current();

    // #836: identity encrypted under a key scoped to the LOGICAL room; `device_id` keeps devices distinct (#140).
    let identity = crate::participant_id::participant_pseudonym(
        key,
        &parsed.room,
        &user_id,
        &device_id,
        kind,
    );

    // #828: authz used the LOGICAL room; LiveKit sees only the pseudonym, and the client never holds the mapping.
    let wire_room = crate::room_id::room_pseudonym(key, &parsed.room);

    let token = sign_livekit_token_with(
        api_key,
        api_secret,
        &wire_room,
        &identity,
        TokenGrants {
            // A bot's token: see `bot_policy::BOT_VOICE_VIDEO`.
            can_publish_media: bot_group.is_none() || crate::bot_policy::BOT_VOICE_VIDEO,
            can_publish_data,
        },
        crate::util::now_unix(),
    )?;

    Ok(ok_response::<LivekitTokenBody>(LivekitTokenResponse { token, url: url.to_string() }))
}

/// Look up usernames for a batch of resolved user ids, in one query.
async fn lookup_usernames(
    conn: &Connection,
    user_ids: &[String],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    let mut out = std::collections::HashMap::new();
    if user_ids.is_empty() {
        return Ok(out);
    }
    let placeholders = std::iter::repeat_n("?", user_ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("SELECT id, username FROM users WHERE id IN ({placeholders})");
    let params: Vec<libsql::Value> = user_ids
        .iter()
        .map(|id| libsql::Value::Text(id.clone()))
        .collect();
    let mut rows = conn.query(&sql, params).await?;
    while let Some(row) = rows.next().await? {
        if let (Ok(id), Ok(name)) = (row.get::<String>(0), row.get::<String>(1)) {
            out.insert(id, name);
        }
    }
    Ok(out)
}

/// Authorize `user_id` to act on `room`, with the rule shared by every LiveKit
/// broker endpoint: your own inbox is always yours; a `call-<ulid>` room is an
/// unguessable capability handed out through an inbox and has no membership row;
/// anything else needs current membership. Only enforced on the signed path,
/// mirroring the other handlers.
/// For a signed request: `Some(Some(group))` when the signer is a bot that may
/// be in `room` (`bot_may_join_room`), `Some(None)` when it is not a bot, and
/// `None` when it is a bot and `room` is not one of its rooms.
async fn bot_room_check(
    state: &AppState,
    authed: &Authed,
    room: &str,
    user_id: &str,
) -> Result<Option<Option<String>>, AppError> {
    if authed.is_none() {
        return Ok(Some(None));
    }
    let group = crate::bots::bot_group(&*state.db.conn().await?, user_id).await?;
    Ok(match group {
        Some(g) if !bot_may_join_room(room, &g, user_id) => None,
        other => Some(other),
    })
}

async fn authorize_room(
    state: &AppState,
    authed: &Authed,
    room: &str,
    user_id: &str,
) -> Result<bool, AppError> {
    if authed.is_none() {
        return Ok(true);
    }
    if room == format!("inbox-{user_id}") || room.starts_with("call-") {
        return Ok(true);
    }
    let conn = state.db.conn().await?;
    if !is_member(&conn, room, user_id).await? {
        return Ok(false);
    }
    // A block only resets `accepted_at`, so refuse the token or the eviction undoes itself on reconnect.
    Ok(!dm_peer_blocked(&conn, room, user_id).await?)
}

/// True when another member of the DM `room` has blocked `user_id`.
///
/// `false` for non-DM rooms.
async fn dm_peer_blocked(
    conn: &Connection,
    room: &str,
    user_id: &str,
) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM dm_channel_member peer \
               JOIN user_block b \
                 ON b.blocker_id = peer.user_id AND b.blocked_id = ?2 \
              WHERE peer.dm_channel_id = ?1 AND peer.user_id <> ?2 \
              LIMIT 1",
            libsql::params![room.to_string(), user_id.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// Sign an HS256 LiveKit JWT. `can_publish_data` is `false` for the `view`
/// variant. `now` is injected so the claim times are testable. Pure (no I/O) so
/// it's directly unit-testable.
///
/// No display-name parameter, deliberately (#836): the SFU must not read the account.
pub fn sign_livekit_token(
    api_key: &str,
    api_secret: &str,
    room: &str,
    identity: &str,
    can_publish_data: bool,
    now: u64,
) -> anyhow::Result<String> {
    sign_livekit_token_with(
        api_key,
        api_secret,
        room,
        identity,
        TokenGrants {
            can_publish_media: true,
            can_publish_data,
        },
        now,
    )
}

/// What a LiveKit token lets its holder publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenGrants {
    /// Audio and video tracks. Never for a bot (`bot_policy::BOT_VOICE_VIDEO`).
    pub can_publish_media: bool,
    pub can_publish_data: bool,
}

/// The rooms a bot may join (#2387): its group's room and its own inbox.
pub fn bot_may_join_room(room: &str, bot_group_id: &str, bot_user_id: &str) -> bool {
    room == bot_group_id || room == format!("inbox-{bot_user_id}")
}

/// What a bot may publish through the DS (#2387): a content-free wake-up about
/// a message, to its own group's room. Never a mention, call or membership
/// ping, and never to anyone's inbox.
pub fn bot_may_send_data(target: &SendTarget, kind: ClientPayloadKind, bot_group_id: &str) -> bool {
    matches!(target, SendTarget::Conversation(room) if room == bot_group_id)
        && matches!(
            kind,
            ClientPayloadKind::NewMessage | ClientPayloadKind::EditedMessage | ClientPayloadKind::DeletedMessage
        )
}

/// [`sign_livekit_token`] with explicit publish grants.
pub fn sign_livekit_token_with(
    api_key: &str,
    api_secret: &str,
    room: &str,
    identity: &str,
    grants: TokenGrants,
    now: u64,
) -> anyhow::Result<String> {
    let can_publish_data = grants.can_publish_data;
    let claims = LiveKitClaims {
        iss: api_key.to_string(),
        sub: identity.to_string(),
        iat: now,
        nbf: now,
        exp: now + LIVEKIT_TOKEN_TTL_SECS,
        name: String::new(),
        video: VideoGrants {
            room: room.to_string(),
            room_join: true,
            can_publish: grants.can_publish_media,
            can_subscribe: true,
            can_publish_data,
            // A view session (screenshare receive) is not a presence session.
            can_update_own_metadata: can_publish_data,
        },
    };
    encode_hs256_jwt(&claims, api_secret)
}

/// The fixed JOSE header of every JWT the DS mints, byte for byte what
/// `jsonwebtoken` emitted before #1845 (`typ` first), so tokens are unchanged.
const JWT_HS256_HEADER: &[u8] = br#"{"typ":"JWT","alg":"HS256"}"#;

/// Compact-serialise `claims` as an HS256 JWT (RFC 7519): base64url (no pad) of
/// the header and the compact JSON claims, joined by `.`, then the base64url
/// HMAC-SHA256 of that signing input. The DS only ever signs HS256 and never
/// verifies, so this replaces `jsonwebtoken`, whose crypto backend links RSA
/// and NIST-curve code the DS never calls (#1845).
fn encode_hs256_jwt<T: Serialize>(claims: &T, secret: &str) -> anyhow::Result<String> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine as _;
    let header = URL_SAFE_NO_PAD.encode(JWT_HS256_HEADER);
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
    let signing_input = format!("{header}.{payload}");
    let mac = hmac_sha256(secret.as_bytes(), signing_input.as_bytes());
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(mac)))
}

// LiveKit RoomService (Twirp) calls need a short-lived admin JWT, signed here so the secret stays server-side.

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminGrants {
    room_admin: bool,
    room_list: bool,
    room: String,
}

#[derive(Serialize)]
struct AdminClaims {
    iss: String,
    sub: String,
    iat: u64,
    nbf: u64,
    exp: u64,
    video: AdminGrants,
}

/// Sign a short-lived (`+300s`) HS256 admin JWT scoped to `room`, granting the
/// `RoomService` calls. `now` injected for testability. Pure.
pub fn sign_livekit_admin_token(
    api_key: &str,
    api_secret: &str,
    room: &str,
    now: u64,
) -> anyhow::Result<String> {
    let claims = AdminClaims {
        iss: api_key.to_string(),
        sub: "pollis-ds".to_string(),
        iat: now,
        nbf: now,
        exp: now + 300,
        video: AdminGrants {
            room_admin: true,
            room_list: true,
            room: room.to_string(),
        },
    };
    encode_hs256_jwt(&claims, api_secret)
}

/// Which env var the DS's server-side LiveKit base came from (#1751).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiBaseSource {
    /// `LIVEKIT_API_URL`: a server-only route to the box (e.g. a tunnel),
    /// because the container's egress to the client-facing host is dropped.
    ApiUrl,
    /// Derived from the client-facing `LIVEKIT_URL` (the default).
    ClientUrl,
}

impl ApiBaseSource {
    pub const fn name(self) -> &'static str {
        match self {
            ApiBaseSource::ApiUrl => "LIVEKIT_API_URL",
            ApiBaseSource::ClientUrl => "LIVEKIT_URL",
        }
    }
}

/// `LIVEKIT_API_URL` when set (non-blank), else [`twirp_base`] of `LIVEKIT_URL`.
/// Either way the scheme is normalised (`wss`→`https`) and a trailing `/` is
/// dropped, so callers can append `/twirp/...` directly.
pub(crate) fn select_api_base(livekit_url: &str, api_url: Option<&str>) -> (String, ApiBaseSource) {
    let (raw, source) = match api_url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => (u, ApiBaseSource::ApiUrl),
        None => (livekit_url, ApiBaseSource::ClientUrl),
    };
    (twirp_base(raw).trim_end_matches('/').to_string(), source)
}

/// The Twirp server API is a separate HTTPS endpoint from the `wss://` SDK URL.
/// Translate one to the other (`wss`→`https`, `ws`→`http`).
pub(crate) fn twirp_base(livekit_url: &str) -> String {
    if let Some(rest) = livekit_url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = livekit_url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        livekit_url.to_string()
    }
}

fn bad_gateway(what: impl std::fmt::Display) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        Json(Refusal::Upstream { timeout: false, error: what.to_string() }.body()),
    )
        .into_response()
}

/// Map a failed LiveKit call to a response (#913).
///
/// A timeout is 504 (a retry may help); any other upstream failure is 502.
/// `livekit::twirp` has already logged it.
fn upstream_error(e: &crate::livekit::TwirpFailure) -> Response {
    if e.is_timeout() {
        return (
            StatusCode::GATEWAY_TIMEOUT,
            Json(Refusal::Upstream { timeout: true, error: e.to_string() }.body()),
        )
            .into_response();
    }
    bad_gateway(e)
}

// POST /v1/livekit/send-data. Authz: `gate`, and the TARGET room must be reachable:
//
//   - the signer's own inbox (`inbox-<signer>`) — always;
//   - another user's inbox (`inbox-<peer>`) — only while the two share a
//     conversation (a DM channel, a group, or a pending group invite from the
//     signer to the peer) AND neither has blocked the other; `call_invite`
//     additionally needs a relationship the peer consented to (an accepted DM or
//     a shared group) so a bare DM request cannot ring a stranger's devices;
//   - a conversation room — only for a current member (`is_member`).
//
// Only CLIENT-originated `type`s ([`ClientPayloadKind`]); `enrollment_requested` is DS-only.
//
// Identity keys are STRIPPED; private-inbox kinds get the VERIFIED signer stamped back in.

/// The control-payload types a client may fan out through `/v1/livekit/send-data`.
///
/// An allowlist: a `type` a client has no business publishing is unrepresentable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPayloadKind {
    NewMessage,
    EditedMessage,
    DeletedMessage,
    MembershipChanged,
    RosterChanged,
    JoinRequestsChanged,
    MemberRoleChanged,
    DmCreated,
    AllMention,
    UserMention,
    DeviceRevoked,
    CallInvite,
    CallCanceled,
}

impl ClientPayloadKind {
    /// Parse the payload's `type` discriminant. `None` for anything a client may
    /// not publish — unknown strings and the DS-originated `enrollment_requested`
    /// alike.
    pub fn from_wire(kind: &str) -> Option<Self> {
        Some(match kind {
            "new_message" => Self::NewMessage,
            "edited_message" => Self::EditedMessage,
            "deleted_message" => Self::DeletedMessage,
            "membership_changed" => Self::MembershipChanged,
            "roster_changed" => Self::RosterChanged,
            "join_requests_changed" => Self::JoinRequestsChanged,
            "member_role_changed" => Self::MemberRoleChanged,
            "dm_created" => Self::DmCreated,
            "all_mention" => Self::AllMention,
            "user_mention" => Self::UserMention,
            "device_revoked" => Self::DeviceRevoked,
            "call_invite" => Self::CallInvite,
            "call_canceled" => Self::CallCanceled,
            _ => return None,
        })
    }

    /// The private-inbox pings whose recipient renders the actor's name (a DM
    /// request, a group invite, an @mention, an incoming call). Only these get
    /// the verified sender stamped in — everything else stays identity-free.
    fn names_its_sender(self) -> bool {
        matches!(
            self,
            Self::DmCreated
                | Self::MembershipChanged
                | Self::AllMention
                | Self::UserMention
                | Self::CallInvite
        )
    }

    /// Whether reaching a PEER's inbox with this kind needs a relationship the
    /// peer has consented to (an accepted DM or a shared group) rather than any
    /// shared conversation. Ringing someone's devices is louder than a badge.
    fn needs_established_relationship(self) -> bool {
        matches!(self, Self::CallInvite)
    }
}

/// Where a send-data request is addressed, classified from the logical room name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTarget {
    /// The signer's own `inbox-<signer>` room (every device of the same user).
    OwnInbox,
    /// Another user's `inbox-<peer>` room.
    PeerInbox(String),
    /// A conversation room (group / DM channel / channel id).
    Conversation(String),
}

impl SendTarget {
    pub fn classify(room: &str, user_id: &str) -> Self {
        match room.strip_prefix("inbox-") {
            Some(peer) if peer == user_id => Self::OwnInbox,
            Some(peer) => Self::PeerInbox(peer.to_string()),
            None => Self::Conversation(room.to_string()),
        }
    }

    fn is_inbox(&self) -> bool {
        matches!(self, Self::OwnInbox | Self::PeerInbox(_))
    }
}

/// Every payload key that could carry an identity a recipient might render or
/// act on. Stripped from EVERY client payload before fan-out, whatever the type,
/// so a client cannot smuggle an actor under a legacy or unexpected key.
const IDENTITY_KEYS: &[&str] = &[
    "sender_id",
    "sender_username",
    "caller_id",
    "caller_username",
    "inviter_username",
    "user_id",
    "username",
    "display_name",
    "deleted_by",
    "group_name",
];

/// The verified actor, as the DS will stamp it.
pub struct StampedSender<'a> {
    pub user_id: &'a str,
    /// From `users.username`; `None` if the row is missing (degrades the alert
    /// to a generic name, never to a client-chosen one).
    pub username: Option<&'a str>,
    /// `groups.name` for the `group_id` a `membership_changed` invite names.
    pub group_name: Option<&'a str>,
}

/// Rewrite a client payload so nothing in it can misattribute the actor. Pure.
///
/// Strips [`IDENTITY_KEYS`], then stamps the verified signer (and per-kind legacy keys) for private-inbox kinds.
pub fn sanitize_client_payload(
    payload: &serde_json::Value,
    kind: ClientPayloadKind,
    target: &SendTarget,
    sender: &StampedSender<'_>,
) -> serde_json::Value {
    let mut obj = payload.as_object().cloned().unwrap_or_default();
    for key in IDENTITY_KEYS {
        obj.remove(*key);
    }
    if target.is_inbox() && kind.names_its_sender() {
        obj.insert("sender_id".into(), serde_json::Value::from(sender.user_id));
        obj.insert("sender_username".into(), serde_json::Value::from(sender.username));
        match kind {
            ClientPayloadKind::CallInvite => {
                obj.insert("caller_id".into(), serde_json::Value::from(sender.user_id));
                obj.insert(
                    "caller_username".into(),
                    serde_json::Value::from(sender.username.unwrap_or(sender.user_id)),
                );
            }
            ClientPayloadKind::MembershipChanged => {
                obj.insert("inviter_username".into(), serde_json::Value::from(sender.username));
                obj.insert("group_name".into(), serde_json::Value::from(sender.group_name));
            }
            _ => {}
        }
    }
    serde_json::Value::Object(obj)
}

/// Whether `user_id` may push a control payload into `peer`'s inbox: the two
/// must share a conversation and neither may have blocked the other. With
/// `established`, only a DM the peer has accepted or a shared group counts — a
/// pending DM request or a pending invite is not enough.
async fn may_reach_inbox(
    conn: &Connection,
    user_id: &str,
    peer: &str,
    established: bool,
) -> anyhow::Result<bool> {
    if crate::profile::is_blocked_either_way(conn, user_id, peer).await? {
        return Ok(false);
    }
    let sql = if established {
        "SELECT 1 WHERE \
            EXISTS (SELECT 1 FROM dm_channel_member me \
                    JOIN dm_channel_member them ON them.dm_channel_id = me.dm_channel_id \
                    WHERE me.user_id = ?1 AND them.user_id = ?2 \
                      AND them.accepted_at IS NOT NULL) \
         OR EXISTS (SELECT 1 FROM group_member me \
                    JOIN group_member them ON them.group_id = me.group_id \
                    WHERE me.user_id = ?1 AND them.user_id = ?2) \
         LIMIT 1"
    } else {
        "SELECT 1 WHERE \
            EXISTS (SELECT 1 FROM dm_channel_member me \
                    JOIN dm_channel_member them ON them.dm_channel_id = me.dm_channel_id \
                    WHERE me.user_id = ?1 AND them.user_id = ?2) \
         OR EXISTS (SELECT 1 FROM group_member me \
                    JOIN group_member them ON them.group_id = me.group_id \
                    WHERE me.user_id = ?1 AND them.user_id = ?2) \
         OR EXISTS (SELECT 1 FROM group_invite \
                    WHERE inviter_id = ?1 AND invitee_id = ?2 AND status = 'pending') \
         LIMIT 1"
    };
    let mut rows = conn
        .query(sql, libsql::params![user_id.to_string(), peer.to_string()])
        .await?;
    Ok(rows.next().await?.is_some())
}

/// The per-kind rule on top of the target gate.
///
/// * `device_revoked` goes only to the signer's own inbox: it tells the account's devices to
///   re-check, and is nobody else's business.
/// * `all_mention` / `user_mention` go only to an inbox (never a shared room), name a channel,
///   and the signer and the recipient must both be members of the group that owns it; the
///   payload's `group_id` must be that group. Without this any shared DM row (a request) or
///   pending invite reached an inbox with a mention for a made-up channel, once per id.
pub(crate) async fn kind_fits_target(
    conn: &Connection,
    kind: ClientPayloadKind,
    target: &SendTarget,
    user_id: &str,
    payload: &serde_json::Value,
) -> anyhow::Result<bool> {
    match kind {
        ClientPayloadKind::DeviceRevoked => Ok(matches!(target, SendTarget::OwnInbox)),
        ClientPayloadKind::AllMention | ClientPayloadKind::UserMention => {
            let recipient = match target {
                SendTarget::OwnInbox => user_id,
                SendTarget::PeerInbox(peer) => peer.as_str(),
                SendTarget::Conversation(_) => return Ok(false),
            };
            let (Some(channel_id), Some(group_id)) = (
                payload.get("channel_id").and_then(|v| v.as_str()),
                payload.get("group_id").and_then(|v| v.as_str()),
            ) else {
                return Ok(false);
            };
            // No inbox ping for a secret channel (#2555): every device of the recipient is on its
            // inbox, older builds that cannot show the channel included. Its mentions reach
            // members through the channel's room and the capability-filtered push.
            if crate::directory::is_secret_channel(conn, channel_id).await? {
                return Ok(false);
            }
            // A secret channel (#2555): both ends must be IN it, or a mention
            // would tell a non-member the channel exists.
            let sql = format!(
                "SELECT 1 FROM channels c \
                 JOIN group_member me ON me.group_id = c.group_id AND me.user_id = ?2 \
                 JOIN group_member them ON them.group_id = c.group_id AND them.user_id = ?3 \
                 WHERE c.id = ?1 AND c.group_id = ?4 \
                   AND (c.visibility = 'public' OR ({} AND {})) LIMIT 1",
                crate::writes::secret_member_predicate("?1", "?2"),
                crate::writes::secret_member_predicate("?1", "?3"),
            );
            let mut rows = conn
                .query(
                    &sql,
                    libsql::params![
                        channel_id.to_string(),
                        user_id.to_string(),
                        recipient.to_string(),
                        group_id.to_string()
                    ],
                )
                .await?;
            Ok(rows.next().await?.is_some())
        }
        _ => Ok(true),
    }
}

/// `groups.name` for `group_id`, if the row exists. Bound, never interpolated.
async fn lookup_group_name(conn: &Connection, group_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT name FROM groups WHERE id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<String>(0).ok(),
        None => None,
    })
}

/// POST /v1/livekit/send-data — fan out a control payload to a LiveKit room via
/// server-side `RoomService/SendData`. A room with no participants (LiveKit's
/// 404, or its "no response from servers" 503 — see
/// [`send_data_room_is_empty`]) is success, mirroring the client's
/// fire-and-forget semantics.
pub async fn livekit_send_data(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LivekitSendDataBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    if parsed.room.trim().is_empty() {
        return Ok(bad_request("room required"));
    }
    let kind = match parsed
        .payload
        .get("type")
        .and_then(|v| v.as_str())
        .and_then(ClientPayloadKind::from_wire)
    {
        Some(k) => k,
        // Includes `enrollment_requested`: DS-originated, never client-publishable.
        None => return Ok(AuthRejection::Forbidden.into_response()),
    };
    let user_id = match resolve_user(&authed, parsed.user_id.as_deref()) {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let target = SendTarget::classify(&parsed.room, &user_id);

    let conn = state.db.conn().await?;
    // Signed path only; checked BEFORE the secrets gate so a refused target is always a 403.
    if authed.is_some() {
        let allowed = match &target {
            SendTarget::OwnInbox => true,
            SendTarget::PeerInbox(peer) => {
                may_reach_inbox(&conn, &user_id, peer, kind.needs_established_relationship())
                    .await?
            }
            SendTarget::Conversation(room) => is_member(&conn, room, &user_id).await?,
        };
        if !allowed {
            return Ok(AuthRejection::Forbidden.into_response());
        }
        if !kind_fits_target(&conn, kind, &target, &user_id, &parsed.payload).await? {
            return Ok(AuthRejection::Forbidden.into_response());
        }
        // #2387: a bot only wakes its own group about messages.
        if let Some(group_id) = crate::bots::bot_group(&conn, &user_id).await? {
            if !bot_may_send_data(&target, kind, &group_id) {
                return Ok(AuthRejection::Forbidden.into_response());
            }
        }
    }

    // Resolve the verified actor's display data server-side; the client's copy
    // of these strings is discarded along with every other identity key.
    let username = lookup_usernames(&conn, std::slice::from_ref(&user_id))
        .await?
        .remove(&user_id);
    let group_name = match (kind, parsed.payload.get("group_id").and_then(|v| v.as_str())) {
        (ClientPayloadKind::MembershipChanged, Some(gid)) => lookup_group_name(&conn, gid).await?,
        _ => None,
    };
    drop(conn);
    let payload = sanitize_client_payload(
        &parsed.payload,
        kind,
        &target,
        &StampedSender {
            user_id: &user_id,
            username: username.as_deref(),
            group_name: group_name.as_deref(),
        },
    );

    // Preserve the explicit "not configured" response for the client endpoint;
    // the shared sender collapses a missing broker into a plain error string.
    if state.broker.livekit_ready().is_none() {
        return Ok(not_configured("livekit"));
    }
    match room_send_data(&state, &parsed.room, &payload).await {
        Ok(outcome) => Ok(ok_response::<LivekitSendDataBody>(LivekitSendDataResponse {
            ok: true,
            delivered: Some(outcome == SendOutcome::Delivered),
        })),
        Err(e) => Ok(bad_gateway(e)),
    }
}

/// What became of an accepted `SendData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendOutcome {
    /// LiveKit took it for a hosted room.
    Delivered,
    /// Nobody is in the room (or it does not exist); nothing was fanned out.
    RoomEmpty,
}

/// Fan out a JSON control payload to a LiveKit room via server-side
/// `RoomService/SendData`. A room with no participants (a 404, or the 503
/// [`send_data_room_is_empty`] recognises) is accepted as [`SendOutcome::RoomEmpty`]:
/// a nudge has nobody to reach, but a ring must know its callee was absent.
///
/// During a pseudonym-key overlap (#2311) the payload also goes to the room's
/// previous-key name, where devices that have not reconnected since the switch still
/// sit. The current room's answer decides; the previous room counts only when the
/// current one is empty or failing, so an empty old room never adds its ~3 s 503 to a
/// delivered nudge.
///
/// Shared with server-side emitters (e.g. `bootstrap::enrollment_request`, whose pre-enrollment device cannot sign).
pub async fn room_send_data(
    state: &AppState,
    room: &str,
    payload: &serde_json::Value,
) -> Result<SendOutcome, String> {
    let keys = state
        .broker
        .pseudonyms()
        .ok_or_else(|| "livekit not configured".to_string())?;
    let raw = serde_json::to_vec(payload).unwrap_or_default();

    // #828: map at the chokepoint so no caller can hand LiveKit the logical room.
    let previous = keys.previous_at(crate::util::now_unix()).map(|key| {
        let state = state.clone();
        let wire_room = crate::room_id::room_pseudonym(key, room);
        let raw = raw.clone();
        tokio::spawn(async move { send_data_to_wire_room(&state, &wire_room, &raw).await })
    });
    let wire_room = crate::room_id::room_pseudonym(keys.current(), room);
    let current = send_data_to_wire_room(state, &wire_room, &raw).await;
    if current == Ok(SendOutcome::Delivered) {
        return current;
    }
    let Some(previous) = previous else {
        return current;
    };
    match previous.await {
        Ok(Ok(SendOutcome::Delivered)) => Ok(SendOutcome::Delivered),
        Ok(Err(e)) => {
            tracing::info!(route = "livekit.RoomService/SendData", "previous-key room: {e}");
            current
        }
        _ => current,
    }
}

/// One `SendData` to one already-pseudonymised room name.
async fn send_data_to_wire_room(
    state: &AppState,
    wire_room: &str,
    raw: &[u8],
) -> Result<SendOutcome, String> {
    let (api_key, api_secret, _) = state
        .broker
        .livekit_ready()
        .ok_or_else(|| "livekit not configured".to_string())?;

    let data_b64 = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(raw)
    };
    let token = sign_livekit_admin_token(api_key, api_secret, wire_room, crate::util::now_unix())
        .map_err(|e| format!("sign admin token: {e}"))?;
    // #1751: one nonce per nudge, the same on the retry, so LiveKit can drop a
    // duplicate if the first attempt landed but its answer was lost.
    let nonce = crate::util::b64(&rand::random::<[u8; 16]>());
    let body = serde_json::json!({
        "room": wire_room,
        "data": data_b64,
        "kind": "RELIABLE",
        "nonce": nonce,
    });

    let reply = crate::livekit::twirp(state, "SendData", &token, &body)
        .await
        // Fire-and-forget callers just log; the point is to give up (#913).
        .map_err(|e| e.to_string())?;
    let status = reply.status;
    if status.is_success() {
        return Ok(SendOutcome::Delivered);
    }
    if status == StatusCode::NOT_FOUND {
        return Ok(SendOutcome::RoomEmpty);
    }
    // #1337: nobody is in the room, so there is nobody to nudge.
    if send_data_room_is_empty(status, &reply.body) {
        // LiveKit gives this same answer when the node hosting a LIVE
        // room is down, so keep it countable: one line per occurrence,
        // naming the route only — no room, user, device or address.
        tracing::info!(
            route = "livekit.RoomService/SendData",
            "livekit: no server for room (empty or unhosted); nudge treated as delivered"
        );
        return Ok(SendOutcome::RoomEmpty);
    }
    Err(format!("SendData {status}: {}", reply.body))
}

/// Whether a non-2xx `RoomService/SendData` answer means "this room has no
/// participants (or does not exist)" rather than a real failure (#1337).
///
/// LiveKit answers an unhosted room with Twirp 503 `unavailable` / `no response from servers`, not 404.
///
/// Only that exact code + message, so a genuinely down LiveKit still reads as down.
pub fn send_data_room_is_empty(status: StatusCode, body: &str) -> bool {
    if status != StatusCode::SERVICE_UNAVAILABLE {
        return false;
    }
    let Ok(err) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let code = err.get("code").and_then(|v| v.as_str());
    let msg = err.get("msg").and_then(|v| v.as_str());
    code == Some("unavailable") && msg == Some("no response from servers")
}

// RoomService/RemoveParticipant: a token is checked only at JOIN, so losing access needs a kick plus a short TTL.

/// Realtime/voice participant token lifetime, in seconds.
///
/// Short because membership is checked only at mint; a live connection is never dropped by expiry.
pub const LIVEKIT_TOKEN_TTL_SECS: u64 = 15 * 60;

/// Evict one participant identity from one LiveKit room via server-side
/// `RoomService/RemoveParticipant`.
///
/// `wire_room` is already the pseudonym (#828), paired with an identity minted under
/// the same key: [`evict_identities`] walks every active key (#2311).
///
/// A 404 (room or identity absent) is success: the desired end state.
async fn remove_participant_from_wire_room(
    state: &AppState,
    wire_room: &str,
    identity: &str,
) -> Result<(), String> {
    let (api_key, api_secret, _) = state
        .broker
        .livekit_ready()
        .ok_or_else(|| "livekit not configured".to_string())?;

    let token = sign_livekit_admin_token(api_key, api_secret, wire_room, crate::util::now_unix())
        .map_err(|e| format!("sign admin token: {e}"))?;
    let reply = crate::livekit::twirp(
        state,
        "RemoveParticipant",
        &token,
        &serde_json::json!({ "room": wire_room, "identity": identity }),
    )
    .await
    .map_err(|e| e.to_string())?;
    if reply.status.is_success() || reply.status == StatusCode::NOT_FOUND {
        return Ok(());
    }
    Err(format!("RemoveParticipant {}: {}", reply.status, reply.body))
}

/// Every LiveKit identity `user_id` can be holding in `logical_room`.
///
/// One per `(device, kind)`, as `participant_pseudonym` keys; missing one leaves a session live.
///
/// Devices are explicit: membership loss evicts all, a revocation only one.
pub fn participant_identities(
    key: &crate::pseudonym_key::PseudonymKey,
    logical_room: &str,
    user_id: &str,
    device_ids: &[String],
) -> Vec<String> {
    use crate::participant_id::ParticipantKind;

    let mut out = Vec::with_capacity(device_ids.len() * 3);
    for device in device_ids {
        for kind in [
            ParticipantKind::Realtime,
            ParticipantKind::Voice,
            ParticipantKind::View,
        ] {
            out.push(crate::participant_id::participant_pseudonym(
                key,
                logical_room,
                user_id,
                device,
                kind,
            ));
        }
    }
    out
}

/// The device ids registered to `user_id`, revoked ones included.
///
/// Revoked devices included: the tombstone is written before the eviction runs.
pub async fn user_device_ids(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<String>> {
    let mut rows = conn
        .query(
            "SELECT device_id FROM user_device WHERE user_id = ?1",
            libsql::params![user_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        if let Ok(id) = row.get::<String>(0) {
            out.push(id);
        }
    }
    Ok(out)
}

/// The realtime rooms that belong to a group: the group's own room (one MLS
/// group per group, and the realtime connection is keyed on it) plus every
/// channel in it, because a voice/screenshare participant joins the CHANNEL as
/// the room (`commands/voice/lifecycle.rs`). Evicting only the group room would
/// leave an ex-member sitting in the voice channel.
pub async fn group_rooms(conn: &Connection, group_id: &str) -> anyhow::Result<Vec<String>> {
    let mut out = vec![group_id.to_string()];
    let mut rows = conn
        .query(
            "SELECT id FROM channels WHERE group_id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        if let Ok(id) = row.get::<String>(0) {
            out.push(id);
        }
    }
    Ok(out)
}

/// The DM rooms `a` and `b` share. A block costs the blocked user their place
/// in exactly these rooms (see [`dm_peer_blocked`]).
pub async fn shared_dm_rooms(
    conn: &Connection,
    a: &str,
    b: &str,
) -> anyhow::Result<Vec<String>> {
    let mut rows = conn
        .query(
            "SELECT me.dm_channel_id FROM dm_channel_member me \
               JOIN dm_channel_member them ON them.dm_channel_id = me.dm_channel_id \
              WHERE me.user_id = ?1 AND them.user_id = ?2",
            libsql::params![a.to_string(), b.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        if let Ok(id) = row.get::<String>(0) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Every room `user_id` may currently be connected to: their own inbox, each
/// group they are in, each channel of those groups, and each DM.
///
/// `call-<ulid>` rooms are deliberately absent — they have no membership row at
/// all (the ULID is the capability) and nothing in the DB can enumerate them.
pub async fn user_rooms(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<String>> {
    let mut out = vec![format!("inbox-{user_id}")];
    // Every channel of their groups, secret ones included (#2555): this is for
    // eviction, and evicting from a room they were never in is a no-op.
    let mut rows = conn
        .query(
            "SELECT group_id FROM group_member WHERE user_id = ?1 \
             UNION SELECT c.id FROM channels c \
                     JOIN group_member gm ON gm.group_id = c.group_id \
                    WHERE gm.user_id = ?1 \
             UNION SELECT dm_channel_id FROM dm_channel_member WHERE user_id = ?1",
            libsql::params![user_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        if let Ok(id) = row.get::<String>(0) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Kick `user_id` out of every room in `rooms` — every device, every capability.
///
/// Includes the legacy no-device identity (`""`), which old clients may hold.
pub async fn evict_user_from_rooms(state: &AppState, rooms: &[String], user_id: &str) {
    let mut device_ids = match state.db.conn().await {
        Ok(conn) => user_device_ids(&conn, user_id).await.unwrap_or_default(),
        Err(e) => {
            tracing::warn!("eviction device lookup failed: {e}");
            Vec::new()
        }
    };
    device_ids.push(String::new());
    evict_identities(state, rooms, user_id, &device_ids).await;
}

/// Kick ONE device of `user_id` out of every room in `rooms`, leaving that
/// user's other sessions connected. The revoked-device case: the account keeps
/// its access, this device does not.
pub async fn evict_device_from_rooms(
    state: &AppState,
    rooms: &[String],
    user_id: &str,
    device_id: &str,
) {
    evict_identities(state, rooms, user_id, &[device_id.to_string()]).await;
}

/// Fire-and-forget: failures are logged; the stale session dies when [`authorize_room`] refuses at reconnect.
///
/// Concurrent, so a stalled SFU costs one call's deadline (`livekit::worst_case`), not one per call.
async fn evict_identities(
    state: &AppState,
    rooms: &[String],
    user_id: &str,
    device_ids: &[String],
) {
    let Some(keys) = state.broker.pseudonyms() else {
        return;
    };
    if rooms.is_empty() || device_ids.is_empty() {
        return;
    }

    let mut tasks = tokio::task::JoinSet::new();
    // #2311: during a key overlap a session may hold either key's identity, in that
    // key's room name; evict both, or a session that never reconnected keeps access.
    for key in keys.active() {
        for room in rooms {
            let wire_room = crate::room_id::room_pseudonym(key, room);
            for identity in participant_identities(key, room, user_id, device_ids) {
                let state = state.clone();
                let wire_room = wire_room.clone();
                tasks.spawn(async move {
                    if let Err(e) =
                        remove_participant_from_wire_room(&state, &wire_room, &identity).await
                    {
                        // Names the failure without linking user to conversation.
                        tracing::warn!("RemoveParticipant failed: {e}");
                    }
                });
            }
        }
    }
    while tasks.join_next().await.is_some() {}
}

/// POST /v1/livekit/participants — return the voice roster for `room` via
/// server-side `RoomService/ListParticipants`. Same room authz as the token
/// endpoint (own inbox always ok, else current membership). Internal
/// participants (`server` / `pollis-*` / `:view`) are filtered out. A 404 (room
/// doesn't exist yet) returns an empty roster.
pub async fn livekit_participants(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LivekitParticipantsBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    if parsed.room.trim().is_empty() {
        return Ok(bad_request("room required"));
    }

    let Some(keys) = state.broker.pseudonyms() else {
        return Ok(not_configured("livekit"));
    };

    let user_id = match resolve_user(&authed, parsed.user_id.as_deref()) {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    // Members only (own inbox always ok), signed path only.
    if authed.is_some() {
        let inbox = format!("inbox-{user_id}");
        if parsed.room != inbox {
            let conn = state.db.conn().await?;
            if !is_member(&conn, &parsed.room, &user_id).await? {
                return Ok(AuthRejection::Forbidden.into_response());
            }
        }
    }

    // #828: authorize the logical room, address LiveKit by its pseudonym. #2311: during
    // a key overlap the previous-key room is listed too, best-effort, so people who have
    // not reconnected since the switch still show.
    let mut resolved: Vec<(String, String)> = Vec::new();
    for (i, key) in keys.active().into_iter().enumerate() {
        let wire_room = crate::room_id::room_pseudonym(key, &parsed.room);
        let identities = match list_wire_room_identities(&state, &wire_room).await {
            Ok(ids) => ids,
            Err(resp) if i == 0 => return Ok(resp),
            Err(_) => continue,
        };
        // #836: anything not resolving to a real user under THIS room's key, or a `view` receiver, is dropped.
        resolved.extend(identities.into_iter().filter_map(|identity| {
            let (user_id, kind) =
                crate::participant_id::resolve_participant(key, &parsed.room, &identity)?;
            (kind != crate::participant_id::ParticipantKind::View).then_some((identity, user_id))
        }));
    }

    // Display names are re-attached from the DS's DB (#836).
    let names = {
        let ids: Vec<String> = resolved.iter().map(|(_, u)| u.clone()).collect();
        let conn = state.db.conn().await?;
        lookup_usernames(&conn, &ids).await.unwrap_or_default()
    };
    let participants: Vec<ResolvedIdentity> = resolved
        .into_iter()
        .map(|(identity, uid)| {
            let name = names.get(&uid).cloned().unwrap_or_else(|| uid.clone());
            // No `kind` on the roster; skipped when absent.
            ResolvedIdentity { identity, user_id: uid, name, kind: None }
        })
        .collect();
    Ok(ok_response::<LivekitParticipantsBody>(LivekitParticipantsResponse { participants }))
}

/// The participant identities in one already-pseudonymised room, via
/// `RoomService/ListParticipants`. A 404 (no such room yet) is an empty list; any other
/// failure is the response the participants endpoint answers with.
async fn list_wire_room_identities(
    state: &AppState,
    wire_room: &str,
) -> Result<Vec<String>, Response> {
    let Some((api_key, api_secret, _)) = state.broker.livekit_ready() else {
        return Err(not_configured("livekit"));
    };
    let token = sign_livekit_admin_token(api_key, api_secret, wire_room, crate::util::now_unix())
        .map_err(|e| bad_gateway(format!("sign admin token: {e}")))?;
    let listed = crate::livekit::twirp(
        state,
        "ListParticipants",
        &token,
        &serde_json::json!({ "room": wire_room }),
    )
    .await;

    #[derive(Deserialize)]
    struct RsResp {
        #[serde(default)]
        participants: Vec<RsParticipant>,
    }
    #[derive(Deserialize)]
    struct RsParticipant {
        #[serde(default)]
        identity: String,
    }

    match listed {
        Ok(r) if r.status == StatusCode::NOT_FOUND => Ok(Vec::new()),
        Ok(r) if r.status.is_success() => match serde_json::from_str::<RsResp>(&r.body) {
            Ok(p) => Ok(p.participants.into_iter().map(|p| p.identity).collect()),
            Err(e) => Err(bad_gateway(format!("ListParticipants decode: {e}"))),
        },
        Ok(r) => Err(bad_gateway(format!("ListParticipants {}: {}", r.status, r.body))),
        Err(e) => Err(upstream_error(&e)),
    }
}

/// POST /v1/livekit/identities — resolve opaque LiveKit participant identities
/// back to Pollis users (#836).
///
/// Same room authz as minting a token, so it discloses nothing new.
///
/// Unresolvable entries are omitted rather than erroring.
pub async fn livekit_identities(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LivekitIdentitiesBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    if parsed.room.trim().is_empty() {
        return Ok(bad_request("room required"));
    }

    let Some(keys) = state.broker.pseudonyms() else {
        return Ok(not_configured("livekit"));
    };

    let user_id = match resolve_user(&authed, parsed.user_id.as_deref()) {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    if !authorize_room(&state, &authed, &parsed.room, &user_id).await? {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    // #2394: a bot resolves who is in its own rooms only, as for its token.
    if bot_room_check(&state, &authed, &parsed.room, &user_id).await?.is_none() {
        return Ok(AuthRejection::Forbidden.into_response());
    }

    // #2311: a client still in the previous-key room sees previous-key identities.
    let active = keys.active();
    let resolved: Vec<(String, String, crate::participant_id::ParticipantKind)> = parsed
        .identities
        .iter()
        .filter_map(|identity| {
            let (uid, kind) = resolve_under_any(&active, &parsed.room, identity)?;
            Some((identity.clone(), uid, kind))
        })
        .collect();

    let names = {
        let ids: Vec<String> = resolved.iter().map(|(_, u, _)| u.clone()).collect();
        let conn = state.db.conn().await?;
        lookup_usernames(&conn, &ids).await.unwrap_or_default()
    };

    let identities: Vec<ResolvedIdentity> = resolved
        .into_iter()
        .map(|(identity, uid, kind)| {
            let name = names.get(&uid).cloned().unwrap_or_else(|| uid.clone());
            ResolvedIdentity {
                identity,
                user_id: uid,
                name,
                kind: Some(
                    match kind {
                        crate::participant_id::ParticipantKind::Voice => "voice",
                        crate::participant_id::ParticipantKind::View => "view",
                        crate::participant_id::ParticipantKind::Realtime => "realtime",
                    }
                    .to_string(),
                ),
            }
        })
        .collect();

    Ok(ok_response::<LivekitIdentitiesBody>(LivekitIdentitiesResponse { identities }))
}

/// Resolve `identity` under the first of `keys` that minted it (current key first).
fn resolve_under_any(
    keys: &[&crate::pseudonym_key::PseudonymKey],
    logical_room: &str,
    identity: &str,
) -> Option<(String, crate::participant_id::ParticipantKind)> {
    keys.iter()
        .find_map(|key| crate::participant_id::resolve_participant(key, logical_room, identity))
}

/// Most rooms one `room-counts` call may ask about; a sidebar has a handful.
pub const ROOM_COUNTS_MAX: usize = 64;

/// POST /v1/livekit/room-counts — voice participant counts for a batch of rooms
/// in ONE request: the sidebar's badges, which used to cost one signed POST (and
/// one DS→LiveKit call) per voice channel on every refresh. Rooms the signer is
/// not a member of count 0 rather than failing the batch; so do empty, unhosted
/// or unreachable rooms (it is a badge, not a roster).
pub async fn livekit_room_counts(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LivekitRoomCountsBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if parsed.rooms.len() > ROOM_COUNTS_MAX {
        return Ok(bad_request("too many rooms"));
    }
    if state.broker.livekit_ready().is_none() {
        return Ok(not_configured("livekit"));
    }
    let user_id = match resolve_user(&authed, parsed.user_id.as_deref()) {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let mut rooms: Vec<String> = Vec::with_capacity(parsed.rooms.len());
    for room in &parsed.rooms {
        if !room.trim().is_empty() && !rooms.contains(room) {
            rooms.push(room.clone());
        }
    }

    // Members only, signed path only — the same rule as `participants`, per room.
    let authorized: Vec<String> = if authed.is_some() {
        let conn = state.db.conn().await?;
        let mut ok = Vec::with_capacity(rooms.len());
        for room in &rooms {
            if is_member(&conn, room, &user_id).await? {
                ok.push(room.clone());
            }
        }
        ok
    } else {
        rooms.clone()
    };

    // #2557: every channel can host a call, so a sidebar asks about every
    // channel it shows. One `ListRooms` finds the few rooms that exist; only
    // those are listed. Without an answer, every room is listed as before.
    let existing = existing_wire_rooms(&state, &authorized).await.map(std::sync::Arc::new);
    let mut set = tokio::task::JoinSet::new();
    for room in authorized {
        let state = state.clone();
        let existing = existing.clone();
        set.spawn(async move {
            let count = room_voice_count(&state, &room, existing.as_deref()).await;
            (room, count)
        });
    }
    let mut counted: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    while let Some(done) = set.join_next().await {
        if let Ok((room, count)) = done {
            counted.insert(room, count);
        }
    }
    let counts = rooms
        .into_iter()
        .map(|room| LivekitRoomCount { count: counted.get(&room).copied().unwrap_or(0), room })
        .collect();
    Ok(ok_response::<LivekitRoomCountsBody>(LivekitRoomCountsResponse { counts }))
}

/// Which of `rooms`' LiveKit rooms exist, under every active key, by their
/// wire names: one `RoomService/ListRooms` call. `None` when LiveKit gave no
/// usable answer, so the caller lists each room instead.
async fn existing_wire_rooms(
    state: &AppState,
    rooms: &[String],
) -> Option<std::collections::HashSet<String>> {
    let keys = state.broker.pseudonyms()?;
    let (api_key, api_secret, _) = state.broker.livekit_ready()?;
    let names: Vec<String> = keys
        .active()
        .into_iter()
        .flat_map(|key| rooms.iter().map(move |room| crate::room_id::room_pseudonym(key, room)))
        .collect();
    if names.is_empty() {
        return Some(std::collections::HashSet::new());
    }
    let token = sign_livekit_admin_token(api_key, api_secret, "", crate::util::now_unix()).ok()?;
    let reply = crate::livekit::twirp(state, "ListRooms", &token, &serde_json::json!({ "names": names }))
        .await
        .ok()?;
    if !reply.status.is_success() {
        return None;
    }
    #[derive(Deserialize)]
    struct Rooms {
        #[serde(default)]
        rooms: Vec<Room>,
    }
    #[derive(Deserialize)]
    struct Room {
        #[serde(default)]
        name: String,
    }
    let listed: Rooms = serde_json::from_str(&reply.body).ok()?;
    Some(listed.rooms.into_iter().map(|r| r.name).collect())
}

/// Voice participants in `room` via `RoomService/ListParticipants`: `view`
/// receivers and identities that don't resolve under this room's key are not
/// counted. A wire room `existing` does not name is empty without asking. Any
/// failure is 0.
async fn room_voice_count(
    state: &AppState,
    room: &str,
    existing: Option<&std::collections::HashSet<String>>,
) -> u32 {
    let Some(keys) = state.broker.pseudonyms() else {
        return 0;
    };
    // #2311: during a key overlap, count both names of the room.
    let mut count = 0;
    for key in keys.active() {
        let wire_room = crate::room_id::room_pseudonym(key, room);
        if existing.is_some_and(|e| !e.contains(&wire_room)) {
            continue;
        }
        let Ok(identities) = list_wire_room_identities(state, &wire_room).await else {
            continue;
        };
        count += identities
            .iter()
            .filter(|identity| {
                crate::participant_id::resolve_participant(key, room, identity)
                    .is_some_and(|(_, kind)| kind != crate::participant_id::ParticipantKind::View)
            })
            .count() as u32;
    }
    count
}

/// The users in `room`'s call right now (#2557): its voice participants under
/// every active key, each once. `view` receivers watch a stream and are not in
/// the call. Any failure is nobody.
pub async fn call_members(state: &AppState, room: &str) -> Vec<String> {
    let Some(keys) = state.broker.pseudonyms() else {
        return Vec::new();
    };
    let mut users: Vec<String> = Vec::new();
    for key in keys.active() {
        let wire_room = crate::room_id::room_pseudonym(key, room);
        let Ok(identities) = list_wire_room_identities(state, &wire_room).await else {
            continue;
        };
        for identity in identities {
            if let Some((user, crate::participant_id::ParticipantKind::Voice)) =
                crate::participant_id::resolve_participant(key, room, &identity)
            {
                if !users.contains(&user) {
                    users.push(user);
                }
            }
        }
    }
    users
}

/// How long a message push waits to learn who is in the channel's call.
const CALL_MEMBERS_FOR_PUSH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// The members of a group channel's call, whom a message in it does not push
/// (#2557): they are in the channel already. A DM's calls are rooms of their
/// own, so a DM has none. Slow or failing LiveKit is nobody: the push goes out.
pub async fn call_members_for_push(state: &AppState, conn: &Connection, conversation_id: &str) -> Vec<String> {
    if state.broker.livekit_ready().is_none() {
        return Vec::new();
    }
    if crate::push::is_dm(conn, conversation_id).await.unwrap_or(true) {
        return Vec::new();
    }
    tokio::time::timeout(CALL_MEMBERS_FOR_PUSH_TIMEOUT, call_members(state, conversation_id))
        .await
        .unwrap_or_default()
}

/// Default presigned-URL lifetime, in seconds.
const PRESIGN_EXPIRES_SECS: u64 = 900;

/// The longest key the bucket will ever be asked to sign.
const R2_KEY_MAX_LEN: usize = 512;

/// The object families the bucket holds. Nothing else is signable — see
/// [`parse_r2_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum R2Family {
    /// `media/<hex64>.enc` (and the legacy `media/<hex64>/<name>`) — reference-
    /// counted attachment ciphertext; the hex is a random file id (#1382).
    Media,
    /// `emoji/<hex64>.<ext>` — unencrypted custom-emoji images (#848).
    Emoji,
    /// `avatars/<user_id>/<hex64>.<ext>` (and the legacy `avatars/<user_id>`).
    Avatar,
    /// `group-icons/<group_id>/<hex64>.<ext>` (and legacy `group-icons/<id>/…`).
    GroupIcon,
}

/// A key the DS is willing to sign, decomposed into the facts the gates need.
#[derive(Debug, Clone, Copy)]
pub struct R2Key<'a> {
    pub family: R2Family,
    /// The user or group the prefix names, for the two owned families.
    pub owner: Option<&'a str>,
    /// The content hash this key names, for the two SHARED families — the value
    /// the reference gate is asked about; legacy shapes included.
    pub content_hash: Option<&'a str>,
    /// True when the key is CONTENT-ADDRESSED — its name is a 64-hex digest of
    /// the bytes. Only these are writable; legacy mutable keys stay read-only.
    pub content_addressed: bool,
}

/// A lowercase 64-char hex digest, the shape every content-addressed key uses.
fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A filename's stem — `<stem>.<ext>`, or the whole name when it has no
/// extension. For the content-addressed families the stem IS the hash.
fn stem_of(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, _ext)) => stem,
        None => name,
    }
}

/// Parse an R2 key into the family it belongs to, or `None` if the DS will not
/// sign anything for it.
///
/// An allow-list: without one, any device could sign any object, a `..` key, or free storage.
///
/// Segment hygiene: no empty/`.`/`..` segment and a narrow charset, so keys can't traverse or inject.
pub fn parse_r2_key(key: &str) -> Option<R2Key<'_>> {
    if key.is_empty() || key.len() > R2_KEY_MAX_LEN {
        return None;
    }
    let segments: Vec<&str> = key.split('/').collect();
    for segment in &segments {
        if segment.is_empty() || *segment == "." || *segment == ".." {
            return None;
        }
        if !segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~'))
        {
            return None;
        }
    }
    match segments.as_slice() {
        // `media/<hex64>.enc` (a v1 random file id, #1382) or
        // `media/v2-<hex64>.enc` (a shared object named by the SHA-256 of its
        // bytes, #2109).
        ["media", name] => Some(R2Key {
            family: R2Family::Media,
            owner: None,
            content_hash: Some(stem_of(name)),
            content_addressed: is_hex64(stem_of(name))
                || pollis_api::messages::is_shared_object_id(stem_of(name)),
        }),
        // `media/<hex64>/<name>.enc` — pre-#762, when the filename rode along.
        ["media", hash, ..] => Some(R2Key {
            family: R2Family::Media,
            owner: None,
            content_hash: Some(hash),
            content_addressed: false,
        }),
        ["emoji", name] => Some(R2Key {
            family: R2Family::Emoji,
            owner: None,
            content_hash: Some(stem_of(name)),
            content_addressed: is_hex64(stem_of(name)),
        }),
        // `avatars/<user_id>` is the legacy mutable key; the second segment is
        // the content-addressed replacement (#874).
        ["avatars", user_id] => Some(R2Key {
            family: R2Family::Avatar,
            owner: Some(user_id),
            content_hash: None,
            content_addressed: false,
        }),
        ["avatars", user_id, name] => Some(R2Key {
            family: R2Family::Avatar,
            owner: Some(user_id),
            content_hash: None,
            content_addressed: is_hex64(stem_of(name)),
        }),
        // `group-icons/<id>/<ts>-<name>` is the legacy two-part filename; a
        // single content-addressed segment is the current one.
        ["group-icons", group_id, rest @ ..] if !rest.is_empty() => Some(R2Key {
            family: R2Family::GroupIcon,
            owner: Some(group_id),
            content_hash: None,
            content_addressed: rest.len() == 1 && is_hex64(stem_of(rest[0])),
        }),
        _ => None,
    }
}

/// The byte ceiling a PUT of this family may declare.
fn put_max_bytes(family: R2Family) -> u64 {
    match family {
        R2Family::Media => R2_MEDIA_MAX_BYTES,
        R2Family::Emoji => crate::emoji::EMOJI_MAX_BYTES,
        R2Family::Avatar | R2Family::GroupIcon => R2_PUBLIC_IMAGE_MAX_BYTES,
    }
}

/// POST /v1/r2/presign — return a SigV4 presigned URL for a GET, PUT or DELETE
/// against the configured R2 bucket. Requires an authenticated device (when auth
/// is enforced, [`gate_and_parse`] rejects an unsigned request with 401).
///
/// No per-object READ authz is needed (see the module docs). WRITE gates:
///
///   * **The key must be one the product writes** ([`parse_r2_key`]).
///   * **A PUT must be content-addressed**, so nobody can overwrite e.g. `avatars/<uid>`.
///   * **A PUT must sign its exact, bounded length**, so R2 itself enforces the size.
///   * **A PUT or DELETE of an owned object needs the owner.** Only a user may
///     write or delete under their own `avatars/` prefix, and only an admin of
///     the group under its `group-icons/` prefix.
///   * **Attachments (`media/`) are written once and deleted only by the DS**
///     (#1881): no DELETE, and no PUT onto a file id the DS already knows.
///   * **An emoji PUT or DELETE needs it unreferenced** (#848).
pub async fn r2_presign(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<R2PresignBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let http_method = match parsed.operation.as_str() {
        "get" => "GET",
        "put" => "PUT",
        "delete" => "DELETE",
        _ => return Ok(bad_request("operation must be \"get\", \"put\", or \"delete\"")),
    };

    let Some(object) = parse_r2_key(&parsed.key) else {
        return Ok(bad_request("key is not an object this service stores"));
    };

    let (endpoint, bucket, access_key, secret_key) = match state.broker.r2_ready() {
        Some(t) => t,
        None => return Ok(not_configured("r2")),
    };

    let actor = match resolve_user(&authed, parsed.user_id.as_deref()) {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    let writing = http_method == "PUT" || http_method == "DELETE";

    // An attachment the operator removed (#2109) is never served or stored
    // again. The answer names it, so clients show "File removed" rather than
    // a failure they would retry.
    if let (R2Family::Media, Some(id)) = (object.family, object.content_hash) {
        let conn = state.db.conn().await?;
        if crate::messages::object_is_removed(&conn, id).await? {
            return Ok(Refusal::AttachmentRemoved.into_response());
        }
    }

    // Owned families: avatars belong to a user, icons to a group.
    if writing {
        match (object.family, object.owner) {
            (R2Family::Avatar, Some(user_id)) => {
                if user_id != actor {
                    return Ok(AuthRejection::Forbidden.into_response());
                }
            }
            (R2Family::GroupIcon, Some(group_id)) => {
                let conn = state.db.conn().await?;
                if !crate::groups::is_admin(&conn, group_id, &actor).await? {
                    return Ok(AuthRejection::Forbidden.into_response());
                }
            }
            _ => {}
        }
    }

    // Shared families: overwriting substitutes bytes for everyone; deleting 404s them for everyone.
    //
    // No identity in the answer.
    if writing {
        if let Some(content_hash) = object.content_hash {
            let refused = match object.family {
                // The DS alone deletes attachments, once every message
                // referring to them is deleted (#1881). A client never deletes
                // one, and never writes over a file id the DS already holds,
                // referenced or not: a file with no surviving reference may
                // still be in someone's history.
                R2Family::Media => {
                    http_method == "DELETE" || {
                        let conn = state.db.conn().await?;
                        crate::messages::object_is_known(&conn, content_hash).await?
                    }
                }
                R2Family::Emoji => {
                    let conn = state.db.conn().await?;
                    crate::emoji::object_is_referenced(&conn, content_hash).await?
                }
                R2Family::Avatar | R2Family::GroupIcon => false,
            };
            if refused {
                return Ok(AuthRejection::Forbidden.into_response());
            }
        }
    }

    // PUT: content-addressed, and exactly this many bytes.
    let signed_content_length = if http_method == "PUT" {
        if !object.content_addressed {
            return Ok(bad_request("a put must name a content-addressed key"));
        }
        let max = put_max_bytes(object.family);
        match parsed.content_length {
            Some(n) if n > 0 && n <= max => Some(n),
            Some(_) => return Ok(bad_request("content_length out of range")),
            None => return Ok(bad_request("content_length required for put")),
        }
    } else {
        // Only a PUT can meaningfully bind a body length; a signed
        // `content-length` on GET/DELETE would just make the URL unusable.
        None
    };

    // A shared object (#2109) may hold only the bytes its name is the
    // SHA-256 of, and only once: the URL signs the checksum R2 verifies the
    // body against, and `If-None-Match: *`, so a second write of the key fails
    // instead of replacing it. Its id is known to anyone who has the file, so
    // without these anyone could store other bytes under it first.
    let extra_headers = match (http_method, object.family, object.content_hash) {
        ("PUT", R2Family::Media, Some(id)) => pollis_api::messages::shared_object_put_headers(id),
        _ => Vec::new(),
    };

    let url = presign_r2_url_with_headers(
        endpoint,
        bucket,
        &state.broker.r2_region,
        access_key,
        secret_key,
        http_method,
        &parsed.key,
        PRESIGN_EXPIRES_SECS,
        &amz_datetime(),
        signed_content_length,
        &extra_headers,
    );

    Ok(ok_response::<R2PresignBody>(R2PresignResponse {
        url,
        method: http_method.to_string(),
        expires_in: PRESIGN_EXPIRES_SECS,
    }))
}

/// [`presign_shared_put`]'s answer: the URL and the headers the PUT must send.
pub type SharedPut = (Option<String>, Vec<(String, String)>);

/// A presigned PUT of shared object `id` (#2109) for exactly `size` bytes, with the headers
/// the PUT must send (the checksum R2 checks the bytes against, and create-only), for the
/// Discord relay's imported files (#1180). `None` while R2 is not configured.
pub fn presign_shared_put(broker: &BrokerConfig, id: &str, size: u64) -> Option<SharedPut> {
    let (endpoint, bucket, access_key, secret_key) = broker.r2_ready()?;
    let headers = pollis_api::messages::shared_object_put_headers(id);
    let url = presign_r2_url_with_headers(
        endpoint,
        bucket,
        &broker.r2_region,
        access_key,
        secret_key,
        "PUT",
        &pollis_api::messages::shared_object_key(id),
        PRESIGN_EXPIRES_SECS,
        &amz_datetime(),
        Some(size),
        &headers,
    );
    Some((Some(url), headers.into_iter().map(|(k, v)| (k.to_string(), v)).collect()))
}

/// Where the DS deletes the R2 objects it reclaims (#1881). [`BrokerConfig`]
/// is the real bucket; tests substitute an in-memory store.
pub trait ObjectStore: Sync {
    /// Delete `key`. An object that is already gone is a success, so a retried
    /// reclaim converges.
    fn delete_object(
        &self,
        key: &str,
    ) -> impl std::future::Future<Output = anyhow::Result<()>> + Send;

    /// Whether `key` is stored. Asked before the DS writes a shared object's
    /// row (#2109), so no row names bytes that are not there.
    fn object_exists(
        &self,
        key: &str,
    ) -> impl std::future::Future<Output = anyhow::Result<bool>> + Send;
}

impl BrokerConfig {
    /// Send a bodiless `method` (`DELETE` or `HEAD`) to `key` through the same
    /// SigV4 presign the clients use, as the DS, and answer R2's status.
    /// Unconfigured R2 is an error.
    async fn r2_status(&self, method: &str, key: &str) -> anyhow::Result<reqwest::StatusCode> {
        let (endpoint, bucket, access_key, secret_key) = self
            .r2_ready()
            .ok_or_else(|| anyhow::anyhow!("r2 not configured"))?;
        let url = presign_r2_url(
            endpoint,
            bucket,
            &self.r2_region,
            access_key,
            secret_key,
            method,
            key,
            PRESIGN_EXPIRES_SECS,
            &amz_datetime(),
        );
        let request = match method {
            "HEAD" => crate::util::http_head(crate::util::Upstream::R2, &url),
            _ => crate::util::http_delete(crate::util::Upstream::R2, &url),
        };
        Ok(request
            .send()
            .await
            // The URL carries a signature; keep it out of the error and the logs.
            .map_err(|e| anyhow::anyhow!(e.without_url()))?
            .status())
    }
}

impl ObjectStore for BrokerConfig {
    /// A DELETE through the same SigV4 presign the client's own deletes use,
    /// sent by the DS. Unconfigured R2 is an error, so the row stays marked.
    async fn delete_object(&self, key: &str) -> anyhow::Result<()> {
        let status = self.r2_status("DELETE", key).await?;
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            Ok(())
        } else {
            anyhow::bail!("r2 delete answered {status}")
        }
    }

    /// A HEAD through the same presign. 404 = not stored; anything else that
    /// is not a success is an error, so the caller writes nothing.
    async fn object_exists(&self, key: &str) -> anyhow::Result<bool> {
        let status = self.r2_status("HEAD", key).await?;
        if status.is_success() {
            Ok(true)
        } else if status == reqwest::StatusCode::NOT_FOUND {
            Ok(false)
        } else {
            anyhow::bail!("r2 head answered {status}")
        }
    }
}

// SigV4 query-string presign: single-chunk, `UNSIGNED-PAYLOAD`; the signature is appended last, unsigned.

/// Compute the current UTC time as the SigV4 `YYYYMMDDTHHMMSSZ` basic-format
/// timestamp, split out so [`presign_r2_url`] stays pure.
fn amz_datetime() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// Build a SigV4 presigned URL for `method` on `bucket/key`. Pure — `datetime`
/// is injected — so tests can pin the clock and reproduce the signature.
#[allow(clippy::too_many_arguments)]
pub fn presign_r2_url(
    endpoint: &str,
    bucket: &str,
    region: &str,
    access_key: &str,
    secret_key: &str,
    method: &str,
    key: &str,
    expires: u64,
    datetime: &str,
) -> String {
    presign_r2_url_with_headers(
        endpoint, bucket, region, access_key, secret_key, method, key, expires, datetime, None, &[],
    )
}

/// [`presign_r2_url`], optionally binding an EXACT `Content-Length` and
/// signing `extra` headers (lowercase names).
///
/// With `Some(n)` the URL authorizes exactly `n` bytes; R2 rejects any other
/// length (#848). Every `extra` header must then be sent with exactly the
/// signed value (#2109: a shared object's checksum and `If-None-Match: *`).
#[allow(clippy::too_many_arguments)]
pub fn presign_r2_url_with_headers(
    endpoint: &str,
    bucket: &str,
    region: &str,
    access_key: &str,
    secret_key: &str,
    method: &str,
    key: &str,
    expires: u64,
    datetime: &str,
    content_length: Option<u64>,
    extra: &[(&str, String)],
) -> String {
    let date = &datetime[..8];
    let host = host_of(endpoint);

    // Canonical URI: `/<bucket>/<key>`, each path segment URI-encoded but with
    // `/` preserved (S3 encodes paths exactly once).
    let canonical_uri = format!(
        "/{}/{}",
        uri_encode(bucket, false),
        uri_encode(key, false)
    );

    // Canonical headers are lowercase and sorted by name — `content-length`
    // sorts before `host`, and `SignedHeaders` (both the canonical-request line
    // and the `X-Amz-SignedHeaders` query param) must list them in that order.
    let mut headers: Vec<(String, String)> = vec![("host".to_string(), host.to_string())];
    if let Some(n) = content_length {
        headers.push(("content-length".to_string(), n.to_string()));
    }
    headers.extend(extra.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())));
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers: String = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed_headers = headers.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let signed_headers = signed_headers.as_str();

    let credential = format!("{access_key}/{date}/{region}/s3/aws4_request");
    // Canonical query: params sorted by name, values URI-encoded (the credential
    // `/`s become %2F, and the signed-headers `;` becomes %3B). X-Amz-Signature
    // is NOT part of the canonical query.
    let canonical_query = {
        let mut params = [
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string()),
            ("X-Amz-Credential", uri_encode(&credential, true)),
            ("X-Amz-Date", datetime.to_string()),
            ("X-Amz-Expires", expires.to_string()),
            ("X-Amz-SignedHeaders", uri_encode(signed_headers, true)),
        ];
        params.sort_by(|a, b| a.0.cmp(b.0));
        params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&")
    };

    let payload_hash = "UNSIGNED-PAYLOAD";
    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );

    let scope = format!("{date}/{region}/s3/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{datetime}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let signing_key = derive_signing_key(secret_key, date, region, "s3");
    let signature = hex::encode(hmac_sha256(&signing_key, string_to_sign.as_bytes()));

    format!(
        "{}{canonical_uri}?{canonical_query}&X-Amz-Signature={signature}",
        scheme_host(endpoint)
    )
}

/// `https://host` (no path) of an endpoint URL, for building the final URL.
fn scheme_host(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s, r),
        None => ("https", url),
    };
    let host = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{host}")
}

/// Bare host (no scheme, no path) — the SigV4 `host` header value.
fn host_of(url: &str) -> &str {
    let rest = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    rest.split('/').next().unwrap_or(rest)
}

/// AWS-style percent-encoding (RFC 3986). Unreserved chars pass through; when
/// `encode_slash` is false, `/` is preserved (used for path segments). Matches
/// the canonical encoding S3 SigV4 requires.
fn uri_encode(s: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~')
            || (b == b'/' && !encode_slash);
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(char::from_digit((b >> 4) as u32, 16).unwrap().to_ascii_uppercase());
            out.push(char::from_digit((b & 0x0f) as u32, 16).unwrap().to_ascii_uppercase());
        }
    }
    out
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("hmac accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn derive_signing_key(secret: &str, date: &str, region: &str, service: &str) -> Vec<u8> {
    let k_secret = format!("AWS4{secret}");
    let k_date = hmac_sha256(k_secret.as_bytes(), date.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    hmac_sha256(&k_service, b"aws4_request")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(url: Option<&str>, api: Option<&str>) -> BrokerConfig {
        BrokerConfig {
            livekit_api_key: Some("key".into()),
            livekit_api_secret: Some("secret".into()),
            livekit_url: url.map(str::to_string),
            livekit_api_url: api.map(str::to_string),
            ..BrokerConfig::default()
        }
    }

    #[test]
    fn unset_api_url_derives_from_the_client_url() {
        let (base, src) = cfg(Some("wss://rtc.example.com"), None).livekit_api_base().unwrap();
        assert_eq!(base, "https://rtc.example.com");
        assert_eq!(src, ApiBaseSource::ClientUrl);
        assert_eq!(src.name(), "LIVEKIT_URL");
    }

    #[test]
    fn api_url_wins_when_set() {
        let (base, src) = cfg(Some("wss://rtc.example.com"), Some("https://lk-api.example.com/"))
            .livekit_api_base()
            .unwrap();
        assert_eq!(base, "https://lk-api.example.com");
        assert_eq!(src, ApiBaseSource::ApiUrl);
        assert_eq!(src.name(), "LIVEKIT_API_URL");
    }

    #[test]
    fn a_ws_scheme_api_url_is_normalised_too() {
        let (base, _) = select_api_base("wss://rtc.example.com", Some("ws://localhost:7880"));
        assert_eq!(base, "http://localhost:7880");
    }

    #[test]
    fn a_blank_api_url_falls_back() {
        let (base, src) = select_api_base("ws://localhost:7880", Some("   "));
        assert_eq!(base, "http://localhost:7880");
        assert_eq!(src, ApiBaseSource::ClientUrl);
    }

    #[test]
    fn api_url_alone_does_not_configure_livekit() {
        let c = cfg(None, Some("https://lk-api.example.com"));
        assert!(c.livekit_ready().is_none());
        assert!(c.livekit_api_base().is_none());
    }

    #[test]
    fn clients_still_get_livekit_url() {
        let c = cfg(Some("wss://rtc.example.com"), Some("https://lk-api.example.com"));
        assert_eq!(c.livekit_ready().unwrap().2, "wss://rtc.example.com");
    }
}
