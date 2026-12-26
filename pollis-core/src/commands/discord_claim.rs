//! Members claim the Discord messages forwarded for them (#2465; design: #1180, section 5).
//!
//! 1. [`discord_claim_begin`]: the device picks a secret `r` and computes the blinded nonce
//!    `n = H("pollis-claim-v1" ‖ group_id ‖ user_id ‖ r)` ([`claim_nonce`]). It opens the
//!    Discord relay's `/claim/start?n=…`, which runs Discord's OAuth with `identify` only.
//! 2. The relay reads the Discord user id, drops the user token, and answers with an
//!    attestation `{kid, discord_user_id, n, iat}` signed with its claim key (Ed25519). It
//!    never learns the Pollis account or group: it only sees `n`. It keeps the attestation
//!    for at most 15 minutes, for the device that started the claim to collect with the
//!    pickup secret derived from `r` ([`discord_claim_pickup`], #2545), so the sign-in works
//!    in any browser, the Discord app, or a copied link on another device.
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
use crate::commands::discord_move::with_db;
use crate::error::{Error, Result, UserError};
use crate::state::AppState;

/// How long a started claim waits for the browser to come back.
const PENDING_TTL: Duration = Duration::from_secs(15 * 60);
/// How far an attestation's `iat` may be from this device's clock when it completes a claim.
const FRESH_MS: i64 = pollis_api::discord_claim::FRESH_MS;

// The attestation, its keys and the nonce are shared with the DS, which checks the same proof
// when a claim admits someone to a moved group (#1180).
pub use pollis_api::discord_claim::{
    claim_nonce, kid_allowed, verify_attestation, Attestation, ClaimKey, GuildProof, ATTESTATION_DOMAIN, CLAIM_DOMAIN,
    CLAIM_KEYS,
};

/// A key whose private half is public: tests and the flows harness sign with its seed.
#[cfg(any(test, feature = "test-harness"))]
pub use pollis_api::discord_claim::test_key;

// --- Records ---------------------------------------------------------------------------------

/// A claim record as it travels in a `0xFB` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WireRecord {
    Claim { v: u8, attestation: String, r: String },
    Unclaim { v: u8, claim_id: String },
    Revoke { v: u8, claim_id: String },
    /// An admin attributes an imported author's messages to a member (#1180); `user_id: None`
    /// clears it. Counts only while its poster is an admin.
    Assign { v: u8, source: String, external_id: String, user_id: Option<String> },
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
    Assign { id: String, poster: String, source: String, external_id: String, user_id: Option<String> },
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
        WireRecord::Assign { v: 1, source, external_id, user_id }
            if pollis_app_manifest::origin::ORIGIN_SOURCES.contains(&source.as_str())
                && pollis_app_manifest::origin::is_source_id(
                    &source,
                    pollis_app_manifest::origin::IdKind::User,
                    &external_id,
                )
                && user_id.as_deref().is_none_or(valid_id) =>
        {
            Some(Stored::Assign { id, poster, source, external_id, user_id })
        }
        _ => None,
    }
}

/// The one writer of `discord_claim_record`: what [`check`] keeps.
fn store(conn: &rusqlite::Connection, group_id: &str, record: &Stored) -> rusqlite::Result<usize> {
    if let Stored::Assign { id, poster, source, external_id, user_id } = record {
        return conn.execute(
            "INSERT OR IGNORE INTO imported_author_assignment (id, group_id, poster_id, source, external_id, user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![id, group_id, poster, source, external_id, user_id],
        );
    }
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
        Stored::Assign { .. } => Ok(0),
    }
}

/// Ingest's hook: keep a received claim record envelope `id` in `group_id`, from MLS author
/// `poster`, if it checks out. Anything else is dropped; a claim only changes display.
pub(crate) fn record_received(conn: &rusqlite::Connection, id: &str, group_id: &str, poster: &str, bytes: &[u8]) {
    let Some(record) = check(id, group_id, poster, bytes) else {
        crate::diag!("[discord_claim] {group_id}: record {id} did not verify; dropped");
        return;
    };
    match store(conn, group_id, &record) {
        Ok(0) => {}
        Ok(_) => stored_new(conn, group_id, &record, bytes),
        Err(e) => crate::diag!("[discord_claim] {group_id}: record {id} not stored: {e}"),
    }
}

