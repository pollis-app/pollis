//! Content-free push fan-out, server-side (#987).
//!
//! Moved off the client, which needed a credential to read other people's `push_token` rows.
//!
//! # What a push carries
//!
//! An opaque per-notification handle `h` (#1122/#1157) and nothing else; on Android also the `tag` (#1508).
//!
//! A token registered with the `rich` capability (#1599) gets the same `{h}` in a
//! different envelope, so its client can decrypt on device and write the text itself:
//! iOS adds `mutableContent`, Android is data-only. See [`expo_message`].
//!
//! A read sends a silent `{ d: [handles] }` push to clear them (#1508); see [`dismiss_push`].
//!
//! A DM request (#1734) pushes its pending recipient once when it is created and
//! once more on its first message, never again until accepted, and never across a
//! block; see [`notify_dm_request`] and [`dm_push_plan`]. Accepting, leaving or
//! blocking clears it ([`dismiss_conversations_now`]).
//!
//! Best-effort throughout: a push that fails to send must never fail a send that
//! already landed.
//!
//! # What Expo said back (#1423)
//!
//! Expo errors arrive in 200 TICKETS and later RECEIPTS, so:
//!
//!   * every ticket is read ([`parse_tickets`]); errors are logged by CLASS only (Expo's text has tokens);
//!   * `DeviceNotRegistered` deletes that `push_token` row on the spot;
//!   * accepted ticket ids go in `push_ticket` (000037) for [`check_push_receipts`]; 24h max;
//!   * in-memory counts are served on `GET /v1/ops/push` ([`ops_push`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use libsql::Connection;
use pollis_api::devices::{
    DismissEntry, DismissPushBody, DismissPushResponse, DismissedPushHandlesBody,
    DismissedPushHandlesResponse, PushFetchBody, PushFetchResponse, ResolvePushHandleBody,
    PushReaction, ResolvePushHandleResponse, PUSH_KIND_DM_REQUEST, PUSH_KIND_REACTION,
    DISMISSED_QUERY_MAX_HANDLES, DISMISS_MAX_CONVERSATIONS,
};
use rand::rngs::OsRng;
use rand::RngCore as _;

use crate::error::AppError;
use crate::reads::authed_user;
use crate::writes::RawRequest;
use crate::AppState;
use crate::util::{BIND_CHUNK, MAX_BIND_PARAMS, placeholders};

/// Expo's push service endpoint. Accepts a JSON array of up to 100 messages.
pub(crate) const EXPO_PUSH_URL: &str = "https://exp.host/--/api/v2/push/send";

/// Where this process posts pushes instead of [`EXPO_PUSH_URL`]: an in-process test DS points
/// it at a fake Expo, so no test push ever leaves the machine (or prunes a test token on Expo's
/// "not registered"). Never set in production.
static EXPO_PUSH_URL_OVERRIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Point this process's pushes at `url` (tests). First call wins; false if already set.
pub fn set_expo_push_url(url: &str) -> bool {
    EXPO_PUSH_URL_OVERRIDE.set(url.to_string()).is_ok()
}

/// The push endpoint every production caller uses: Expo's, unless a test DS overrode it.
pub fn expo_push_url() -> &'static str {
    EXPO_PUSH_URL_OVERRIDE
        .get()
        .map(String::as_str)
        .unwrap_or(EXPO_PUSH_URL)
}

/// Expo's receipts endpoint. Accepts up to 1000 ticket ids per request.
const EXPO_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// Expo accepts up to 100 messages per request.
const EXPO_BATCH: usize = 100;

/// Expo accepts up to 1000 ticket ids per receipts request.
const RECEIPT_BATCH: usize = 1000;

/// Tickets asked about per sweep, at most. Anything beyond waits for the next
/// sweep or ages out, which only delays a prune.
const RECEIPTS_PER_SWEEP: usize = 10 * RECEIPT_BATCH;

/// How long a ticket is worth keeping: Expo discards receipts after 24 hours.
pub const PUSH_TICKET_MAX_AGE_SECS: i64 = 24 * 60 * 60;

/// The Expo access token the fan-out authenticates with (`EXPO_TOKEN`).
///
/// REQUIRED once Expo's Enhanced Security is on; set it BEFORE enabling that, or pushes drop.
fn expo_token() -> Option<&'static str> {
    static TOKEN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TOKEN
        .get_or_init(|| std::env::var("EXPO_TOKEN").ok().filter(|s| !s.is_empty()))
        .as_deref()
}

/// The POST for one batch, bearing the access token when one is configured.
///
/// Split out so the `Authorization` invariant is testable without the environment.
///
/// Also builds the receipts request.
fn expo_request<B: serde::Serialize + ?Sized>(
    url: &str,
    token: Option<&str>,
    body: &B,
) -> reqwest::RequestBuilder {
    let req = crate::util::http_post(crate::util::Upstream::ExpoPush, url).json(body);
    match token {
        Some(token) => req.bearer_auth(token),
        None => req,
    }
}

/// Who a send asked the DS to wake (#987, #843, #1431), decoded from the
/// `push_to` / `push_mentions` pair on `POST /v1/messages/send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushAudience {
    /// `None` = every other member; `Some(ids)` = only these, INTERSECTED with membership.
    pub only: Option<Vec<String>>,
    /// Members named directly by `@username`. They are woken even if they muted
    /// the channel; everyone else who muted it is skipped.
    pub mentioned: Vec<String>,
    /// Members in the channel's call (#2557). They are in the channel already,
    /// so a message there wakes none of them, named or not.
    pub in_call: Vec<String>,
}

impl PushAudience {
    /// Decode the wire pair; `None` when the send asked for no push.
    ///
    /// No `push_mentions` = a pre-#1431 client, whose `push_to` IS its mention list.
    pub fn from_send(
        push_to: Option<Vec<String>>,
        push_mentions: Option<Vec<String>>,
    ) -> Option<Self> {
        let push_to = push_to?;
        let mentioned = push_mentions.unwrap_or_else(|| push_to.clone());
        let only = if push_to.is_empty() { None } else { Some(push_to) };
        Some(Self { only, mentioned, in_call: Vec::new() })
    }
}

/// Wake the members of a conversation a send asked for with a content-free
/// notification.
///
/// `audience.only` only ever REMOVES recipients; muted members are dropped unless named (#1431).
pub async fn notify_new_message(
    conn: &Connection,
    conversation_id: &str,
    sender_id: &str,
    audience: &PushAudience,
    message: Option<&PushMessage>,
) -> anyhow::Result<()> {
    notify_new_message_at(conn, expo_push_url(), conversation_id, sender_id, audience, message).await
}

/// The message a push is for (#2056): the envelope's own id and delivery stamp,
/// recorded on the handle so a read can clear it by position, not by clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushMessage {
    pub id: String,
    pub sent_at: String,
}

/// [`notify_new_message`] against an explicit Expo URL, so a test can stand a
/// fake Expo up and see exactly which tokens a send would wake.
pub async fn notify_new_message_at(
    conn: &Connection,
    expo_url: &str,
    conversation_id: &str,
    sender_id: &str,
    audience: &PushAudience,
    message: Option<&PushMessage>,
) -> anyhow::Result<()> {
    let user_ids = push_recipients(conn, conversation_id, sender_id, audience).await?;
    if user_ids.is_empty() {
        return Ok(());
    }

    // `kind` mirrors the values the mobile push router understands
    // (mobile/hooks/usePushNotifications.ts): "channel" | "dm" | "dm_request".
    if !is_dm(conn, conversation_id).await? {
        // #2056: a recipient at an active desktop is held, not pushed.
        let now = crate::push_hold::hold_active(conn, expo_url, &user_ids, conversation_id, "channel", message).await;
        return fan_out(conn, expo_url, conversation_id, &now, "channel", message).await;
    }
    let plan = dm_push_plan(conn, conversation_id, sender_id, user_ids).await?;
    // #2056: likewise for a DM; a DM request is never held.
    let members = crate::push_hold::hold_active(conn, expo_url, &plan.members, conversation_id, "dm", message).await;
    fan_out(conn, expo_url, conversation_id, &members, "dm", message).await?;
    fan_out_request(conn, expo_url, conversation_id, &plan.requests, RequestPush::FirstMessage)
        .await
}

/// Push every device of `user_ids` with handles of one `kind`, minted for `message`.
pub(crate) async fn fan_out(
    conn: &Connection,
    expo_url: &str,
    conversation_id: &str,
    user_ids: &[String],
    kind: &str,
    message: Option<&PushMessage>,
) -> anyhow::Result<()> {
    if user_ids.is_empty() {
        return Ok(());
    }
    // A secret channel wakes only the devices that can show it (#2555).
    let secret = crate::directory::is_secret_channel(conn, conversation_id).await?;
    let tokens = push_tokens_for(conn, user_ids, secret).await?;
    if tokens.is_empty() {
        return Ok(());
    }
    let handles = mint_push_handles_for(conn, user_ids, conversation_id, kind, message).await;
    let messages: Vec<serde_json::Value> = tokens
        .iter()
        .map(|t| expo_message(&t.token, t.platform.as_deref(), t.caps, handles.get(&t.user_id)))
        .collect();
    let push_tokens: Vec<String> = tokens.into_iter().map(|t| t.token).collect();
    send_all(conn, expo_url, &messages, &push_tokens).await;
    Ok(())
}

/// POST `messages` to Expo in batches; `tokens[i]` is the token `messages[i]` is addressed to.
async fn send_all(
    conn: &Connection,
    expo_url: &str,
    messages: &[serde_json::Value],
    tokens: &[String],
) {
    let auth = expo_token();
    for (chunk, chunk_tokens) in messages.chunks(EXPO_BATCH).zip(tokens.chunks(EXPO_BATCH)) {
        send_batch(conn, expo_url, auth, chunk, chunk_tokens, stats()).await;
    }
}

/// Whom a DM message wakes (#1734), split by each recipient's membership.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DmPushPlan {
    /// Accepted members: the ordinary `dm` push.
    pub members: Vec<String>,
    /// Pending members for whom this is the request's one message-time push.
    pub requests: Vec<String>,
}

/// Split a DM send's recipients (#1734).
///
/// * A recipient in a block with the sender, either way, is never pushed. A block
///   resets the blocker's `accepted_at` and the blocked user can still send into
///   the DM, so before this the blocker was pushed for every message.
/// * An accepted member gets the ordinary push.
/// * A pending member is pushed for the request's FIRST message only: the send
///   that claims `request_pushed_at` (migration 000044) pushes, and every later
///   message waits unpushed until they accept. A DS running before that migration
///   cannot claim, and pushes as it did before.
pub async fn dm_push_plan(
    conn: &Connection,
    dm_channel_id: &str,
    sender_id: &str,
    recipients: Vec<String>,
) -> anyhow::Result<DmPushPlan> {
    let mut plan = DmPushPlan::default();
    for user in recipients {
        if crate::profile::is_blocked_either_way(conn, sender_id, &user).await? {
            continue;
        }
        match membership(conn, dm_channel_id, &user).await? {
            Some(Membership::Accepted) => plan.members.push(user),
            Some(Membership::Pending) if claim_request_push(conn, dm_channel_id, &user).await => {
                plan.requests.push(user);
            }
            Some(Membership::Pending) | None => {}
        }
    }
    Ok(plan)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Membership {
    Accepted,
    Pending,
}

pub(crate) async fn membership(
    conn: &Connection,
    dm_channel_id: &str,
    user_id: &str,
) -> anyhow::Result<Option<Membership>> {
    let mut rows = conn
        .query(
            "SELECT accepted_at IS NOT NULL FROM dm_channel_member \
             WHERE dm_channel_id = ?1 AND user_id = ?2",
            libsql::params![dm_channel_id.to_string(), user_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) if row.get::<i64>(0)? != 0 => Some(Membership::Accepted),
        Some(_) => Some(Membership::Pending),
        None => None,
    })
}

/// Take a pending request's one message-time push. True = this send pushes.
async fn claim_request_push(conn: &Connection, dm_channel_id: &str, user_id: &str) -> bool {
    let claimed = conn
        .execute(
            "UPDATE dm_channel_member SET request_pushed_at = datetime('now') \
             WHERE dm_channel_id = ?1 AND user_id = ?2 \
               AND accepted_at IS NULL AND request_pushed_at IS NULL",
            libsql::params![dm_channel_id.to_string(), user_id.to_string()],
        )
        .await;
    match claimed {
        Ok(n) => n > 0,
        Err(e) => {
            // Before migration 000044: push, as before #1734.
            tracing::debug!("dm request push claim skipped: {e}");
            true
        }
    }
}

/// Forget an accepted member's message-time request push, so a request that
/// comes back later (a block resets `accepted_at`; an unblock resurfaces the DM
/// as a request) is pushed once again. Best-effort: before migration 000044 there
/// is nothing to forget.
pub async fn reset_request_push(conn: &Connection, dm_channel_id: &str, user_id: &str) {
    let reset = conn
        .execute(
            "UPDATE dm_channel_member SET request_pushed_at = NULL \
             WHERE dm_channel_id = ?1 AND user_id = ?2 AND accepted_at IS NOT NULL",
            libsql::params![dm_channel_id.to_string(), user_id.to_string()],
        )
        .await;
    if let Err(e) = reset {
        tracing::debug!("dm request push reset skipped: {e}");
    }
}

/// Which of a DM request's two pushes this is (#1734).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestPush {
    /// The request was just created, or the member just added. Only a token that
    /// knows the `dm_request` kind is pushed: before #1734 a request pushed nothing.
    Created,
    /// The request's first message. A token that knows the kind gets a
    /// `dm_request` handle; any other gets the plain `dm` push it always got.
    FirstMessage,
}

/// Push a pending DM request to `user_ids` (#1734). The wire is the same
/// content-free `{h}` and generic text as every push; only the handle's kind
/// differs, so a capable client resolves it to "Message request" plus the
/// requester's name, and a tap opens the request list.
async fn fan_out_request(
    conn: &Connection,
    expo_url: &str,
    dm_channel_id: &str,
    user_ids: &[String],
    which: RequestPush,
) -> anyhow::Result<()> {
    if user_ids.is_empty() {
        return Ok(());
    }
    let pushed = |caps: PushCaps| caps.dm_request() || which == RequestPush::FirstMessage;
    let tokens: Vec<PushTarget> = push_tokens(conn, user_ids)
        .await?
        .into_iter()
        .filter(|t| pushed(t.caps))
        .collect();
    let mut capable_users: Vec<String> = Vec::new();
    let mut legacy_users: Vec<String> = Vec::new();
    for t in &tokens {
        let bucket = if t.caps.dm_request() {
            &mut capable_users
        } else {
            &mut legacy_users
        };
        if !bucket.contains(&t.user_id) {
            bucket.push(t.user_id.clone());
        }
    }
    let requests = mint_push_handles(
        conn,
        &capable_users,
        dm_channel_id,
        pollis_api::devices::PUSH_KIND_DM_REQUEST,
    )
    .await;
    let legacy = mint_push_handles(conn, &legacy_users, dm_channel_id, "dm").await;
    let mut messages = Vec::with_capacity(tokens.len());
    let mut message_tokens = Vec::with_capacity(tokens.len());
    for t in tokens {
        let handle = if t.caps.dm_request() {
            requests.get(&t.user_id)
        } else {
            legacy.get(&t.user_id)
        };
        messages.push(expo_message(&t.token, t.platform.as_deref(), t.caps, handle));
        message_tokens.push(t.token);
    }
    send_all(conn, expo_url, &messages, &message_tokens).await;
    Ok(())
}

/// A DM request was created, or a member added to a DM (#1734): push each pending
/// recipient once. Nobody in a block with the requester, either way, and nobody who
/// already accepted, is pushed.
pub async fn notify_dm_request(
    conn: &Connection,
    dm_channel_id: &str,
    requester_id: &str,
    recipients: &[String],
) -> anyhow::Result<()> {
    notify_dm_request_at(conn, expo_push_url(), dm_channel_id, requester_id, recipients).await
}

/// [`notify_dm_request`] against an explicit Expo URL, for tests.
pub async fn notify_dm_request_at(
    conn: &Connection,
    expo_url: &str,
    dm_channel_id: &str,
    requester_id: &str,
    recipients: &[String],
) -> anyhow::Result<()> {
    let mut pending: Vec<String> = Vec::new();
    for user in recipients {
        if user == requester_id || pending.contains(user) {
            continue;
        }
        if crate::profile::is_blocked_either_way(conn, requester_id, user).await? {
            continue;
        }
        if membership(conn, dm_channel_id, user).await? == Some(Membership::Pending) {
            pending.push(user.clone());
        }
    }
    fan_out_request(conn, expo_url, dm_channel_id, &pending, RequestPush::Created).await
}

/// [`notify_dm_request`] off the request path: a push must never delay or fail the write.
pub fn spawn_dm_request_push(
    db: std::sync::Arc<crate::db::Db>,
    dm_channel_id: String,
    requester_id: String,
    recipients: Vec<String>,
) {
    tokio::spawn(async move {
        let conn = match db.conn().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("dm request push: conn failed: {e}");
                return;
            }
        };
        if let Err(e) = notify_dm_request(&conn, &dm_channel_id, &requester_id, &recipients).await {
            // No ids: push logs name nothing (#1423).
            tracing::warn!("dm request push failed: {e}");
        }
    });
}

