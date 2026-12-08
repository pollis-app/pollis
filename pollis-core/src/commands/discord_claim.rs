//! Members claim the Discord messages forwarded for them (#2465; design: #1180, section 5).
//!
//! 1. [`discord_claim_begin`]: the device picks a secret `r` and computes the blinded nonce
//!    `n = H("pollis-claim-v1" ‖ group_id ‖ user_id ‖ r)` ([`claim_nonce`]). It opens the
//!    Discord relay's `/claim/start?n=…`, which runs Discord's OAuth with `identify` only.
//! 2. The relay reads the Discord user id, drops the user token, and answers with an
//!    attestation `{kid, discord_user_id, n, iat}` signed with its claim key (Ed25519). It
//!    stores nothing and never learns the Pollis account or group: it only sees `n`. The
//!    browser brings the attestation back to the app: desktop through a one-shot loopback
//!    listener ([`discord_claim_wait`]), mobile through `pollis://discord-claim`
//!    ([`discord_claim_complete`]).
//! 3. The device posts a **claim record** (the attestation and `r`) to the group as a `0xFB`
//!    claim control frame (`messages::framing`), which leaves no message row anywhere and which
//!    clients from before claims drop unseen. No server table is involved.
//!
//! Every member's client keeps a received claim only when the attestation verifies against
//! the built-in [`CLAIM_KEYS`] and `n` recomputes from the group, the record's MLS author and
//! `r` ([`record_received`]). The author is a current or former member by construction: only
//! a member of the group's MLS tree can seal to it. On read ([`evaluate`]), the **earliest**
//! (by the relay-signed `iat`, then id) unrevoked claim for a Discord id wins. A claim is
//! revoked by an `unclaim` record from its own poster, or a `revoke` record from a current
//! group admin. Accepted claims show the member's name and avatar on that Discord id's
//! forwarded messages, still with the Discord badge.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::commands::discord_bridge::with_db;
use crate::error::{Error, Result, UserError};
use crate::state::AppState;

/// The nonce's domain tag.
pub const CLAIM_DOMAIN: &[u8] = b"pollis-claim-v1";
/// What the relay's claim key signs: this tag, then the attestation payload's bytes.
pub const ATTESTATION_DOMAIN: &[u8] = b"pollis-discord-claim-attestation-v1\0";
/// How long a started claim waits for the browser to come back.
const PENDING_TTL: Duration = Duration::from_secs(15 * 60);
/// How far an attestation's `iat` may be from this device's clock when it completes a claim.
const FRESH_MS: i64 = 15 * 60 * 1000;
/// The path the relay sends the browser back to, on the loopback listener and in the app link.
pub const RETURN_PATH: &str = "/discord-claim";

/// A claim public key built into the app. The list allows rotation: a new key is added
/// here (and shipped) before the relay signs with it, and a retired one stays until no
/// claim signed with it matters.
pub struct ClaimKey {
    pub kid: &'static str,
    /// Accepted by clients on the prod DS (`true`) or on any other DS (`false`).
    pub prod: bool,
    /// The raw Ed25519 public key, base64url without padding.
    pub public: &'static str,
}

/// The relay claim keys. Private halves: Doppler `DISCORD_RELAY_{PROD,DEV}_CLAIM_KEY`.
pub const CLAIM_KEYS: &[ClaimKey] = &[
    ClaimKey { kid: "prod-1", prod: true, public: "b3BJRktF4Ko2DhmrVlObv1nmt9VqT9YCYtA8iGF3Xy8" },
    ClaimKey { kid: "dev-1", prod: false, public: "bOj4Ky5kDFJJ-2IAU-RsnRnZCR8xVdZmHHXdGffYJFE" },
];

/// A key whose private half is public: tests and the flows harness sign with its seed.
#[cfg(any(test, feature = "test-harness"))]
pub mod test_key {
    pub const KID: &str = "test-1";
    pub const SEED: [u8; 32] = [7u8; 32];

