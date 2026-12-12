//! What the DS lets a bot do, whatever its runtime says (#2387).
//!
//! A bot's runtime is open source and runs on someone else's machine, so the DS
//! treats a bot's signed request as coming from software it does not trust. The
//! App sandbox, the App-hash check and the grants are enforced by the runtime;
//! these rules hold even for a runtime that skips them all:
//!
//! - **Bot-level rights, deny by default.** A bot may call only the endpoints in
//!   [`bot_may_call`]: the MLS control plane, its own messages and reactions,
//!   the reads a member's client makes, its own bot endpoints, and (#2462)
//!   uploading the files of messages it forwards as shared objects. Everything
//!   else (calls, downloads, the Vault, pins, emoji, profile, history
//!   transfer, …) answers 403, including endpoints added later.
//! - **One budget per bot.** Requests are counted per bot, across all of its
//!   hosts, on top of the per-client tiers ([`BotLimits`]); adding hosts adds no
//!   budget. Message writes (send, edit, delete, reactions) have their own,
//!   smaller budget, because each one wakes and may notify the whole group.
//! - **Small messages.** A bot's message send or edit is capped at
//!   [`BOT_MAX_MESSAGE_BODY_BYTES`].
//! - **Its App's grants.** A bot's message writes land only in the channels,
//!   and with the actions, its current approved App grant allows, and only on
//!   its own messages (`bot_grants`, #2394).
//! - **No voice or video.** [`BOT_VOICE_VIDEO`] is the one switch.
//! - **Blocked Apps and bots.** The operator's `bot_block` table (migration
//!   `000063_bot_block.sql`) names App hashes and single bots Pollis no longer
//!   serves. A blocked bot may only delete itself or sign a host out; its
//!   pairing requests and approvals of a blocked App are refused
//!   ([`app_hash_blocked`], [`bot_blocked`]). Cached per bot for
//!   [`BLOCK_CACHE_TTL_SECS`].
//!
//! Hooked into the one signature gate (`writes::verify_signed_identity`), so
//! every device-signed endpoint passes through it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use libsql::Connection;

use crate::error::AuthRejection;
use crate::ratelimit::RateLimitOutcome;
use crate::AppState;

/// How long a bot's blocked-or-not answer is reused before it is read again.
pub const BLOCK_CACHE_TTL_SECS: u64 = 60;

/// Most bots whose answer is cached; past it the cache starts over.
const BLOCK_CACHE_MAX: usize = 10_000;

/// Per-bot cache of [`bot_blocked`]: `(blocked, read_at)`.
#[derive(Clone, Default)]
pub struct BlockCache {
    inner: Arc<Mutex<HashMap<String, (bool, u64)>>>,
}

impl BlockCache {
    fn get(&self, bot_user_id: &str, now: u64) -> Option<bool> {
        let guard = self.inner.lock().expect("block cache mutex poisoned");
        guard
            .get(bot_user_id)
            .filter(|(_, at)| now.saturating_sub(*at) < BLOCK_CACHE_TTL_SECS)
            .map(|(blocked, _)| *blocked)
    }

    fn put(&self, bot_user_id: &str, blocked: bool, now: u64) {
        let mut guard = self.inner.lock().expect("block cache mutex poisoned");
        if guard.len() >= BLOCK_CACHE_MAX {
            guard.clear();
        }
        guard.insert(bot_user_id.to_string(), (blocked, now));
    }

    /// Forget every answer (tests, and an operator who wants a block to apply at once).
    pub fn clear(&self) {
        self.inner.lock().expect("block cache mutex poisoned").clear();
    }
}