/// The users a send wakes: every member but the sender, narrowed to
/// `audience.only`, minus whoever muted the channel and is not named in
/// `audience.mentioned`, and minus everyone in its call (`audience.in_call`).
pub async fn push_recipients(
    conn: &Connection,
    conversation_id: &str,
    sender_id: &str,
    audience: &PushAudience,
) -> anyhow::Result<Vec<String>> {
    // Members other than the sender, across `is_member`'s three id shapes.
    let mut user_ids = conversation_recipients(conn, conversation_id, sender_id).await?;
    if let Some(allowed) = &audience.only {
        user_ids.retain(|u| allowed.contains(u));
    }
    user_ids.retain(|u| !audience.in_call.contains(u));
    if user_ids.is_empty() {
        return Ok(user_ids);
    }
    let muted = muted_by(conn, conversation_id).await;
    user_ids.retain(|u| !muted.contains(u) || audience.mentioned.contains(u));
    Ok(user_ids)
}

/// Every user who muted `channel_id` (#1431); a failed read counts as nobody.
pub(crate) async fn muted_by(conn: &Connection, channel_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let rows = conn
        .query(
            "SELECT user_id FROM channel_mute WHERE channel_id = ?1",
            libsql::params![channel_id.to_string()],
        )
        .await;
    let mut rows = match rows {
        Ok(r) => r,
        Err(e) => {
            tracing::debug!("channel_mute read skipped: {e}");
            return out;
        }
    };
    while let Ok(Some(row)) = rows.next().await {
        if let Ok(user) = row.get::<String>(0) {
            out.push(user);
        }
    }
    out
}

/// What Expo said went wrong with one message, as a fixed set of names.
///
/// Counted INSTEAD of Expo's text, which quotes the token; unknown is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PushErrorClass {
    DeviceNotRegistered,
    MessageTooBig,
    MessageRateExceeded,
    MismatchSenderId,
    InvalidCredentials,
    Other,
}

impl PushErrorClass {
    /// Classify Expo's `details.error`.
    pub fn from_expo(error: Option<&str>) -> Self {
        match error {
            Some("DeviceNotRegistered") => Self::DeviceNotRegistered,
            Some("MessageTooBig") => Self::MessageTooBig,
            Some("MessageRateExceeded") => Self::MessageRateExceeded,
            Some("MismatchSenderId") => Self::MismatchSenderId,
            Some("InvalidCredentials") => Self::InvalidCredentials,
            _ => Self::Other,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeviceNotRegistered => "DeviceNotRegistered",
            Self::MessageTooBig => "MessageTooBig",
            Self::MessageRateExceeded => "MessageRateExceeded",
            Self::MismatchSenderId => "MismatchSenderId",
            Self::InvalidCredentials => "InvalidCredentials",
            Self::Other => "Other",
        }
    }
}

/// One ticket or one receipt, reduced to what the DS acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    /// Accepted. For a ticket, `id` is what the receipt is fetched by; a
    /// receipt carries none.
    Ok { id: Option<String> },
    Error(PushErrorClass),
}

/// Read one ticket or receipt object: `{"status":"ok","id":…}` or
/// `{"status":"error","details":{"error":…}}`. Anything else is an `Other`
/// error, since a ticket we cannot read is one we cannot follow up.
fn parse_outcome(v: &serde_json::Value) -> PushOutcome {
    match v.get("status").and_then(|s| s.as_str()) {
        Some("ok") => PushOutcome::Ok {
            id: v.get("id").and_then(|i| i.as_str()).map(str::to_string),
        },
        Some("error") => PushOutcome::Error(PushErrorClass::from_expo(
            v.get("details")
                .and_then(|d| d.get("error"))
                .and_then(|e| e.as_str()),
        )),
        _ => PushOutcome::Error(PushErrorClass::Other),
    }
}

/// The tickets in a send response, in message order. `None` when the body has
/// no `data` to read (a request-level error).
pub fn parse_tickets(body: &serde_json::Value) -> Option<Vec<PushOutcome>> {
    match body.get("data")? {
        serde_json::Value::Array(items) => Some(items.iter().map(parse_outcome).collect()),
        // Expo answers a single-message request with a bare object. We always
        // send an array, but reading both costs nothing.
        obj @ serde_json::Value::Object(_) => Some(vec![parse_outcome(obj)]),
        _ => None,
    }
}

/// The receipts in a getReceipts response, keyed by ticket id. A ticket Expo
/// has no receipt for yet is simply absent.
pub fn parse_receipts(body: &serde_json::Value) -> Option<Vec<(String, PushOutcome)>> {
    let data = body.get("data")?.as_object()?;
    Some(
        data.iter()
            .map(|(id, v)| (id.clone(), parse_outcome(v)))
            .collect(),
    )
}

/// Expo's request-level error codes, kept only if Expo-shaped, so none can carry a token.
fn request_error_codes(body: &serde_json::Value) -> Vec<String> {
    body.get("errors")
        .and_then(|e| e.as_array())
        .map(|errors| {
            errors
                .iter()
                .filter_map(|e| e.get("code").and_then(|c| c.as_str()))
                .filter(|c| {
                    !c.is_empty()
                        && c.len() <= 64
                        && c.chars().all(|ch| ch.is_ascii_uppercase() || ch == '_')
                })
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Push outcome counts since the process started, for `GET /v1/ops/push`.
///
/// Counts only: no token, user, conversation, or time of any single push.
#[derive(Default)]
pub struct PushStats {
    inner: Mutex<PushCounts>,
}

#[derive(Default, Clone, serde::Serialize)]
struct PushCounts {
    since: u64,
    /// Messages in send requests Expo answered with tickets.
    messages_sent: u64,
    /// Send requests that failed outright: a transport error, a non-2xx, or a
    /// body with no tickets. Every message in such a request was lost.
    send_request_failures: u64,
    /// Request-level error codes Expo named, by code.
    send_request_errors: BTreeMap<String, u64>,
    tickets_ok: u64,
    ticket_errors: BTreeMap<&'static str, u64>,
    /// Receipts requests that failed outright; their tickets are asked about
    /// again on the next sweep.
    receipt_request_failures: u64,
    receipts_ok: u64,
    receipt_errors: BTreeMap<&'static str, u64>,
    /// Tickets dropped unanswered after 24 hours.
    tickets_expired: u64,
    /// `push_token` rows deleted on `DeviceNotRegistered`.
    tokens_pruned: u64,
}

impl PushStats {
    fn with(&self, f: impl FnOnce(&mut PushCounts)) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.since == 0 {
            g.since = crate::util::now_unix();
        }
        f(&mut g);
    }

    /// The counts as served on `GET /v1/ops/push`.
    pub fn snapshot(&self) -> serde_json::Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone();
        serde_json::to_value(g).unwrap_or(serde_json::Value::Null)
    }
}

/// Process-wide: the fan-out and the GC sweep run outside any `AppState`.
pub fn stats() -> &'static PushStats {
    static STATS: std::sync::OnceLock<PushStats> = std::sync::OnceLock::new();
    STATS.get_or_init(PushStats::default)
}

/// POST one batch to Expo and act on every ticket. Never fails; errors are counted and logged.
///
/// `tokens[i]` is the token `messages[i]` is addressed to; Expo returns the
/// tickets in message order.
async fn send_batch(
    conn: &Connection,
    url: &str,
    auth: Option<&str>,
    messages: &[serde_json::Value],
    tokens: &[String],
    stats: &PushStats,
) {
    // Through `util::http_post`, which forces a deadline (#913).
    let response = match expo_request(url, auth, messages).send().await {
        Ok(r) => r,
        Err(e) => {
            stats.with(|c| c.send_request_failures += 1);
            tracing::warn!("expo push send failed: {}", e.without_url());
            return;
        }
    };
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or(serde_json::Value::Null);
    let codes = request_error_codes(&body);
    let tickets = if status.is_success() {
        parse_tickets(&body)
    } else {
        None
    };
    let Some(tickets) = tickets else {
        stats.with(|c| {
            c.send_request_failures += 1;
            for code in &codes {
                *c.send_request_errors.entry(code.clone()).or_default() += 1;
            }
        });
        // The status and Expo's error codes only: the body can quote tokens.
        tracing::warn!("expo push request failed: status {status}, codes {codes:?}");
        return;
    };
    stats.with(|c| c.messages_sent += messages.len() as u64);
    if tickets.len() != tokens.len() {
        tracing::warn!(
            "expo push: {} ticket(s) for {} message(s); acting on the aligned prefix",
            tickets.len(),
            tokens.len()
        );
    }
    let now = crate::util::now_unix() as i64;
    let mut ok_tickets: Vec<(String, &String)> = Vec::new();
    for (outcome, token) in tickets.into_iter().zip(tokens) {
        match outcome {
            PushOutcome::Ok { id } => {
                stats.with(|c| c.tickets_ok += 1);
                if let Some(id) = id {
                    ok_tickets.push((id, token));
                }
            }
            PushOutcome::Error(class) => {
                stats.with(|c| *c.ticket_errors.entry(class.as_str()).or_default() += 1);
                tracing::warn!("expo push ticket error: {}", class.as_str());
                if class == PushErrorClass::DeviceNotRegistered {
                    prune_token(conn, token, stats).await;
                }
            }
        }
    }
    store_tickets(conn, &ok_tickets, now).await;
}

/// Record one Expo batch's ok tickets for the receipt check, in one INSERT
/// (#2182; at most [`EXPO_BATCH`] rows of 3 binds). Best-effort, like
/// everything here: a ticket only drives `DeviceNotRegistered` pruning, never
/// delivery, so a failure is logged and dropped (a DS running before migration
/// 000037 simply checks no receipt). `OR IGNORE` skips a row that would break a
/// constraint (a duplicate, an overlong id) and keeps the rest.
async fn store_tickets(conn: &Connection, tickets: &[(String, &String)], now: i64) {
    if tickets.is_empty() {
        return;
    }
    let rows = vec!["(?, ?, ?)"; tickets.len()].join(", ");
    let mut params: Vec<libsql::Value> = Vec::with_capacity(tickets.len() * 3);
    for (id, token) in tickets {
        params.push(id.clone().into());
        params.push((*token).clone().into());
        params.push(now.into());
    }
    let stored = conn
        .execute(
            &format!("INSERT OR IGNORE INTO push_ticket (ticket_id, token, created_at) VALUES {rows}"),
            params,
        )
        .await;
    if let Err(e) = stored {
        tracing::debug!("push_ticket insert skipped: {e}");
    }
}

/// Delete a token Expo says no longer reaches a device, and any tickets still
/// waiting on it. A device that is in fact still there re-registers on its next
/// launch or foreground.
async fn prune_token(conn: &Connection, token: &str, stats: &PushStats) {
    let deleted = conn
        .execute(
            "DELETE FROM push_token WHERE token = ?1",
            libsql::params![token.to_string()],
        )
        .await;
    match deleted {
        Ok(n) => {
            if n > 0 {
                stats.with(|c| c.tokens_pruned += n);
            }
        }
        Err(e) => tracing::warn!("push_token prune failed: {e}"),
    }
    let tickets = conn
        .execute(
            "DELETE FROM push_ticket WHERE token = ?1",
            libsql::params![token.to_string()],
        )
        .await;
    if let Err(e) = tickets {
        tracing::debug!("push_ticket prune skipped: {e}");
    }
}

/// What one receipts sweep did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReceiptSweep {
    /// Tickets dropped unanswered because they passed 24 hours.
    pub expired: u64,
    /// Tickets Expo had a receipt for, now deleted.
    pub checked: u64,
    /// Of those, the ones that were errors.
    pub errors: u64,
}

/// Ask Expo for the receipts of every outstanding ticket and act on them.
/// Called from the GC sweep in `main`.
pub async fn check_push_receipts(conn: &Connection) -> anyhow::Result<ReceiptSweep> {
    check_receipts_at(conn, EXPO_RECEIPTS_URL, expo_token(), stats()).await
}

async fn check_receipts_at(
    conn: &Connection,
    url: &str,
    auth: Option<&str>,
    stats: &PushStats,
) -> anyhow::Result<ReceiptSweep> {
    let mut sweep = ReceiptSweep::default();
    let cutoff = crate::util::now_unix() as i64 - PUSH_TICKET_MAX_AGE_SECS;
    sweep.expired = conn
        .execute(
            "DELETE FROM push_ticket WHERE created_at < ?1",
            libsql::params![cutoff],
        )
        .await?;
    if sweep.expired > 0 {
        stats.with(|c| c.tickets_expired += sweep.expired);
    }

    let mut rows = conn
        .query(
            "SELECT ticket_id, token FROM push_ticket ORDER BY created_at LIMIT ?1",
            libsql::params![RECEIPTS_PER_SWEEP as i64],
        )
        .await?;
    let mut pending: HashMap<String, String> = HashMap::new();
    while let Some(row) = rows.next().await? {
        pending.insert(row.get::<String>(0)?, row.get::<String>(1)?);
    }
    let ids: Vec<&String> = pending.keys().collect();

    for chunk in ids.chunks(RECEIPT_BATCH) {
        let body = serde_json::json!({ "ids": chunk });
        let response = match expo_request(url, auth, &body).send().await {
            Ok(r) => r,
            Err(e) => {
                stats.with(|c| c.receipt_request_failures += 1);
                tracing::warn!("expo receipts request failed: {}", e.without_url());
                continue;
            }
        };
        let status = response.status();
        let json: serde_json::Value = response.json().await.unwrap_or(serde_json::Value::Null);
        let receipts = if status.is_success() {
            parse_receipts(&json)
        } else {
            None
        };
        let Some(receipts) = receipts else {
            stats.with(|c| c.receipt_request_failures += 1);
            let codes = request_error_codes(&json);
            tracing::warn!("expo receipts request failed: status {status}, codes {codes:?}");
            continue;
        };
        for (id, outcome) in receipts {
            // Only ids we asked about: a receipt for anything else is ignored
            // rather than trusted to name a row.
            let Some(token) = pending.get(&id) else {
                continue;
            };
            match outcome {
                PushOutcome::Ok { .. } => stats.with(|c| c.receipts_ok += 1),
                PushOutcome::Error(class) => {
                    sweep.errors += 1;
                    stats.with(|c| *c.receipt_errors.entry(class.as_str()).or_default() += 1);
                    tracing::warn!("expo push receipt error: {}", class.as_str());
                    if class == PushErrorClass::DeviceNotRegistered {
                        prune_token(conn, token, stats).await;
                    }
                }
            }
            conn.execute(
                "DELETE FROM push_ticket WHERE ticket_id = ?1",
                libsql::params![id],
            )
            .await?;
            sweep.checked += 1;
        }
    }
    Ok(sweep)
}

/// `GET /v1/ops/push` — push counts plus pending tickets. Operator token: 404 unset, 401 wrong.
pub async fn ops_push(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(expected) = state.metrics_token.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !crate::bearer_token_matches(&headers, expected) {
        return crate::error::AuthRejection::Unauthorized.into_response();
    }
    let pending = match state.db.conn().await {
        Ok(conn) => pending_tickets(&conn).await.ok(),
        Err(_) => None,
    };
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "now": crate::util::now_unix(),
            "pending_receipts": pending,
            "counts": stats().snapshot(),
            // #2531: reaction notification decisions, by outcome.
            "reactions": crate::reaction_notify::stats().snapshot(),
        })),
    )
        .into_response()
}

async fn pending_tickets(conn: &Connection) -> anyhow::Result<i64> {
    let mut rows = conn.query("SELECT COUNT(*) FROM push_ticket", ()).await?;
    match rows.next().await? {
        Some(row) => Ok(row.get::<i64>(0)?),
        None => Ok(0),
    }
}

/// Every member of `conversation_id` except `sender_id`.
async fn conversation_recipients(
    conn: &Connection,
    conversation_id: &str,
    sender_id: &str,
) -> anyhow::Result<Vec<String>> {
    crate::util::query_strings(
        conn,
        "SELECT user_id FROM dm_channel_member \
         WHERE dm_channel_id = ?1 AND user_id <> ?2 \
         UNION \
         SELECT user_id FROM group_member \
         WHERE group_id = ?1 AND user_id <> ?2 \
         UNION \
         SELECT gm.user_id FROM channels c \
         JOIN group_member gm ON gm.group_id = c.group_id \
         WHERE c.id = ?1 AND gm.user_id <> ?2 AND c.visibility = 'public' \
         UNION \
         SELECT scm.user_id FROM secret_channel_member scm \
         JOIN channels c ON c.id = scm.channel_id AND c.visibility = 'secret' \
         JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = scm.user_id \
         WHERE scm.channel_id = ?1 AND scm.user_id <> ?2",
        libsql::params![conversation_id.to_string(), sender_id.to_string()],
    )
    .await
}

/// What a client registered it can do with a push (#1599), as stored in `push_token.caps`.
///
/// Built only from the allowlist in [`PushCaps::from_wire`] or a stored bitmask, so an
/// unknown capability can neither be stored nor change a payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PushCaps {
    rich: bool,
    dm_request: bool,
    reaction: bool,
}

impl PushCaps {
    const RICH: i64 = 1;
    const DM_REQUEST: i64 = 2;
    const REACTION: i64 = 4;

    /// The registration's `caps`, reduced to the ones this DS knows. Missing or unknown = none.
    pub fn from_wire(caps: &[String]) -> Self {
        Self {
            rich: caps.iter().any(|c| c == pollis_api::devices::PUSH_CAP_RICH),
            dm_request: caps
                .iter()
                .any(|c| c == pollis_api::devices::PUSH_CAP_DM_REQUEST),
            reaction: caps
                .iter()
                .any(|c| c == pollis_api::devices::PUSH_CAP_REACTION),
        }
    }

    /// The stored column. Bits this DS does not know are ignored.
    pub fn from_bits(bits: i64) -> Self {
        Self {
            rich: bits & Self::RICH != 0,
            dm_request: bits & Self::DM_REQUEST != 0,
            reaction: bits & Self::REACTION != 0,
        }
    }

    pub fn bits(self) -> i64 {
        let mut bits = 0;
        if self.rich {
            bits |= Self::RICH;
        }
        if self.dm_request {
            bits |= Self::DM_REQUEST;
        }
        if self.reaction {
            bits |= Self::REACTION;
        }
        bits
    }