    /// An attestation for `n`, signed with the test key.
    pub fn attest(discord_user_id: &str, n: &str, iat: i64) -> String {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
        let payload = serde_json::json!({ "v": 1, "kid": KID, "discord_user_id": discord_user_id, "n": n, "iat": iat })
            .to_string();
        let key = ed25519_dalek::SigningKey::from_bytes(&SEED);
        let mut msg = super::ATTESTATION_DOMAIN.to_vec();
        msg.extend_from_slice(payload.as_bytes());
        let sig = key.sign(&msg);
        format!("{}.{}", super::B64.encode(payload.as_bytes()), super::B64.encode(sig.to_bytes()))
    }
}

fn key_for(kid: &str) -> Option<ed25519_dalek::VerifyingKey> {
    #[cfg(any(test, feature = "test-harness"))]
    if kid == test_key::KID {
        return Some(ed25519_dalek::SigningKey::from_bytes(&test_key::SEED).verifying_key());
    }
    let key = CLAIM_KEYS.iter().find(|k| k.kid == kid)?;
    let raw: [u8; 32] = B64.decode(key.public).ok()?.try_into().ok()?;
    ed25519_dalek::VerifyingKey::from_bytes(&raw).ok()
}

/// May a claim signed with `kid` attribute messages on a client of this environment? Prod
/// clients accept only prod keys, so a dev key can never vouch for anything on prod.
fn kid_allowed(kid: &str, prod: bool) -> bool {
    #[cfg(any(test, feature = "test-harness"))]
    if kid == test_key::KID {
        return true;
    }
    CLAIM_KEYS.iter().any(|k| k.kid == kid && k.prod == prod)
}

/// `n`: SHA-256 over the domain tag, then group id, user id and `r`, each prefixed with its
/// length (u64 BE), as base64url. Binding the user and a secret `r` makes an attestation
/// useless to anyone else, and in any other group.
pub fn claim_nonce(group_id: &str, user_id: &str, r: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(CLAIM_DOMAIN);
    for part in [group_id.as_bytes(), user_id.as_bytes(), r] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part);
    }
    B64.encode(h.finalize())
}

/// A verified attestation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attestation {
    pub kid: String,
    pub discord_user_id: String,
    pub n: String,
    pub iat: i64,
}

#[derive(Deserialize)]
struct AttestationPayload {
    v: u8,
    kid: String,
    discord_user_id: String,
    n: String,
    iat: i64,
}

fn is_snowflake(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

/// Verify `<payload b64url>.<signature b64url>` against the built-in keys. `None` for
/// anything malformed, unknown or not signed by the named key.
pub fn verify_attestation(token: &str) -> Option<Attestation> {
    if token.len() > 1024 {
        return None;
    }
    let (payload_b64, sig_b64) = token.split_once('.')?;
    let payload = B64.decode(payload_b64).ok()?;
    let sig: [u8; 64] = B64.decode(sig_b64).ok()?.try_into().ok()?;
    let p: AttestationPayload = serde_json::from_slice(&payload).ok()?;
    if p.v != 1 || !is_snowflake(&p.discord_user_id) || p.n.len() != 43 || p.iat <= 0 {
        return None;
    }
    let key = key_for(&p.kid)?;
    let mut msg = ATTESTATION_DOMAIN.to_vec();
    msg.extend_from_slice(&payload);
    key.verify_strict(&msg, &ed25519_dalek::Signature::from_bytes(&sig)).ok()?;
    Some(Attestation { kid: p.kid, discord_user_id: p.discord_user_id, n: p.n, iat: p.iat })
}

// --- Records ---------------------------------------------------------------------------------

/// A claim record as it travels in a `0xFB` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WireRecord {
    Claim { v: u8, attestation: String, r: String },
    Unclaim { v: u8, claim_id: String },
    Revoke { v: u8, claim_id: String },
}

impl WireRecord {
    fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// A record as stored: verified, bound to its group and its MLS author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    Claim { id: String, poster: String, discord_user_id: String, kid: String, iat: i64 },
    Unclaim { id: String, poster: String, target: String },
    Revoke { id: String, poster: String, target: String },
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64
}