/// Whether `app_hash` is on the operator's block list.
pub async fn app_hash_blocked(conn: &Connection, app_hash: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM bot_block WHERE kind = 'app_hash' AND value = ?1",
            libsql::params![app_hash.to_ascii_lowercase()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// The App hash a stored approval record names, if it is a production one.
/// The DS stores records opaque; this reads only the hash, and verifies nothing.
pub fn approval_app_hash(record_b64: &str) -> Option<String> {
    let outer = crate::util::b64_decode(record_b64).ok()?;
    let wire: serde_json::Value = serde_json::from_slice(&outer).ok()?;
    let payload = crate::util::b64_decode(wire.get("payload")?.as_str()?).ok()?;
    let record: serde_json::Value = serde_json::from_slice(&payload).ok()?;
    Some(record.get("app_hash")?.as_str()?.to_ascii_lowercase())
}

/// Whether the bot is blocked: by its id, or by the App hash its latest
/// approval or its runtime's latest report names.
pub async fn bot_blocked(conn: &Connection, bot_user_id: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM bot_block WHERE kind = 'installation' AND value = ?1",
            libsql::params![bot_user_id.to_string()],
        )
        .await?;
    if rows.next().await?.is_some() {
        return Ok(true);
    }
    drop(rows);
    let mut hashes = Vec::new();
    let mut rows = conn
        .query(
            "SELECT record FROM bot_app_approval WHERE installation_id = ?1 ORDER BY seq DESC LIMIT 1",
            libsql::params![bot_user_id.to_string()],
        )
        .await?;
    if let Some(row) = rows.next().await? {
        if let Some(hash) = approval_app_hash(&row.get::<String>(0)?) {
            hashes.push(hash);
        }
    }
    drop(rows);
    let mut rows = conn
        .query(
            "SELECT app_hash FROM bot_app_report WHERE installation_id = ?1",
            libsql::params![bot_user_id.to_string()],
        )
        .await?;
    if let Some(row) = rows.next().await? {
        if let Some(hash) = row.get::<Option<String>>(0)? {
            hashes.push(hash);
        }
    }
    drop(rows);
    for hash in hashes {
        if app_hash_blocked(conn, &hash).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Voice and video for bots: off.
///
/// A deliberate product limit, not a technical one: a bot is a text participant
/// (messages, reactions, wake-ups), and nothing in its App model (manifest,
/// grants, approval) describes a call yet. It could be lifted later by turning
/// this on, once the App model can ask for and grant it. It is the one place
/// both halves read:
///
/// - the allow-list: the voice endpoints (the call roster, its identities and
///   its room counts) are in [`bot_may_call`] only when it is on;
/// - the LiveKit token (`broker::livekit_token`): a bot's token grants audio
///   and video tracks only when it is on (data, for wake-ups, either way).
///
/// A bot also joins only its group's room and its own inbox
/// (`broker::bot_may_join_room`), so lifting this means widening that too.
pub const BOT_VOICE_VIDEO: bool = false;

/// What a blocked bot may still do: delete itself, or sign a host out.
fn allowed_while_blocked(path: &str) -> bool {
    matches!(path, "/v1/account/delete" | "/v1/auth/logout")
}

/// Largest message send or edit request a bot may make, in bytes. A runtime
/// posts at most 4000 characters (`pollis-bot` `MAX_POST_CHARS`); sealed,
/// padded and hex-encoded that stays far below this.
pub const BOT_MAX_MESSAGE_BODY_BYTES: usize = 128 * 1024;

/// Per-bot request budgets, each a fixed window. Shared by every host of the bot.
#[derive(Clone, Debug)]
pub struct BotLimits {
    /// Reads per window.
    pub read_max: u32,
    /// Writes (anything not a read) per window, message writes included.
    pub write_max: u32,
    /// Message writes (send, edit, delete, reactions) per window.
    pub message_max: u32,
    /// Window length, seconds.
    pub window_secs: u64,
}

impl Default for BotLimits {
    fn default() -> Self {
        // A job is a handful of requests per message it handles; these leave a
        // busy group's bot plenty of room and bound one that floods.
        Self {
            read_max: 1200,
            write_max: 600,
            message_max: 60,
            window_secs: 60,
        }
    }
}

impl BotLimits {
    /// Defaults, overridden per field by `RL_BOT_{READ,WRITE,MESSAGE}_MAX` and
    /// `RL_BOT_WINDOW_SECS`. Optional wrangler `vars`, forwarded to the
    /// container only when set (`optional_container_vars` in
    /// `ds-config-manifest.json`, #2394); unset or unparsable keeps the default.
    /// Each key is read by name, so `scripts/check-ds-config-chain.py` sees it.
    pub fn from_env() -> Self {
        let mut limits = Self::default();
        let num = |v: Result<String, std::env::VarError>| v.ok().and_then(|v| v.trim().parse::<u64>().ok());
        if let Some(v) = num(std::env::var("RL_BOT_READ_MAX")) {
            limits.read_max = v.min(u32::MAX as u64) as u32;
        }
        if let Some(v) = num(std::env::var("RL_BOT_WRITE_MAX")) {
            limits.write_max = v.min(u32::MAX as u64) as u32;
        }
        if let Some(v) = num(std::env::var("RL_BOT_MESSAGE_MAX")) {
            limits.message_max = v.min(u32::MAX as u64) as u32;
        }
        if let Some(v) = num(std::env::var("RL_BOT_WINDOW_SECS")) {
            limits.window_secs = v.max(1);
        }
        limits
    }
}

/// How a bot's call to a path is counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotCall {
    Read,
    Write,
    /// A message write: counted as a write and against the message budget.
    Message,
}

/// The endpoints a bot may call, and how each is counted. `None`: refused.
///
/// Deny by default: a path not named here is refused for a bot, so a new
/// endpoint is closed to bots until it is added on purpose.
pub fn bot_may_call(path: &str) -> Option<BotCall> {
    use BotCall::*;
    Some(match path {
        // Messages: its own posts, edits, deletions and reactions.
        "/v1/messages/send" | "/v1/messages/edit" | "/v1/messages/delete" | "/v1/reactions/add"
        | "/v1/reactions/remove" => Message,
        // Delivery: cursors and the envelope GC every member's client runs.
        "/v1/watermarks/advance" | "/v1/envelopes/gc" => Write,
        // The MLS control plane.
        "/v1/commits" | "/v1/commits/since" | "/v1/group-info" | "/v1/welcomes/ack" | "/v1/welcomes/reset"
        | "/v1/welcomes/purge" | "/v1/welcomes/resubmit" => Write,
        "/v1/welcomes/fetch" | "/v1/mls/conversation-state" | "/v1/conversations/catch-up"
        | "/v1/messages/lookup" => Read,
        // Its hosts' keys and certificates.
        "/v1/key-packages" | "/v1/key-packages/replenish" | "/v1/key-packages/claim" | "/v1/devices/resign"
        | "/v1/auth/publish-device-cert" | "/v1/auth/logout" | "/v1/security-events" => Write,
        // Its own deletion (an admin may also delete it).
        "/v1/account/delete" => Write,
        // Bot endpoints for its hosts.
        "/v1/bots/hosts/wrap" | "/v1/bots/triggers/claim" | "/v1/bots/app-state/commit" | "/v1/bots/app/report" => {
            Write
        }
        "/v1/bots/hosts/pending" | "/v1/bots/app-state/read" => Read,
        // Realtime: wake-ups only (`broker` narrows both further for a bot).
        "/v1/livekit/token" | "/v1/livekit/send-data" => Write,
        // Who sent a wake-up in a room it is in: read-only, and `broker` holds a
        // bot to its group's room and its inbox here as for the token.
        "/v1/livekit/identities" => Read,
        // Voice and video: see [`BOT_VOICE_VIDEO`].
        "/v1/livekit/participants" | "/v1/livekit/room-counts" if BOT_VOICE_VIDEO => Read,
        // #2394: keeping the group's pin and file keys current. A member whose
        // commit moves the epoch re-wraps them for the new one (and settles a
        // rotation it owes), so every member can still open pins and files.
        // Never a mint: a bot creates no group and pins nothing, and its files
        // are shared objects, which need no file key ([`bot_may_write_keystate`]).
        "/v1/pins/keystate" | "/v1/file-keys/keystate" => Write,
        // #1180: a moved group's ingest key ring, which a member (a bot too) re-wraps, and
        // rotates when it commits a removal; and the group's imported records.
        "/v1/ingest/keystate" => Write,
        "/v1/read/ingest-keystate" | "/v1/read/ingest" | "/v1/read/discord-move" => Read,
        // #2462: files on the messages it forwards, through a member's upload path:
        // a shared object, stored once across every account (#2109). The format
        // switch, the claim, the PUT ([`bot_may_presign`]: a shared object's PUT
        // only), its registration and each message's references, and releasing
        // them when an edit or a delete drops a file. Never a download.
        "/v1/attachments/format" => Read,
        "/v1/attachments/claim"
        | "/v1/attachments/register"
        | "/v1/attachments/release"
        | "/v1/attachments/delete"
        | "/v1/r2/presign" => Write,
        // The reads a member's client makes about its group and the people in it.
        "/v1/read/account-keys"
        | "/v1/read/account-status"
        | "/v1/read/devices"
        | "/v1/read/key-packages"
        | "/v1/read/registered-devices"
        | "/v1/read/roster-identities"
        | "/v1/read/bot-apps"
        | "/v1/read/emoji"
        | "/v1/read/file-keystate"
        | "/v1/read/pin-keystate"
        | "/v1/read/security-events"
        | "/v1/directory/bootstrap"
        | "/v1/directory/group"
        | "/v1/directory/members"
        | "/v1/directory/users"
        | "/v1/directory/conversations" => Read,
        _ => return None,
    })
}

/// A bot may re-wrap (or rotate) a group's pin, file and ingest keys, never mint one.
/// `true` for every other path. A body that does not parse is let through: the
/// endpoint refuses it with the same parse.
pub fn bot_may_write_keystate(path: &str, body: &[u8]) -> bool {
    match path {
        "/v1/pins/keystate" => serde_json::from_slice::<pollis_api::pins::UpsertPinKeystateBody>(body)
            .map(|b| !b.mint)
            .unwrap_or(true),
        "/v1/file-keys/keystate" => serde_json::from_slice::<pollis_api::file_keys::UpsertFileKeystateBody>(body)
            .map(|b| b.op != pollis_api::file_keys::FileKeystateOp::Mint)
            .unwrap_or(true),
        "/v1/ingest/keystate" => serde_json::from_slice::<pollis_api::ingest::UpsertIngestKeystateBody>(body)
            .map(|b| b.op != pollis_api::ingest::IngestKeystateOp::Mint)
            .unwrap_or(true),
        _ => true,
    }
}

/// A bot's R2 presign (#2462) is the PUT of a shared object (`media/v2-….enc`,
/// sized, so R2 holds it to the length and the digest the id names): the one
/// R2 call a member's upload makes. No GET, no DELETE, no other key. `true`
/// for every other path; a body that does not parse is let through, as the
/// endpoint refuses it with the same parse.
pub fn bot_may_presign(path: &str, body: &[u8]) -> bool {
    if path != "/v1/r2/presign" {
        return true;
    }
    let Ok(b) = serde_json::from_slice::<pollis_api::broker::R2PresignBody>(body) else {
        return true;
    };
    let shared = b
        .key
        .strip_prefix("media/v2-")
        .and_then(|rest| rest.strip_suffix(".enc"))
        .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|c| c.is_ascii_hexdigit()));
    b.operation == "put" && shared && b.content_length.is_some()
}