    /// The client rewrites the notification itself after decrypting on device.
    pub fn rich(self) -> bool {
        self.rich
    }

    /// The client knows the `dm_request` push kind (#1734).
    pub fn dm_request(self) -> bool {
        self.dm_request
    }

    /// The client knows the `reaction` push kind (#2531).
    pub fn reaction(self) -> bool {
        self.reaction
    }
}

/// The tokens a send in `conversation_id` to `user_ids` would wake: the fan-out's own read,
/// which for a secret channel keeps only the devices that can show it (#2555).
pub async fn push_targets_in(
    conn: &Connection,
    conversation_id: &str,
    user_ids: &[String],
) -> anyhow::Result<Vec<(String, String)>> {
    let secret = crate::directory::is_secret_channel(conn, conversation_id).await?;
    Ok(push_tokens_for(conn, user_ids, secret)
        .await?
        .into_iter()
        .map(|t| (t.token, t.user_id))
        .collect())
}

/// The tokens a send to `user_ids` would wake, as `(token, user_id)`: the fan-out's own read.
pub async fn push_targets(conn: &Connection, user_ids: &[String]) -> anyhow::Result<Vec<(String, String)>> {
    Ok(push_tokens(conn, user_ids)
        .await?
        .into_iter()
        .map(|t| (t.token, t.user_id))
        .collect())
}

/// One registered device a send may wake.
struct PushTarget {
    token: String,
    platform: Option<String>,
    user_id: String,
    caps: PushCaps,
}

/// Every registered device of `user_ids`, minus a token bound to a revoked device (#2259).
///
/// A LEFT JOIN, so a row with no device binding (pre-#1090) still counts.
///
/// The handle is minted per RECIPIENT USER (#1122), so it names no conversation.
async fn push_tokens(conn: &Connection, user_ids: &[String]) -> anyhow::Result<Vec<PushTarget>> {
    push_tokens_for(conn, user_ids, false).await
}

/// [`push_tokens`]; with `secret` (#2555) only the tokens of a device whose build can show a
/// secret channel, so an older build is never woken for one it cannot open.
async fn push_tokens_for(conn: &Connection, user_ids: &[String], secret: bool) -> anyhow::Result<Vec<PushTarget>> {
    let mut out = Vec::new();
    let capable = if secret { " AND d.device_id IS NOT NULL AND (d.caps & 1) != 0" } else { "" };
    for chunk in user_ids.chunks(BIND_CHUNK) {
        let placeholders = placeholders(chunk.len(), 1);
        let sql = format!(
            "SELECT t.token, t.platform, t.user_id, t.caps FROM push_token t \
             LEFT JOIN user_device d ON d.device_id = t.device_id AND d.user_id = t.user_id \
             WHERE t.user_id IN ({placeholders}) AND d.revoked_at IS NULL{capable}"
        );
        let params: Vec<libsql::Value> = chunk.iter().map(|u| u.clone().into()).collect();
        let mut rows = conn.query(&sql, params).await?;
        while let Some(row) = rows.next().await? {
            out.push(PushTarget {
                token: row.get(0)?,
                platform: row.get(1)?,
                user_id: row.get(2)?,
                caps: PushCaps::from_bits(row.get(3)?),
            });
        }
    }
    Ok(out)
}

/// One Expo message, built from nothing but the token, the platform, the
/// registered capabilities and the handle — so what leaves this process can be
/// asserted on directly.
///
/// **The `data` blob is the whole privacy surface:** the opaque handle and NOTHING else (#1157).
///
/// A `None` handle (minting failed) still sends the buzz, unrouted, never naming the conversation.
///
/// A `rich` token (#1599) with a handle gets the same `{h}` in another envelope:
///
/// * **iOS:** today's message plus `mutableContent`, so the Notification Service
///   Extension may rewrite it. It replaces the English title and body even when its fetch
///   fails, with the same generic text in the iOS language, so this English reaches a
///   screen only for tokens without `rich` (builds from before #1599).
/// * **Android:** data-only, high priority: no title, body, channel or tag, so no
///   system notification exists and the app posts its own (tagged `h`, on its own channel).
///
/// A `rich` token with no handle gets today's message: there is nothing for the
/// client to fetch by, and the user is still told.
fn expo_message(
    token: &str,
    platform: Option<&str>,
    caps: PushCaps,
    handle: Option<&String>,
) -> serde_json::Value {
    if let (true, Some(h)) = (caps.rich(), handle) {
        if platform == Some("android") {
            return serde_json::json!({
                "to": token,
                "priority": "high",
                "data": { "h": h },
            });
        }
        if platform == Some("ios") {
            let mut msg = generic_message(token, platform, Some(h));
            msg["mutableContent"] = serde_json::Value::Bool(true);
            return msg;
        }
    }
    generic_message(token, platform, handle)
}

/// Today's visible "New message" push, unchanged since #1508.
fn generic_message(
    token: &str,
    platform: Option<&str>,
    handle: Option<&String>,
) -> serde_json::Value {
    let mut msg = serde_json::json!({
        "to": token,
        "title": "New message",
        "body": "You have a new message",
        "priority": "high",
        "data": { "h": handle },
    });
    // Android posts to the channel the client created at startup.
    if platform == Some("android") {
        msg["channelId"] = serde_json::Value::String("default".into());
        // #1508: the tray keeps only the tag, so tag with the random handle (never per conversation).
        if let Some(h) = handle {
            msg["tag"] = serde_json::Value::String(h.clone());
        }
    }
    msg
}

/// Mint one opaque handle per recipient user and record what it resolves to
/// (#1122). Returns `user_id -> handle`.
///
/// 128 random bits per notification: an HMAC of the conversation would be countable.
///
/// Best-effort: a user with no handle gets no `h`.
pub async fn mint_push_handles(
    conn: &Connection,
    user_ids: &[String],
    conversation_id: &str,
    kind: &str,
) -> HashMap<String, String> {
    mint_push_handles_for(conn, user_ids, conversation_id, kind, None).await
}

/// [`mint_push_handles`], recording the message each handle is for (#2056) so a
/// read clears it by position. `None` (a DM request) clears by time alone.
pub async fn mint_push_handles_for(
    conn: &Connection,
    user_ids: &[String],
    conversation_id: &str,
    kind: &str,
    message: Option<&PushMessage>,
) -> HashMap<String, String> {
    // One handle per recipient user, minted in memory.
    let mut minted: Vec<(String, String)> = Vec::with_capacity(user_ids.len());
    let mut seen = std::collections::HashSet::with_capacity(user_ids.len());
    for user in user_ids {
        if !seen.insert(user.as_str()) {
            continue;
        }
        minted.push((user.clone(), fresh_handle()));
    }
    // Written a chunk per statement (#2182): each chunk is ONE autocommit
    // INSERT, awaited here, so every handle is committed before the caller
    // posts its first push. Never a transaction held across the Expo call.
    let mut out = HashMap::new();
    for chunk in minted.chunks(MAX_BIND_PARAMS / HANDLE_BINDS) {
        match insert_push_handles(conn, chunk, conversation_id, kind, message).await {
            Ok(()) => out.extend(chunk.iter().cloned()),
            Err(e) => {
                // No user id: push logs name no one (#1423).
                tracing::warn!("push handle batch insert failed, writing them one by one: {e}");
                // A transient failure leaves this connection's stream suspect:
                // record the fault (#1500; the pool then drops the connection
                // and the database's sockets) and continue on a new stream.
                // Never inside a transaction, whose statements must stay on
                // its own stream (every caller writes in autocommit).
                let err = anyhow::Error::from(e);
                if crate::error::note_transient(&err) && conn.is_autocommit() {
                    conn.reset().await;
                }
                for row in chunk {
                    match insert_push_handles(conn, std::slice::from_ref(row), conversation_id, kind, message)
                        .await
                    {
                        Ok(()) => {
                            out.insert(row.0.clone(), row.1.clone());
                        }
                        Err(e) => tracing::warn!("push handle insert failed: {e}"),
                    }
                }
            }
        }
    }
    out
}

/// 128 random bits, base64url: one notification's opaque handle (#1122).
fn fresh_handle() -> String {
    use base64::Engine as _;
    let mut raw = [0u8; 16];
    OsRng.fill_bytes(&mut raw);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
}

/// Push a reaction to one of `target`'s messages (#2531) to every device of theirs that knows
/// the `reaction` kind. Returns how many tokens were pushed (0: no capable device, or the
/// handle could not be written, so there is nothing a tap could resolve).
///
/// The handle records the reactor and emoji beside the reacted message, for the rich fetch;
/// `message_sent_at` stays NULL, so a read clears it by time. The push is the same `{h}` every
/// message push is, so the providers learn nothing new.
pub async fn push_reaction(
    conn: &Connection,
    expo_url: &str,
    conversation_id: &str,
    target: &str,
    message_id: &str,
    reactor: &str,
    emoji: &str,
) -> anyhow::Result<usize> {
    let secret = crate::directory::is_secret_channel(conn, conversation_id).await?;
    let tokens: Vec<PushTarget> = push_tokens_for(conn, &[target.to_string()], secret)
        .await?
        .into_iter()
        .filter(|t| t.caps.reaction())
        .collect();
    if tokens.is_empty() {
        return Ok(0);
    }
    let handle = fresh_handle();
    let wrote = conn
        .execute(
            "INSERT INTO push_handle \
             (handle, user_id, conversation_id, kind, message_id, actor_id, emoji) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(handle) DO NOTHING",
            libsql::params![
                handle.clone(),
                target.to_string(),
                conversation_id.to_string(),
                PUSH_KIND_REACTION,
                message_id.to_string(),
                reactor.to_string(),
                emoji.to_string()
            ],
        )
        .await;
    if let Err(e) = wrote {
        // No ids: push logs name no one (#1423).
        tracing::warn!("reaction push handle insert failed: {e}");
        return Ok(0);
    }
    let messages: Vec<serde_json::Value> = tokens
        .iter()
        .map(|t| expo_message(&t.token, t.platform.as_deref(), t.caps, Some(&handle)))
        .collect();
    let push_tokens: Vec<String> = tokens.into_iter().map(|t| t.token).collect();
    send_all(conn, expo_url, &messages, &push_tokens).await;
    Ok(push_tokens.len())
}

/// Whether `target` holds a live `reaction` handle from `reactor` for `message_id` (#2531): they
/// were already told about this reactor on this message. A failed read counts as no.
pub async fn reaction_handle_exists(conn: &Connection, target: &str, reactor: &str, message_id: &str) -> bool {
    let rows = conn
        .query(
            "SELECT 1 FROM push_handle \
             WHERE user_id = ?1 AND kind = ?2 AND actor_id = ?3 AND message_id = ?4 \
               AND created_at >= datetime('now', ?5) LIMIT 1",
            libsql::params![
                target.to_string(),
                PUSH_KIND_REACTION,
                reactor.to_string(),
                message_id.to_string(),
                format!("-{PUSH_HANDLE_TTL_DAYS} days")
            ],
        )
        .await;
    match rows {
        Ok(mut rows) => matches!(rows.next().await, Ok(Some(_))),
        Err(e) => {
            tracing::debug!("reaction handle read skipped: {e}");
            false
        }
    }
}