/// Check a received record: a claim only when its attestation verifies and `n` recomputes
/// from `group_id`, `poster` (the MLS author) and `r`. `None` drops it.
pub fn check(id: &str, group_id: &str, poster: &str, bytes: &[u8]) -> Option<Stored> {
    if !valid_id(id) || bytes.len() > crate::commands::messages::framing::MAX_CLAIM_RECORD {
        return None;
    }
    let (id, poster) = (id.to_string(), poster.to_string());
    match serde_json::from_slice::<WireRecord>(bytes).ok()? {
        WireRecord::Claim { v: 1, attestation, r } => {
            let att = verify_attestation(&attestation)?;
            let r = B64.decode(r).ok()?;
            if r.len() != 32 || claim_nonce(group_id, &poster, &r) != att.n {
                return None;
            }
            Some(Stored::Claim { id, poster, discord_user_id: att.discord_user_id, kid: att.kid, iat: att.iat })
        }
        WireRecord::Unclaim { v: 1, claim_id } if valid_id(&claim_id) => {
            Some(Stored::Unclaim { id, poster, target: claim_id })
        }
        WireRecord::Revoke { v: 1, claim_id } if valid_id(&claim_id) => {
            Some(Stored::Revoke { id, poster, target: claim_id })
        }
        _ => None,
    }
}