/// Admit or refuse a verified bot request. `Ok(())` lets it through.
pub async fn admit(state: &AppState, bot_user_id: &str, path: &str, body: &[u8]) -> Result<(), AuthRejection> {
    let body_len = body.len();
    let Some(call) = bot_may_call(path) else {
        tracing::info!(path, "bot request refused: not a bot endpoint");
        return Err(AuthRejection::Forbidden);
    };
    if !allowed_while_blocked(path) && is_blocked_cached(state, bot_user_id).await? {
        return Err(AuthRejection::Forbidden);
    }
    if !bot_may_write_keystate(path, body) {
        tracing::info!(path, "bot request refused: a bot mints no group key");
        return Err(AuthRejection::Forbidden);
    }
    if !bot_may_presign(path, body) {
        tracing::info!(path, "bot request refused: a bot only uploads shared objects");
        return Err(AuthRejection::Forbidden);
    }
    if call == BotCall::Message
        && matches!(path, "/v1/messages/send" | "/v1/messages/edit")
        && body_len > BOT_MAX_MESSAGE_BODY_BYTES
    {
        return Err(AuthRejection::TooLarge);
    }
    let limits = &state.bot_limits;
    let now = crate::util::now_unix();
    let spend = |tier: &str, max: u32| {
        let key = state.ratelimit.actor_key(tier, bot_user_id);
        state.ratelimit.check(&key, max, limits.window_secs, now) == RateLimitOutcome::Allowed
    };
    let within = match call {
        BotCall::Read => spend("bot_read", limits.read_max),
        BotCall::Write => spend("bot_write", limits.write_max),
        // Both are spent, so a refused message still counts as a write.
        BotCall::Message => spend("bot_write", limits.write_max) & spend("bot_message", limits.message_max),
    };
    if !within {
        return Err(AuthRejection::RateLimited);
    }
    // After the budget, so a refused write still spends it.
    if crate::bot_grants::is_message_write(path) {
        let unavailable = |e: anyhow::Error| {
            tracing::error!("bot grant check failed: {e:#}");
            AuthRejection::Unavailable
        };
        let conn = state.db.conn().await.map_err(unavailable)?;
        let verdict = crate::bot_grants::check_message_write(&conn, &state.bot_grants, bot_user_id, path, body)
            .await
            .map_err(unavailable)?;
        if let Err(why) = verdict {
            tracing::info!(path, why, "bot request refused: outside its App grant");
            return Err(AuthRejection::OutsideAppGrant(why));
        }
    }
    Ok(())
}