/// What a `reaction` handle of `user_id`'s names (#2531), inside the TTL; `None` for any other
/// kind, someone else's handle, or an expired one.
pub async fn lookup_reaction_handle(
    conn: &Connection,
    user_id: &str,
    handle: &str,
) -> anyhow::Result<Option<PushReaction>> {
    let mut rows = conn
        .query(
            "SELECT actor_id, emoji, message_id, dismissed_at IS NOT NULL, conversation_id FROM push_handle \
             WHERE handle = ?1 AND user_id = ?2 AND kind = ?3 \
               AND created_at >= datetime('now', ?4) \
             LIMIT 1",
            libsql::params![
                handle.to_string(),
                user_id.to_string(),
                PUSH_KIND_REACTION,
                format!("-{PUSH_HANDLE_TTL_DAYS} days")
            ],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let (Some(reactor_id), Some(emoji), Some(message_id)) = (
        row.get::<Option<String>>(0)?,
        row.get::<Option<String>>(1)?,
        row.get::<Option<String>>(2)?,
    ) else {
        return Ok(None);
    };
    let conversation_id: String = row.get(4)?;
    drop(rows);
    let dismissed = row.get::<i64>(3)? != 0;
    let is_dm = is_dm(conn, &conversation_id).await?;
    let one_to_one = is_dm && dm_member_count(conn, &conversation_id).await? == 2;
    Ok(Some(PushReaction {
        reactor_id,
        emoji,
        message_id,
        is_dm,
        one_to_one,
        dismissed,
    }))
}

/// How many members a DM has (#2531: a two-member DM is one-to-one).
pub(crate) async fn dm_member_count(conn: &Connection, dm_channel_id: &str) -> anyhow::Result<i64> {
    let mut rows = conn
        .query(
            "SELECT COUNT(*) FROM dm_channel_member WHERE dm_channel_id = ?1",
            libsql::params![dm_channel_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<i64>(0)?,
        None => 0,
    })
}

/// Whether a resolved handle's conversation is a DM (#2531, for tap routing): the kind says so
/// for every kind but a reaction, which can be either and is read from the conversation.
async fn handle_is_dm(conn: &Connection, conversation_id: &str, kind: &str) -> anyhow::Result<bool> {
    Ok(match kind {
        "dm" => true,
        k if k == PUSH_KIND_DM_REQUEST => true,
        "channel" => false,
        _ => is_dm(conn, conversation_id).await?,
    })
}

/// Bind parameters per `push_handle` row in [`insert_push_handles`].
const HANDLE_BINDS: usize = 6;

/// Write `rows` (`(user_id, handle)`) in one INSERT.
///
/// `ON CONFLICT(handle) DO NOTHING`: a handle is 128 random bits, so the only
/// row it can meet is its own, from an attempt whose answer was lost; the
/// retry then succeeds with the row already in place. Any other violation
/// still fails the statement.
async fn insert_push_handles(
    conn: &Connection,
    rows: &[(String, String)],
    conversation_id: &str,
    kind: &str,
    message: Option<&PushMessage>,
) -> libsql::Result<()> {
    let values = vec!["(?, ?, ?, ?, ?, ?)"; rows.len()].join(", ");
    let mut params: Vec<libsql::Value> = Vec::with_capacity(rows.len() * HANDLE_BINDS);
    for (user, handle) in rows {
        params.push(handle.clone().into());
        params.push(user.clone().into());
        params.push(conversation_id.to_string().into());
        params.push(kind.to_string().into());
        params.push(message.map(|m| m.id.clone()).into());
        params.push(message.map(|m| m.sent_at.clone()).into());
    }
    conn.execute(
        &format!(
            "INSERT INTO push_handle \
             (handle, user_id, conversation_id, kind, message_id, message_sent_at) \
             VALUES {values} ON CONFLICT(handle) DO NOTHING"
        ),
        params,
    )
    .await?;
    Ok(())
}

pub(crate) async fn is_dm(conn: &Connection, conversation_id: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM dm_channel WHERE id = ?1 LIMIT 1",
            libsql::params![conversation_id.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// How long a minted handle stays resolvable (#1122).
///
/// Days, not months: the tap may come late, and a background re-ingest resolves first.
///
/// The TTL mitigates holding a durable notification-to-user record.
pub const PUSH_HANDLE_TTL_DAYS: i64 = 7;

/// POST `/v1/push/resolve` — trade an opaque handle for its routing target.
///
/// Scoped to the caller: someone else's handle answers exactly like a missing one.
///
/// **Deliberately not single-use:** background re-ingest and the later tap both resolve it.
pub async fn resolve_push_handle(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: ResolvePushHandleBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    let who = match authed_user(&state, &req, None).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let found = lookup_push_handle(&conn, &who, &parsed.handle).await?;
    let Some((conversation_id, kind)) = found else {
        return Ok(crate::writes::ok_response::<ResolvePushHandleBody>(
            ResolvePushHandleResponse { conversation_id: None, kind: None, message_id: None, is_dm: None },
        ));
    };
    // #2531: a reaction opens at the reacted message; every kind says DM or channel.
    let message_id = if kind == PUSH_KIND_REACTION {
        lookup_reaction_handle(&conn, &who, &parsed.handle)
            .await?
            .map(|r| r.message_id)
    } else {
        None
    };
    let is_dm = Some(handle_is_dm(&conn, &conversation_id, &kind).await?);
    Ok(crate::writes::ok_response::<ResolvePushHandleBody>(
        ResolvePushHandleResponse {
            conversation_id: Some(conversation_id),
            kind: Some(kind),
            message_id,
            is_dm,
        },
    ))
}

/// POST `/v1/push/fetch` — a push notification's resolve, Welcome read,
/// catch-up and DM peer keys in ONE round trip (#1804).
///
/// Answers exactly what the separate endpoints would, for the verified signing
/// device: the same scoping, the same "not yours reads as unknown". The one write is the
/// delivery cursors the body carries (`advance`, #2160), applied by the catch-up exactly as
/// `/v1/watermarks/advance` applies them, for the signing device only; the client still acks
/// Welcomes itself.
pub async fn push_fetch(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: PushFetchBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    let who = match crate::reads::reader(
        &state,
        &req,
        parsed.user_id.as_deref(),
        parsed.device_id.as_deref(),
    )
    .await?
    {
        Ok(r) => r,
        Err(resp) => return Ok(resp),
    };
    // A body naming a DIFFERENT user is a 403, not an ignored field.
    if let Some(u) = parsed.user_id.as_deref() {
        if state.require_auth && u != who.user_id {
            return Ok(crate::error::AuthRejection::Forbidden.into_response());
        }
    }
    let answer = push_fetch_answer(&state, &who, &parsed).await?;
    Ok(crate::writes::ok_response::<PushFetchBody>(answer))
}

async fn push_fetch_answer(
    state: &AppState,
    who: &crate::reads::Reader,
    parsed: &PushFetchBody,
) -> Result<PushFetchResponse, AppError> {
    let mut answer = PushFetchResponse {
        conversation_id: None,
        kind: None,
        welcomes: None,
        catch_up: None,
        account_keys: Vec::new(),
        account_keys_for: Vec::new(),
        dismissed: false,
        message_id: None,
        reaction: None,
    };
    let found = {
        let conn = state.db.conn().await?;
        lookup_push_handle_state(&conn, &who.user_id, &parsed.handle).await?
    };
    let Some((conversation_id, kind, dismissed, message_id)) = found else {
        return Ok(answer);
    };
    answer.dismissed = dismissed;
    // A reaction's message is in `reaction`; a message handle's is the message it was for.
    if kind != PUSH_KIND_REACTION {
        answer.message_id = message_id;
    }
    // #2531: a reaction fetches nothing but what its handle names.
    if kind == PUSH_KIND_REACTION {
        let conn = state.db.conn().await?;
        answer.reaction = lookup_reaction_handle(&conn, &who.user_id, &parsed.handle).await?;
        answer.conversation_id = Some(conversation_id);
        answer.kind = Some(kind);
        return Ok(answer);
    }
    let (want_envelopes, want_dm, want_welcomes) = match kind.as_str() {
        "dm" => (true, true, true),
        "channel" => (true, false, true),
        // A request the user has not accepted: who is asking, nothing they wrote.
        k if k == PUSH_KIND_DM_REQUEST => (false, true, false),
        _ => {
            answer.conversation_id = Some(conversation_id);
            answer.kind = Some(kind);
            return Ok(answer);
        }
    };
    let catch_up_body = crate::directory::CatchUpBody {
        conversation_id: conversation_id.clone(),
        want_envelopes,
        want_dm,
        want_roster: false,
        want_membership_version: false,
        // The same pending answer and owed cursors a catch-up carries (#2160).
        pending_in_suite: parsed.count_key_packages_in_suite.filter(|_| want_envelopes),
        want_blocked: false,
        advance: parsed.advance.clone(),
        user_id: None,
        device_id: None,
    };
    // The pool is counted once (#2160): the catch-up counts it for its `pending`, and the Welcome
    // read reports that same count. Only when the catch-up did not (not a member, so it answered
    // nothing) is it counted here.
    let welcomes = async {
        if want_welcomes {
            crate::reads::welcomes_answer(state, who, None).await.map(Some)
        } else {
            Ok(None)
        }
    };
    let catch_up = crate::directory::catch_up_answer(state, &who.user_id, &who.device_id, &catch_up_body);
    let (welcomes, catch_up) = tokio::join!(welcomes, catch_up);
    let catch_up = catch_up?;
    let mut welcomes = welcomes;
    if let (Ok(Some(w)), Some(suite)) = (welcomes.as_mut(), parsed.count_key_packages_in_suite) {
        let (unclaimed, last_resort) = match catch_up.pending {
            Some(p) => (p.unclaimed_key_packages, p.has_last_resort_key_package),
            None => crate::account_reads::key_package_pool(state, &who.user_id, &who.device_id, suite).await,
        };
        w.unclaimed_key_packages = unclaimed;
        w.has_last_resort_key_package = last_resort;
    }
    // The peers whose keys the DM ingest re-verifies (TOFU), read here so it needs no
    // second round trip. Only for a DM this user is in.
    if kind == "dm" && catch_up.authorized {
        let peers: Vec<String> = catch_up
            .dm
            .as_ref()
            .map(|dm| {
                dm.members
                    .iter()
                    .map(|m| m.user_id.clone())
                    .filter(|id| id != &who.user_id)
                    .collect()
            })
            .unwrap_or_default();
        if !peers.is_empty() {
            let conn = state.db.conn().await?;
            answer.account_keys = crate::account_reads::account_key_rows(&conn, &peers).await?;
            answer.account_keys_for = peers;
        }
    }
    answer.conversation_id = Some(conversation_id);
    answer.kind = Some(kind);
    answer.welcomes = welcomes?;
    answer.catch_up = Some(catch_up);
    Ok(answer)
}

/// The scoped lookup: handle AND owner, inside the TTL.
///
/// `user_id` is in the predicate, so another's handle is indistinguishable at the SQL level.
pub async fn lookup_push_handle(
    conn: &Connection,
    user_id: &str,
    handle: &str,
) -> anyhow::Result<Option<(String, String)>> {
    Ok(lookup_push_handle_state(conn, user_id, handle)
        .await?
        .map(|(conversation_id, kind, _, _)| (conversation_id, kind)))
}

/// [`lookup_push_handle`], plus whether the handle was already dismissed (a read on one of
/// the user's devices since it was minted, #1508) and the message it was minted for.
pub async fn lookup_push_handle_state(
    conn: &Connection,
    user_id: &str,
    handle: &str,
) -> anyhow::Result<Option<(String, String, bool, Option<String>)>> {
    let mut rows = conn
        .query(
            "SELECT conversation_id, kind, dismissed_at IS NOT NULL, message_id FROM push_handle \
             WHERE handle = ?1 AND user_id = ?2 \
               AND created_at >= datetime('now', ?3) \
             LIMIT 1",
            libsql::params![
                handle.to_string(),
                user_id.to_string(),
                format!("-{PUSH_HANDLE_TTL_DAYS} days")
            ],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some((
            row.get::<String>(0)?,
            row.get::<String>(1)?,
            row.get::<i64>(2)? != 0,
            row.get::<Option<String>>(3)?,
        ))),
        None => Ok(None),
    }
}

/// Drop handles past the TTL. Called from the DS retention sweep.
pub async fn sweep_push_handles(conn: &Connection) -> anyhow::Result<u64> {
    let n = conn
        .execute(
            "DELETE FROM push_handle WHERE created_at < datetime('now', ?1)",
            libsql::params![format!("-{PUSH_HANDLE_TTL_DAYS} days")],
        )
        .await?;
    Ok(n)
}

// #1508: a read stamps earlier handles dismissed and silently pushes them to every device.

/// How long one user's dismissals are gathered before the silent push goes.
pub const DISMISS_COALESCE: std::time::Duration = std::time::Duration::from_secs(2);

/// Handles per silent push. 100 × 22 characters stays far below the 4 KiB
/// APNs/FCM payload cap; more than that is split across pushes.
const DISMISS_HANDLES_PER_PUSH: usize = 100;

/// How long a silent dismissal may wait at the provider for an offline device.
/// Past the handle TTL the notification can no longer be matched anyway.
const DISMISS_TTL_SECS: i64 = PUSH_HANDLE_TTL_DAYS * 24 * 60 * 60;

/// The silent push: no title or body, and `data` is `{ d }` only.
fn expo_dismiss_message(
    token: &str,
    platform: Option<&str>,
    handles: &[String],
) -> serde_json::Value {
    let mut msg = serde_json::json!({
        "to": token,
        "data": { "d": handles },
        // Normal: a dismissal is not worth waking a dozing phone for, and iOS
        // requires priority 5 for a background (content-available) push.
        "priority": "normal",
        "ttl": DISMISS_TTL_SECS,
    });
    if platform == Some("ios") {
        // Wakes the app in the background; both spellings, Expo prefers `contentAvailable`.
        msg["contentAvailable"] = serde_json::Value::Bool(true);
        msg["_contentAvailable"] = serde_json::Value::Bool(true);
    }
    msg
}

/// How far one conversation was read: a time (every client) and, from a client
/// since #2056, the message position, which wins whatever the clocks say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadCutoff {
    pub at_unix: i64,
    pub through: Option<pollis_api::devices::ReadPosition>,
}

impl ReadCutoff {
    /// `(sent_at, message_id)` as SQL parameters; both NULL without a position.
    pub(crate) fn through_params(&self) -> (Option<String>, Option<String>) {
        match &self.through {
            Some(p) => (Some(p.sent_at.clone()), Some(p.message_id.clone())),
            None => (None, None),
        }
    }
}

/// One cutoff per conversation; if a conversation is named twice, the LATEST
/// time and the furthest position win.
pub fn read_cutoffs(entries: &[DismissEntry], now_unix: i64) -> BTreeMap<String, ReadCutoff> {
    let mut cutoffs: BTreeMap<String, ReadCutoff> = BTreeMap::new();
    for e in entries {
        if e.conversation_id.is_empty() || e.conversation_id.len() > 128 {
            continue;
        }
        let through = e.through.clone().filter(|p| {
            !p.sent_at.is_empty() && p.sent_at.len() <= 64 && p.message_id.len() <= 128
        });
        let at = now_unix - i64::from(e.read_secs_ago);
        let slot = cutoffs
            .entry(e.conversation_id.clone())
            .or_insert_with(|| ReadCutoff { at_unix: at, through: None });
        if at > slot.at_unix {
            slot.at_unix = at;
        }
        if let Some(p) = through {
            let further = slot.through.as_ref().is_none_or(|cur| {
                (p.sent_at.as_str(), p.message_id.as_str())
                    > (cur.sent_at.as_str(), cur.message_id.as_str())
            });
            if further {
                slot.through = Some(p);
            }
        }
    }
    cutoffs
}

/// Stamp the user's outstanding handles for `entries` dismissed and return
/// them. Only handles minted at or before each read (`now - read_secs_ago`),
/// within the TTL, and not already dismissed.
///
/// Best-effort: without migration 000040 there is nothing to dismiss.
pub async fn mark_dismissed(
    conn: &Connection,
    user_id: &str,
    entries: &[DismissEntry],
    now_unix: i64,
) -> Vec<String> {
    let cutoffs = read_cutoffs(entries, now_unix);
    let mut handles = Vec::new();
    for (conversation_id, cutoff) in &cutoffs {
        // #2056: a held push for what was just read is never sent.
        crate::push_hold::drop_read(conn, user_id, conversation_id, cutoff).await;
        let (through_at, through_id) = cutoff.through_params();
        let rows = conn
            .query(
                // #2531: never a reaction. A read report says the cursor moved, by position
                // and by when THIS device moved it (a cursor sync, an ingest, a read made just
                // before the reaction), never that the user saw a reaction to an older message;
                // treating it as one cleared reactions seconds after they posted. A reaction
                // leaves the tray when it is tapped or its conversation is opened on the phone.
                "SELECT handle FROM push_handle \
                 WHERE user_id = ?1 AND conversation_id = ?2 AND dismissed_at IS NULL \
                   AND kind <> ?7 \
                   AND (created_at <= datetime(?3, 'unixepoch') \
                        OR (?5 IS NOT NULL AND message_sent_at IS NOT NULL \
                            AND (message_sent_at, message_id) <= (?5, ?6))) \
                   AND created_at >= datetime('now', ?4) \
                 ORDER BY created_at",
                libsql::params![
                    user_id.to_string(),
                    conversation_id.to_string(),
                    cutoff.at_unix,
                    format!("-{PUSH_HANDLE_TTL_DAYS} days"),
                    through_at,
                    through_id,
                    PUSH_KIND_REACTION
                ],
            )
            .await;
        let mut rows = match rows {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("push dismiss lookup skipped: {e}");
                return Vec::new();
            }
        };
        while let Ok(Some(row)) = rows.next().await {
            if let Ok(h) = row.get::<String>(0) {
                handles.push(h);
            }
        }
    }
    let mut stamped = Vec::with_capacity(handles.len());
    for chunk in handles.chunks(BIND_CHUNK) {
        let ph = placeholders(chunk.len(), 2);
        let sql = format!(
            "UPDATE push_handle SET dismissed_at = datetime('now') \
             WHERE user_id = ?1 AND dismissed_at IS NULL AND handle IN ({ph})"
        );
        let mut params: Vec<libsql::Value> = vec![user_id.to_string().into()];
        params.extend(chunk.iter().map(|h| h.clone().into()));
        match conn.execute(&sql, params).await {
            Ok(_) => stamped.extend_from_slice(chunk),
            // No user id, no handle: push logs name no one (#1423).
            Err(e) => tracing::warn!("push dismiss stamp failed: {e}"),
        }
    }
    stamped
}

/// The subset of `handles` that belong to `user_id` and were dismissed.
pub async fn dismissed_handles(
    conn: &Connection,
    user_id: &str,
    handles: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in handles.chunks(BIND_CHUNK) {
        let ph = placeholders(chunk.len(), 2);
        let sql = format!(
            "SELECT handle FROM push_handle \
             WHERE user_id = ?1 AND dismissed_at IS NOT NULL AND handle IN ({ph})"
        );
        let mut params: Vec<libsql::Value> = vec![user_id.to_string().into()];
        params.extend(chunk.iter().map(|h| h.clone().into()));
        let mut rows = match conn.query(&sql, params).await {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("push dismissed lookup skipped: {e}");
                return Vec::new();
            }
        };
        while let Ok(Some(row)) = rows.next().await {
            if let Ok(h) = row.get::<String>(0) {
                out.push(h);
            }
        }
    }
    out
}

/// Send `user_id`'s devices the silent push that clears `handles`. Never fails:
/// like every push, an error is counted and logged by class.
pub async fn send_dismissals(
    conn: &Connection,
    expo_url: &str,
    user_id: &str,
    handles: &[String],
) {
    if handles.is_empty() {
        return;
    }
    let tokens = match push_tokens(conn, &[user_id.to_string()]).await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("push dismiss: token read failed: {e}");
            return;
        }
    };
    let mut messages = Vec::new();
    let mut message_tokens = Vec::new();
    for t in &tokens {
        for chunk in handles.chunks(DISMISS_HANDLES_PER_PUSH) {
            messages.push(expo_dismiss_message(&t.token, t.platform.as_deref(), chunk));
            message_tokens.push(t.token.clone());
        }
    }
    let auth = expo_token();
    for (chunk, chunk_tokens) in messages
        .chunks(EXPO_BATCH)
        .zip(message_tokens.chunks(EXPO_BATCH))
    {
        send_batch(conn, expo_url, auth, chunk, chunk_tokens, stats()).await;
    }
}

/// Handles waiting for their user's coalesced dismissal push. A user is in the
/// map exactly while one send is scheduled for them.
fn pending_dismissals() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static PENDING: std::sync::OnceLock<Mutex<HashMap<String, Vec<String>>>> =
        std::sync::OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Queue `handles` for `user_id`'s next dismissal push, scheduling it if none
/// is pending. Returns whether this call scheduled the send (the first in a
/// window), so a test can see the coalescing.
pub fn queue_dismissals(
    db: std::sync::Arc<crate::db::Db>,
    expo_url: String,
    delay: std::time::Duration,
    user_id: &str,
    handles: Vec<String>,
) -> bool {
    if handles.is_empty() {
        return false;
    }
    let schedule = {
        let mut pending = pending_dismissals()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match pending.get_mut(user_id) {
            Some(list) => {
                list.extend(handles);
                false
            }
            None => {
                pending.insert(user_id.to_string(), handles);
                true
            }
        }
    };
    if schedule {
        let user = user_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let handles = pending_dismissals()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&user)
                .unwrap_or_default();
            let conn = match db.conn().await {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("push dismiss: conn failed: {e}");
                    return;
                }
            };
            send_dismissals(&conn, &expo_url, &user, &handles).await;
        });
    }
    schedule
}

/// `user_id`'s outstanding (undismissed, unexpired) handles for `conversation_ids`.
/// Read-only: taken before a write whose teardown may delete them, so the silent
/// push can still name them afterwards ([`dismiss_conversations_now`]).
pub async fn outstanding_handles(
    conn: &Connection,
    user_id: &str,
    conversation_ids: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    for conversation_id in conversation_ids {
        let rows = conn
            .query(
                // #2531: not a reaction; settling a request is no sign one was seen.
                "SELECT handle FROM push_handle \
                 WHERE user_id = ?1 AND conversation_id = ?2 AND dismissed_at IS NULL \
                   AND kind <> ?4 \
                   AND created_at >= datetime('now', ?3)",
                libsql::params![
                    user_id.to_string(),
                    conversation_id.clone(),
                    format!("-{PUSH_HANDLE_TTL_DAYS} days"),
                    PUSH_KIND_REACTION
                ],
            )
            .await;
        let mut rows = match rows {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("push outstanding lookup skipped: {e}");
                return out;
            }
        };
        while let Ok(Some(row)) = rows.next().await {
            if let Ok(h) = row.get::<String>(0) {
                out.push(h);
            }
        }
    }
    out
}

/// Clear `user_id`'s notifications for `conversation_ids` on every device (#1734):
/// a request was accepted, left, removed or blocked. Call only once that write has
/// landed. Stamps the handles still there (as a read does, #1508) and schedules the
/// coalesced silent push for them plus `taken_before`, the
/// [`outstanding_handles`] read before a write that may have deleted them.
/// Best-effort; never fails the write.
pub async fn dismiss_conversations_now(
    db: std::sync::Arc<crate::db::Db>,
    conn: &Connection,
    user_id: &str,
    conversation_ids: &[String],
    taken_before: Vec<String>,
) {
    dismiss_conversations_at(
        db,
        conn,
        expo_push_url(),
        DISMISS_COALESCE,
        user_id,
        conversation_ids,
        taken_before,
    )
    .await;
}

/// [`dismiss_conversations_now`] against an explicit Expo URL and window, for tests.
/// Returns the handles it queued.
pub async fn dismiss_conversations_at(
    db: std::sync::Arc<crate::db::Db>,
    conn: &Connection,
    expo_url: &str,
    delay: std::time::Duration,
    user_id: &str,
    conversation_ids: &[String],
    taken_before: Vec<String>,
) -> Vec<String> {
    let entries: Vec<DismissEntry> = conversation_ids
        .iter()
        .map(|c| DismissEntry {
            conversation_id: c.clone(),
            read_secs_ago: 0,
            through: None,
        })
        .collect();
    let mut handles = mark_dismissed(conn, user_id, &entries, crate::util::now_unix() as i64).await;
    for h in taken_before {
        if !handles.contains(&h) {
            handles.push(h);
        }
    }
    queue_dismissals(db, expo_url.to_string(), delay, user_id, handles.clone());
    handles
}