/// The one writer of `discord_claim_record`: what [`check`] keeps.
fn store(conn: &rusqlite::Connection, group_id: &str, record: &Stored) -> rusqlite::Result<usize> {
    const SQL: &str = "INSERT OR IGNORE INTO discord_claim_record
         (id, group_id, poster_id, op, discord_user_id, kid, iat, target_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
    match record {
        Stored::Claim { id, poster, discord_user_id, kid, iat } => conn.execute(
            SQL,
            rusqlite::params![id, group_id, poster, "claim", discord_user_id, kid, iat, None::<String>],
        ),
        Stored::Unclaim { id, poster, target } | Stored::Revoke { id, poster, target } => {
            let op = if matches!(record, Stored::Unclaim { .. }) { "unclaim" } else { "revoke" };
            conn.execute(
                SQL,
                rusqlite::params![id, group_id, poster, op, None::<String>, None::<String>, None::<i64>, target],
            )
        }
    }
}

/// Ingest's hook: keep a received claim record envelope `id` in `group_id`, from MLS author
/// `poster`, if it checks out. Anything else is dropped; a claim only changes display.
pub(crate) fn record_received(conn: &rusqlite::Connection, id: &str, group_id: &str, poster: &str, bytes: &[u8]) {
    let Some(record) = check(id, group_id, poster, bytes) else {
        crate::diag!("[discord_claim] {group_id}: record {id} did not verify; dropped");
        return;
    };
    if let Err(e) = store(conn, group_id, &record) {
        crate::diag!("[discord_claim] {group_id}: record {id} not stored: {e}");
    }
}

fn load(conn: &rusqlite::Connection, group_id: &str) -> rusqlite::Result<Vec<Stored>> {
    let mut stmt = conn.prepare(
        "SELECT id, poster_id, op, discord_user_id, kid, iat, target_id
         FROM discord_claim_record WHERE group_id = ?1",
    )?;
    let rows = stmt.query_map(rusqlite::params![group_id], |r| {
        let id: String = r.get(0)?;
        let poster: String = r.get(1)?;
        let op: String = r.get(2)?;
        Ok(match op.as_str() {
            "claim" => Some(Stored::Claim {
                id,
                poster,
                discord_user_id: r.get(3)?,
                kid: r.get(4)?,
                iat: r.get(5)?,
            }),
            "unclaim" => Some(Stored::Unclaim { id, poster, target: r.get(6)? }),
            "revoke" => Some(Stored::Revoke { id, poster, target: r.get(6)? }),
            _ => None,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        if let Some(rec) = row? {
            out.push(rec);
        }
    }
    Ok(out)
}

/// One unrevoked claim, as the apps show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordClaim {
    /// The claim record's envelope id; unclaim and revoke name it.
    pub claim_id: String,
    pub discord_user_id: String,
    /// The Pollis member who claimed.
    pub user_id: String,
    /// Unix ms, as the relay signed it.
    pub claimed_at: i64,
    /// The claim that attributes this Discord id's messages: the earliest unrevoked one.
    /// A later claim of the same id is listed, unaccepted, so an admin can resolve it.
    pub accepted: bool,
}

/// Which claims stand: unrevoked ones whose key this environment accepts, the earliest
/// (by `iat`, then id) per Discord id accepted. `admins` are the group's current admins.
pub fn evaluate(records: &[Stored], admins: &HashSet<String>, prod: bool) -> Vec<DiscordClaim> {
    let mut posters: HashMap<&str, &str> = HashMap::new();
    for rec in records {
        if let Stored::Claim { id, poster, .. } = rec {
            posters.insert(id, poster);
        }
    }
    let mut revoked: HashSet<&str> = HashSet::new();
    for rec in records {
        match rec {
            Stored::Unclaim { poster, target, .. } if posters.get(target.as_str()) == Some(&poster.as_str()) => {
                revoked.insert(target);
            }
            Stored::Revoke { poster, target, .. } if admins.contains(poster) => {
                revoked.insert(target);
            }
            _ => {}
        }
    }
    let mut by_discord: BTreeMap<&str, Vec<(i64, &str, &str)>> = BTreeMap::new();
    for rec in records {
        if let Stored::Claim { id, poster, discord_user_id, kid, iat } = rec {
            if !revoked.contains(id.as_str()) && kid_allowed(kid, prod) {
                by_discord.entry(discord_user_id).or_default().push((*iat, id, poster));
            }
        }
    }
    let mut out = Vec::new();
    for (discord_user_id, mut claims) in by_discord {
        claims.sort();
        for (i, (iat, id, poster)) in claims.into_iter().enumerate() {
            out.push(DiscordClaim {
                claim_id: id.to_string(),
                discord_user_id: discord_user_id.to_string(),
                user_id: poster.to_string(),
                claimed_at: iat,
                accepted: i == 0,
            });
        }
    }
    out
}

// --- Commands --------------------------------------------------------------------------------

/// Where the relay sends the browser back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscordClaimReturn {
    /// A one-shot listener on 127.0.0.1 (desktop); finish with [`discord_claim_wait`].
    Loopback,
    /// `pollis://discord-claim` (mobile); finish with [`discord_claim_complete`].
    App,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordClaimStart {
    /// The blinded nonce: names this claim to [`discord_claim_wait`] / [`discord_claim_cancel`].
    pub nonce: String,
    /// The relay page to open in the browser.
    pub url: String,
}

type Returned = std::result::Result<String, String>;

struct Pending {
    group_id: String,
    conversation_id: String,
    user_id: String,
    r: [u8; 32],
    started: Instant,
    returned: Option<tokio::sync::oneshot::Receiver<Returned>>,
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn pending() -> std::sync::MutexGuard<'static, HashMap<String, Pending>> {
    PENDING.lock().unwrap_or_else(|p| p.into_inner())
}

/// The relay's page that starts Discord's step for nonce `n`.
fn start_url(state: &Arc<AppState>, n: &str, ret: &str) -> String {
    format!("{}/claim/start?n={n}&ret={ret}", crate::commands::discord_bridge::relay_base(state))
}

/// Start a claim of the caller's Discord messages in `group_id`; the record will be posted
/// to `conversation_id`, one of its channels.
pub async fn discord_claim_begin(
    state: &Arc<AppState>,
    group_id: String,
    conversation_id: String,
    redirect: DiscordClaimReturn,
) -> Result<DiscordClaimStart> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    let mut r = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut r);
    let n = claim_nonce(&group_id, &user_id, &r);
    let (ret, returned) = match redirect {
        DiscordClaimReturn::App => ("app".to_string(), None),
        DiscordClaimReturn::Loopback => {
            let (port, rx) = loopback::listen(PENDING_TTL).await?;
            (port.to_string(), Some(rx))
        }
    };
    {
        let mut map = pending();
        map.retain(|_, p| p.started.elapsed() < PENDING_TTL);
        map.insert(
            n.clone(),
            Pending { group_id, conversation_id, user_id, r, started: Instant::now(), returned },
        );
    }
    let url = start_url(state, &n, &ret);
    Ok(DiscordClaimStart { nonce: n, url })
}

/// Forget a started claim (the user went back without finishing).
pub async fn discord_claim_cancel(nonce: String) -> Result<()> {
    pending().remove(&nonce);
    Ok(())
}

fn returned_error(code: &str) -> Error {
    match code {
        "access_denied" | "cancelled" => Error::User(UserError::DiscordClaimCancelled),
        "rate_limited" | "busy" => Error::User(UserError::DiscordRelayUnreachable),
        _ => Error::User(UserError::DiscordClaimFailed),
    }
}

/// Desktop: wait for the browser to come back to the loopback listener, then post the claim.
pub async fn discord_claim_wait(state: &Arc<AppState>, nonce: String) -> Result<DiscordClaim> {
    let rx = {
        let mut map = pending();
        let entry = map.get_mut(&nonce).ok_or(Error::User(UserError::DiscordClaimFailed))?;
        entry.returned.take().ok_or(Error::User(UserError::DiscordClaimFailed))?
    };
    let returned = match tokio::time::timeout(PENDING_TTL, rx).await {
        Ok(Ok(returned)) => returned,
        // The listener gave up, or the wait ran out.
        _ => {
            pending().remove(&nonce);
            return Err(Error::User(UserError::DiscordClaimCancelled));
        }
    };
    match returned {
        Ok(token) => finish(state, Some(&nonce), &token).await,
        Err(code) => {
            pending().remove(&nonce);
            Err(returned_error(&code))
        }
    }
}

/// Mobile: the attestation (or error) from `pollis://discord-claim?attestation=…`.
pub async fn discord_claim_complete(
    state: &Arc<AppState>,
    attestation: Option<String>,
    error: Option<String>,
) -> Result<DiscordClaim> {
    if let Some(code) = error.filter(|e| !e.is_empty()) {
        return Err(returned_error(&code));
    }
    let token = attestation.ok_or(Error::User(UserError::DiscordClaimFailed))?;
    finish(state, None, &token).await
}

/// The group's admins and the claims standing in it.
async fn standing(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<(HashSet<String>, Vec<DiscordClaim>)> {
    let members =
        crate::commands::groups::get_group_members(group_id.to_string(), user_id.to_string(), state).await?;
    let admins: HashSet<String> =
        members.into_iter().filter(|m| m.role == "admin").map(|m| m.user_id).collect();
    let records = with_db(state, |conn| Ok(load(conn, group_id)?)).await?;
    let claims = evaluate(&records, &admins, state.config.ds_is_prod());
    Ok((admins, claims))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

async fn finish(state: &Arc<AppState>, nonce: Option<&str>, token: &str) -> Result<DiscordClaim> {
    let att = verify_attestation(token).ok_or(Error::User(UserError::DiscordClaimFailed))?;
    if nonce.is_some_and(|n| n != att.n) {
        return Err(Error::User(UserError::DiscordClaimFailed));
    }
    let entry = pending().remove(&att.n).ok_or(Error::User(UserError::DiscordClaimFailed))?;
    if !kid_allowed(&att.kid, state.config.ds_is_prod()) || (now_ms() - att.iat).abs() > FRESH_MS {
        return Err(Error::User(UserError::DiscordClaimFailed));
    }
    let (_, claims) = standing(state, &entry.group_id, &entry.user_id).await?;
    if let Some(current) = claims.iter().find(|c| c.discord_user_id == att.discord_user_id && c.accepted) {
        if current.user_id == entry.user_id {
            return Ok(current.clone());
        }
        return Err(Error::User(UserError::DiscordClaimTaken));
    }
    let record = WireRecord::Claim { v: 1, attestation: token.to_string(), r: B64.encode(entry.r) };
    let id = post(state, &entry.group_id, &entry.conversation_id, &entry.user_id, &record).await?;
    let (_, claims) = standing(state, &entry.group_id, &entry.user_id).await?;
    claims
        .into_iter()
        .find(|c| c.claim_id == id)
        .ok_or(Error::User(UserError::DiscordClaimFailed))
}

/// Post `record` to the group through `conversation_id`, keep it locally (this device's own
/// envelope is never ingested back), and wake the group.
async fn post(
    state: &Arc<AppState>,
    group_id: &str,
    conversation_id: &str,
    user_id: &str,
    record: &WireRecord,
) -> Result<String> {
    let bytes = record.bytes();
    let framed = crate::commands::messages::framing::pad_claim(&bytes);
    let (id, resolved) =
        crate::commands::messages::send_control_frame(state, conversation_id, user_id, &framed, "discord_claim").await?;
    if resolved.mls_group_id != group_id || !resolved.is_channel {
        crate::diag!("[discord_claim] {conversation_id} is not a channel of {group_id}");
        return Err(Error::User(UserError::ChannelGone));
    }
    with_db(state, |conn| {
        if let Some(stored) = check(&id, group_id, user_id, &bytes) {
            store(conn, group_id, &stored)?;
        }
        Ok(())
    })
    .await?;
    if let Err(e) =
        crate::commands::livekit::publish_new_message_to_room(state, group_id, Some(conversation_id), None).await
    {
        crate::diag!("[discord_claim] wake {group_id}: {e}");
    }
    Ok(id)
}

/// The claims standing in `group_id`: the apps attribute forwarded Discord messages by the
/// accepted ones and list the rest.
pub async fn discord_claims(state: &Arc<AppState>, group_id: String) -> Result<Vec<DiscordClaim>> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    Ok(standing(state, &group_id, &user_id).await?.1)
}

/// Withdraw claim `claim_id`: an unclaim when it is the caller's own, else an admin's revoke.
pub async fn discord_claim_withdraw(
    state: &Arc<AppState>,
    group_id: String,
    conversation_id: String,
    claim_id: String,
) -> Result<()> {
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    let (admins, claims) = standing(state, &group_id, &user_id).await?;
    let claim = claims
        .iter()
        .find(|c| c.claim_id == claim_id)
        .ok_or(Error::User(UserError::DiscordClaimFailed))?;
    let record = if claim.user_id == user_id {
        WireRecord::Unclaim { v: 1, claim_id }
    } else if admins.contains(&user_id) {
        WireRecord::Revoke { v: 1, claim_id }
    } else {
        return Err(Error::UserDetail(
            UserError::GroupAdminOnly,
            "only group admins can revoke someone else's Discord claim".into(),
        ));
    };
    post(state, &group_id, &conversation_id, &user_id, &record).await?;
    Ok(())
}

// --- Loopback return (desktop) ---------------------------------------------------------------

mod loopback {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::{Returned, RETURN_PATH};
    use crate::error::{Error, Result};

    const PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Pollis</title><style>:root{color-scheme:light dark}body{margin:0;font:16px/1.5 system-ui,sans-serif;background:Canvas;color:CanvasText}main{max-width:32rem;margin:15vh auto 0;padding:0 1rem}</style></head><body><main><h1>Back to Pollis</h1><p>You can close this tab and go back to Pollis.</p></main></body></html>";

    /// The query of a `GET /discord-claim?...` request line, if that is what it is.
    pub(super) fn parse_request(head: &str) -> Option<Returned> {
        let line = head.lines().next()?;
        let mut parts = line.split(' ');
        if parts.next()? != "GET" {
            return None;
        }
        let target = parts.next()?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if path != RETURN_PATH {
            return None;
        }
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
        let get = |k: &str| pairs.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        if let Some(att) = get("attestation").filter(|a| !a.is_empty()) {
            return Some(Ok(att));
        }
        Some(Err(get("error").unwrap_or_else(|| "failed".into())))
    }

    /// Listen on 127.0.0.1 (a free port) for the browser's one return, for at most `ttl`.
    pub(super) async fn listen(ttl: Duration) -> Result<(u16, tokio::sync::oneshot::Receiver<Returned>)> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| Error::Other(anyhow::anyhow!("claim listener: {e}")))?;
        let port = listener.local_addr().map_err(|e| Error::Other(anyhow::anyhow!("claim listener: {e}")))?.port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let serve = async {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        return None;
                    };
                    let mut buf = vec![0u8; 8192];
                    let mut len = 0;
                    // A request head arrives at once from a browser; bounded either way.
                    let read = tokio::time::timeout(Duration::from_secs(5), async {
                        while len < buf.len() {
                            match sock.read(&mut buf[len..]).await {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    len += n;
                                    if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                    })
                    .await;
                    let head = String::from_utf8_lossy(&buf[..len]).into_owned();
                    let parsed = if read.is_ok() { parse_request(&head) } else { None };
                    let (status, body) = if parsed.is_some() { ("200 OK", PAGE) } else { ("404 Not Found", "") };
                    let response = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(response.as_bytes()).await;
                    let _ = sock.shutdown().await;
                    if parsed.is_some() {
                        return parsed;
                    }
                }
            };
            if let Ok(Some(returned)) = tokio::time::timeout(ttl, serve).await {
                let _ = tx.send(returned);
            }
        });
        Ok((port, rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: &str = "01JGROUP";
    const ALICE: &str = "01JALICE";
    const BOB: &str = "01JBOB";

    fn claim_bytes(group: &str, user: &str, discord: &str, iat: i64) -> Vec<u8> {
        let r = [9u8; 32];
        let n = claim_nonce(group, user, &r);
        let att = test_key::attest(discord, &n, iat);
        WireRecord::Claim { v: 1, attestation: att, r: B64.encode(r) }.bytes()
    }

    #[test]
    fn the_built_in_keys_parse() {
        for k in CLAIM_KEYS {
            assert!(key_for(k.kid).is_some(), "{} is a valid Ed25519 public key", k.kid);
        }
    }

    #[test]
    fn a_claim_is_kept_only_when_it_verifies_and_binds_to_group_poster_and_r() {
        let good = claim_bytes(G, ALICE, "1001", 1_800_000_000_000);
        assert!(matches!(check("C1", G, ALICE, &good), Some(Stored::Claim { .. })));
        // Replayed by someone else, or into another group: `n` does not recompute.
        assert_eq!(check("C1", G, BOB, &good), None);
        assert_eq!(check("C1", "01JOTHER", ALICE, &good), None);
        // A tampered payload or signature fails.
        let WireRecord::Claim { attestation, r, .. } = serde_json::from_slice(&good).unwrap() else { panic!() };
        let (p, s) = attestation.split_once('.').unwrap();
        let mut payload: serde_json::Value = serde_json::from_slice(&B64.decode(p).unwrap()).unwrap();
        payload["discord_user_id"] = "1002".into();
        let forged = format!("{}.{s}", B64.encode(payload.to_string()));
        let bad = WireRecord::Claim { v: 1, attestation: forged, r: r.clone() }.bytes();
        assert_eq!(check("C1", G, ALICE, &bad), None);
        // An unknown key id is not trusted.
        payload["discord_user_id"] = "1001".into();
        payload["kid"] = "nobody".into();
        let unknown = format!("{}.{s}", B64.encode(payload.to_string()));
        assert_eq!(check("C1", G, ALICE, &WireRecord::Claim { v: 1, attestation: unknown, r }.bytes()), None);
        assert_eq!(check("C1", G, ALICE, b"not json"), None);
    }

    #[test]
    fn an_unverified_claim_cannot_be_stored() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        // The table refuses a claim without its verified fields, and a revoke with them.
        assert!(conn
            .execute(
                "INSERT INTO discord_claim_record (id, group_id, poster_id, op) VALUES ('a', 'g', 'p', 'claim')",
                [],
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO discord_claim_record (id, group_id, poster_id, op, discord_user_id, target_id)
                 VALUES ('b', 'g', 'p', 'revoke', '1', 'a')",
                [],
            )
            .is_err());
        record_received(&conn, "C0", G, BOB, &claim_bytes(G, ALICE, "1001", 1));
        record_received(&conn, "C1", G, ALICE, &claim_bytes(G, ALICE, "1001", 1));
        let stored = load(&conn, G).unwrap();
        assert_eq!(stored.len(), 1, "only the claim that verified");
    }

    fn claim(id: &str, poster: &str, discord: &str, iat: i64) -> Stored {
        Stored::Claim {
            id: id.into(),
            poster: poster.into(),
            discord_user_id: discord.into(),
            kid: test_key::KID.into(),
            iat,
        }
    }

    #[test]
    fn the_earliest_unrevoked_claim_wins() {
        let admins: HashSet<String> = [ALICE.to_string()].into();
        let later = claim("C2", ALICE, "1001", 200);
        let earlier = claim("C1", BOB, "1001", 100);
        let out = evaluate(&[later.clone(), earlier.clone()], &admins, true);
        let accepted: Vec<_> = out.iter().filter(|c| c.accepted).collect();
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].user_id, BOB);

        // Bob unclaims: Alice's later claim stands.
        let unclaim = Stored::Unclaim { id: "U1".into(), poster: BOB.into(), target: "C1".into() };
        let out = evaluate(&[later.clone(), earlier.clone(), unclaim], &admins, true);
        assert_eq!(out.len(), 1);
        assert!(out[0].accepted && out[0].user_id == ALICE);

        // Someone else's unclaim, or a non-admin's revoke, changes nothing.
        let foreign = Stored::Unclaim { id: "U2".into(), poster: ALICE.into(), target: "C1".into() };
        let not_admin = Stored::Revoke { id: "R1".into(), poster: BOB.into(), target: "C2".into() };
        let out = evaluate(&[later.clone(), earlier.clone(), foreign, not_admin], &admins, true);
        assert_eq!(out.len(), 2);

        // An admin's revoke removes it.
        let revoke = Stored::Revoke { id: "R2".into(), poster: ALICE.into(), target: "C1".into() };
        let out = evaluate(&[later, earlier, revoke], &admins, true);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].user_id, ALICE);
    }

    #[test]
    fn a_key_counts_only_in_its_environment() {
        assert!(kid_allowed("prod-1", true));
        assert!(!kid_allowed("dev-1", true));
        assert!(kid_allowed("dev-1", false));
        assert!(!kid_allowed("prod-1", false));
    }

    #[test]
    fn the_loopback_return_is_read_from_the_request_line() {
        assert_eq!(
            loopback::parse_request("GET /discord-claim?attestation=abc.def HTTP/1.1\r\nHost: x\r\n\r\n"),
            Some(Ok("abc.def".into()))
        );
        assert_eq!(
            loopback::parse_request("GET /discord-claim?error=access_denied HTTP/1.1\r\n\r\n"),
            Some(Err("access_denied".into()))
        );
        assert_eq!(loopback::parse_request("GET /favicon.ico HTTP/1.1\r\n\r\n"), None);
        assert_eq!(loopback::parse_request("POST /discord-claim?attestation=a HTTP/1.1\r\n\r\n"), None);
    }

    #[tokio::test]
    async fn the_loopback_listener_hands_back_one_return() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let (port, rx) = loopback::listen(Duration::from_secs(10)).await.unwrap();
        // A stray request first; the listener keeps waiting.
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /favicon.ico HTTP/1.1\r\n\r\n").await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 404"));
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /discord-claim?attestation=x.y HTTP/1.1\r\n\r\n").await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert!(String::from_utf8_lossy(&out).starts_with("HTTP/1.1 200"));
        assert_eq!(rx.await.unwrap(), Ok("x.y".to_string()));
    }

    /// Signed by the relay's own code (`pollis-discord-relay/worker-tests/claim.test.ts`, same
    /// vector) with the test key and a fixed clock: the two implementations agree.
    #[test]
    fn the_relays_attestation_verifies() {
        const VECTOR: &str = "eyJ2IjoxLCJraWQiOiJ0ZXN0LTEiLCJkaXNjb3JkX3VzZXJfaWQiOiIxMDAxIiwibiI6IkFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUEiLCJpYXQiOjE4MDAwMDAwMDAwMDB9.M5NCHRCIH8Hkmg5hWfcICmDQLPHbggAgF-LtmybIQ8WXCuD5eB8B0ObqnEbYw2bRhx4G1ef5UB-cHKkeM5sMDg";
        assert_eq!(
            verify_attestation(VECTOR),
            Some(Attestation {
                kid: "test-1".into(),
                discord_user_id: "1001".into(),
                n: "A".repeat(43),
                iat: 1_800_000_000_000,
            })
        );
    }

    #[test]
    fn the_nonce_is_pinned() {
        // The relay never computes it, but every client must agree on it.
        assert_eq!(claim_nonce("g", "u", &[0u8; 32]).len(), 43);
        assert_ne!(claim_nonce("g", "u", &[0u8; 32]), claim_nonce("gu", "", &[0u8; 32]));
    }
}