async fn is_blocked_cached(state: &AppState, bot_user_id: &str) -> Result<bool, AuthRejection> {
    let now = crate::util::now_unix();
    if let Some(blocked) = state.bot_blocks.get(bot_user_id, now) {
        return Ok(blocked);
    }
    let unavailable = |e: anyhow::Error| {
        tracing::error!("bot block lookup failed: {e:#}");
        AuthRejection::Unavailable
    };
    let conn = state.db.conn().await.map_err(unavailable)?;
    let blocked = bot_blocked(&conn, bot_user_id).await.map_err(unavailable)?;
    state.bot_blocks.put(bot_user_id, blocked, now);
    Ok(blocked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bot_is_refused_everything_not_named() {
        for path in [
            "/v1/vault/save",
            "/v1/read/vault",
            "/v1/pins/pin",
            "/v1/emoji/create",
            "/v1/profile/update",
            "/v1/reports",
            "/v1/history-transfer/request",
            "/v1/history-transfer/chunk/put",
            "/v1/groups/update",
            "/v1/channels/create",
            "/v1/invites/create",
            "/v1/push-tokens",
            "/v1/read/recovery-blob",
            "/v1/directory/group-by-slug",
            "/v1/bots/create",
            "/v1/bots/app/approve",
            "/v1/some/future/endpoint",
        ] {
            assert_eq!(bot_may_call(path), None, "{path}");
        }
    }

    #[test]
    fn voice_and_video_stay_refused_for_bots() {
        const { assert!(!BOT_VOICE_VIDEO) };
        for path in ["/v1/livekit/participants", "/v1/livekit/room-counts"] {
            assert_eq!(bot_may_call(path), None, "{path}");
        }
    }

    /// The calls the runtime makes on every pass (smoke runs found these
    /// refused): keystate re-wraps after its own epoch change, and resolving
    /// who sent a wake-up.
    #[test]
    fn the_runtimes_per_pass_calls_are_allowed() {
        assert_eq!(bot_may_call("/v1/pins/keystate"), Some(BotCall::Write));
        assert_eq!(bot_may_call("/v1/file-keys/keystate"), Some(BotCall::Write));
        assert_eq!(bot_may_call("/v1/livekit/identities"), Some(BotCall::Read));
    }

    #[test]
    fn a_bot_rewraps_keys_but_never_mints_one() {
        let pin = |mint: bool| {
            serde_json::json!({
                "conversation_id": "g", "wrapped_kpin": "AA==", "nonce": "AA==", "generation": 1, "epoch": 2,
                "device_id": "d", "actor_id": null, "mint": mint,
            })
            .to_string()
        };
        assert!(bot_may_write_keystate("/v1/pins/keystate", pin(false).as_bytes()));
        assert!(!bot_may_write_keystate("/v1/pins/keystate", pin(true).as_bytes()));
        let ring = |op: &str| {
            serde_json::json!({
                "conversation_id": "g", "wrapped_keyring": "AA==", "nonce": "AA==", "key_version": 1,
                "generation": 1, "epoch": 2, "device_id": "d", "actor_id": null, "op": op,
            })
            .to_string()
        };
        assert!(bot_may_write_keystate("/v1/file-keys/keystate", ring("rewrap").as_bytes()));
        assert!(bot_may_write_keystate("/v1/file-keys/keystate", ring("rotate").as_bytes()));
        assert!(!bot_may_write_keystate("/v1/file-keys/keystate", ring("mint").as_bytes()));
    }

    /// #2462: a bot uploads its forwarded messages' files as a member does, and
    /// only that: a shared object's sized PUT, never a GET, a DELETE or a key of
    /// any other kind.
    #[test]
    fn a_bot_presigns_only_a_shared_objects_put() {
        let hex = "ab".repeat(32);
        let presign = |op: &str, key: &str, len: Option<u64>| {
            serde_json::json!({ "operation": op, "key": key, "content_length": len }).to_string()
        };
        let ok = |body: String| bot_may_presign("/v1/r2/presign", body.as_bytes());
        assert!(ok(presign("put", &format!("media/v2-{hex}.enc"), Some(10))));
        assert!(!ok(presign("get", &format!("media/v2-{hex}.enc"), Some(10))));
        assert!(!ok(presign("delete", &format!("media/v2-{hex}.enc"), None)));
        assert!(!ok(presign("put", &format!("media/v2-{hex}.enc"), None)));
        assert!(!ok(presign("put", &format!("media/{hex}.enc"), Some(10))));
        assert!(!ok(presign("put", "emoji/abc.png", Some(10))));
        assert!(!ok(presign("put", "media/v2-../x.enc", Some(10))));
        assert!(!ok(presign("put", &format!("avatars/v2-{hex}.enc"), Some(10))));
        assert!(bot_may_presign("/v1/messages/send", b"{}"));
        for path in ["/v1/attachments/claim", "/v1/attachments/register", "/v1/attachments/release", "/v1/attachments/delete", "/v1/r2/presign"] {
            assert_eq!(bot_may_call(path), Some(BotCall::Write), "{path}");
        }
        assert_eq!(bot_may_call("/v1/attachments/format"), Some(BotCall::Read));
    }

    #[test]
    fn message_writes_are_counted_as_messages() {
        for path in ["/v1/messages/send", "/v1/messages/edit", "/v1/messages/delete", "/v1/reactions/add"] {
            assert_eq!(bot_may_call(path), Some(BotCall::Message), "{path}");
        }
        assert_eq!(bot_may_call("/v1/conversations/catch-up"), Some(BotCall::Read));
        assert_eq!(bot_may_call("/v1/commits"), Some(BotCall::Write));
    }
}