/// POST `/v1/push/dismiss` — the caller read these conversations; clear their
/// notifications on every device of theirs (#1508).
///
/// Answers how many were newly dismissed; the push follows, coalesced ([`queue_dismissals`]).
pub async fn dismiss_push(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: DismissPushBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    if parsed.conversations.len() > DISMISS_MAX_CONVERSATIONS {
        return Ok(crate::writes::bad_request("too many conversations"));
    }
    let who = match authed_user(&state, &req, Some(&parsed.user_id)).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let now = crate::util::now_unix() as i64;
    let handles = mark_dismissed(&conn, &who, &parsed.conversations, now).await;
    let dismissed = u32::try_from(handles.len()).unwrap_or(u32::MAX);
    queue_dismissals(
        state.db.clone(),
        expo_push_url().to_string(),
        DISMISS_COALESCE,
        &who,
        handles,
    );
    Ok(crate::writes::ok_response::<DismissPushBody>(
        DismissPushResponse { dismissed },
    ))
}

/// POST `/v1/push/dismissed` — the foreground catch-up (#1508); others' handles are absent.
pub async fn read_dismissed_push_handles(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: DismissedPushHandlesBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    if parsed.handles.len() > DISMISSED_QUERY_MAX_HANDLES {
        return Ok(crate::writes::bad_request("too many handles"));
    }
    let who = match authed_user(&state, &req, Some(&parsed.user_id)).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let dismissed = dismissed_handles(&conn, &who, &parsed.handles).await;
    Ok(crate::writes::ok_response::<DismissedPushHandlesBody>(
        DismissedPushHandlesResponse { dismissed },
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The `Authorization` header the fan-out would actually put on the wire.
    fn authorization(token: Option<&str>) -> Option<String> {
        let empty: [serde_json::Value; 0] = [];
        let req = expo_request(EXPO_PUSH_URL, token, &empty[..])
            .build()
            .expect("request builds");
        req.headers()
            .get(reqwest::header::AUTHORIZATION)
            .map(|v| v.to_str().expect("header is ascii").to_string())
    }

    #[test]
    fn a_configured_token_is_sent_as_a_bearer() {
        assert_eq!(
            authorization(Some("expo-secret")).as_deref(),
            Some("Bearer expo-secret")
        );
    }

    /// Without a token the header must be ABSENT, never an empty bearer.
    #[test]
    fn no_authorization_header_without_a_token() {
        assert_eq!(authorization(None), None);
    }

    /// #1157: the payload carries the handle and nothing else.
    ///
    /// Asserted on the SERIALIZED `data`, exactly what the providers receive.
    #[test]
    fn the_payload_data_carries_only_the_handle() {
        let handle = "Zm9vYmFyMTIzNDU2Nzg5".to_string();
        let msg = expo_message("ExponentPushToken[abc]", Some("ios"), NONE, Some(&handle));

        let data = msg.get("data").expect("data blob");
        let obj = data.as_object().expect("data is an object");
        assert_eq!(
            obj.keys().collect::<Vec<_>>(),
            vec!["h"],
            "data must contain exactly one key; got {obj:?}"
        );
        assert_eq!(obj.get("h").unwrap().as_str(), Some(handle.as_str()));

        // And nothing anywhere in the message names a conversation or a kind.
        let wire = serde_json::to_string(&msg).unwrap();
        for forbidden in ["conversationId", "conversation_id", "kind", "senderId"] {
            assert!(
                !wire.contains(forbidden),
                "`{forbidden}` must not appear in a push payload: {wire}"
            );
        }
    }

    /// A recipient whose handle could not be minted still gets the buzz, with
    /// no routing — never a conversation id as a consolation prize.
    #[test]
    fn a_missing_handle_degrades_to_no_routing() {
        let msg = expo_message("ExponentPushToken[abc]", None, NONE, None);
        assert!(msg["data"]["h"].is_null());
        assert_eq!(msg["title"].as_str(), Some("New message"));
        let wire = serde_json::to_string(&msg).unwrap();
        assert!(!wire.contains("conversationId"));
    }

    /// The Android channel is still set, and only for Android.
    #[test]
    fn the_android_channel_survives_the_payload_change() {
        let h = "aGFuZGxl".to_string();
        assert_eq!(
            expo_message("t", Some("android"), NONE, Some(&h))["channelId"].as_str(),
            Some("default")
        );
        assert!(expo_message("t", Some("ios"), NONE, Some(&h)).get("channelId").is_none());
    }

    const NONE: PushCaps = PushCaps {
        rich: false,
        dm_request: false,
        reaction: false,
    };
    const RICH: PushCaps = PushCaps {
        rich: true,
        dm_request: false,
        reaction: false,
    };
    const DM_REQUEST: PushCaps = PushCaps {
        rich: false,
        dm_request: true,
        reaction: false,
    };
    const RICH_DM_REQUEST: PushCaps = PushCaps {
        rich: true,
        dm_request: true,
        reaction: false,
    };

    /// Every combination a send can build, so the privacy checks cover them all.
    fn every_variant(handle: &String) -> Vec<(String, serde_json::Value)> {
        let mut out = Vec::new();
        for platform in [Some("ios"), Some("android"), None, Some("web")] {
            for (caps_name, caps) in [("none", NONE), ("rich", RICH)] {
                for h in [Some(handle), None] {
                    let label = format!("{platform:?}/{caps_name}/{}", h.is_some());
                    out.push((label, expo_message("ExponentPushToken[abc]", platform, caps, h)));
                }
            }
        }
        out
    }

    /// #1157 holds for every #1599 envelope: `data` is `{h}` and nothing else.
    #[test]
    fn every_payload_variant_carries_only_the_handle() {
        let handle = "Zm9vYmFyMTIzNDU2Nzg5".to_string();
        for (label, msg) in every_variant(&handle) {
            let obj = msg["data"].as_object().expect("data is an object");
            assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["h"], "{label}: {msg}");
            let wire = serde_json::to_string(&msg).unwrap();
            for forbidden in ["conversationId", "conversation_id", "kind", "senderId", "sender"] {
                assert!(!wire.contains(forbidden), "{label}: `{forbidden}` in {wire}");
            }
            // The only keys any variant may use at the top level.
            for key in msg.as_object().unwrap().keys() {
                assert!(
                    [
                        "to",
                        "title",
                        "body",
                        "priority",
                        "data",
                        "channelId",
                        "tag",
                        "mutableContent"
                    ]
                    .contains(&key.as_str()),
                    "{label}: unexpected key `{key}` in {msg}"
                );
            }
        }
    }

    /// A token without capabilities gets exactly the pre-#1599 bytes, on every platform.
    #[test]
    fn a_token_without_caps_gets_todays_payload_byte_for_byte() {
        let h = "aGFuZGxl".to_string();
        let ios = serde_json::to_string(&expo_message("T", Some("ios"), NONE, Some(&h))).unwrap();
        assert_eq!(
            ios,
            r#"{"body":"You have a new message","data":{"h":"aGFuZGxl"},"priority":"high","title":"New message","to":"T"}"#
        );
        let android =
            serde_json::to_string(&expo_message("T", Some("android"), NONE, Some(&h))).unwrap();
        assert_eq!(
            android,
            r#"{"body":"You have a new message","channelId":"default","data":{"h":"aGFuZGxl"},"priority":"high","tag":"aGFuZGxl","title":"New message","to":"T"}"#
        );
        let unrouted = serde_json::to_string(&expo_message("T", None, NONE, None)).unwrap();
        assert_eq!(
            unrouted,
            r#"{"body":"You have a new message","data":{"h":null},"priority":"high","title":"New message","to":"T"}"#
        );
        for platform in [Some("ios"), Some("android"), None] {
            for handle in [Some(&h), None] {
                assert_eq!(
                    expo_message("T", platform, NONE, handle),
                    generic_message("T", platform, handle),
                );
            }
        }
    }

    /// iOS + rich: today's visible message (the fallback text) plus `mutableContent`.
    #[test]
    fn a_rich_ios_token_lets_the_extension_rewrite_the_notification() {
        let h = "aGFuZGxl".to_string();
        let msg = expo_message("T", Some("ios"), RICH, Some(&h));
        let mut expected = generic_message("T", Some("ios"), Some(&h));
        expected["mutableContent"] = serde_json::Value::Bool(true);
        assert_eq!(msg, expected);
        assert_eq!(msg["title"].as_str(), Some("New message"));
    }

    /// Android + rich: data-only and high priority, so the app (not the system)
    /// posts it. No channel and no tag: there is no system notification for them to describe.
    #[test]
    fn a_rich_android_token_gets_a_data_only_message() {
        let h = "aGFuZGxl".to_string();
        let msg = expo_message("T", Some("android"), RICH, Some(&h));
        assert_eq!(
            msg,
            serde_json::json!({ "to": "T", "priority": "high", "data": { "h": "aGFuZGxl" } })
        );
    }

    /// No handle (minting failed): a rich client has nothing to fetch by, so it gets
    /// today's visible message and the user is still told.
    #[test]
    fn a_rich_token_without_a_handle_falls_back_to_the_generic_push() {
        for platform in [Some("ios"), Some("android"), None] {
            assert_eq!(
                expo_message("T", platform, RICH, None),
                generic_message("T", platform, None),
                "{platform:?}"
            );
        }
        // Rich on a platform with no rich envelope changes nothing.
        let h = "aGFuZGxl".to_string();
        assert_eq!(
            expo_message("T", None, RICH, Some(&h)),
            generic_message("T", None, Some(&h))
        );
    }

    /// Only known capabilities survive registration; unknown bits stored by a
    /// later DS change nothing here.
    #[test]
    fn caps_are_allowlisted() {
        let wire = |v: &[&str]| {
            PushCaps::from_wire(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(wire(&[]), NONE);
        assert_eq!(wire(&["rich"]), RICH);
        assert_eq!(wire(&["future", "rich", "rich"]), RICH);
        assert_eq!(wire(&["RICH", "future"]), NONE);
        assert_eq!(wire(&["rich"]).bits(), 1);
        assert_eq!(wire(&["future"]).bits(), 0);
        assert_eq!(PushCaps::from_bits(0), NONE);
        assert_eq!(PushCaps::from_bits(1), RICH);
        assert_eq!(PushCaps::from_bits(0b1000), NONE);
        assert_eq!(PushCaps::from_bits(0b1001), RICH);
        assert_eq!(PushCaps::from_bits(0b1010), DM_REQUEST);
        assert_eq!(PushCaps::from_bits(0b1011), RICH_DM_REQUEST);
        // #2531: bit 4 is `reaction`.
        assert!(PushCaps::from_bits(0b100).reaction());
        assert!(!PushCaps::from_bits(0b011).reaction());
        assert_eq!(wire(&["reaction"]).bits(), 4);
        assert_eq!(wire(&["rich", "dm_request", "reaction"]).bits(), 7);
        assert_eq!(PushCaps::from_bits(7).bits(), 7);
        assert!(!wire(&["REACTION", "reactions"]).reaction());
        assert_eq!(wire(&["dm_request"]), DM_REQUEST);
        assert_eq!(wire(&["dm_request"]).bits(), 2);
        assert_eq!(wire(&["rich", "dm_request"]).bits(), 3);
        assert_eq!(wire(&["DM_REQUEST", "dm-request"]), NONE);
    }

    /// The real fan-out reads `caps` per token: one user's rich Android and plain
    /// iOS devices each get their own envelope around the same handle.
    #[tokio::test]
    async fn the_fan_out_builds_each_tokens_envelope_from_its_caps() {
        let c = muted_channel_fixture().await;
        c.execute(
            "UPDATE push_token SET caps = 1 WHERE token = 'ExponentPushToken[carol]'",
            (),
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO push_token (token, user_id, platform, updated_at) \
             VALUES ('ExponentPushToken[carol-ios]', 'carol', 'ios', '2026-10-24T00:00:00Z')",
            (),
        )
        .await
        .unwrap();
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        let audience = PushAudience::from_send(Some(vec![]), None).unwrap();
        notify_new_message_at(&c, &url, "ch1", "alice", &audience, None)
            .await
            .unwrap();
        let sent: Vec<serde_json::Value> = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| b.as_array().cloned().unwrap_or_default())
            .collect();
        let by_token = |t: &str| {
            sent.iter()
                .find(|m| m["to"] == t)
                .cloned()
                .unwrap_or_else(|| panic!("{t} not pushed: {sent:?}"))
        };
        let rich = by_token("ExponentPushToken[carol]");
        assert!(rich.get("title").is_none() && rich.get("tag").is_none(), "{rich}");
        let plain = by_token("ExponentPushToken[carol-ios]");
        assert_eq!(plain["title"].as_str(), Some("New message"));
        assert!(plain.get("mutableContent").is_none());
        assert_eq!(rich["data"]["h"], plain["data"]["h"]);
        for m in &sent {
            assert_eq!(m["data"].as_object().unwrap().keys().collect::<Vec<_>>(), vec!["h"]);
        }
    }

    pub(crate) async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn
    }

    /// A handle resolves only for the user it was minted for, and only to what
    /// it was minted for.
    #[tokio::test]
    async fn a_handle_resolves_for_its_owner() {
        let c = conn().await;
        let handles =
            mint_push_handles(&c, &["alice".to_string()], "conv-1", "dm").await;
        let h = handles.get("alice").expect("alice got a handle");

        assert_eq!(
            lookup_push_handle(&c, "alice", h).await.unwrap(),
            Some(("conv-1".to_string(), "dm".to_string()))
        );
    }

    /// Someone else's handle is indistinguishable from one that never existed.
    #[tokio::test]
    async fn another_users_handle_is_indistinguishable_from_a_missing_one() {
        let c = conn().await;
        let handles =
            mint_push_handles(&c, &["alice".to_string()], "conv-1", "dm").await;
        let h = handles.get("alice").unwrap();

        assert_eq!(
            lookup_push_handle(&c, "bob", h).await.unwrap(),
            None,
            "bob must not be able to resolve alice's handle"
        );
        assert_eq!(
            lookup_push_handle(&c, "bob", "never-minted").await.unwrap(),
            None
        );
    }

    /// Every notification gets a fresh handle.
    #[tokio::test]
    async fn handles_are_never_reused_across_notifications() {
        let c = conn().await;
        let users = vec!["alice".to_string()];
        let mut seen = std::collections::HashSet::new();
        for _ in 0..16 {
            let h = mint_push_handles(&c, &users, "conv-1", "dm")
                .await
                .remove("alice")
                .expect("minted");
            assert!(
                seen.insert(h),
                "the same conversation must not produce a repeated handle"
            );
        }
        assert_eq!(seen.len(), 16);
    }

    /// One handle per recipient user, and users do not share.
    #[tokio::test]
    async fn each_recipient_gets_their_own_handle() {
        let c = conn().await;
        let handles = mint_push_handles(
            &c,
            &["alice".to_string(), "bob".to_string()],
            "conv-1",
            "channel",
        )
        .await;
        let a = handles.get("alice").unwrap();
        let b = handles.get("bob").unwrap();
        assert_ne!(a, b, "two recipients must not share a handle");
        // Each resolves for its owner and for nobody else.
        assert!(lookup_push_handle(&c, "alice", a).await.unwrap().is_some());
        assert!(lookup_push_handle(&c, "bob", b).await.unwrap().is_some());
        assert_eq!(lookup_push_handle(&c, "alice", b).await.unwrap(), None);
        assert_eq!(lookup_push_handle(&c, "bob", a).await.unwrap(), None);
    }

    /// Past the TTL a handle stops resolving, and the sweep removes it.
    #[tokio::test]
    async fn an_expired_handle_stops_resolving_and_is_swept() {
        let c = conn().await;
        let handles =
            mint_push_handles(&c, &["alice".to_string()], "conv-1", "dm").await;
        let h = handles.get("alice").unwrap().clone();

        // Age the row past the TTL.
        c.execute(
            "UPDATE push_handle SET created_at = datetime('now', ?1)",
            libsql::params![format!("-{} days", PUSH_HANDLE_TTL_DAYS + 1)],
        )
        .await
        .unwrap();

        assert_eq!(
            lookup_push_handle(&c, "alice", &h).await.unwrap(),
            None,
            "an expired handle must not resolve"
        );
        assert_eq!(sweep_push_handles(&c).await.unwrap(), 1);

        // And a fresh one survives the sweep, so it is not deleting everything.
        let fresh = mint_push_handles(&c, &["alice".to_string()], "conv-2", "dm").await;
        assert_eq!(sweep_push_handles(&c).await.unwrap(), 0);
        assert!(lookup_push_handle(&c, "alice", fresh.get("alice").unwrap())
            .await
            .unwrap()
            .is_some());
    }

    /// A stand-in for Expo over a real socket; keeps what it was sent.
    pub(crate) async fn fake_expo(
        status: u16,
        body: serde_json::Value,
    ) -> (String, std::sync::Arc<Mutex<Vec<serde_json::Value>>>) {
        use axum::routing::post;
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let app = axum::Router::new().route(
            "/",
            post(move |Json(sent): Json<serde_json::Value>| {
                let seen = seen2.clone();
                let body = body.clone();
                async move {
                    seen.lock().unwrap().push(sent);
                    (StatusCode::from_u16(status).unwrap(), Json(body))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/"), seen)
    }

    pub(crate) async fn add_token(c: &Connection, token: &str, user: &str) {
        c.execute(
            "INSERT INTO push_token (token, user_id, platform, updated_at) \
             VALUES (?1, ?2, 'android', '2026-10-24T00:00:00Z')",
            libsql::params![token.to_string(), user.to_string()],
        )
        .await
        .unwrap();
    }

    async fn tokens_left(c: &Connection) -> Vec<String> {
        let mut rows = c
            .query("SELECT token FROM push_token ORDER BY token", ())
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            out.push(r.get::<String>(0).unwrap());
        }
        out
    }

    async fn tickets_left(c: &Connection) -> Vec<(String, String)> {
        let mut rows = c
            .query("SELECT ticket_id, token FROM push_ticket ORDER BY ticket_id", ())
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            out.push((r.get::<String>(0).unwrap(), r.get::<String>(1).unwrap()));
        }
        out
    }

    fn counts(stats: &PushStats) -> serde_json::Value {
        stats.snapshot()
    }

    #[test]
    fn tickets_are_classified_and_unknown_errors_are_other() {
        let body = serde_json::json!({ "data": [
            { "status": "ok", "id": "t1" },
            { "status": "error", "message": "\"ExponentPushToken[x]\" is not registered",
              "details": { "error": "DeviceNotRegistered", "expoPushToken": "ExponentPushToken[x]" } },
            { "status": "error", "details": { "error": "MessageRateExceeded" } },
            { "status": "error", "details": { "error": "ExponentPushToken[leak]" } },
            { "status": "error" },
            "garbage",
        ]});
        assert_eq!(
            parse_tickets(&body).unwrap(),
            vec![
                PushOutcome::Ok { id: Some("t1".into()) },
                PushOutcome::Error(PushErrorClass::DeviceNotRegistered),
                PushOutcome::Error(PushErrorClass::MessageRateExceeded),
                PushOutcome::Error(PushErrorClass::Other),
                PushOutcome::Error(PushErrorClass::Other),
                PushOutcome::Error(PushErrorClass::Other),
            ]
        );
        // A request-level error has no tickets to read.
        assert_eq!(parse_tickets(&serde_json::json!({ "errors": [] })), None);
    }

    /// Only Expo-shaped codes survive into a log line or the counts.
    #[test]
    fn request_error_codes_cannot_carry_a_token() {
        let body = serde_json::json!({ "errors": [
            { "code": "PUSH_TOO_MANY_EXPERIENCE_IDS", "details": { "x": ["ExponentPushToken[a]"] } },
            { "code": "ExponentPushToken[a]" },
            { "code": "user@example.com" },
        ]});
        assert_eq!(request_error_codes(&body), vec!["PUSH_TOO_MANY_EXPERIENCE_IDS"]);
    }

    /// A 200 with error tickets is acted on: prune, keep for its receipt, or count.
    #[tokio::test]
    async fn tickets_prune_dead_tokens_and_keep_ids_for_receipts() {
        let c = conn().await;
        add_token(&c, "ExponentPushToken[live]", "alice").await;
        add_token(&c, "ExponentPushToken[dead]", "bob").await;
        add_token(&c, "ExponentPushToken[busy]", "carol").await;
        let (url, seen) = fake_expo(
            200,
            serde_json::json!({ "data": [
                { "status": "ok", "id": "ticket-live" },
                { "status": "error", "details": { "error": "DeviceNotRegistered" } },
                { "status": "error", "details": { "error": "MessageRateExceeded" } },
            ]}),
        )
        .await;
        let tokens = vec![
            "ExponentPushToken[live]".to_string(),
            "ExponentPushToken[dead]".to_string(),
            "ExponentPushToken[busy]".to_string(),
        ];
        let messages: Vec<_> = tokens
            .iter()
            .map(|t| expo_message(t, Some("android"), NONE, None))
            .collect();
        let stats = PushStats::default();

        send_batch(&c, &url, None, &messages, &tokens, &stats).await;

        assert_eq!(seen.lock().unwrap().len(), 1, "one request for the batch");
        assert_eq!(
            tokens_left(&c).await,
            vec!["ExponentPushToken[busy]", "ExponentPushToken[live]"],
            "only the DeviceNotRegistered token is pruned"
        );
        assert_eq!(
            tickets_left(&c).await,
            vec![("ticket-live".to_string(), "ExponentPushToken[live]".to_string())]
        );
        let snap = counts(&stats);
        assert_eq!(snap["messages_sent"], 3);
        assert_eq!(snap["tickets_ok"], 1);
        assert_eq!(snap["ticket_errors"]["DeviceNotRegistered"], 1);
        assert_eq!(snap["ticket_errors"]["MessageRateExceeded"], 1);
        assert_eq!(snap["tokens_pruned"], 1);
        // The counts name no token and no user.
        let wire = snap.to_string();
        assert!(!wire.contains("ExponentPushToken"), "{wire}");
        assert!(!wire.contains("alice") && !wire.contains("bob"), "{wire}");
    }

    /// A request-level failure is counted and touches nothing.
    #[tokio::test]
    async fn a_failed_request_is_counted_and_prunes_nothing() {
        let c = conn().await;
        add_token(&c, "ExponentPushToken[a]", "alice").await;
        let (url, _) = fake_expo(
            400,
            serde_json::json!({ "errors": [{ "code": "PUSH_TOO_MANY_EXPERIENCE_IDS" }] }),
        )
        .await;
        let tokens = vec!["ExponentPushToken[a]".to_string()];
        let messages = vec![expo_message(&tokens[0], None, NONE, None)];
        let stats = PushStats::default();

        send_batch(&c, &url, None, &messages, &tokens, &stats).await;

        assert_eq!(tokens_left(&c).await, vec!["ExponentPushToken[a]"]);
        assert!(tickets_left(&c).await.is_empty());
        let snap = counts(&stats);
        assert_eq!(snap["send_request_failures"], 1);
        assert_eq!(snap["send_request_errors"]["PUSH_TOO_MANY_EXPERIENCE_IDS"], 1);
        assert_eq!(snap["messages_sent"], 0);
    }

    /// An unreachable Expo is a counted failure, not an error or a panic: the
    /// send that triggered it has already been answered.
    #[tokio::test]
    async fn an_unreachable_expo_is_counted_not_raised() {
        let c = conn().await;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        drop(listener);
        let tokens = vec!["ExponentPushToken[a]".to_string()];
        let messages = vec![expo_message(&tokens[0], None, NONE, None)];
        let stats = PushStats::default();

        send_batch(&c, &url, None, &messages, &tokens, &stats).await;

        assert_eq!(counts(&stats)["send_request_failures"], 1);
    }

    /// Receipts: a `DeviceNotRegistered` receipt prunes the token, an answered
    /// ticket is deleted either way, an unanswered one waits, and one past 24
    /// hours is dropped without being asked about.
    #[tokio::test]
    async fn receipts_prune_dead_tokens_and_purge_answered_and_expired_tickets() {
        let c = conn().await;
        add_token(&c, "ExponentPushToken[ok]", "alice").await;
        add_token(&c, "ExponentPushToken[dead]", "bob").await;
        add_token(&c, "ExponentPushToken[wait]", "carol").await;
        add_token(&c, "ExponentPushToken[old]", "dave").await;
        let now = crate::util::now_unix() as i64;
        for (id, token, at) in [
            ("r-ok", "ExponentPushToken[ok]", now),
            ("r-dead", "ExponentPushToken[dead]", now),
            ("r-wait", "ExponentPushToken[wait]", now),
            ("r-old", "ExponentPushToken[old]", now - PUSH_TICKET_MAX_AGE_SECS - 60),
        ] {
            c.execute(
                "INSERT INTO push_ticket (ticket_id, token, created_at) VALUES (?1, ?2, ?3)",
                libsql::params![id, token, at],
            )
            .await
            .unwrap();
        }
        let (url, seen) = fake_expo(
            200,
            serde_json::json!({ "data": {
                "r-ok": { "status": "ok" },
                "r-dead": { "status": "error", "details": { "error": "DeviceNotRegistered" } },
                "not-ours": { "status": "error", "details": { "error": "DeviceNotRegistered" } },
            }}),
        )
        .await;
        let stats = PushStats::default();

        let sweep = check_receipts_at(&c, &url, None, &stats).await.unwrap();

        assert_eq!(sweep.expired, 1);
        assert_eq!(sweep.checked, 2);
        assert_eq!(sweep.errors, 1);
        let asked = seen.lock().unwrap()[0]["ids"].clone();
        let mut asked: Vec<String> = serde_json::from_value(asked).unwrap();
        asked.sort();
        assert_eq!(asked, vec!["r-dead", "r-ok", "r-wait"], "the expired ticket is not asked about");
        assert_eq!(
            tickets_left(&c).await,
            vec![("r-wait".to_string(), "ExponentPushToken[wait]".to_string())]
        );
        assert_eq!(
            tokens_left(&c).await,
            vec!["ExponentPushToken[ok]", "ExponentPushToken[old]", "ExponentPushToken[wait]"]
        );
        let snap = counts(&stats);
        assert_eq!(snap["receipts_ok"], 1);
        assert_eq!(snap["receipt_errors"]["DeviceNotRegistered"], 1);
        assert_eq!(snap["tickets_expired"], 1);
        assert_eq!(snap["tokens_pruned"], 1);
    }

    /// A failed receipts request keeps every ticket for the next sweep.
    #[tokio::test]
    async fn a_failed_receipts_request_keeps_the_tickets() {
        let c = conn().await;
        let now = crate::util::now_unix() as i64;
        c.execute(
            "INSERT INTO push_ticket (ticket_id, token, created_at) VALUES ('r1', 'ExponentPushToken[a]', ?1)",
            libsql::params![now],
        )
        .await
        .unwrap();
        let (url, _) = fake_expo(503, serde_json::json!({})).await;
        let stats = PushStats::default();

        let sweep = check_receipts_at(&c, &url, None, &stats).await.unwrap();

        assert_eq!(sweep.checked, 0);
        assert_eq!(tickets_left(&c).await.len(), 1);
        assert_eq!(counts(&stats)["receipt_request_failures"], 1);
    }

    /// The table bounds itself: a ticket older than a day cannot outlive the
    /// next insert, even if the sweep never runs.
    #[tokio::test]
    async fn the_ticket_table_drops_day_old_rows_on_insert() {
        let c = conn().await;
        let now = crate::util::now_unix() as i64;
        c.execute(
            "INSERT INTO push_ticket (ticket_id, token, created_at) VALUES ('old', 't', ?1)",
            libsql::params![now - PUSH_TICKET_MAX_AGE_SECS - 1],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO push_ticket (ticket_id, token, created_at) VALUES ('new', 't', ?1)",
            libsql::params![now],
        )
        .await
        .unwrap();
        assert_eq!(
            tickets_left(&c).await,
            vec![("new".to_string(), "t".to_string())]
        );
    }

    /// A group with one channel: alice (the sender), bob (who muted the
    /// channel) and carol, each with one push token.
    async fn muted_channel_fixture() -> Connection {
        let c = conn().await;
        for sql in [
            "INSERT INTO conversation (id, kind) VALUES ('g1', 'group')",
            "INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'G', 'alice')",
            "INSERT INTO conversation (id, kind) VALUES ('ch1', 'channel')",
            "INSERT INTO channels (id, group_id, name) VALUES ('ch1', 'g1', 'general')",
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'alice', 'admin')",
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'bob', 'member')",
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'carol', 'member')",
            "INSERT INTO channel_mute (user_id, channel_id) VALUES ('bob', 'ch1')",
        ] {
            c.execute(sql, ()).await.unwrap();
        }
        add_token(&c, "ExponentPushToken[alice]", "alice").await;
        add_token(&c, "ExponentPushToken[bob]", "bob").await;
        add_token(&c, "ExponentPushToken[carol]", "carol").await;
        c
    }

    /// Which tokens one send woke, by running the real fan-out against a fake
    /// Expo and reading back what it was sent.
    async fn woken(c: &Connection, audience: &PushAudience) -> Vec<String> {
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        notify_new_message_at(c, &url, "ch1", "alice", audience, None)
            .await
            .unwrap();
        let mut out: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|batch| batch.as_array().cloned().unwrap_or_default())
            .map(|m| m["to"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    }

    /// The issue's acceptance test: a user who muted a channel gets no push
    /// for ordinary chatter or for `@all`, but does for a direct `@username`.
    /// Everyone else in the channel is pushed for all three.
    #[tokio::test]
    async fn a_muted_member_is_pushed_only_when_mentioned_by_name() {
        let c = muted_channel_fixture().await;
        let carol_only = vec!["ExponentPushToken[carol]".to_string()];
        let both = vec![
            "ExponentPushToken[bob]".to_string(),
            "ExponentPushToken[carol]".to_string(),
        ];

        // Chatter and `@all` look the same on the wire from a current client:
        // everyone, nobody named.
        let chatter = PushAudience::from_send(Some(vec![]), Some(vec![])).unwrap();
        assert_eq!(woken(&c, &chatter).await, carol_only, "chatter skips the muted member");
        assert_eq!(woken(&c, &chatter).await, carol_only, "@all skips the muted member");

        // `@bob`: everyone is still woken, and bob gets through his mute.
        let at_bob =
            PushAudience::from_send(Some(vec![]), Some(vec!["bob".to_string()])).unwrap();
        assert_eq!(woken(&c, &at_bob).await, both, "a direct mention reaches a muted member");

        // The sender is never pushed their own message.
        assert!(!woken(&c, &at_bob).await.contains(&"ExponentPushToken[alice]".to_string()));
    }

    /// #2557: a message in a channel whose call someone is in does not push
    /// them, mentioned by name or not; everyone else is pushed as usual.
    #[tokio::test]
    async fn a_member_in_the_channels_call_is_not_pushed() {
        let c = muted_channel_fixture().await;
        let carol_only = vec!["ExponentPushToken[carol]".to_string()];

        let mut at_bob =
            PushAudience::from_send(Some(vec![]), Some(vec!["bob".to_string()])).unwrap();
        at_bob.in_call = vec!["bob".to_string()];
        assert_eq!(woken(&c, &at_bob).await, carol_only, "named, but in the call");

        let mut chatter = PushAudience::from_send(Some(vec![]), Some(vec![])).unwrap();
        chatter.in_call = vec!["carol".to_string()];
        assert!(woken(&c, &chatter).await.is_empty(), "carol is in the call, bob muted it");

        let mut someone_else = PushAudience::from_send(Some(vec![]), Some(vec![])).unwrap();
        someone_else.in_call = vec!["alice".to_string()];
        assert_eq!(woken(&c, &someone_else).await, carol_only, "the sender's own call changes nothing");
    }

    /// The oldest store build still works against a mute-aware DS.
    #[tokio::test]
    async fn an_old_client_send_keeps_its_meaning() {
        let c = muted_channel_fixture().await;

        assert_eq!(PushAudience::from_send(None, None), None, "old chatter: no push");

        let old_all = PushAudience::from_send(Some(vec![]), None).unwrap();
        assert_eq!(woken(&c, &old_all).await, vec!["ExponentPushToken[carol]".to_string()]);

        let old_at_bob = PushAudience::from_send(Some(vec!["bob".to_string()]), None).unwrap();
        assert_eq!(woken(&c, &old_at_bob).await, vec!["ExponentPushToken[bob]".to_string()]);
    }

    /// A mention list cannot widen the audience past the conversation: naming
    /// someone who is not a member wakes nobody extra.
    #[tokio::test]
    async fn a_mention_cannot_reach_outside_the_channel() {
        let c = muted_channel_fixture().await;
        add_token(&c, "ExponentPushToken[mallory]", "mallory").await;
        let audience =
            PushAudience::from_send(Some(vec![]), Some(vec!["mallory".to_string()])).unwrap();
        assert_eq!(woken(&c, &audience).await, vec!["ExponentPushToken[carol]".to_string()]);
    }

    fn entry(conversation_id: &str, read_secs_ago: u32) -> DismissEntry {
        DismissEntry {
            conversation_id: conversation_id.to_string(),
            read_secs_ago,
            through: None,
        }
    }

    fn now() -> i64 {
        crate::util::now_unix() as i64
    }

    /// Android tags the notification with its handle; iOS reads it from the payload.
    #[test]
    fn an_android_notification_is_tagged_with_its_handle() {
        let h = "aGFuZGxlLXRhZw".to_string();
        let android = expo_message("t", Some("android"), NONE, Some(&h));
        assert_eq!(android["tag"].as_str(), Some(h.as_str()));
        assert!(expo_message("t", Some("ios"), NONE, Some(&h)).get("tag").is_none());
        // No handle, no tag — never a conversation-derived stand-in.
        assert!(expo_message("t", Some("android"), NONE, None).get("tag").is_none());
    }

    /// The silent push: `data` is `{ d }` and nothing else, no title or body
    /// (so no OS shows it and an older app ignores it), and iOS asks to be
    /// woken in the background.
    #[test]
    fn the_dismissal_push_is_silent_and_carries_only_handles() {
        let handles = vec!["aaaa".to_string(), "bbbb".to_string()];
        for platform in [Some("android"), Some("ios"), None] {
            let msg = expo_dismiss_message("ExponentPushToken[x]", platform, &handles);
            let data = msg["data"].as_object().expect("data object");
            assert_eq!(data.keys().collect::<Vec<_>>(), vec!["d"]);
            assert_eq!(msg["data"]["d"], serde_json::json!(["aaaa", "bbbb"]));
            assert!(msg.get("title").is_none() && msg.get("body").is_none(), "{msg}");
            assert_eq!(msg["priority"].as_str(), Some("normal"));
            let wire = serde_json::to_string(&msg).unwrap();
            for forbidden in ["conversationId", "conversation_id", "kind", "channelId"] {
                assert!(!wire.contains(forbidden), "`{forbidden}` in {wire}");
            }
        }
        let ios = expo_dismiss_message("t", Some("ios"), &handles);
        assert_eq!(ios["contentAvailable"], serde_json::json!(true));
        let android = expo_dismiss_message("t", Some("android"), &handles);
        assert!(android.get("contentAvailable").is_none());
    }

    /// The core rule: only the reader's own handles, only for the conversations
    /// read, only ones minted before the read — and only once.
    #[tokio::test]
    async fn a_read_dismisses_only_the_readers_earlier_notifications_once() {
        let c = conn().await;
        let alice = vec!["alice".to_string()];
        let a1 = mint_push_handles(&c, &alice, "conv-1", "dm").await["alice"].clone();
        let a2 = mint_push_handles(&c, &alice, "conv-1", "dm").await["alice"].clone();
        let other_conv = mint_push_handles(&c, &alice, "conv-2", "dm").await["alice"].clone();
        let bob = mint_push_handles(&c, &["bob".to_string()], "conv-1", "dm").await["bob"].clone();

        // A read that happened a minute before these were minted clears none
        // of them: those messages arrived after it.
        assert!(mark_dismissed(&c, "alice", &[entry("conv-1", 60)], now()).await.is_empty());

        // A read now (one second of margin past the mint) clears alice's two
        // conv-1 notifications and nothing else.
        let mut got = mark_dismissed(&c, "alice", &[entry("conv-1", 0)], now() + 1).await;
        got.sort();
        let mut want = vec![a1.clone(), a2.clone()];
        want.sort();
        assert_eq!(got, want);

        // Re-reading is free: nothing outstanding, nothing to push.
        assert!(mark_dismissed(&c, "alice", &[entry("conv-1", 0)], now() + 1).await.is_empty());

        // The catch-up query answers for alice's dismissed handles only.
        let asked = vec![a1.clone(), a2.clone(), other_conv.clone(), bob.clone(), "nope".into()];
        let mut dismissed = dismissed_handles(&c, "alice", &asked).await;
        dismissed.sort();
        assert_eq!(dismissed, want);
        // Bob's own handle is not dismissed, and alice's are not his to see.
        assert!(dismissed_handles(&c, "bob", &asked).await.is_empty());

        // Naming someone else's conversation does not reach their handles.
        assert!(mark_dismissed(&c, "mallory", &[entry("conv-1", 0)], now() + 1).await.is_empty());
        assert!(dismissed_handles(&c, "bob", &[bob]).await.is_empty());
    }

    /// An expired handle is past matching; a malformed id is skipped.
    #[tokio::test]
    async fn expired_handles_and_bad_ids_are_ignored() {
        let c = conn().await;
        mint_push_handles(&c, &["alice".to_string()], "conv-1", "dm").await;
        c.execute(
            "UPDATE push_handle SET created_at = datetime('now', ?1)",
            libsql::params![format!("-{} days", PUSH_HANDLE_TTL_DAYS + 1)],
        )
        .await
        .unwrap();
        assert!(mark_dismissed(&c, "alice", &[entry("conv-1", 0)], now() + 1).await.is_empty());
        let long = "x".repeat(129);
        assert!(mark_dismissed(&c, "alice", &[entry("", 0), entry(&long, 0)], now()).await.is_empty());
    }

    /// A database from before migration 000040 has no `dismissed_at`: the
    /// endpoints answer "nothing" rather than failing.
    #[tokio::test]
    async fn a_database_without_the_column_dismisses_nothing() {
        let c = conn().await;
        // The real schema, minus what 000040 added.
        c.execute("ALTER TABLE push_handle DROP COLUMN dismissed_at", ())
            .await
            .unwrap();
        c.execute(
            "INSERT INTO push_handle (handle, user_id, conversation_id, kind) \
             VALUES ('h1', 'alice', 'conv-1', 'dm')",
            (),
        )
        .await
        .unwrap();
        assert!(mark_dismissed(&c, "alice", &[entry("conv-1", 0)], now() + 1).await.is_empty());
        assert!(dismissed_handles(&c, "alice", &["h1".to_string()]).await.is_empty());
    }

    /// The silent push reaches every device of the reader and nobody else's,
    /// and splits a long list rather than overflowing the payload.
    #[tokio::test]
    async fn dismissals_reach_every_device_of_the_reader_only() {
        let c = conn().await;
        add_token(&c, "ExponentPushToken[alice-phone]", "alice").await;
        c.execute(
            "INSERT INTO push_token (token, user_id, platform, updated_at) \
             VALUES ('ExponentPushToken[alice-ipad]', 'alice', 'ios', '2026-10-24T00:00:00Z')",
            (),
        )
        .await
        .unwrap();
        add_token(&c, "ExponentPushToken[bob]", "bob").await;
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        let handles: Vec<String> = (0..150).map(|i| format!("h{i:03}")).collect();

        send_dismissals(&c, &url, "alice", &handles).await;

        let sent: Vec<serde_json::Value> = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| b.as_array().cloned().unwrap_or_default())
            .collect();
        // Two devices × two chunks (100 + 50).
        assert_eq!(sent.len(), 4, "{sent:?}");
        let mut to: Vec<&str> = sent.iter().map(|m| m["to"].as_str().unwrap()).collect();
        to.sort();
        to.dedup();
        assert_eq!(to, vec!["ExponentPushToken[alice-ipad]", "ExponentPushToken[alice-phone]"]);
        let total: usize = sent.iter().map(|m| m["data"]["d"].as_array().unwrap().len()).sum();
        assert_eq!(total, 300);
        for m in &sent {
            let ios = m["to"].as_str().unwrap().contains("ipad");
            assert_eq!(m.get("contentAvailable").is_some(), ios, "{m}");
        }
    }

    /// Several reads inside the coalescing window are one push per device.
    #[tokio::test]
    async fn dismissals_within_the_window_are_coalesced_into_one_push() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.db");
        let db = std::sync::Arc::new(
            crate::db::Db::connect_local(path.to_str().unwrap()).await.unwrap(),
        );
        {
            let c = db.conn().await.unwrap();
            crate::db::apply_schema::single_db(&c).await.unwrap();
            add_token(&c, "ExponentPushToken[carol]", "carol-1508").await;
        }
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        let window = std::time::Duration::from_millis(200);

        assert!(queue_dismissals(db.clone(), url.clone(), window, "carol-1508", vec!["h1".into()]));
        assert!(!queue_dismissals(db.clone(), url.clone(), window, "carol-1508", vec!["h2".into()]));
        assert!(!queue_dismissals(db.clone(), url.clone(), window, "carol-1508", vec![]));
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;

        let batches = seen.lock().unwrap().clone();
        assert_eq!(batches.len(), 1, "one request: {batches:?}");
        assert_eq!(batches[0][0]["data"]["d"], serde_json::json!(["h1", "h2"]));

        // The window closed, so the next read schedules a fresh push.
        assert!(queue_dismissals(db.clone(), url, window, "carol-1508", vec!["h3".into()]));
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    // #1734: DM requests.

    /// A DM `d1` alice created for bob, still a pending request. Bob has a phone
    /// that knows the `dm_request` kind (rich Android, caps 3) and an older iPad that
    /// does not (caps 0). Alice has a phone too, so a push to the sender would show.
    async fn request_fixture() -> Connection {
        let c = conn().await;
        for sql in [
            "INSERT INTO conversation (id, kind) VALUES ('d1', 'dm')",
            "INSERT INTO dm_channel (id, created_by) VALUES ('d1', 'alice')",
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) \
             VALUES ('d1', 'alice', 'alice', '2026-11-01T00:00:00Z')",
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) \
             VALUES ('d1', 'bob', 'alice', NULL)",
            "INSERT INTO push_token (token, user_id, platform, updated_at, caps) \
             VALUES ('ExponentPushToken[bob-new]', 'bob', 'android', '2026-11-01T00:00:00Z', 3)",
            "INSERT INTO push_token (token, user_id, platform, updated_at, caps) \
             VALUES ('ExponentPushToken[bob-old]', 'bob', 'ios', '2026-11-01T00:00:00Z', 0)",
        ] {
            c.execute(sql, ()).await.unwrap();
        }
        add_token(&c, "ExponentPushToken[alice]", "alice").await;
        c
    }

    /// Every message the fake Expo was sent, flattened.
    fn sent(seen: &std::sync::Arc<Mutex<Vec<serde_json::Value>>>) -> Vec<serde_json::Value> {
        seen.lock()
            .unwrap()
            .iter()
            .flat_map(|b| b.as_array().cloned().unwrap_or_default())
            .collect()
    }

    /// `(token, kind the handle resolves to for its owner)` per message, sorted.
    async fn pushed_kinds(c: &Connection, msgs: &[serde_json::Value]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for m in msgs {
            let to = m["to"].as_str().unwrap().to_string();
            let owner = if to.contains("bob") { "bob" } else { "alice" };
            let h = m["data"]["h"].as_str().expect("routed");
            let (conv, kind) = lookup_push_handle(c, owner, h).await.unwrap().expect("resolves");
            assert_eq!(conv, "d1");
            // Content-free whatever the kind: the handle and nothing else.
            assert_eq!(m["data"].as_object().unwrap().keys().collect::<Vec<_>>(), vec!["h"], "{m}");
            out.push((to, kind));
        }
        out.sort();
        out
    }

    async fn send_in_d1(c: &Connection, url: &str, sender: &str) {
        let audience = PushAudience::from_send(Some(vec![]), None).unwrap();
        notify_new_message_at(c, url, "d1", sender, &audience, None).await.unwrap();
    }

    /// Creating a request pushes the pending recipient once, and only on a device that
    /// knows the kind: an older build was never pushed for a new request, and still is not.
    #[tokio::test]
    async fn a_new_request_pushes_the_pending_member_on_capable_devices_only() {
        let c = request_fixture().await;
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        let members = vec!["alice".to_string(), "bob".to_string()];
        notify_dm_request_at(&c, &url, "d1", "alice", &members).await.unwrap();
        let msgs = sent(&seen);
        assert_eq!(
            pushed_kinds(&c, &msgs).await,
            vec![("ExponentPushToken[bob-new]".to_string(), "dm_request".to_string())]
        );
        // The rich Android envelope, generic on the wire: no title, no body, no sender.
        let m = &msgs[0];
        assert!(m.get("title").is_none() && m.get("body").is_none(), "{m}");
    }

    /// The request's first message pushes once (the new kind where it is known, the
    /// plain `dm` push the older build always got elsewhere); later ones push nobody
    /// until the request is accepted.
    #[tokio::test]
    async fn a_pending_request_pushes_its_first_message_only() {
        let c = request_fixture().await;
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        send_in_d1(&c, &url, "alice").await;
        assert_eq!(
            pushed_kinds(&c, &sent(&seen)).await,
            vec![
                ("ExponentPushToken[bob-new]".to_string(), "dm_request".to_string()),
                ("ExponentPushToken[bob-old]".to_string(), "dm".to_string()),
            ]
        );
        for _ in 0..3 {
            send_in_d1(&c, &url, "alice").await;
        }
        assert_eq!(sent(&seen).len(), 2, "no repeat while pending: {:?}", sent(&seen));
    }

    /// Once accepted, the DM pushes like any other, every message, as `dm`.
    #[tokio::test]
    async fn an_accepted_request_pushes_every_message_normally() {
        let c = request_fixture().await;
        c.execute(
            "UPDATE dm_channel_member SET accepted_at = '2026-11-02T00:00:00Z' WHERE user_id = 'bob'",
            (),
        )
        .await
        .unwrap();
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        send_in_d1(&c, &url, "alice").await;
        send_in_d1(&c, &url, "alice").await;
        let kinds = pushed_kinds(&c, &sent(&seen)).await;
        assert_eq!(kinds.len(), 4, "{kinds:?}");
        assert!(kinds.iter().all(|(_, k)| k == "dm"), "{kinds:?}");
        // Nor is an accepted member pushed for a "new request".
        let before = sent(&seen).len();
        notify_dm_request_at(&c, &url, "d1", "alice", &["bob".to_string()]).await.unwrap();
        assert_eq!(sent(&seen).len(), before);
    }

    /// A blocked pair is never pushed, in either direction, for the request or any
    /// message, including after the block reset the blocker's acceptance.
    #[tokio::test]
    async fn a_blocked_pair_is_never_pushed() {
        for (blocker, blocked) in [("bob", "alice"), ("alice", "bob")] {
            let c = request_fixture().await;
            c.execute(
                "INSERT INTO user_block (blocker_id, blocked_id) VALUES (?1, ?2)",
                libsql::params![blocker, blocked],
            )
            .await
            .unwrap();
            let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
            notify_dm_request_at(&c, &url, "d1", "alice", &["bob".to_string()]).await.unwrap();
            send_in_d1(&c, &url, "alice").await;
            // Accepted, then blocked (the block nulls `accepted_at` again): still nothing.
            c.execute(
                "UPDATE dm_channel_member SET accepted_at = '2026-11-02T00:00:00Z' WHERE user_id = 'bob'",
                (),
            )
            .await
            .unwrap();
            send_in_d1(&c, &url, "alice").await;
            assert!(sent(&seen).is_empty(), "{blocker} blocked {blocked}: {:?}", sent(&seen));
        }
    }

    /// Accepting forgets the request push, so a request that comes back (block, then
    /// unblock, resurfaces the DM as one) is pushed once more, and once only.
    #[tokio::test]
    async fn a_request_that_comes_back_is_pushed_once_again() {
        let c = request_fixture().await;
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        send_in_d1(&c, &url, "alice").await;
        assert_eq!(sent(&seen).len(), 2);
        c.execute(
            "UPDATE dm_channel_member SET accepted_at = '2026-11-02T00:00:00Z' WHERE user_id = 'bob'",
            (),
        )
        .await
        .unwrap();
        reset_request_push(&c, "d1", "bob").await;
        c.execute("UPDATE dm_channel_member SET accepted_at = NULL WHERE user_id = 'bob'", ())
            .await
            .unwrap();
        send_in_d1(&c, &url, "alice").await;
        send_in_d1(&c, &url, "alice").await;
        assert_eq!(sent(&seen).len(), 4, "{:?}", sent(&seen));
    }

    /// A #1734 DS on a database without migration 000044 cannot claim, so it pushes a
    /// pending request's messages as every DS before it did, rather than none of them.
    #[tokio::test]
    async fn before_the_migration_a_pending_request_pushes_as_it_always_did() {
        let c = request_fixture().await;
        c.execute("ALTER TABLE dm_channel_member DROP COLUMN request_pushed_at", ())
            .await
            .unwrap();
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        send_in_d1(&c, &url, "alice").await;
        send_in_d1(&c, &url, "alice").await;
        assert_eq!(sent(&seen).len(), 4, "{:?}", sent(&seen));
        // Accepting still works there: the reset is best-effort.
        reset_request_push(&c, "d1", "bob").await;
    }

    /// However many sends a pending request sees, exactly one claims its push, and an
    /// accepted member is never put in the request half.
    #[tokio::test]
    async fn exactly_one_send_claims_the_request_push() {
        let c = request_fixture().await;
        let mut claimed = 0;
        for _ in 0..5 {
            let plan = dm_push_plan(&c, "d1", "alice", vec!["bob".to_string()]).await.unwrap();
            assert!(plan.members.is_empty());
            if plan.requests == ["bob"] {
                claimed += 1;
            }
        }
        assert_eq!(claimed, 1);
        let reply = dm_push_plan(&c, "d1", "bob", vec!["alice".to_string()]).await.unwrap();
        assert_eq!(reply, DmPushPlan { members: vec!["alice".to_string()], requests: vec![] });
    }

    /// Accepting (or leaving, or blocking) clears the request's notification from every
    /// one of the recipient's devices, and from nobody else's.
    #[tokio::test]
    async fn settling_a_request_dismisses_its_notification_everywhere() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.db");
        let db = std::sync::Arc::new(
            crate::db::Db::connect_local(path.to_str().unwrap()).await.unwrap(),
        );
        let c = db.conn().await.unwrap();
        crate::db::apply_schema::single_db(&c).await.unwrap();
        for sql in [
            "INSERT INTO conversation (id, kind) VALUES ('d1', 'dm')",
            "INSERT INTO dm_channel (id, created_by) VALUES ('d1', 'alice-1734')",
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) \
             VALUES ('d1', 'alice-1734', 'alice-1734', '2026-11-01T00:00:00Z')",
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) \
             VALUES ('d1', 'bob-1734', 'alice-1734', NULL)",
            "INSERT INTO push_token (token, user_id, platform, updated_at, caps) \
             VALUES ('ExponentPushToken[bob-a]', 'bob-1734', 'android', '2026-11-01T00:00:00Z', 3)",
            "INSERT INTO push_token (token, user_id, platform, updated_at, caps) \
             VALUES ('ExponentPushToken[bob-b]', 'bob-1734', 'ios', '2026-11-01T00:00:00Z', 2)",
        ] {
            c.execute(sql, ()).await.unwrap();
        }
        add_token(&c, "ExponentPushToken[alice-1734]", "alice-1734").await;
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        notify_dm_request_at(&c, &url, "d1", "alice-1734", &["bob-1734".to_string()])
            .await
            .unwrap();
        let request = sent(&seen);
        assert_eq!(request.len(), 2);
        let h = request[0]["data"]["h"].as_str().unwrap().to_string();

        let before = outstanding_handles(&c, "bob-1734", &["d1".to_string()]).await;
        assert_eq!(before, vec![h.clone()]);
        let window = std::time::Duration::from_millis(100);
        let queued =
            dismiss_conversations_at(db.clone(), &c, &url, window, "bob-1734", &["d1".to_string()], before)
                .await;
        assert_eq!(queued, vec![h.clone()]);
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let all = sent(&seen);
        let dismissals: Vec<&serde_json::Value> = all.iter().filter(|m| m["data"].get("d").is_some()).collect();
        let mut to: Vec<&str> = dismissals.iter().map(|m| m["to"].as_str().unwrap()).collect();
        to.sort();
        assert_eq!(to, vec!["ExponentPushToken[bob-a]", "ExponentPushToken[bob-b]"]);
        for m in dismissals {
            assert_eq!(m["data"]["d"], serde_json::json!([h]));
        }
        // The foreground catch-up agrees, and nothing is left to clear.
        assert_eq!(dismissed_handles(&c, "bob-1734", std::slice::from_ref(&h)).await, vec![h]);
        assert!(outstanding_handles(&c, "bob-1734", &["d1".to_string()]).await.is_empty());
    }

    // ── #2056: held while at a desktop, cleared by message position ──────────

    /// A channel from `gus-<tag>` to `hana-<tag>` and `ivo-<tag>`, one token each.
    async fn hold_fixture(tag: &str) -> Connection {
        let c = conn().await;
        for sql in [
            "INSERT INTO conversation (id, kind) VALUES ('g1', 'group')",
            "INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'G', 'gus')",
            "INSERT INTO conversation (id, kind) VALUES ('ch1', 'channel')",
            "INSERT INTO channels (id, group_id, name) VALUES ('ch1', 'g1', 'general')",
        ] {
            c.execute(sql, ()).await.unwrap();
        }
        for user in ["gus", "hana", "ivo"] {
            let id = format!("{user}-{tag}");
            c.execute(
                "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', ?1, 'member')",
                libsql::params![id.clone()],
            )
            .await
            .unwrap();
            add_token(&c, &format!("ExponentPushToken[{id}]"), &id).await;
        }
        c
    }

    fn msg(id: &str, sent_at: &str) -> PushMessage {
        PushMessage {
            id: id.into(),
            sent_at: sent_at.into(),
        }
    }

    async fn send(c: &Connection, url: &str, tag: &str, m: &PushMessage) {
        let audience = PushAudience::from_send(Some(vec![]), Some(vec![])).unwrap();
        notify_new_message_at(c, url, "ch1", &format!("gus-{tag}"), &audience, Some(m))
            .await
            .unwrap();
    }

    fn pushed_to(seen: &Mutex<Vec<serde_json::Value>>) -> Vec<String> {
        let mut out: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|b| b.as_array().cloned().unwrap_or_default())
            .map(|m| m["to"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    }

    async fn held(c: &Connection, user: &str) -> Vec<(String, String)> {
        let mut rows = c
            .query(
                "SELECT conversation_id, message_id FROM push_held WHERE user_id = ?1",
                libsql::params![user.to_string()],
            )
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            out.push((r.get(0).unwrap(), r.get(1).unwrap()));
        }
        out
    }

    const MINUTE: std::time::Duration = std::time::Duration::from_secs(60);

    /// The reported bug: reading on desktop must not buzz the phone. An active
    /// user is held, everyone else is pushed; going inactive sends what is left.
    #[tokio::test]
    async fn an_active_user_is_held_and_released_when_inactive() {
        let tag = "held-2056";
        let c = hold_fixture(tag).await;
        let hana = format!("hana-{tag}");
        let ivo_token = format!("ExponentPushToken[ivo-{tag}]");
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        assert!(crate::push_hold::report(&hana, "desk", true, MINUTE));

        send(&c, &url, tag, &msg("m1", "2026-11-19T10:00:00.000Z")).await;
        send(&c, &url, tag, &msg("m2", "2026-11-19T10:00:01.000Z")).await;
        assert_eq!(
            pushed_to(&seen),
            vec![ivo_token.clone(), ivo_token],
            "only the user away from a desktop is pushed"
        );
        assert_eq!(held(&c, &hana).await, vec![("ch1".to_string(), "m2".to_string())]);
        // An older message arriving late never replaces the newer hold.
        let late = msg("m0", "2026-11-19T09:59:00.000Z");
        let now = crate::push_hold::hold_active(&c, &url, std::slice::from_ref(&hana), "ch1", "channel", Some(&late)).await;
        assert!(now.is_empty());
        assert_eq!(held(&c, &hana).await, vec![("ch1".to_string(), "m2".to_string())]);

        // Still active: a release sends nothing.
        assert_eq!(crate::push_hold::release(&c, &url, &hana).await, 0);
        seen.lock().unwrap().clear();
        assert!(!crate::push_hold::report(&hana, "desk", false, MINUTE));
        assert_eq!(crate::push_hold::release(&c, &url, &hana).await, 1, "one push per conversation");
        assert_eq!(pushed_to(&seen), vec![format!("ExponentPushToken[hana-{tag}]")]);
        assert!(held(&c, &hana).await.is_empty());
        // A second release never repeats it.
        assert_eq!(crate::push_hold::release(&c, &url, &hana).await, 0);

        // The handle it went out with records the message, so a read clears it by position.
        let mut rows = c
            .query(
                "SELECT message_id FROM push_handle WHERE user_id = ?1",
                libsql::params![hana.clone()],
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), "m2");
    }

    /// A conversation read before the user goes idle is never pushed.
    #[tokio::test]
    async fn a_read_drops_the_held_push() {
        let tag = "read-2056";
        let c = hold_fixture(tag).await;
        let hana = format!("hana-{tag}");
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        crate::push_hold::report(&hana, "desk", true, MINUTE);
        send(&c, &url, tag, &msg("m1", "2026-11-19T10:00:00.000Z")).await;
        assert_eq!(held(&c, &hana).await.len(), 1);

        // Read a minute ago by the clock, yet by position it covers m1.
        let read = DismissEntry {
            conversation_id: "ch1".into(),
            read_secs_ago: 60,
            through: Some(pollis_api::devices::ReadPosition {
                sent_at: "2026-11-19T10:00:00.000Z".into(),
                message_id: "m1".into(),
            }),
        };
        mark_dismissed(&c, &hana, &[read], crate::util::now_unix() as i64).await;
        assert!(held(&c, &hana).await.is_empty());

        seen.lock().unwrap().clear();
        crate::push_hold::report(&hana, "desk", false, MINUTE);
        assert_eq!(crate::push_hold::release(&c, &url, &hana).await, 0);
        assert!(pushed_to(&seen).is_empty());
    }

    /// One desktop going inactive leaves the user active while another still is;
    /// an active report lapses on its own.
    #[tokio::test]
    async fn activity_is_per_device_and_lapses() {
        let user = "jo-2056";
        assert!(crate::push_hold::report(user, "laptop", true, MINUTE));
        assert!(crate::push_hold::report(user, "desktop", true, MINUTE));
        assert!(
            crate::push_hold::report(user, "laptop", false, MINUTE),
            "the other device is still active"
        );
        assert!(!crate::push_hold::report(user, "desktop", false, MINUTE));
        assert!(!crate::push_hold::is_active(user));

        crate::push_hold::report(user, "laptop", true, std::time::Duration::from_millis(30));
        assert!(crate::push_hold::is_active(user));
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(!crate::push_hold::is_active(user), "a report nobody renews stops counting");
    }

    /// Dismiss by position (#2056): a read a second after arrival clears the
    /// push the time cutoff would have missed, and nothing newer than the read.
    #[tokio::test]
    async fn a_read_clears_pushes_up_to_its_message_whatever_the_clock() {
        let c = conn().await;
        let user = vec!["kai-2056".to_string()];
        let a = msg("a", "2026-11-19T10:00:00.000Z");
        let b = msg("b", "2026-11-19T10:00:05.000Z");
        let h1 = mint_push_handles_for(&c, &user, "c1", "dm", Some(&a)).await["kai-2056"].clone();
        let h2 = mint_push_handles_for(&c, &user, "c1", "dm", Some(&b)).await["kai-2056"].clone();
        let read = DismissEntry {
            conversation_id: "c1".into(),
            read_secs_ago: 30,
            through: Some(pollis_api::devices::ReadPosition {
                sent_at: a.sent_at.clone(),
                message_id: a.id.clone(),
            }),
        };
        let now = crate::util::now_unix() as i64;
        // Without a position (an older client) a read this recent clears nothing.
        let old = DismissEntry {
            through: None,
            ..read.clone()
        };
        assert!(mark_dismissed(&c, "kai-2056", &[old], now).await.is_empty());
        assert_eq!(mark_dismissed(&c, "kai-2056", &[read], now).await, vec![h1]);
        assert_eq!(outstanding_handles(&c, "kai-2056", &["c1".to_string()]).await, vec![h2]);
    }

    /// The furthest position and the latest time win when a conversation repeats.
    #[test]
    fn read_cutoffs_keep_the_furthest_position() {
        let at = |s: &str, id: &str| pollis_api::devices::ReadPosition {
            sent_at: s.into(),
            message_id: id.into(),
        };
        let entry = |age: u32, through| DismissEntry {
            conversation_id: "c".into(),
            read_secs_ago: age,
            through,
        };
        let entries = vec![
            entry(5, Some(at("2026-11-19T10:00:02Z", "b"))),
            entry(9, Some(at("2026-11-19T10:00:01Z", "z"))),
            entry(1, None),
        ];
        let cut = read_cutoffs(&entries, 100);
        assert_eq!(cut["c"].at_unix, 99);
        assert_eq!(cut["c"].through, Some(at("2026-11-19T10:00:02Z", "b")));
    }

    // #2182: handles and tickets are written in batches.

    /// A channel `ch-2182` in group `g-2182` with `n` members, one token each.
    async fn wide_channel(n: usize) -> (tempfile::TempDir, std::sync::Arc<crate::db::Db>) {
        let dir = tempfile::tempdir().unwrap();
        let db = std::sync::Arc::new(
            crate::db::Db::connect_local(dir.path().join("db.db").to_str().unwrap())
                .await
                .unwrap(),
        );
        let c = db.conn().await.unwrap();
        crate::db::apply_schema::single_db(&c).await.unwrap();
        let mut sql = String::from(
            "INSERT INTO conversation (id, kind) VALUES ('g-2182', 'group');
             INSERT INTO groups (id, name, owner_id) VALUES ('g-2182', 'G', 'u0');
             INSERT INTO conversation (id, kind) VALUES ('ch-2182', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('ch-2182', 'g-2182', 'general');",
        );
        for u in 0..n {
            sql.push_str(&format!(
                "INSERT INTO group_member (group_id, user_id, role) VALUES ('g-2182', 'u{u}', 'member');
                 INSERT INTO push_token (token, user_id, platform, updated_at) \
                 VALUES ('ExponentPushToken[u{u}]', 'u{u}', 'android', '2026-10-24T00:00:00Z');"
            ));
        }
        c.execute_batch(&sql).await.unwrap();
        (dir, db)
    }

    /// A fake Expo that, on each request, counts the handle rows a SECOND
    /// connection can see, and answers an ok ticket per message.
    async fn counting_expo(
        db: std::sync::Arc<crate::db::Db>,
    ) -> (String, std::sync::Arc<Mutex<Vec<(usize, i64)>>>) {
        use axum::routing::post;
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen2 = seen.clone();
        let app = axum::Router::new().route(
            "/",
            post(move |Json(sent): Json<serde_json::Value>| {
                let seen = seen2.clone();
                let db = db.clone();
                async move {
                    let c = db.conn().await.unwrap();
                    let mut rows = c
                        .query("SELECT COUNT(*) FROM push_handle WHERE conversation_id = 'ch-2182'", ())
                        .await
                        .unwrap();
                    let visible: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
                    let n = sent.as_array().map(|a| a.len()).unwrap_or(0);
                    let batch = {
                        let mut seen = seen.lock().unwrap();
                        seen.push((n, visible));
                        seen.len()
                    };
                    let data: Vec<serde_json::Value> = (0..n)
                        .map(|i| serde_json::json!({ "status": "ok", "id": format!("ticket-{batch}-{i}") }))
                        .collect();
                    (StatusCode::OK, Json(serde_json::json!({ "data": data })))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/"), seen)
    }

    async fn count(c: &Connection, sql: &str) -> i64 {
        let mut rows = c.query(sql, ()).await.unwrap();
        rows.next().await.unwrap().unwrap().get(0).unwrap()
    }

    /// More recipients than one INSERT holds (83 rows of 6 binds): every one
    /// gets exactly one distinct handle, and all of them are committed and
    /// visible to another connection before the FIRST push leaves.
    #[tokio::test]
    async fn a_wide_fan_out_writes_every_handle_before_the_first_push() {
        let n = 200;
        let (_dir, db) = wide_channel(n).await;
        let (url, seen) = counting_expo(db.clone()).await;
        let c = db.conn().await.unwrap();
        let users: Vec<String> = (0..n).map(|u| format!("u{u}")).collect();
        fan_out(&c, &url, "ch-2182", &users, "channel", None).await.unwrap();

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.iter().map(|(m, _)| m).sum::<usize>(), n, "{seen:?}");
        assert_eq!(seen[0].1, n as i64, "every handle was visible before the first push");
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM push_handle WHERE conversation_id = 'ch-2182'").await,
            n as i64
        );
        assert_eq!(
            count(&c, "SELECT COUNT(DISTINCT user_id) FROM push_handle WHERE conversation_id = 'ch-2182'").await,
            n as i64,
            "one handle per recipient"
        );
        assert_eq!(
            count(&c, "SELECT COUNT(*) FROM push_ticket").await,
            n as i64,
            "every ok ticket recorded, a batch per Expo request"
        );
    }

    /// The same recipient named twice gets one handle.
    #[tokio::test]
    async fn a_recipient_named_twice_gets_one_handle() {
        let c = conn().await;
        let users = vec!["alice".to_string(), "bob".to_string(), "alice".to_string()];
        let handles = mint_push_handles(&c, &users, "conv-1", "dm").await;
        assert_eq!(handles.len(), 2);
        assert_eq!(count(&c, "SELECT COUNT(*) FROM push_handle").await, 2);
    }

    /// A chunk whose INSERT fails falls back to one row at a time, so every
    /// user who can get a handle still gets one; the one who cannot gets none
    /// (no `h`, as before).
    #[tokio::test]
    async fn a_failed_handle_batch_falls_back_row_by_row() {
        let c = conn().await;
        c.execute_batch(
            "CREATE TRIGGER refuse_u7 BEFORE INSERT ON push_handle WHEN NEW.user_id = 'u7' \
             BEGIN SELECT RAISE(ABORT, 'refused'); END;",
        )
        .await
        .unwrap();
        let users: Vec<String> = (0..120).map(|u| format!("u{u}")).collect();
        let handles = mint_push_handles(&c, &users, "conv-1", "dm").await;
        assert_eq!(handles.len(), 119, "everyone but u7");
        assert!(!handles.contains_key("u7"));
        assert_eq!(count(&c, "SELECT COUNT(*) FROM push_handle").await, 119);
        let distinct: std::collections::HashSet<&String> = handles.values().collect();
        assert_eq!(distinct.len(), 119, "distinct handles");
    }

    /// A ticket batch that cannot be stored costs only the receipt check: the
    /// fan-out still succeeds and every push still went out.
    #[tokio::test]
    async fn a_failed_ticket_batch_does_not_fail_the_fan_out() {
        let n = 5;
        let (_dir, db) = wide_channel(n).await;
        let c = db.conn().await.unwrap();
        c.execute_batch("DROP TABLE push_ticket;").await.unwrap();
        let (url, seen) = counting_expo(db.clone()).await;
        let users: Vec<String> = (0..n).map(|u| format!("u{u}")).collect();
        fan_out(&c, &url, "ch-2182", &users, "channel", None)
            .await
            .expect("the fan-out does not fail on its tickets");
        assert_eq!(seen.lock().unwrap().iter().map(|(m, _)| m).sum::<usize>(), n);
    }

    /// #2531: no read report and no settled request ever puts a reaction in a `{d}`: message
    /// pushes, a read on another device, a reaction, then the read reports and dismissals
    /// arriving late or coalesced. The message pushes clear; the reaction stays.
    #[tokio::test]
    async fn no_dismissal_path_ever_clears_a_reaction() {
        let c = conn().await;
        let now = chrono::Utc::now().timestamp();
        for (handle, kind, at) in [("h-m1", "dm", now - 20), ("h-m2", "dm", now - 10), ("h-react", "reaction", now - 5)] {
            c.execute(
                "INSERT INTO push_handle (handle, user_id, conversation_id, kind, message_id, created_at) \
                 VALUES (?1, 'bob', 'dm1', ?2, 'm1', datetime(?3, 'unixepoch'))",
                libsql::params![handle, kind, at],
            )
            .await
            .unwrap();
        }
        let entry = |secs_ago: u32, through: Option<&str>| DismissEntry {
            conversation_id: "dm1".into(),
            read_secs_ago: secs_ago,
            through: through.map(|id| pollis_api::devices::ReadPosition {
                sent_at: "9999-01-01T00:00:00Z".into(),
                message_id: id.into(),
            }),
        };
        // A read made before the reaction, delivered late: the messages clear, not the reaction.
        let mut cleared = mark_dismissed(&c, "bob", &[entry(8, None)], now).await;
        cleared.sort();
        assert_eq!(cleared, vec!["h-m1".to_string(), "h-m2".to_string()]);
        // Reads after it, by time and by a position past everything, coalesced in one report.
        assert!(mark_dismissed(&c, "bob", &[entry(0, None), entry(1, Some("zzz"))], now + 5).await.is_empty());
        // A settled request (accept, leave, block): `dismiss_conversations_at` is mark_dismissed
        // with a cutoff of now plus these handles, taken before the write.
        assert!(outstanding_handles(&c, "bob", &["dm1".to_string()]).await.is_empty());
        // The reconcile endpoint reports it as not dismissed.
        assert!(dismissed_handles(&c, "bob", &["h-react".to_string()]).await.is_empty());
        let mut rows = c
            .query("SELECT dismissed_at IS NULL FROM push_handle WHERE handle = 'h-react'", ())
            .await
            .unwrap();
        assert_eq!(rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(), 1);
    }

}