/// A record new on this device: the member it links owes their alias from Discord (#1180), and
/// a claim's guild proof brings the claimer's server profile, which that alias is made from
/// when nothing of theirs was imported. Best effort, as the alias is.
fn stored_new(conn: &rusqlite::Connection, group_id: &str, record: &Stored, bytes: &[u8]) {
    if let Stored::Claim { discord_user_id, iat, .. } = record {
        let profile = match serde_json::from_slice::<WireRecord>(bytes) {
            Ok(WireRecord::Claim { attestation, .. }) => {
                verify_attestation(&attestation).and_then(|a| a.guild).and_then(|g| g.profile)
            }
            _ => None,
        };
        if let Some(p) = profile {
            if let Err(e) =
                crate::commands::discord_move::profiles::note_claimed(conn, group_id, discord_user_id, &p, *iat)
            {
                crate::diag!("[discord_claim] {group_id}: claimer's profile not kept: {e}");
            }
        }
    }
    crate::commands::discord_move::alias::owe(conn, group_id, record);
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
    /// The group it was made in (#1180).
    #[serde(default)]
    pub group_id: String,
    /// Finishing this claim made the claimer a member of the group (a moved group's invite).
    #[serde(default)]
    pub joined: bool,
    /// The claim proved the claimer manages the moving Discord server, so they are an admin.
    #[serde(default)]
    pub admin: bool,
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
                group_id: String::new(),
                joined: false,
                admin: false,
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
    /// The relay's own result page (#2545), in any browser or the Discord app, on any device;
    /// the device that started the claim collects it with [`discord_claim_pickup`]. Both apps.
    Page,
    /// `pollis://discord-claim?attestation=…`; finish with [`discord_claim_complete`]. What
    /// mobile builds before #2545 used; the flows tests drive it with the test key.
    App,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordClaimStart {
    /// The blinded nonce: names this claim to [`discord_claim_pickup`] / [`discord_claim_cancel`].
    pub nonce: String,
    /// The relay page to open in the browser (or to copy into one).
    pub url: String,
}

struct Pending {
    group_id: String,
    /// Where the record goes; `None` = the group's first channel, found once a member.
    conversation_id: Option<String>,
    /// A moved group's invite token, for someone who is not a member yet (#1180).
    invite_token: Option<String>,
    user_id: String,
    r: [u8; 32],
    started: Instant,
}

/// What collects a claim's result from the relay (#2545): derived from `r` under its own
/// domain, so the relay never sees `r` and the start link carries only its hash.
pub const PICKUP_DOMAIN: &[u8] = b"pollis-claim-pickup-v1\0";

/// The pickup secret for `r`.
pub fn pickup_secret(r: &[u8; 32]) -> [u8; 32] {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(PICKUP_DOMAIN);
    h.update(r);
    h.finalize().into()
}

/// What the start link carries: the pickup secret's SHA-256, base64url.
pub fn pickup_hash(secret: &[u8; 32]) -> String {
    use sha2::Digest as _;
    B64.encode(sha2::Sha256::digest(secret))
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn pending() -> std::sync::MutexGuard<'static, HashMap<String, Pending>> {
    PENDING.lock().unwrap_or_else(|p| p.into_inner())
}

/// The relay's page that starts Discord's step for nonce `n`.
fn start_url(state: &Arc<AppState>, n: &str, ret: &str, guild: Option<&str>) -> String {
    let base = crate::commands::discord_move::relay_base(state);
    match guild {
        Some(g) => format!("{base}/claim/start?n={n}&ret={ret}&g={g}"),
        None => format!("{base}/claim/start?n={n}&ret={ret}"),
    }
}

/// The Discord server a claim in `group_id` proves membership of: the group's moving (or
/// moved) server, from the invite for a non-member, else from the group's move.
async fn claim_guild(state: &Arc<AppState>, group_id: &str, user_id: &str, invite_token: Option<&str>) -> Result<Option<String>> {
    if let Some(token) = invite_token {
        let preview = crate::commands::groups::preview_group_invite_link(token.to_string(), user_id.to_string(), state).await?;
        return match preview.discord {
            Some(d) if d.group_id == group_id => Ok(Some(d.guild_id)),
            _ => Err(Error::User(UserError::DiscordClaimFailed)),
        };
    }
    Ok(crate::commands::discord_move::discord_move_status(state, group_id.to_string())
        .await
        .ok()
        .and_then(|s| s.server_id))
}

/// Start a claim of the caller's Discord messages in `group_id`; the record will be posted
/// to `conversation_id` (the group's first channel when `None`). With `invite_token` (a moved
/// group's invite, for someone not a member yet) finishing the claim joins them.
pub async fn discord_claim_begin(
    state: &Arc<AppState>,
    group_id: String,
    conversation_id: Option<String>,
    invite_token: Option<String>,
    redirect: DiscordClaimReturn,
) -> Result<DiscordClaimStart> {
    crate::commands::discord_move::require_supported(state)?;
    let user_id = crate::commands::mls::ds_client::current_user_id(state).await?;
    let guild = claim_guild(state, &group_id, &user_id, invite_token.as_deref()).await?;
    let mut r = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut r);
    let n = claim_nonce(&group_id, &user_id, &r);
    let ret = match redirect {
        DiscordClaimReturn::App => "app".to_string(),
        DiscordClaimReturn::Page => format!("page-{}", pickup_hash(&pickup_secret(&r))),
    };
    {
        let mut map = pending();
        map.retain(|_, p| p.started.elapsed() < PENDING_TTL);
        map.insert(n.clone(), Pending { group_id, conversation_id, invite_token, user_id, r, started: Instant::now() });
    }
    let url = start_url(state, &n, &ret, guild.as_deref());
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

/// What the relay holds for a claim (`POST /claim/pickup`).
#[derive(Debug, Deserialize)]
struct PickedUp {
    #[serde(default)]
    attestation: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Collect a claim started with [`DiscordClaimReturn::Page`] (#2545) and post it. `None`:
/// Discord's step has not come back yet. The apps call it when the window or app comes back
/// to the front, and on the result page's `pollis://discord-claim?n=<nonce>` link.
///
/// Only this device can collect: the relay hands the result over for the pickup secret,
/// which only `r` derives, and then forgets it.
pub async fn discord_claim_pickup(state: &Arc<AppState>, nonce: String) -> Result<Option<DiscordClaim>> {
    let secret = {
        let map = pending();
        match map.get(&nonce) {
            Some(p) if p.started.elapsed() < PENDING_TTL => pickup_secret(&p.r),
            Some(_) => {
                drop(map);
                pending().remove(&nonce);
                return Err(Error::User(UserError::DiscordClaimCancelled));
            }
            None => return Err(Error::User(UserError::DiscordClaimFailed)),
        }
    };
    let (status, body) = crate::commands::discord_move::relay_post_raw(
        state,
        "/claim/pickup",
        serde_json::json!({ "n": nonce, "p": B64.encode(secret) }),
    )
    .await?;
    if status != 200 {
        return Err(Error::User(UserError::DiscordRelayUnreachable));
    }
    let picked: PickedUp = serde_json::from_value(body).map_err(|_| Error::User(UserError::DiscordRelayUnreachable))?;
    if let Some(token) = picked.attestation.filter(|a| !a.is_empty()) {
        return finish(state, Some(&nonce), &token).await.map(Some);
    }
    if let Some(code) = picked.error.filter(|e| !e.is_empty()) {
        pending().remove(&nonce);
        return Err(returned_error(&code));
    }
    Ok(None)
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
pub(crate) async fn standing(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<(HashSet<String>, Vec<DiscordClaim>)> {
    let members =
        crate::commands::groups::get_group_members(group_id.to_string(), user_id.to_string(), state).await?;
    let admins: HashSet<String> =
        members.into_iter().filter(|m| m.role == "admin").map(|m| m.user_id).collect();
    let records = with_db(state, |conn| Ok(load(conn, group_id)?)).await?;
    let mut claims = evaluate(&records, &admins, state.config.ds_is_prod());
    for c in &mut claims {
        c.group_id = group_id.to_string();
    }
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
    let proof = pollis_api::discord_claim::DiscordProof { attestation: token.to_string(), r: B64.encode(entry.r) };
    // A moved group's invite: the claim proves server membership, which admits them.
    let mut joined = false;
    let mut admin = false;
    if let Some(invite) = entry.invite_token.clone() {
        if att.guild.is_none() {
            return Err(Error::User(UserError::DiscordProofRequired));
        }
        let (redeemed, made_admin) =
            crate::commands::groups::redeem_with_proof(invite, entry.user_id.clone(), Some(proof.clone()), state).await?;
        if redeemed.group_id != entry.group_id {
            return Err(Error::User(UserError::DiscordClaimFailed));
        }
        joined = true;
        admin = made_admin;
    } else if att.guild.is_some() {
        // A member who manages the moving server becomes an admin, and (#2555) one who could
        // view a private channel on Discord joins its secret channel here. Every member joins
        // the tags of the roles they hold there, and later role changes on Discord follow (#294).
        let body = pollis_api::ingest::DiscordClaimRoleBody {
            group_id: entry.group_id.clone(),
            proof: proof.clone(),
            actor_id: Some(entry.user_id.clone()),
        };
        match crate::commands::mls::ds_post_json(state, &body).await {
            Ok(pollis_api::ingest::DiscordClaimRoleResponse::Ok { admin: a }) => admin = a,
            Err(e) => crate::diag!("[discord_claim] admin role for {}: {e}", entry.group_id),
        }
    }
    // The secret channels the DS just admitted them to (#2555): join each MLS group now.
    if let Some(g) = att.guild.as_ref().filter(|g| !g.channels.is_empty()) {
        join_secret_channels(state, &entry.group_id, &entry.user_id, &g.channels).await;
    }
    // #2581: and the ones its roles brought them into (a role given to a secret channel).
    if att.guild.is_some() {
        crate::commands::groups::join_unjoined_secret_channels(state, &entry.group_id, &entry.user_id).await;
    }
    let conversation_id = claim_channel(state, &entry.group_id, &entry.user_id, entry.conversation_id.as_deref()).await?;
    let (_, claims) = standing(state, &entry.group_id, &entry.user_id).await?;
    let found = |c: &DiscordClaim| DiscordClaim { group_id: entry.group_id.clone(), joined, admin, ..c.clone() };
    if let Some(current) = claims.iter().find(|c| c.discord_user_id == att.discord_user_id && c.accepted) {
        if current.user_id == entry.user_id {
            return Ok(found(current));
        }
        return Err(Error::User(UserError::DiscordClaimTaken));
    }
    let record = WireRecord::Claim { v: 1, attestation: token.to_string(), r: B64.encode(entry.r) };
    let id = post(state, &entry.group_id, &conversation_id, &entry.user_id, &record).await?;
    // Their alias from Discord (#1180), now if this device holds their imported messages.
    crate::commands::discord_move::alias::apply_owed(state, &entry.group_id, &entry.user_id).await;
    let (_, claims) = standing(state, &entry.group_id, &entry.user_id).await?;
    claims
        .iter()
        .find(|c| c.claim_id == id)
        .map(found)
        .ok_or(Error::User(UserError::DiscordClaimFailed))
}

/// Join the MLS group of each secret channel in `channels` the DS lists this account in (#2555),
/// by external commit (membership admits it), then read the group's imported history again
/// from the start: the records of a secret channel are served to its members only, so the ones
/// this device passed over before are owed to it now. Best effort; the sweep retries a join.
async fn join_secret_channels(state: &Arc<AppState>, group_id: &str, user_id: &str, channels: &[String]) {
    let mine = match crate::commands::ds_reads::conversations(state, user_id).await {
        Ok(c) => c.secret_channel_ids,
        Err(e) => {
            crate::diag!("[discord_claim] secret channels: listing failed: {e}");
            return;
        }
    };
    let mut joined = false;
    for channel in channels.iter().filter(|c| mine.contains(c)) {
        joined = true;
        if let Err(e) =
            Box::pin(crate::commands::messages::catch_up_mls_group_interleaved(state, channel, user_id)).await
        {
            crate::diag!("[discord_claim] join secret channel: {e}");
        }
    }
    if !joined {
        return;
    }
    if let Err(e) = crate::commands::discord_move::ingest::reread_from_start(state, group_id).await {
        crate::diag!("[discord_claim] imported history re-read: {e}");
    }
    if let Err(e) = crate::commands::discord_move::ingest::pull(state, group_id, user_id).await {
        crate::diag!("[discord_claim] imported history pull: {e}");
    }
    if let Err(e) = crate::commands::livekit::publish_membership_changed_to_room(state, group_id).await {
        crate::diag!("[discord_claim] wake {group_id}: {e}");
    }
}

/// The group's first public text channel, where a claim record goes when none was named. Never
/// a secret one (#2555): a claim is for the whole group, through the group's own MLS group.
pub(crate) async fn first_channel(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<String> {
    claim_channel(state, group_id, user_id, None).await
}

/// Where a claim record goes: `preferred` when it is a public text channel of the group (the
/// one the claim was started from), else the group's first public text channel. A secret
/// channel is never used (#2555): the record must reach the whole group.
async fn claim_channel(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    preferred: Option<&str>,
) -> Result<String> {
    let channels: Vec<crate::commands::groups::Channel> =
        crate::commands::groups::list_user_groups_with_channels(user_id.to_string(), state)
            .await?
            .into_iter()
            .find(|g| g.id == group_id)
            .map(|g| g.channels)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.visibility == pollis_api::directory::CHANNEL_PUBLIC)
            .collect();
    if let Some(p) = preferred.filter(|p| channels.iter().any(|c| c.id == *p)) {
        return Ok(p.to_string());
    }
    channels.into_iter().next().map(|c| c.id).ok_or(Error::User(UserError::ChannelGone))
}

/// Post `record` to the group through `conversation_id`, keep it locally (this device's own
/// envelope is never ingested back), and wake the group.
pub(crate) async fn post(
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
            if store(conn, group_id, &stored)? > 0 {
                stored_new(conn, group_id, &stored, &bytes);
            }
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
    // Through a public channel of the group, whichever one the page was opened from (#2555).
    let conversation_id = claim_channel(state, &group_id, &user_id, Some(&conversation_id)).await?;
    post(state, &group_id, &conversation_id, &user_id, &record).await?;
    Ok(())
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
                guild: None,
            })
        );
    }

    #[test]
    fn the_pickup_secret_is_bound_to_r_and_never_is_r() {
        let r = [7u8; 32];
        let p = pickup_secret(&r);
        assert_ne!(p, r);
        assert_ne!(pickup_secret(&[8u8; 32]), p);
        // The start link carries a hash, never the secret itself: 43 base64url characters.
        let h = pickup_hash(&p);
        assert_eq!(h.len(), 43);
        assert_ne!(h, B64.encode(p));
        // Pinned with the relay (`worker-tests/claim.test.ts`): it checks SHA-256(p) == h.
        assert_eq!(pickup_hash(&[0u8; 32]), "Zmh6rfhivXdsj8GLjp-OIAiXFIVu4jOzkCpZHQ1fKSU");
    }

    #[test]
    fn the_nonce_is_pinned() {
        // The relay never computes it, but every client must agree on it.
        assert_eq!(claim_nonce("g", "u", &[0u8; 32]).len(), 43);
        assert_ne!(claim_nonce("g", "u", &[0u8; 32]), claim_nonce("gu", "", &[0u8; 32]));
    }
}
