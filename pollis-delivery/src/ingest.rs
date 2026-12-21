//! Moving a group from Discord (#1180, `docs/discord-move.md`).
//!
//! - The group's **ingest key ring** (`ingest_keystate`): wrapped like the attachment ring, with
//!   the public half of its newest entry in clear, which is all the relay ever reads.
//! - The **move** (`discord_move`): one per group, one group per Discord server (`guild_id` is
//!   UNIQUE), with the relay's writer secret hash while it can still write.
//! - The **records** (`ingest_record`): sealed to the group's ingest key; the DS opens none.
//!
//! The relay authenticates with the move's writer secret, which it registered with a ticket an
//! admin got here. Every relay write refuses a record sealed to anything but the newest key.

use axum::{
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use hmac::{Hmac, Mac};
use libsql::Connection;
use sha2::{Digest, Sha256};

use crate::error::{AppError, AuthRejection, Refusal};
use crate::reads::authed_user;
use crate::util::{b64, b64_decode};
use crate::writes::{bad_request, gate_and_parse, ok_response, resolve_actor, RawRequest};
use crate::AppState;

pub use pollis_api::ingest::*;

/// How long a move ticket is good for.
pub const TICKET_TTL_MS: i64 = 10 * 60 * 1000;
/// What a ticket's MAC covers first.
pub const TICKET_DOMAIN: &str = "pollis-move-ticket-v1";
/// The lease holder a move's attachment claims are taken as.
fn lease_holder(group_id: &str) -> String {
    format!("ingest:{group_id}")
}

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const MAX_KEY_VERSION: i64 = 65_536;

/// The DS's Discord move settings.
#[derive(Clone, Default)]
pub struct MoveConfig {
    /// The ticket key the DS and the relay share (`POLLIS_DS_DISCORD_MOVE_KEY`, base64 of 32
    /// bytes). `None`: tickets are refused with 503, so no move can start.
    pub ticket_key: Option<[u8; 32]>,
    /// Which claim keys count (`POLLIS_DS_DISCORD_CLAIMS`: `prod`, the default, or `dev`).
    pub prod_claims: bool,
}

impl MoveConfig {
    pub fn from_env() -> MoveConfig {
        let ticket_key = std::env::var("POLLIS_DS_DISCORD_MOVE_KEY")
            .ok()
            .and_then(|v| b64_decode(v.trim()).ok())
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
        let prod_claims = !matches!(
            std::env::var("POLLIS_DS_DISCORD_CLAIMS").ok().as_deref().map(str::trim),
            Some("dev")
        );
        tracing::info!(
            "pollis-delivery Discord moves: {} (claims: {})",
            if ticket_key.is_some() { "enabled" } else { "DISABLED (POLLIS_DS_DISCORD_MOVE_KEY unset)" },
            if prod_claims { "prod keys" } else { "dev keys" }
        );
        MoveConfig { ticket_key, prod_claims }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// A 409 whose `code` the relay acts on; `_why` documents the call site.
fn conflict(code: &'static str, _why: &str) -> Response {
    Refusal::MoveConflict(code).into_response()
}

fn not_configured() -> Response {
    Refusal::UnavailableBecause(NOT_CONFIGURED.to_string()).into_response()
}

// --- Tickets -------------------------------------------------------------------------------

fn ticket_mac(key: &[u8; 32], group_id: &str, user_id: &str, exp: i64) -> String {
    ticket_mac_over(key, &format!("{TICKET_DOMAIN}\0{group_id}\0{user_id}\0{exp}"))
}

fn ticket_mac_over(key: &[u8; 32], message: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(message.as_bytes());
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// A ticket for `user_id` acting on `group_id`, good until `exp` (unix ms).
pub fn mint_ticket(key: &[u8; 32], group_id: &str, user_id: &str, exp: i64) -> String {
    format!("{group_id}.{user_id}.{exp}.{}", ticket_mac(key, group_id, user_id, exp))
}

/// A `key` ticket (#1180): any member may report an ingest key rotation to the relay with one.
/// `<group>.<user>.<exp>.key.<mac>`, the MAC also covering `key`, so it is never an admin's.
pub fn mint_key_ticket(key: &[u8; 32], group_id: &str, user_id: &str, exp: i64) -> String {
    let mac = ticket_mac_over(key, &format!("{TICKET_DOMAIN}\0{group_id}\0{user_id}\0{exp}\0key"));
    format!("{group_id}.{user_id}.{exp}.key.{mac}")
}

/// The user an admin ticket names, when its MAC verifies, it is for `group_id` and it has not
/// expired. A `key` ticket is never an admin's.
pub fn check_ticket(key: &[u8; 32], ticket: &str, group_id: &str, now: i64) -> Option<String> {
    let mut parts = ticket.split('.');
    let (g, u, exp, mac) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || g != group_id || u.is_empty() {
        return None;
    }
    let exp: i64 = exp.parse().ok()?;
    if exp < now || exp > now + TICKET_TTL_MS {
        return None;
    }
    let want = ticket_mac(key, g, u, exp);
    if !bool::from(subtle::ConstantTimeEq::ct_eq(want.as_bytes(), mac.as_bytes())) {
        return None;
    }
    Some(u.to_string())
}

// --- The ingest key ring -------------------------------------------------------------------

#[derive(Debug)]
pub enum KeystateOutcome {
    Ok { updated: bool },
    Forbidden,
    Invalid(&'static str),
    AheadOfHead { head_generation: i64, head_epoch: i64 },
}

pub async fn upsert_keystate(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<UpsertIngestKeystateBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let log_conn = state.log_db.conn().await?;
    Ok(match apply_upsert_keystate(&conn, &log_conn, authed.as_deref(), &parsed).await? {
        KeystateOutcome::Ok { updated } => {
            ok_response::<UpsertIngestKeystateBody>(IngestKeystateUpserted::Ok { updated })
        }
        KeystateOutcome::Forbidden => AuthRejection::Forbidden.into_response(),
        KeystateOutcome::Invalid(why) => bad_request(why),
        KeystateOutcome::AheadOfHead { head_generation, head_epoch } => {
            crate::writes::epoch_behind_response(head_generation, head_epoch)
        }
    })
}

/// One ingest keystate write (#1180). Mint and rotate are admins' only: they append one entry,
/// with its first wrap, and register its public halves with the group's head read from the
/// DS's own log; a rotation changes both halves and is held to [`ROTATIONS_PER_HOUR`] at one
/// head. A re-wrap, by any member, only adds wraps. The role check and the writes share one
/// transaction.
pub async fn apply_upsert_keystate(
    conn: &Connection,
    log_conn: &Connection,
    authed: Option<&str>,
    body: &UpsertIngestKeystateBody,
) -> anyhow::Result<KeystateOutcome> {
    let Ok(actor) = resolve_actor(authed, body.actor_id.as_deref()) else {
        return Ok(KeystateOutcome::Forbidden);
    };
    if body.key_version < 1 || body.key_version > MAX_KEY_VERSION {
        return Ok(KeystateOutcome::Invalid("key_version out of range"));
    }
    if body.op == IngestKeystateOp::Mint && body.key_version != 1 {
        return Ok(KeystateOutcome::Invalid("a mint is a ring of one key"));
    }
    match crate::writes::refuse_above_head(log_conn, &body.group_id, body.generation, body.epoch).await? {
        Some(crate::writes::HeadBoundedOutcome::Invalid(why)) => return Ok(KeystateOutcome::Invalid(why)),
        Some(crate::writes::HeadBoundedOutcome::AheadOfHead { head_generation, head_epoch }) => {
            return Ok(KeystateOutcome::AheadOfHead { head_generation, head_epoch });
        }
        Some(crate::writes::HeadBoundedOutcome::Ok { .. }) | None => {}
    }
    if body.op == IngestKeystateOp::Rewrap {
        return apply_rewrap(conn, &actor, body).await;
    }
    let decoded = (b64_decode(&body.wrapped_keyring), b64_decode(&body.nonce), b64_decode(&body.public_key));
    let (Ok(wrapped), Ok(nonce), Ok(public_key)) = decoded else {
        return Ok(KeystateOutcome::Invalid("wrapped_keyring, nonce and public_key are base64"));
    };
    if wrapped.len() != INGEST_RING_ENTRY_LEN + TAG_LEN {
        return Ok(KeystateOutcome::Invalid("wrapped_keyring is one wrapped entry"));
    }
    if nonce.len() != NONCE_LEN {
        return Ok(KeystateOutcome::Invalid("nonce must be 12 bytes"));
    }
    if public_key.len() != INGEST_PUBLIC_KEY_LEN {
        return Ok(KeystateOutcome::Invalid("public_key has the wrong length"));
    }
    let signing_public = match body.signing_public.as_deref().map(b64_decode) {
        Some(Ok(s)) if s.len() == 32 => s,
        _ => return Ok(KeystateOutcome::Invalid("a new key carries its 32-byte signing_public")),
    };
    let tx = crate::db::write_tx(conn).await?;
    // The role and the head, read with the write.
    if crate::groups::group_role(&tx, &body.group_id, &actor).await?.as_deref() != Some("admin") {
        return Ok(KeystateOutcome::Forbidden);
    }
    let (head_generation, head_epoch) = crate::commit::head(log_conn, &body.group_id).await?;
    let now = now_ms();
    if body.op == IngestKeystateOp::Rotate {
        let mut rows = tx
            .query(
                "SELECT k.key_version, e.public_key, e.signing_public, e.head_generation, e.head_epoch, \
                        (SELECT COUNT(*) FROM ingest_entry WHERE group_id = ?1 AND created_at_ms > ?2) \
                 FROM ingest_keystate k JOIN ingest_entry e ON e.group_id = k.group_id AND e.key_id = k.key_version \
                 WHERE k.group_id = ?1",
                libsql::params![body.group_id.clone(), now - 60 * 60 * 1000],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(KeystateOutcome::Ok { updated: false });
        };
        let (newest, prev_pk, prev_sp, recent): (i64, Vec<u8>, Vec<u8>, i64) = (row.get(0)?, row.get(1)?, row.get(2)?, row.get(5)?);
        drop(rows);
        if body.key_version != newest + 1 || prev_pk == public_key || prev_sp == signing_public {
            return Ok(KeystateOutcome::Ok { updated: false });
        }
        // Every rotation counts, removals' too: an admin device folds the removals owed since
        // the last rotation into the next one, so the ring grows with rotations, not removals.
        if recent >= ROTATIONS_PER_HOUR {
            return Ok(KeystateOutcome::Invalid("too many rotations of this group's ingest key this hour"));
        }
    }
    let affected = match body.op {
        IngestKeystateOp::Mint => {
            tx.execute(
                "INSERT INTO ingest_keystate \
                     (group_id, wrapped_keyring, nonce, key_version, generation, epoch, public_key, updated_by_device_id) \
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7) ON CONFLICT(group_id) DO NOTHING",
                libsql::params![
                    body.group_id.clone(),
                    wrapped.clone(),
                    nonce.clone(),
                    body.generation,
                    body.epoch,
                    public_key.clone(),
                    body.device_id.clone()
                ],
            )
            .await?
        }
        _ => {
            tx.execute(
                "UPDATE ingest_keystate SET wrapped_keyring = ?2, nonce = ?3, key_version = ?4, generation = ?5, \
                     epoch = ?6, public_key = ?7, updated_by_device_id = ?8, updated_at = datetime('now') \
                 WHERE group_id = ?1 AND key_version = ?4 - 1",
                libsql::params![
                    body.group_id.clone(),
                    wrapped.clone(),
                    nonce.clone(),
                    body.key_version,
                    body.generation,
                    body.epoch,
                    public_key.clone(),
                    body.device_id.clone()
                ],
            )
            .await?
        }
    };
    if affected == 0 {
        return Ok(KeystateOutcome::Ok { updated: false });
    }
    tx.execute(
        "INSERT INTO ingest_entry (group_id, key_id, public_key, signing_public, head_generation, head_epoch, created_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        libsql::params![body.group_id.clone(), body.key_version, public_key, signing_public, head_generation, head_epoch, now],
    )
    .await?;
    add_wrap(&tx, &body.group_id, body.key_version, (body.generation, body.epoch), &wrapped, &nonce, &actor, now).await?;
    tx.commit().await?;
    Ok(KeystateOutcome::Ok { updated: true })
}

/// Add one wrap of an entry, beside any there; then keep the entry's newest
/// [`WRAPS_PER_ENTRY`] epochs. `true`: a new wrap.
#[allow(clippy::too_many_arguments)]
async fn add_wrap(
    conn: &Connection,
    group_id: &str,
    key_id: i64,
    at: (i64, i64),
    wrapped: &[u8],
    nonce: &[u8],
    posted_by: &str,
    now: i64,
) -> anyhow::Result<bool> {
    let added = conn
        .execute(
            "INSERT OR IGNORE INTO ingest_wrap \
                 (group_id, key_id, generation, epoch, wrap_sha256, wrapped, nonce, posted_by, created_at_ms) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9 \
             WHERE EXISTS (SELECT 1 FROM ingest_entry WHERE group_id = ?1 AND key_id = ?2)",
            libsql::params![
                group_id.to_string(),
                key_id,
                at.0,
                at.1,
                hex::encode(Sha256::digest(wrapped)),
                wrapped.to_vec(),
                nonce.to_vec(),
                posted_by.to_string(),
                now
            ],
        )
        .await?;
    if added == 0 {
        return Ok(false);
    }
    conn.execute(
        "DELETE FROM ingest_wrap WHERE group_id = ?1 AND key_id = ?2 AND (generation, epoch) NOT IN \
             (SELECT DISTINCT generation, epoch FROM ingest_wrap WHERE group_id = ?1 AND key_id = ?2 \
              ORDER BY generation DESC, epoch DESC LIMIT ?3)",
        libsql::params![group_id.to_string(), key_id, WRAPS_PER_ENTRY],
    )
    .await?;
    Ok(added > 0)
}

/// Add wraps of existing entries at `(generation, epoch)`, by any member. Nothing is replaced
/// and nothing registered, so a wrap nobody can open spoils nothing: members try every wrap.
async fn apply_rewrap(conn: &Connection, actor: &str, body: &UpsertIngestKeystateBody) -> anyhow::Result<KeystateOutcome> {
    if body.entries.is_empty() || body.entries.len() > WRAP_ENTRIES_PER_POST {
        return Ok(KeystateOutcome::Invalid("a re-wrap names between 1 and 64 entries"));
    }
    let mut decoded = Vec::with_capacity(body.entries.len());
    for e in &body.entries {
        let (Ok(w), Ok(n)) = (b64_decode(&e.wrapped), b64_decode(&e.nonce)) else {
            return Ok(KeystateOutcome::Invalid("entries are base64"));
        };
        if w.len() != INGEST_RING_ENTRY_LEN + TAG_LEN || n.len() != NONCE_LEN || e.key_id < 1 {
            return Ok(KeystateOutcome::Invalid("an entry is one wrapped entry and its 12-byte nonce"));
        }
        decoded.push((e.key_id, w, n));
    }
    let tx = crate::db::write_tx(conn).await?;
    if !crate::groups::is_member(&tx, &body.group_id, actor).await? {
        return Ok(KeystateOutcome::Forbidden);
    }
    let now = now_ms();
    // The member's budget counts requests, not entries.
    tx.execute(
        "DELETE FROM ingest_wrap_post WHERE group_id = ?1 AND at_ms <= ?2",
        libsql::params![body.group_id.clone(), now - 60 * 60 * 1000],
    )
    .await?;
    let mut rows = tx
        .query(
            "SELECT COUNT(*) FROM ingest_wrap_post WHERE group_id = ?1 AND posted_by = ?2",
            libsql::params![body.group_id.clone(), actor.to_string()],
        )
        .await?;
    let recent: i64 = rows.next().await?.map(|r| r.get(0)).transpose()?.unwrap_or(0);
    drop(rows);
    if recent >= WRAP_POSTS_PER_MEMBER_PER_HOUR {
        return Ok(KeystateOutcome::Invalid("too many re-wraps of this group's ingest key this hour"));
    }
    tx.execute(
        "INSERT INTO ingest_wrap_post (group_id, posted_by, at_ms) VALUES (?1, ?2, ?3)",
        libsql::params![body.group_id.clone(), actor.to_string(), now],
    )
    .await?;
    let mut updated = false;
    for (key_id, w, n) in decoded {
        updated |= add_wrap(&tx, &body.group_id, key_id, (body.generation, body.epoch), &w, &n, actor, now).await?;
    }
    tx.commit().await?;
    Ok(KeystateOutcome::Ok { updated })
}

pub async fn read_keystate(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let Ok(parsed) = serde_json::from_slice::<IngestKeystateBody>(&req.body) else {
        return Ok(bad_request("invalid body"));
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    if !crate::groups::is_member(&conn, &parsed.group_id, &who).await? {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    let Some((key_version, public_key)) = newest_key(&conn, &parsed.group_id).await? else {
        return Ok(ok_response::<IngestKeystateBody>(IngestKeystateResponse { keystate: None }));
    };
    let after = parsed.after_key_id.unwrap_or(0).max(0);
    let from = parsed.from.unwrap_or((0, 0));
    // One page above `after`, then the newest, which every read carries.
    let mut entries = Vec::new();
    for (sql, a, b) in [
        ("SELECT key_id, public_key, signing_public, head_generation, head_epoch, created_at_ms \
          FROM ingest_entry WHERE group_id = ?1 AND key_id > ?2 ORDER BY key_id LIMIT ?3", after, INGEST_ENTRIES_PER_PAGE + 1),
        ("SELECT key_id, public_key, signing_public, head_generation, head_epoch, created_at_ms \
          FROM ingest_entry WHERE group_id = ?1 AND key_id = ?2 AND ?3 > 0", key_version, 1),
    ] {
        let mut rows = conn.query(sql, libsql::params![parsed.group_id.clone(), a, b]).await?;
        while let Some(row) = rows.next().await? {
            let key_id: i64 = row.get(0)?;
            if entries.iter().any(|e: &StoredIngestEntry| e.key_id == key_id) {
                continue;
            }
            entries.push(StoredIngestEntry {
                key_id,
                public_key: b64(&row.get::<Vec<u8>>(1)?),
                signing_public: b64(&row.get::<Vec<u8>>(2)?),
                head_generation: row.get(3)?,
                head_epoch: row.get(4)?,
                created_at_ms: row.get(5)?,
                wraps: Vec::new(),
                wraps_before: 0,
            });
        }
    }
    let mut next_after = None;
    let paged = entries.iter().filter(|e| e.key_id != key_version).count() as i64;
    if paged > INGEST_ENTRIES_PER_PAGE {
        // Drop the one past the page (the newest, last, stays).
        let cut = entries.iter().filter(|e| e.key_id != key_version).nth(INGEST_ENTRIES_PER_PAGE as usize).map(|e| e.key_id);
        entries.retain(|e| Some(e.key_id) != cut);
        next_after = entries.iter().filter(|e| e.key_id != key_version).map(|e| e.key_id).max();
    }
    let (lo, hi) = (entries.first().map(|e| e.key_id).unwrap_or(0), entries.last().map(|e| e.key_id).unwrap_or(0));
    let mut rows = conn
        .query(
            "SELECT key_id, generation, epoch, wrapped, nonce FROM ingest_wrap \
             WHERE group_id = ?1 AND key_id BETWEEN ?2 AND ?3 \
               AND (generation > ?4 OR (generation = ?4 AND epoch >= ?5)) \
             ORDER BY key_id, generation DESC, epoch DESC",
            libsql::params![parsed.group_id.clone(), lo, hi, from.0, from.1],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let key_id: i64 = row.get(0)?;
        if let Some(e) = entries.iter_mut().find(|e| e.key_id == key_id) {
            e.wraps.push(StoredIngestWrap {
                generation: row.get(1)?,
                epoch: row.get(2)?,
                wrapped: b64(&row.get::<Vec<u8>>(3)?),
                nonce: b64(&row.get::<Vec<u8>>(4)?),
            });
        }
    }
    drop(rows);
    let mut rows = conn
        .query(
            "SELECT key_id, COUNT(*) FROM ingest_wrap \
             WHERE group_id = ?1 AND key_id BETWEEN ?2 AND ?3 \
               AND (generation < ?4 OR (generation = ?4 AND epoch < ?5)) GROUP BY key_id",
            libsql::params![parsed.group_id.clone(), lo, hi, from.0, from.1],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let key_id: i64 = row.get(0)?;
        if let Some(e) = entries.iter_mut().find(|e| e.key_id == key_id) {
            e.wraps_before = row.get(1)?;
        }
    }
    let keystate = Some(StoredIngestKeystate { key_version, public_key: Some(b64(&public_key)), entries, next_after });
    Ok(ok_response::<IngestKeystateBody>(IngestKeystateResponse { keystate }))
}

/// The newest ingest key of `group_id`: `(key_id, public key)`.
pub async fn newest_key(conn: &Connection, group_id: &str) -> anyhow::Result<Option<(i64, Vec<u8>)>> {
    let mut rows = conn
        .query(
            "SELECT key_version, public_key FROM ingest_keystate WHERE group_id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some((row.get(0)?, row.get(1)?)),
        None => None,
    })
}

// --- The move ------------------------------------------------------------------------------

pub async fn ticket(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<MoveTicketBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let Ok(actor) = resolve_actor(authed.as_deref(), parsed.actor_id.as_deref()) else {
        return Ok(AuthRejection::Forbidden.into_response());
    };
    let conn = state.db.conn().await?;
    let purpose = parsed.purpose.unwrap_or(TicketPurpose::Admin);
    let allowed = match purpose {
        TicketPurpose::Admin => crate::groups::is_admin(&conn, &parsed.group_id, &actor).await?,
        // A key report changes what the relay seals to: admins only, like the key itself.
        TicketPurpose::Key => crate::groups::is_admin(&conn, &parsed.group_id, &actor).await?,
    };
    if !allowed {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    let Some(key) = state.discord_move.ticket_key.as_ref() else {
        return Ok(not_configured());
    };
    let exp = now_ms() + TICKET_TTL_MS;
    let ticket = match purpose {
        TicketPurpose::Admin => mint_ticket(key, &parsed.group_id, &actor, exp),
        TicketPurpose::Key => mint_key_ticket(key, &parsed.group_id, &actor, exp),
    };
    Ok(ok_response::<MoveTicketBody>(MoveTicketResponse::Ok { ticket }))
}

/// A group's move as stored, if it has one.
pub async fn read_move(conn: &Connection, group_id: &str) -> anyhow::Result<Option<MoveStatusWire>> {
    let mut rows = conn
        .query(
            "SELECT state, guild_id, server_name, channels_done, channels_total, messages_done, \
                    messages_total, files_done, files_total, eta_seconds, invite_pinned, \
                    lock_channels, invite_link_id, link_error \
             FROM discord_move WHERE group_id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let state: String = row.get(0)?;
    Ok(Some(MoveStatusWire {
        state: MoveState::parse(&state).unwrap_or(MoveState::Linking),
        guild_id: row.get(1)?,
        server_name: row.get(2)?,
        channels_done: row.get(3)?,
        channels_total: row.get(4)?,
        messages_done: row.get(5)?,
        messages_total: row.get(6)?,
        files_done: row.get(7)?,
        files_total: row.get(8)?,
        eta_seconds: row.get(9)?,
        invite_pinned: row.get::<i64>(10)? != 0,
        lock_channels: row.get::<Option<i64>>(11)?.map(|v| v != 0),
        invite_link_id: row.get(12)?,
        link_error: row.get::<Option<String>>(13)?.as_deref().and_then(LinkError::parse),
    }))
}

pub async fn status(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let Ok(parsed) = serde_json::from_slice::<MoveStatusBody>(&req.body) else {
        return Ok(bad_request("invalid body"));
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    if !crate::groups::is_member(&conn, &parsed.group_id, &who).await? {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    let status = read_move(&conn, &parsed.group_id).await?;
    Ok(ok_response::<MoveStatusBody>(MoveStatusResponse { status }))
}

/// Wake the group's room: its members re-read the move's status.
async fn wake_status(state: &AppState, group_id: &str) {
    let payload = serde_json::json!({ "type": "discord_move_status", "group_id": group_id });
    if state.broker.livekit_ready().is_some() {
        let _ = crate::broker::room_send_data(state, group_id, &payload).await;
    }
}

/// Wake the room of `conversation_id`'s MLS group for new records there: the group's, or a
/// secret channel's own (#2555), so the group's other members never learn of it.
async fn wake_records(state: &AppState, group_id: &str, conversation_id: &str) {
    let payload = serde_json::json!({
        "type": "new_message",
        "channel_id": conversation_id,
        "conversation_id": conversation_id,
    });
    if state.broker.livekit_ready().is_none() {
        return;
    }
    let secret = match state.db.conn().await {
        Ok(conn) => crate::directory::is_secret_channel(&conn, conversation_id).await.unwrap_or(true),
        Err(_) => true,
    };
    let room = if secret { conversation_id } else { group_id };
    let _ = crate::broker::room_send_data(state, room, &payload).await;
}

pub async fn undo(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<MoveUndoBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = apply_undo(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, UndoOutcome::Undone { .. }) {
        if let UndoOutcome::Undone { released } = &outcome {
            if state.broker.r2_ready().is_some() {
                for hash in released {
                    if let Err(e) = crate::messages::reclaim_released_attachment(&conn, &state.broker, hash).await {
                        tracing::warn!("ingest undo: attachment reclaim failed: {e}");
                    }
                }
            }
        }
        wake_status(&state, &parsed.group_id).await;
        wake_records(&state, &parsed.group_id, &parsed.group_id).await;
    }
    Ok(match outcome {
        UndoOutcome::Undone { .. } => ok_response::<MoveUndoBody>(pollis_api::StatusOk::Ok),
        UndoOutcome::Forbidden => AuthRejection::Forbidden.into_response(),
        UndoOutcome::Finished => conflict("finished", "a finished move cannot be undone"),
    })
}

#[derive(Debug)]
pub enum UndoOutcome {
    /// Everything imported is gone; `released` are the files no reference holds any more.
    Undone { released: Vec<String> },
    Forbidden,
    Finished,
}

/// Undo: every record and reference goes, then the move row (which frees the server), the
/// gated invite link is revoked, and the reset counter moves on. One transaction.
pub async fn apply_undo(conn: &Connection, authed: Option<&str>, body: &MoveUndoBody) -> anyhow::Result<UndoOutcome> {
    let Ok(actor) = resolve_actor(authed, body.actor_id.as_deref()) else {
        return Ok(UndoOutcome::Forbidden);
    };
    if !crate::groups::is_admin(conn, &body.group_id, &actor).await? {
        return Ok(UndoOutcome::Forbidden);
    }
    let current = read_move(conn, &body.group_id).await?;
    if current.as_ref().is_some_and(|m| m.state == MoveState::Finished) {
        return Ok(UndoOutcome::Finished);
    }
    let gid = || libsql::params![body.group_id.clone()];
    let tx = crate::db::write_tx(conn).await?;
    let released = crate::util::query_strings(
        &tx,
        "SELECT DISTINCT content_hash FROM attachment_ref \
         WHERE message_id IN (SELECT id FROM ingest_record WHERE group_id = ?1)",
        gid(),
    )
    .await?;
    tx.execute(
        "DELETE FROM attachment_ref WHERE message_id IN (SELECT id FROM ingest_record WHERE group_id = ?1)",
        gid(),
    )
    .await?;
    tx.execute("DELETE FROM attachment_lease WHERE user_id = 'ingest:' || ?1", gid()).await?;
    crate::messages::mark_released_objects(&tx, &released).await?;
    // The Pollis pins of imported messages go with them, and the Discord pins not applied yet.
    tx.execute(
        "DELETE FROM pinned_message WHERE message_id IN \
             (SELECT id FROM ingest_record WHERE group_id = ?1 AND kind = 'message') \
           AND conversation_id IN (SELECT id FROM channels WHERE group_id = ?1)",
        gid(),
    )
    .await?;
    tx.execute("DELETE FROM ingest_pin WHERE group_id = ?1", gid()).await?;
    tx.execute("DELETE FROM ingest_reaction WHERE group_id = ?1", gid()).await?;
    tx.execute("DELETE FROM ingest_record WHERE group_id = ?1", gid()).await?;
    // The run's secret channels stay, their members too; no later claim adds anyone (#2555).
    tx.execute("DELETE FROM discord_move_secret_channel WHERE group_id = ?1", gid()).await?;
    // The run's roles stay too (they are the group's now); who claimed what is forgotten (#294).
    crate::roles::forget_discord_members(&tx, &body.group_id).await?;
    if let Some(link) = current.and_then(|m| m.invite_link_id) {
        tx.execute(
            "UPDATE group_invite_link SET revoked_at = datetime('now') WHERE id = ?1 AND group_id = ?2 AND revoked_at IS NULL",
            libsql::params![link, body.group_id.clone()],
        )
        .await?;
    }
    tx.execute("DELETE FROM discord_move WHERE group_id = ?1", gid()).await?;
    tx.execute(
        "INSERT INTO ingest_reset (group_id, reset) VALUES (?1, 1) \
         ON CONFLICT(group_id) DO UPDATE SET reset = reset + 1",
        gid(),
    )
    .await?;
    tx.commit().await?;
    Ok(UndoOutcome::Undone { released })
}

pub async fn set_invite(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<MoveInviteBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let Ok(actor) = resolve_actor(authed.as_deref(), parsed.actor_id.as_deref()) else {
        return Ok(AuthRejection::Forbidden.into_response());
    };
    let conn = state.db.conn().await?;
    if !crate::groups::is_admin(&conn, &parsed.group_id, &actor).await? {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    let updated = conn
        .execute(
            "UPDATE discord_move SET invite_link_id = ?2, updated_at = datetime('now') \
             WHERE group_id = ?1 AND state != 'linking' \
               AND EXISTS (SELECT 1 FROM group_invite_link l \
                           WHERE l.id = ?2 AND l.group_id = ?1 AND l.discord_gated = 1 AND l.revoked_at IS NULL)",
            libsql::params![parsed.group_id.clone(), parsed.invite_link_id.clone()],
        )
        .await?;
    if updated == 0 {
        return Ok(conflict("not_ready", "the move has no bound server, or the link is not its gated link"));
    }
    Ok(ok_response::<MoveInviteBody>(pollis_api::StatusOk::Ok))
}

/// The moving (or moved) server of `group_id`, for gated links and claims.
pub async fn move_guild(conn: &Connection, group_id: &str) -> anyhow::Result<Option<(String, Option<String>)>> {
    let mut rows = conn
        .query(
            "SELECT guild_id, server_name FROM discord_move WHERE group_id = ?1 AND guild_id IS NOT NULL",
            libsql::params![group_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some((row.get(0)?, row.get(1)?)),
        None => None,
    })
}

// --- Records, for members ------------------------------------------------------------------

pub async fn fetch(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let Ok(parsed) = serde_json::from_slice::<IngestFetchBody>(&req.body) else {
        return Ok(bad_request("invalid body"));
    };
    let (conn, who, capable) = match member_reader(&state, &req, &parsed.group_id, parsed.user_id.as_deref()).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let limit = parsed.limit.unwrap_or(MAX_FETCH).clamp(1, MAX_FETCH);
    Ok(ok_response::<IngestFetchBody>(
        read_records_for(&conn, &parsed.group_id, parsed.after_seq, limit, &who, capable).await?,
    ))
}

/// The caller of a member read of a moved group's imports: the connection, who they are, and
/// whether their device's build can open a secret channel's records (#2555; with auth off there
/// is no device to ask, and everything is served as before). A non-member is refused.
async fn member_reader(
    state: &AppState,
    req: &RawRequest,
    group_id: &str,
    user_id: Option<&str>,
) -> Result<Result<(crate::db::ConnGuard, String, bool), Response>, AppError> {
    let who = match authed_user(state, req, user_id).await? {
        Ok(u) => u,
        Err(resp) => return Ok(Err(resp)),
    };
    let conn = state.db.conn().await?;
    if !crate::groups::is_member(&conn, group_id, &who).await? {
        return Ok(Err(AuthRejection::Forbidden.into_response()));
    }
    let capable = if state.require_auth {
        let device = req.headers.get("x-pollis-device").and_then(|v| v.to_str().ok()).unwrap_or("");
        crate::secret_channels::device_capable(&conn, &who, device).await?
    } else {
        true
    };
    Ok(Ok((conn, who, capable)))
}

/// The records of `group_id` that `reader` may read: every one but those of a secret channel
/// (#2555) it is not in. As SQL over `ingest_record` (unaliased), the reader bound as `{reader}`.
///
/// Fails closed: a record whose channel is gone is served to nobody.
fn readable_record_sql(reader: &str) -> String {
    readable_sql("ingest_record", reader)
}

/// [`readable_record_sql`] over `table` (unaliased), which has `conversation_id` and `group_id`.
fn readable_sql(table: &str, reader: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM channels rc \
                 WHERE rc.id = {table}.conversation_id AND rc.group_id = {table}.group_id \
                   AND (rc.visibility = 'public' OR {}))",
        crate::writes::secret_member_predicate("rc.id", reader)
    )
}

/// The group's records past `after_seq` that `reader` may read, its reset counter and head.
pub async fn read_records(
    conn: &Connection,
    group_id: &str,
    after_seq: i64,
    limit: u32,
    reader: &str,
) -> anyhow::Result<IngestFetchResponse> {
    read_records_for(conn, group_id, after_seq, limit, reader, true).await
}

/// [`read_records`]; `capable` false (a device whose build cannot show a secret channel, #2555)
/// leaves out the records sealed to a secret channel's own key, and the head counts the same.
pub async fn read_records_for(
    conn: &Connection,
    group_id: &str,
    after_seq: i64,
    limit: u32,
    reader: &str,
    capable: bool,
) -> anyhow::Result<IngestFetchResponse> {
    let head = ingest_head_counting(conn, group_id, Some(reader), capable)
        .await?
        .unwrap_or(IngestHead { seq: 0, reset: 0, pins: false, reactions: 0 });
    let device_clause = if capable { "" } else { " AND channel_key = 0" };
    let sql = format!(
        "SELECT id, conversation_id, seq, kind, target_id, key_id, ciphertext, quiet, sent_at_ms, sig, sig_kid, \
                channel_key \
         FROM ingest_record WHERE group_id = ?1 AND seq > ?2 AND {}{device_clause} ORDER BY seq LIMIT ?3",
        readable_record_sql("?4"),
    );
    let mut rows = conn
        .query(&sql, libsql::params![group_id.to_string(), after_seq, i64::from(limit), reader.to_string()])
        .await?;
    let mut records = Vec::new();
    while let Some(row) = rows.next().await? {
        let kind: String = row.get(3)?;
        records.push(IngestRecordWire {
            id: row.get(0)?,
            conversation_id: row.get(1)?,
            seq: row.get(2)?,
            kind: IngestKind::parse(&kind).unwrap_or(IngestKind::Message),
            target_id: row.get(4)?,
            key_id: row.get(5)?,
            ciphertext: b64(&row.get::<Vec<u8>>(6)?),
            quiet: row.get::<i64>(7)? != 0,
            sent_at_ms: row.get(8)?,
            sig: row.get(9)?,
            sig_kid: row.get(10)?,
            channel_key: row.get::<i64>(11)? != 0,
        });
    }
    Ok(IngestFetchResponse { reset: head.reset, records, head: head.seq })
}

/// Where a group's records stand, or `None` when it never had any and never undid a move.
pub async fn ingest_head(conn: &Connection, group_id: &str) -> anyhow::Result<Option<IngestHead>> {
    ingest_head_for(conn, group_id, None).await
}

/// [`ingest_head`] over the records `reader` may read (#2555), or all of them for `None`, so a
/// member is never told it is behind on records it will not be served.
pub async fn ingest_head_for(
    conn: &Connection,
    group_id: &str,
    reader: Option<&str>,
) -> anyhow::Result<Option<IngestHead>> {
    ingest_head_counting(conn, group_id, reader, true).await
}

/// [`ingest_head_for`]; `capable` false counts no record sealed to a secret channel's own key.
async fn ingest_head_counting(
    conn: &Connection,
    group_id: &str,
    reader: Option<&str>,
    capable: bool,
) -> anyhow::Result<Option<IngestHead>> {
    let (mut visible, mut visible_reactions) = match reader {
        Some(_) => (readable_record_sql("?2"), readable_sql("ingest_reaction", "?2")),
        None => ("1".to_string(), "1".to_string()),
    };
    if !capable {
        visible.push_str(" AND channel_key = 0");
        visible_reactions.push_str(" AND channel_key = 0");
    }
    let sql = format!(
        "SELECT COALESCE((SELECT MAX(seq) FROM ingest_record WHERE group_id = ?1 AND {visible}), 0), \
                COALESCE((SELECT reset FROM ingest_reset WHERE group_id = ?1), 0), \
                COALESCE((SELECT MAX(seq) FROM ingest_reaction WHERE group_id = ?1 AND {visible_reactions}), 0)"
    );
    let mut rows = match reader {
        Some(r) => conn.query(&sql, libsql::params![group_id.to_string(), r.to_string()]).await?,
        None => conn.query(&sql, libsql::params![group_id.to_string()]).await?,
    };
    let (seq, reset, reactions): (i64, i64, i64) = match rows.next().await? {
        Some(row) => (row.get(0)?, row.get(1)?, row.get(2)?),
        None => return Ok(None),
    };
    if seq == 0 && reset == 0 && reactions == 0 {
        return Ok(None);
    }
    let pins = match reader {
        Some(r) => pins_owed(conn, group_id, r, capable).await?,
        None => false,
    };
    Ok(Some(IngestHead { seq, reset, pins, reactions }))
}

/// The Discord pins (#1180) `reader` should apply, as SQL over `ingest_pin` (unaliased), the
/// reader bound as `{reader}`: of the group's public channels for an admin (`admin`), of the
/// secret channels the reader is in for anyone. Admins apply the public ones so that not every
/// member's device tries each pin; a secret channel's admins may not be in it, so its own
/// members apply its pins. Fails closed: a pin whose channel is gone is nobody's.
fn owed_pin_sql(reader: &str, admin: bool) -> String {
    format!(
        "EXISTS (SELECT 1 FROM channels pc \
                 WHERE pc.id = ingest_pin.conversation_id AND pc.group_id = ingest_pin.group_id \
                   AND ({} OR {}))",
        if admin { "pc.visibility = 'public'" } else { "0" },
        crate::writes::secret_member_predicate("pc.id", reader)
    )
}

/// Does the group hold a Discord pin no device applied yet that `reader` should apply?
async fn pins_owed(conn: &Connection, group_id: &str, reader: &str, capable: bool) -> anyhow::Result<bool> {
    let admin = crate::groups::is_admin(conn, group_id, reader).await?;
    let device_clause = if capable { "" } else { " AND channel_key = 0" };
    let sql = format!(
        "SELECT 1 FROM ingest_pin WHERE group_id = ?1 AND applied_at_ms IS NULL AND {}{device_clause} LIMIT 1",
        owed_pin_sql("?2", admin)
    );
    let mut rows = conn.query(&sql, libsql::params![group_id.to_string(), reader.to_string()]).await?;
    Ok(rows.next().await?.is_some())
}

/// `POST /v1/read/ingest-pins` (#1180): the Discord pins `reader` should apply ([`owed_pin_sql`]),
/// oldest first.
pub async fn fetch_pins(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let Ok(parsed) = serde_json::from_slice::<IngestPinsBody>(&req.body) else {
        return Ok(bad_request("invalid body"));
    };
    let (conn, who, capable) = match member_reader(&state, &req, &parsed.group_id, parsed.user_id.as_deref()).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    Ok(ok_response::<IngestPinsBody>(read_pins_for(&conn, &parsed.group_id, &who, capable).await?))
}

/// The pins [`fetch_pins`] answers with.
pub async fn read_pins_for(conn: &Connection, group_id: &str, reader: &str, capable: bool) -> anyhow::Result<IngestPinsResponse> {
    let admin = crate::groups::is_admin(conn, group_id, reader).await?;
    let device_clause = if capable { "" } else { " AND channel_key = 0" };
    let sql = format!(
        "SELECT id, conversation_id, target_id, key_id, ciphertext, quiet, sent_at_ms, sig, sig_kid, channel_key \
         FROM ingest_pin WHERE group_id = ?1 AND applied_at_ms IS NULL AND {}{device_clause} \
         ORDER BY sent_at_ms, id LIMIT ?3",
        owed_pin_sql("?2", admin)
    );
    let mut rows = conn
        .query(&sql, libsql::params![group_id.to_string(), reader.to_string(), i64::from(MAX_PINS_FETCH)])
        .await?;
    let mut pins = Vec::new();
    while let Some(row) = rows.next().await? {
        pins.push(IngestRecordWire {
            id: row.get(0)?,
            conversation_id: row.get(1)?,
            seq: 0,
            kind: IngestKind::Pin,
            target_id: Some(row.get(2)?),
            key_id: row.get(3)?,
            ciphertext: b64(&row.get::<Vec<u8>>(4)?),
            quiet: row.get::<i64>(5)? != 0,
            sent_at_ms: row.get(6)?,
            sig: Some(row.get(7)?),
            sig_kid: Some(row.get(8)?),
            channel_key: row.get::<i64>(9)? != 0,
        });
    }
    let reset = ingest_head(conn, group_id).await?.map(|h| h.reset).unwrap_or(0);
    Ok(IngestPinsResponse { reset, pins })
}

/// `POST /v1/read/ingest-reactions` (#1180): the group's Discord reaction snapshots past
/// `after_seq` that the caller may read, oldest first.
pub async fn fetch_reactions(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let Ok(parsed) = serde_json::from_slice::<IngestReactionsBody>(&req.body) else {
        return Ok(bad_request("invalid body"));
    };
    let (conn, who, capable) = match member_reader(&state, &req, &parsed.group_id, parsed.user_id.as_deref()).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    Ok(ok_response::<IngestReactionsBody>(
        read_reactions_for(&conn, &parsed.group_id, parsed.after_seq, &who, capable).await?,
    ))
}

/// The snapshots [`fetch_reactions`] answers with. The newest readable seq is read first, so a
/// snapshot stored meanwhile is never passed over by `next_seq`.
pub async fn read_reactions_for(
    conn: &Connection,
    group_id: &str,
    after_seq: i64,
    reader: &str,
    capable: bool,
) -> anyhow::Result<IngestReactionsResponse> {
    let device_clause = if capable { "" } else { " AND channel_key = 0" };
    let visible = format!("{}{device_clause}", readable_sql("ingest_reaction", "?2"));
    let newest: i64 = {
        let sql = format!("SELECT COALESCE(MAX(seq), 0) FROM ingest_reaction WHERE group_id = ?1 AND {visible}");
        let mut rows = conn.query(&sql, libsql::params![group_id.to_string(), reader.to_string()]).await?;
        match rows.next().await? {
            Some(row) => row.get(0)?,
            None => 0,
        }
    };
    let sql = format!(
        "SELECT id, conversation_id, seq, target_id, key_id, ciphertext, quiet, sent_at_ms, sig, sig_kid, channel_key \
         FROM ingest_reaction WHERE group_id = ?1 AND seq > ?3 AND seq <= ?4 AND {visible} ORDER BY seq LIMIT ?5"
    );
    let mut rows = conn
        .query(
            &sql,
            libsql::params![
                group_id.to_string(),
                reader.to_string(),
                after_seq,
                newest,
                i64::from(MAX_REACTIONS_FETCH)
            ],
        )
        .await?;
    let mut records = Vec::new();
    while let Some(row) = rows.next().await? {
        records.push(IngestRecordWire {
            id: row.get(0)?,
            conversation_id: row.get(1)?,
            seq: row.get(2)?,
            kind: IngestKind::Reactions,
            target_id: Some(row.get(3)?),
            key_id: row.get(4)?,
            ciphertext: b64(&row.get::<Vec<u8>>(5)?),
            quiet: row.get::<i64>(6)? != 0,
            sent_at_ms: row.get(7)?,
            sig: Some(row.get(8)?),
            sig_kid: Some(row.get(9)?),
            channel_key: row.get::<i64>(10)? != 0,
        });
    }
    let next_seq = if records.len() >= MAX_REACTIONS_FETCH as usize {
        records.last().map(|r| r.seq).unwrap_or(after_seq)
    } else {
        newest.max(after_seq)
    };
    let reset = ingest_head(conn, group_id).await?.map(|h| h.reset).unwrap_or(0);
    Ok(IngestReactionsResponse { reset, records, next_seq })
}

/// Apply Discord pin `pin_id` (#1180) for `conversation_id`'s `message_id`: mark it applied,
/// when it is still that message's unapplied pin. `true`: the caller's pin or unpin goes ahead,
/// in the same transaction. `false`: another device applied it first, or a newer one replaced
/// it, so nothing changes.
pub async fn take_pin(tx: &libsql::Transaction, pin_id: &str, conversation_id: &str, message_id: &str) -> anyhow::Result<bool> {
    let changed = tx
        .execute(
            "UPDATE ingest_pin SET applied_at_ms = ?4 \
             WHERE id = ?1 AND conversation_id = ?2 AND target_id = ?3 AND applied_at_ms IS NULL",
            libsql::params![pin_id.to_string(), conversation_id.to_string(), message_id.to_string(), now_ms()],
        )
        .await?;
    Ok(changed > 0)
}

/// `POST /v1/ingest/channel-key` (#2555).
pub async fn register_channel_key(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RegisterChannelKeyBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let Ok(actor) = resolve_actor(authed.as_deref(), parsed.actor_id.as_deref()) else {
        return Ok(AuthRejection::Forbidden.into_response());
    };
    let conn = state.db.conn().await?;
    crate::writes::outcome_response::<RegisterChannelKeyBody>(
        apply_register_channel_key(&conn, authed.is_some(), &actor, &parsed).await?,
    )
}

/// Register a move's secret channel's own ingest key, once. Authz: a group admin who is in the
/// channel, while the move is in review; the channel was made by the move.
pub async fn apply_register_channel_key(
    conn: &Connection,
    enforce: bool,
    actor: &str,
    body: &RegisterChannelKeyBody,
) -> anyhow::Result<crate::writes::WriteOutcome> {
    use crate::writes::WriteOutcome;
    let Ok(public) = b64_decode(&body.public_key) else {
        return Ok(WriteOutcome::Invalid("public_key"));
    };
    if public.len() != pollis_api::ingest::INGEST_PUBLIC_KEY_LEN || body.key_id < 1 {
        return Ok(WriteOutcome::Invalid("public_key"));
    }
    let in_review = read_move(conn, &body.group_id).await?.is_some_and(|m| m.state == MoveState::Review);
    if !in_review {
        return Ok(WriteOutcome::Forbidden);
    }
    if enforce
        && (!crate::groups::is_admin(conn, &body.group_id, actor).await?
            || !crate::secret_channels::is_secret_member(conn, &body.channel_id, actor).await?)
    {
        return Ok(WriteOutcome::Forbidden);
    }
    let set = conn
        .execute(
            "UPDATE discord_move_secret_channel SET ingest_key_id = ?3, ingest_key_sha256 = ?4 \
             WHERE channel_id = ?1 AND group_id = ?2 AND ingest_key_id IS NULL",
            libsql::params![
                body.channel_id.clone(),
                body.group_id.clone(),
                body.key_id,
                hex::encode(Sha256::digest(&public))
            ],
        )
        .await?;
    Ok(if set == 1 { WriteOutcome::Ok } else { WriteOutcome::Forbidden })
}

// --- Claims --------------------------------------------------------------------------------

pub async fn claim_role(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<DiscordClaimRoleBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let Ok(actor) = resolve_actor(authed.as_deref(), parsed.actor_id.as_deref()) else {
        return Ok(AuthRejection::Forbidden.into_response());
    };
    let conn = state.db.conn().await?;
    match apply_claim_role(&conn, &actor, &parsed, now_ms(), state.discord_move.prod_claims).await? {
        Some(admin) => Ok(ok_response::<DiscordClaimRoleBody>(DiscordClaimRoleResponse::Ok { admin })),
        None => Ok(AuthRejection::Forbidden.into_response()),
    }
}

/// A member's claim that proves they manage the group's moving server makes them an admin.
/// `None`: not a member, no move, or the proof does not check out.
pub async fn apply_claim_role(
    conn: &Connection,
    actor: &str,
    body: &DiscordClaimRoleBody,
    now: i64,
    prod: bool,
) -> anyhow::Result<Option<bool>> {
    let Some(role) = crate::groups::group_role(conn, &body.group_id, actor).await? else {
        return Ok(None);
    };
    let Some((guild_id, _)) = move_guild(conn, &body.group_id).await? else {
        return Ok(None);
    };
    let Ok(att) =
        pollis_api::discord_claim::check_proof(&body.proof, &body.group_id, actor, &guild_id, now, prod)
    else {
        return Ok(None);
    };
    // The secret channels they could view on Discord (#2555), whatever their role.
    if let Some(g) = att.guild.as_ref() {
        crate::secret_channels::admit_from_discord(conn, &body.group_id, actor, &g.channels).await?;
    }
    // And the roles of the Discord roles they hold there (#294).
    crate::roles::apply_discord_proof(conn, &body.group_id, actor, &att).await?;
    if role == "admin" {
        return Ok(Some(true));
    }
    if att.guild.is_some_and(|g| g.manage) {
        conn.execute(
            "UPDATE group_member SET role = 'admin' WHERE group_id = ?1 AND user_id = ?2",
            libsql::params![body.group_id.clone(), actor.to_string()],
        )
        .await?;
        return Ok(Some(true));
    }
    Ok(Some(false))
}

// --- The relay -----------------------------------------------------------------------------

/// The writer secret a relay request presents, from `Authorization: Bearer pmw_…`.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?;
    let secret = value.strip_prefix("Bearer ")?;
    (secret.starts_with(WRITER_SECRET_PREFIX) && secret.len() == WRITER_SECRET_PREFIX.len() + 43).then_some(secret)
}

/// Parse a relay body and check its bearer against the group's writer. `Err` is the answer.
pub(crate) async fn relay_gate<B: serde::de::DeserializeOwned>(
    state: &AppState,
    req: &RawRequest,
    group_of: impl Fn(&B) -> &str,
) -> Result<Result<(B, crate::db::ConnGuard, MoveState), Response>, AppError> {
    let Ok(parsed) = serde_json::from_slice::<B>(&req.body) else {
        return Ok(Err(bad_request("invalid body")));
    };
    let Some(secret) = bearer(&req.headers) else {
        return Ok(Err(AuthRejection::Unauthorized.into_response()));
    };
    let conn = state.db.conn().await?;
    let mut rows = conn
        .query(
            "SELECT writer_hash, state FROM discord_move WHERE group_id = ?1",
            libsql::params![group_of(&parsed).to_string()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(Err(AuthRejection::Unauthorized.into_response()));
    };
    let stored: Option<String> = row.get(0)?;
    let move_state: String = row.get(1)?;
    drop(rows);
    let presented = sha256_hex(secret);
    let ok = stored.is_some_and(|s| bool::from(subtle::ConstantTimeEq::ct_eq(s.as_bytes(), presented.as_bytes())));
    if !ok {
        return Ok(Err(AuthRejection::Unauthorized.into_response()));
    }
    Ok(Ok((parsed, conn, MoveState::parse(&move_state).unwrap_or(MoveState::Linking))))
}

pub async fn relay_register(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let Ok(parsed) = serde_json::from_slice::<RelayRegisterWriterBody>(&req.body) else {
        return Ok(bad_request("invalid body"));
    };
    let Some(key) = state.discord_move.ticket_key.as_ref() else {
        return Ok(not_configured());
    };
    let Some(user) = check_ticket(key, &parsed.ticket, &parsed.group_id, now_ms()) else {
        return Ok(AuthRejection::Unauthorized.into_response());
    };
    if parsed.writer_hash.len() != 64 || !parsed.writer_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(bad_request("writer_hash must be a SHA-256 hex digest"));
    }
    let conn = state.db.conn().await?;
    if !crate::groups::is_admin(&conn, &parsed.group_id, &user).await? {
        return Ok(AuthRejection::Forbidden.into_response());
    }
    if newest_key(&conn, &parsed.group_id).await?.is_none() {
        return Ok(conflict("no_key", "the group has no ingest key yet"));
    }
    let affected = conn
        .execute(
            "INSERT INTO discord_move (group_id, state, writer_hash) VALUES (?1, 'linking', ?2) \
             ON CONFLICT(group_id) DO UPDATE SET writer_hash = excluded.writer_hash, link_error = NULL, \
                 updated_at = datetime('now') \
             WHERE discord_move.state = 'linking'",
            libsql::params![parsed.group_id.clone(), parsed.writer_hash.to_ascii_lowercase()],
        )
        .await?;
    if affected == 0 {
        return Ok(conflict("in_progress", "this group's move already has a Discord server"));
    }
    // A new move: an earlier one's secret channels are no claim's to open (#2555).
    conn.execute(
        "DELETE FROM discord_move_secret_channel WHERE group_id = ?1",
        libsql::params![parsed.group_id.clone()],
    )
    .await?;
    // A group made for this move (#2545) owes a rename to the server's name. Only ever added
    // here: a later begin without the flag, or an Undo, leaves the debt until a bind pays it.
    if parsed.name_from_server {
        conn.execute(
            "INSERT OR IGNORE INTO discord_move_name_owed (group_id, provisional_name) \
             SELECT id, name FROM groups WHERE id = ?1",
            libsql::params![parsed.group_id.clone()],
        )
        .await?;
    }
    wake_status(&state, &parsed.group_id).await;
    let reset = ingest_head(&conn, &parsed.group_id).await?.map(|h| h.reset).unwrap_or(0);
    Ok(ok_response::<RelayRegisterWriterBody>(RelayWriterRegistered { reset }))
}

/// The public halves registered for one entry of the group's ring.
pub async fn relay_key(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, _) = match relay_gate::<RelayIngestKeyBody>(&state, &req, |b| &b.group_id).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let mut rows = conn
        .query(
            "SELECT public_key, signing_public FROM ingest_entry WHERE group_id = ?1 AND key_id = ?2",
            libsql::params![parsed.group_id.clone(), parsed.key_id],
        )
        .await?;
    let key = match rows.next().await? {
        Some(row) => Some(RelayIngestKey {
            key_id: parsed.key_id,
            public_key: b64(&row.get::<Vec<u8>>(0)?),
            signing_public: b64(&row.get::<Vec<u8>>(1)?),
        }),
        None => None,
    };
    let newest_key_id = newest_key(&conn, &parsed.group_id).await?.map(|(id, _)| id).unwrap_or(0);
    Ok(ok_response::<RelayIngestKeyBody>(RelayIngestKeyResponse { key, newest_key_id }))
}

pub async fn relay_bind(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, _) = match relay_gate::<RelayBindServerBody>(&state, &req, |b| &b.group_id).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if !pollis_api::discord_claim::is_snowflake(&parsed.guild_id) {
        return Ok(bad_request("guild_id is not a Discord id"));
    }
    let name: String = parsed.server_name.chars().take(100).collect();
    // Taken by another group, moving or moved: the UNIQUE index says so.
    let mut rows = conn
        .query(
            "SELECT group_id FROM discord_move WHERE guild_id = ?1",
            libsql::params![parsed.guild_id.clone()],
        )
        .await?;
    if let Some(row) = rows.next().await? {
        let owner: String = row.get(0)?;
        if owner != parsed.group_id {
            return Ok(conflict("server_taken", "this Discord server is moving, or moved, into another group"));
        }
    }
    drop(rows);
    match apply_bind(&conn, &parsed.group_id, &parsed.guild_id, &name).await? {
        BindOutcome::InProgress => return Ok(conflict("in_progress", "this group's move already has a Discord server")),
        BindOutcome::ServerTaken => {
            return Ok(conflict("server_taken", "this Discord server is moving, or moved, into another group"));
        }
        BindOutcome::Bound { renamed } => {
            if renamed {
                // Every member's sidebar shows the new name (as an admin's rename does).
                let event = serde_json::json!({ "type": "membership_changed", "group_id": parsed.group_id });
                if state.broker.livekit_ready().is_some() {
                    let _ = crate::broker::room_send_data(&state, &parsed.group_id, &event).await;
                }
            }
        }
    }
    wake_status(&state, &parsed.group_id).await;
    Ok(ok_response::<RelayBindServerBody>(pollis_api::StatusOk::Ok))
}

#[derive(Debug, PartialEq, Eq)]
pub enum BindOutcome {
    Bound { renamed: bool },
    InProgress,
    ServerTaken,
}

/// Bind `guild_id` to the group's move, in one transaction with the rename a move started
/// from New group owes (#2545): the group takes the server's name, with the collision rule
/// of [`pollis_api::directory::unique_group_name`], once.
pub async fn apply_bind(conn: &Connection, group_id: &str, guild_id: &str, server_name: &str) -> anyhow::Result<BindOutcome> {
    // The new name is worked out before the write transaction, so it holds no long read.
    let rename = match owed_name(conn, group_id).await? {
        Some(provisional) => Some((provisional, new_group_name(conn, group_id, server_name).await?)),
        None => None,
    };
    let tx = crate::db::write_tx(conn).await?;
    let result = tx
        .execute(
            "UPDATE discord_move SET guild_id = ?2, server_name = ?3, state = 'review', link_error = NULL, \
                 updated_at = datetime('now') \
             WHERE group_id = ?1 AND (state = 'linking' OR (state = 'review' AND guild_id = ?2))",
            libsql::params![group_id.to_string(), guild_id.to_string(), server_name.to_string()],
        )
        .await;
    match result {
        Ok(0) => return Ok(BindOutcome::InProgress),
        Ok(_) => {}
        Err(e) if e.to_string().contains("UNIQUE") => return Ok(BindOutcome::ServerTaken),
        Err(e) => return Err(e.into()),
    }
    let mut renamed = false;
    if let Some((provisional, name)) = rename {
        // Only while the group still has the name it was made with: an admin who renamed it
        // since keeps theirs.
        if let Some(name) = name {
            renamed = tx
                .execute(
                    "UPDATE groups SET name = ?2 WHERE id = ?1 AND name = ?3",
                    libsql::params![group_id.to_string(), name, provisional],
                )
                .await?
                > 0;
        }
        tx.execute(
            "DELETE FROM discord_move_name_owed WHERE group_id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(BindOutcome::Bound { renamed })
}

/// The provisional name a group made for its move still owes a rename from, if it does.
async fn owed_name(conn: &Connection, group_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT provisional_name FROM discord_move_name_owed WHERE group_id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get(0)?),
        None => None,
    })
}

/// The server's name as a group name ([`pollis_api::directory::unique_group_name`]). Join-by-slug
/// finds the first group whose name derives to the slug, so a twin of another group's would be
/// unreachable. Only names that could derive to it (or a suffixed form) are read: `derive_slug`
/// keeps a name's ASCII letters and digits in order, so each such name holds the slug's letters
/// and digits in that order (LIKE ignores ASCII case). A name with any non-ASCII character is
/// read too: `derive_slug` lowercases with Unicode first (the Kelvin sign is `k`, `İ` is `i`
/// and a dot), which LIKE does not know.
async fn new_group_name(conn: &Connection, group_id: &str, server_name: &str) -> anyhow::Result<Option<String>> {
    let base = pollis_api::directory::derive_slug(server_name);
    let mut taken = std::collections::HashSet::new();
    let letters: String = base.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if !letters.is_empty() {
        // ASCII letters and digits between wildcards: nothing else in the pattern is special.
        let pattern: String = std::iter::once('%').chain(letters.chars().flat_map(|c| [c, '%'])).collect();
        let mut rows = conn
            .query(
                "SELECT name FROM groups WHERE id != ?1 AND (name LIKE ?2 OR name GLOB '*[^ -~]*')",
                libsql::params![group_id.to_string(), pattern],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            taken.insert(pollis_api::directory::derive_slug(&row.get::<String>(0)?));
        }
    }
    Ok(pollis_api::directory::unique_group_name(server_name, |s| taken.contains(s)))
}

/// How Discord's step failed (#2545), while the move is still linking: the apps read it from
/// the status, and the room is woken so they do at once.
pub async fn relay_link_error(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, _) = match relay_gate::<RelayLinkErrorBody>(&state, &req, |b| &b.group_id).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    conn.execute(
        "UPDATE discord_move SET link_error = ?2, updated_at = datetime('now') WHERE group_id = ?1 AND state = 'linking'",
        libsql::params![parsed.group_id.clone(), parsed.error.as_str()],
    )
    .await?;
    wake_status(&state, &parsed.group_id).await;
    Ok(ok_response::<RelayLinkErrorBody>(pollis_api::StatusOk::Ok))
}

/// Why records were refused.
#[derive(Debug, PartialEq, Eq)]
pub enum RecordsOutcome {
    Stored { stored: u32, conversations: Vec<String>, released: Vec<String>, superseded: Vec<String> },
    /// Sealed to a key that is not the newest: fetch it and seal again.
    StaleKey,
    /// The move is not copying or live.
    NotWriting,
    Invalid(&'static str),
}

pub async fn relay_records(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, move_state) =
        match relay_gate::<RelayPostRecordsBody>(&state, &req, |b| &b.group_id).await? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
    let outcome = apply_records(&conn, move_state, &parsed).await?;
    Ok(match outcome {
        RecordsOutcome::Stored { stored, conversations, released, superseded } => {
            if state.broker.r2_ready().is_some() {
                for hash in &released {
                    if let Err(e) = crate::messages::reclaim_released_attachment(&conn, &state.broker, hash).await {
                        tracing::warn!("ingest delete: attachment reclaim failed: {e}");
                    }
                }
            }
            for c in &conversations {
                wake_records(&state, &parsed.group_id, c).await;
            }
            ok_response::<RelayPostRecordsBody>(RelayPostRecordsResponse::Ok { stored, superseded })
        }
        RecordsOutcome::StaleKey => conflict("stale_key", "records must be sealed to the group's newest ingest key"),
        RecordsOutcome::NotWriting => conflict("not_writing", "the move is not copying"),
        RecordsOutcome::Invalid(why) => bad_request(why),
    })
}

/// Store a batch of records, in one transaction. A record id already stored is skipped. An
/// edit replaces earlier edits of its target; a delete removes its target, the target's
/// edits and their file references, and stays as a tombstone.
pub async fn apply_records(
    conn: &Connection,
    move_state: MoveState,
    body: &RelayPostRecordsBody,
) -> anyhow::Result<RecordsOutcome> {
    if !matches!(move_state, MoveState::Copying | MoveState::Live) {
        return Ok(RecordsOutcome::NotWriting);
    }
    if body.records.is_empty() || body.records.len() > MAX_RECORDS_PER_POST {
        return Ok(RecordsOutcome::Invalid("between 1 and 100 records per post"));
    }
    let Some((key_id, newest_public)) = newest_key(conn, &body.group_id).await? else {
        return Ok(RecordsOutcome::StaleKey);
    };
    // The key itself, not only its id: records sealed to any other key are refused.
    if !body.key_sha256.eq_ignore_ascii_case(&hex::encode(Sha256::digest(&newest_public))) {
        return Ok(RecordsOutcome::StaleKey);
    }
    let channels = crate::util::query_strings(
        conn,
        "SELECT id FROM channels WHERE group_id = ?1",
        libsql::params![body.group_id.clone()],
    )
    .await?;
    // Channels of the group that are gone (deleted, or a secret channel its last member left,
    // #2555): their records are dropped, so a batch naming one does not stall the move.
    let mut gone: Vec<String> = Vec::new();
    for r in &body.records {
        if channels.contains(&r.conversation_id) || gone.contains(&r.conversation_id) {
            continue;
        }
        let mut rows = conn
            .query(
                "SELECT 1 FROM conversation cv WHERE cv.id = ?1 AND cv.kind = 'channel' \
                   AND NOT EXISTS (SELECT 1 FROM channels ch WHERE ch.id = cv.id)",
                libsql::params![r.conversation_id.clone()],
            )
            .await?;
        if rows.next().await?.is_some() {
            gone.push(r.conversation_id.clone());
        }
    }
    // The move's secret channels with their own key (#2555): a record of one is stored only
    // sealed to that key, never to the group's, which every group member holds.
    let mut channel_keys: std::collections::HashMap<String, (i64, String)> = std::collections::HashMap::new();
    {
        let mut rows = conn
            .query(
                "SELECT channel_id, ingest_key_id, ingest_key_sha256 FROM discord_move_secret_channel \
                 WHERE group_id = ?1 AND ingest_key_id IS NOT NULL",
                libsql::params![body.group_id.clone()],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            channel_keys.insert(row.get(0)?, (row.get(1)?, row.get(2)?));
        }
    }
    let secret_channels = crate::util::query_strings(
        conn,
        "SELECT id FROM channels WHERE group_id = ?1 AND visibility = 'secret'",
        libsql::params![body.group_id.clone()],
    )
    .await?;
    let mut decoded: Vec<Option<(Vec<u8>, bool)>> = Vec::with_capacity(body.records.len());
    for r in &body.records {
        if gone.contains(&r.conversation_id) {
            decoded.push(None);
            continue;
        }
        let channel_key = match channel_keys.get(&r.conversation_id) {
            Some((id, sha)) => {
                let sealed_to = r.key_sha256.as_deref().unwrap_or("");
                if r.key_id != *id || !sealed_to.eq_ignore_ascii_case(sha) {
                    return Ok(RecordsOutcome::Invalid("a secret channel's record is sealed to its own key"));
                }
                true
            }
            None => {
                // A secret channel with no key of its own takes no imported record: sealed to
                // the group's key, every group member could open it.
                if secret_channels.contains(&r.conversation_id) {
                    return Ok(RecordsOutcome::Invalid("a secret channel's record is sealed to its own key"));
                }
                false
            }
        };
        if !channel_key && r.key_id != key_id {
            return Ok(RecordsOutcome::StaleKey);
        }
        if r.id.is_empty() || r.id.len() > 64 || !r.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Ok(RecordsOutcome::Invalid("record id"));
        }
        if !channels.contains(&r.conversation_id) {
            return Ok(RecordsOutcome::Invalid("conversation_id is not a channel of the group"));
        }
        if (r.kind == IngestKind::Message) != r.target_id.is_none() {
            return Ok(RecordsOutcome::Invalid("an edit or delete names its target; a message does not"));
        }
        let Ok(ct) = b64_decode(&r.ciphertext) else {
            return Ok(RecordsOutcome::Invalid("ciphertext is not base64"));
        };
        if ct.is_empty() || ct.len() > MAX_RECORD_BYTES {
            return Ok(RecordsOutcome::Invalid("ciphertext size"));
        }
        if r.sig.is_empty() || r.sig.len() > 128 || r.sig_kid.is_empty() || r.sig_kid.len() > 32 {
            return Ok(RecordsOutcome::Invalid("a record carries the relay's signature"));
        }
        if r.kind == IngestKind::Pin && !r.attachments.is_empty() {
            return Ok(RecordsOutcome::Invalid("a pin carries no file"));
        }
        if r.kind == IngestKind::Reactions && !r.attachments.is_empty() {
            return Ok(RecordsOutcome::Invalid("reactions carry no file"));
        }
        if r.attachments.len() > 10 || r.attachments.iter().any(|h| !pollis_api::messages::is_shared_object_id(h)) {
            return Ok(RecordsOutcome::Invalid("attachments must be at most 10 shared object ids"));
        }
        for h in &r.attachments {
            if !crate::messages::object_is_known(conn, h).await? {
                return Ok(RecordsOutcome::Invalid("an attachment is not stored"));
            }
        }
        decoded.push(Some((ct, channel_key)));
    }

    let holder = lease_holder(&body.group_id);
    let tx = crate::db::write_tx(conn).await?;
    let mut seq: i64 = {
        let mut rows = tx
            .query(
                "SELECT COALESCE(MAX(seq), 0) FROM ingest_record WHERE group_id = ?1",
                libsql::params![body.group_id.clone()],
            )
            .await?;
        match rows.next().await? {
            Some(row) => row.get(0)?,
            None => 0,
        }
    };
    let mut stored = 0u32;
    let mut conversations: Vec<String> = Vec::new();
    let mut released: Vec<String> = Vec::new();
    let mut superseded: Vec<String> = Vec::new();
    for (r, ct) in body.records.iter().zip(decoded) {
        let Some((ct, channel_key)) = ct else {
            continue;
        };
        let exists = {
            let mut rows = tx
                .query(
                    "SELECT 1 FROM ingest_record WHERE id = ?1 UNION ALL SELECT 1 FROM ingest_pin WHERE id = ?1 \
                     UNION ALL SELECT 1 FROM ingest_reaction WHERE id = ?1",
                    libsql::params![r.id.clone()],
                )
                .await?;
            rows.next().await?.is_some()
        };
        if exists {
            continue;
        }
        let target = r.target_id.clone();
        // A deleted message stays deleted: a late copy of it (backfill after a live delete) is
        // dropped, as an edit after the delete is.
        let tombstoned = |of: String| {
            let tx = &tx;
            let group = body.group_id.clone();
            async move {
                let mut rows = tx
                    .query(
                        "SELECT 1 FROM ingest_record WHERE group_id = ?1 AND target_id = ?2 AND kind = 'delete'",
                        libsql::params![group, of],
                    )
                    .await?;
                anyhow::Ok(rows.next().await?.is_some())
            }
        };
        match r.kind {
            IngestKind::Message => {
                if tombstoned(r.id.clone()).await? {
                    continue;
                }
            }
            IngestKind::Edit => {
                // A deleted target takes no edit.
                if tombstoned(target.clone().unwrap_or_default()).await? {
                    continue;
                }
                // An edit older than the one stored for its target is dropped (a re-fetch racing
                // a live Discord edit, #2545): the newest edit, by its signed time, stands.
                let newer = {
                    let mut rows = tx
                        .query(
                            "SELECT 1 FROM ingest_record WHERE group_id = ?1 AND target_id = ?2 AND kind = 'edit' AND sent_at_ms > ?3",
                            libsql::params![body.group_id.clone(), target.clone(), r.sent_at_ms],
                        )
                        .await?;
                    rows.next().await?.is_some()
                };
                if newer {
                    superseded.push(r.id.clone());
                    continue;
                }
                // The files an earlier edit brought in (a re-fetch, #2545) stay with the
                // message: the edit replacing it keeps them, so its references pass to the
                // message itself before it goes (only a stored message takes them).
                tx.execute(
                    "INSERT OR IGNORE INTO attachment_ref (content_hash, message_id) \
                     SELECT a.content_hash, ?2 FROM attachment_ref a \
                     WHERE a.message_id IN (SELECT id FROM ingest_record WHERE group_id = ?1 AND target_id = ?2 AND kind = 'edit') \
                       AND EXISTS (SELECT 1 FROM ingest_record WHERE group_id = ?1 AND id = ?2 AND kind = 'message')",
                    libsql::params![body.group_id.clone(), target.clone()],
                )
                .await?;
                released.extend(drop_records(&tx, &body.group_id, "target_id = ?2 AND kind = 'edit'", target.clone()).await?);
            }
            IngestKind::Delete => {
                released.extend(drop_records(&tx, &body.group_id, "id = ?2 AND kind = 'message'", target.clone()).await?);
                released.extend(drop_records(&tx, &body.group_id, "target_id = ?2 AND kind = 'edit'", target.clone()).await?);
                // A message deleted on Discord is no longer pinned there: its pin goes too.
                tx.execute(
                    "DELETE FROM ingest_pin WHERE group_id = ?1 AND target_id = ?2",
                    libsql::params![body.group_id.clone(), target.clone()],
                )
                .await?;
                tx.execute(
                    "DELETE FROM pinned_message WHERE conversation_id = ?1 AND message_id = ?2",
                    libsql::params![r.conversation_id.clone(), target.clone()],
                )
                .await?;
                // And its reactions (every device drops them with the message).
                tx.execute(
                    "DELETE FROM ingest_reaction WHERE group_id = ?1 AND target_id = ?2",
                    libsql::params![body.group_id.clone(), target.clone()],
                )
                .await?;
            }
            IngestKind::Reactions => {
                // Kept apart from the record stream, the newest snapshot per message (by its
                // signed time), on the group's own reaction stream: a newer one takes the next
                // seq, so every device reads it past its cursor.
                if tombstoned(target.clone().unwrap_or_default()).await? {
                    continue;
                }
                let newer = {
                    let mut rows = tx
                        .query(
                            "SELECT 1 FROM ingest_reaction WHERE group_id = ?1 AND target_id = ?2 AND sent_at_ms >= ?3",
                            libsql::params![body.group_id.clone(), target.clone(), r.sent_at_ms],
                        )
                        .await?;
                    rows.next().await?.is_some()
                };
                if newer {
                    superseded.push(r.id.clone());
                    continue;
                }
                // Read before the replaced row goes, so the new seq is past it.
                let next: i64 = {
                    let mut rows = tx
                        .query(
                            "SELECT COALESCE(MAX(seq), 0) + 1 FROM ingest_reaction WHERE group_id = ?1",
                            libsql::params![body.group_id.clone()],
                        )
                        .await?;
                    match rows.next().await? {
                        Some(row) => row.get(0)?,
                        None => 1,
                    }
                };
                tx.execute(
                    "DELETE FROM ingest_reaction WHERE group_id = ?1 AND target_id = ?2",
                    libsql::params![body.group_id.clone(), target.clone()],
                )
                .await?;
                tx.execute(
                    "INSERT INTO ingest_reaction \
                         (id, group_id, conversation_id, target_id, seq, key_id, ciphertext, quiet, sent_at_ms, sig, \
                          sig_kid, channel_key) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    libsql::params![
                        r.id.clone(),
                        body.group_id.clone(),
                        r.conversation_id.clone(),
                        target,
                        next,
                        r.key_id,
                        ct,
                        i64::from(r.quiet),
                        r.sent_at_ms,
                        r.sig.clone(),
                        r.sig_kid.clone(),
                        i64::from(channel_key),
                    ],
                )
                .await?;
                stored += 1;
                if !conversations.contains(&r.conversation_id) {
                    conversations.push(r.conversation_id.clone());
                }
                continue;
            }
            IngestKind::Pin => {
                // Kept apart from the record stream, the newest per message (by its signed
                // time): an older one is set aside, a newer one replaces it unapplied.
                if tombstoned(target.clone().unwrap_or_default()).await? {
                    continue;
                }
                let newer = {
                    let mut rows = tx
                        .query(
                            "SELECT 1 FROM ingest_pin WHERE group_id = ?1 AND target_id = ?2 AND sent_at_ms > ?3",
                            libsql::params![body.group_id.clone(), target.clone(), r.sent_at_ms],
                        )
                        .await?;
                    rows.next().await?.is_some()
                };
                if newer {
                    superseded.push(r.id.clone());
                    continue;
                }
                tx.execute(
                    "DELETE FROM ingest_pin WHERE group_id = ?1 AND target_id = ?2",
                    libsql::params![body.group_id.clone(), target.clone()],
                )
                .await?;
                tx.execute(
                    "INSERT INTO ingest_pin \
                         (id, group_id, conversation_id, target_id, key_id, ciphertext, quiet, sent_at_ms, sig, sig_kid, \
                          channel_key) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    libsql::params![
                        r.id.clone(),
                        body.group_id.clone(),
                        r.conversation_id.clone(),
                        target,
                        r.key_id,
                        ct,
                        i64::from(r.quiet),
                        r.sent_at_ms,
                        r.sig.clone(),
                        r.sig_kid.clone(),
                        i64::from(channel_key),
                    ],
                )
                .await?;
                stored += 1;
                if !conversations.contains(&r.conversation_id) {
                    conversations.push(r.conversation_id.clone());
                }
                continue;
            }
        }
        seq += 1;
        tx.execute(
            "INSERT INTO ingest_record \
                 (id, group_id, conversation_id, seq, kind, target_id, key_id, ciphertext, quiet, sent_at_ms, sig, sig_kid, \
                  channel_key) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            libsql::params![
                r.id.clone(),
                body.group_id.clone(),
                r.conversation_id.clone(),
                seq,
                r.kind.as_str(),
                target,
                r.key_id,
                ct,
                i64::from(r.quiet),
                r.sent_at_ms,
                r.sig.clone(),
                r.sig_kid.clone(),
                i64::from(channel_key),
            ],
        )
        .await?;
        for h in &r.attachments {
            tx.execute(
                "INSERT OR IGNORE INTO attachment_ref (content_hash, message_id) VALUES (?1, ?2)",
                libsql::params![h.clone(), r.id.clone()],
            )
            .await?;
            crate::messages::revive_released_object(&tx, h).await?;
            crate::messages::settle_lease(&tx, h, &holder).await?;
        }
        stored += 1;
        if !conversations.contains(&r.conversation_id) {
            conversations.push(r.conversation_id.clone());
        }
    }
    released.sort();
    released.dedup();
    // A file a dropped record held may still be held by another record or message.
    crate::messages::mark_released_objects(&tx, &released).await?;
    tx.commit().await?;
    Ok(RecordsOutcome::Stored { stored, conversations, released, superseded })
}

/// Delete the group's records matching `predicate` (`?1` = group, `?2` = `arg`) and their
/// file references; the files those references held.
async fn drop_records(
    tx: &libsql::Transaction,
    group_id: &str,
    predicate: &str,
    arg: Option<String>,
) -> anyhow::Result<Vec<String>> {
    let scope = format!("SELECT id FROM ingest_record WHERE group_id = ?1 AND {predicate}");
    let hashes = crate::util::query_strings(
        tx,
        &format!("SELECT DISTINCT content_hash FROM attachment_ref WHERE message_id IN ({scope})"),
        libsql::params![group_id.to_string(), arg.clone()],
    )
    .await?;
    tx.execute(
        &format!("DELETE FROM attachment_ref WHERE message_id IN ({scope})"),
        libsql::params![group_id.to_string(), arg.clone()],
    )
    .await?;
    tx.execute(
        &format!("DELETE FROM ingest_record WHERE group_id = ?1 AND {predicate}"),
        libsql::params![group_id.to_string(), arg],
    )
    .await?;
    Ok(hashes)
}

pub async fn relay_progress(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, move_state) = match relay_gate::<RelayProgressBody>(&state, &req, |b| &b.group_id).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if move_state == MoveState::Linking {
        return Ok(conflict("not_bound", "the move has no Discord server yet"));
    }
    let next = match parsed.state {
        None => None,
        Some(MoveState::Copying) if matches!(move_state, MoveState::Review | MoveState::Copying) => Some("copying"),
        Some(MoveState::Live) if matches!(move_state, MoveState::Copying | MoveState::Live) => Some("live"),
        Some(_) => return Ok(conflict("bad_transition", "a move goes review → copying → live")),
    };
    let nonneg = |v: Option<i64>| v.map(|n| n.max(0));
    conn.execute(
        "UPDATE discord_move SET \
             state = COALESCE(?2, state), \
             channels_done = COALESCE(?3, channels_done), channels_total = COALESCE(?4, channels_total), \
             messages_done = COALESCE(?5, messages_done), messages_total = COALESCE(?6, messages_total), \
             files_done = COALESCE(?7, files_done), files_total = COALESCE(?8, files_total), \
             eta_seconds = ?9, invite_pinned = COALESCE(?10, invite_pinned), updated_at = datetime('now') \
         WHERE group_id = ?1 AND state != 'finished'",
        libsql::params![
            parsed.group_id.clone(),
            next,
            nonneg(parsed.channels_done),
            nonneg(parsed.channels_total),
            nonneg(parsed.messages_done),
            nonneg(parsed.messages_total),
            nonneg(parsed.files_done),
            nonneg(parsed.files_total),
            nonneg(parsed.eta_seconds),
            parsed.invite_pinned.map(i64::from),
        ],
    )
    .await?;
    wake_status(&state, &parsed.group_id).await;
    Ok(ok_response::<RelayProgressBody>(pollis_api::StatusOk::Ok))
}

pub async fn relay_attachment_claim(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, move_state) =
        match relay_gate::<RelayAttachmentClaimBody>(&state, &req, |b| &b.group_id).await? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
    if !matches!(move_state, MoveState::Copying | MoveState::Live) {
        return Ok(conflict("not_writing", "the move is not copying"));
    }
    if !pollis_api::messages::is_shared_object_id(&parsed.content_hash) {
        return Ok(bad_request("content_hash is not a shared object id"));
    }
    if parsed.size == 0 || parsed.size > pollis_api::broker::R2_MEDIA_MAX_BYTES {
        return Ok(bad_request("size out of range"));
    }
    let status =
        crate::messages::apply_claim_attachment(&conn, &lease_holder(&parsed.group_id), &parsed.content_hash).await?;
    let (put_url, put_headers) = if status == pollis_api::messages::AttachmentClaimStatus::Upload {
        match crate::broker::presign_shared_put(&state.broker, &parsed.content_hash, parsed.size) {
            Some(v) => v,
            None => return Ok(Refusal::UnavailableBecause("r2 not configured".into()).into_response()),
        }
    } else {
        (None, Vec::new())
    };
    Ok(ok_response::<RelayAttachmentClaimBody>(RelayAttachmentClaimResponse { status, put_url, put_headers }))
}

pub async fn relay_attachment_register(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, _) =
        match relay_gate::<RelayAttachmentRegisterBody>(&state, &req, |b| &b.group_id).await? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
    if !pollis_api::messages::is_shared_object_id(&parsed.content_hash) {
        return Ok(bad_request("content_hash is not a shared object id"));
    }
    match crate::messages::ensure_shared_object(&conn, &state.broker, &parsed.content_hash).await? {
        crate::messages::SharedObject::Present => {
            Ok(ok_response::<RelayAttachmentRegisterBody>(pollis_api::StatusOk::Ok))
        }
        crate::messages::SharedObject::Missing => Ok(bad_request("this attachment is not stored")),
        crate::messages::SharedObject::Deleting => Ok(bad_request("this attachment is being deleted")),
    }
}

pub async fn relay_finish(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, move_state) = match relay_gate::<RelayFinishBody>(&state, &req, |b| &b.group_id).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if !matches!(move_state, MoveState::Copying | MoveState::Live) {
        return Ok(conflict("not_writing", "only a move that is copying can finish"));
    }
    conn.execute(
        "UPDATE discord_move SET state = 'finished', writer_hash = NULL, eta_seconds = NULL, \
             lock_channels = ?2, updated_at = datetime('now') \
         WHERE group_id = ?1",
        libsql::params![parsed.group_id.clone(), i64::from(parsed.lock_channels)],
    )
    .await?;
    // No role change reaches the group after Finish: who claimed what is forgotten (#294).
    crate::roles::forget_discord_members(&conn, &parsed.group_id).await?;
    wake_status(&state, &parsed.group_id).await;
    Ok(ok_response::<RelayFinishBody>(pollis_api::StatusOk::Ok))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_verifies_only_for_its_group_its_key_and_its_lifetime() {
        let key = [9u8; 32];
        let now = 1_800_000_000_000;
        let t = mint_ticket(&key, "g1", "alice", now + 1000);
        assert_eq!(check_ticket(&key, &t, "g1", now), Some("alice".into()));
        assert_eq!(check_ticket(&key, &t, "g2", now), None);
        assert_eq!(check_ticket(&[8u8; 32], &t, "g1", now), None);
        assert_eq!(check_ticket(&key, &t, "g1", now + 2000), None);
        let forged = t.replace("alice", "mallory");
        assert_eq!(check_ticket(&key, &forged, "g1", now), None);
        let far = mint_ticket(&key, "g1", "alice", now + TICKET_TTL_MS + 1000);
        assert_eq!(check_ticket(&key, &far, "g1", now), None, "no ticket outlives the TTL");
    }

    /// The relay's own HMAC (`pollis-discord-relay/worker/ticket.ts`) checks this vector.
    #[test]
    fn the_ticket_vector_is_pinned() {
        let t = mint_ticket(&[1u8; 32], "01JGROUP", "01JALICE", 1_800_000_000_000);
        assert_eq!(t, format!("01JGROUP.01JALICE.1800000000000.{}", ticket_mac(&[1u8; 32], "01JGROUP", "01JALICE", 1_800_000_000_000)));
        assert_eq!(t, "01JGROUP.01JALICE.1800000000000.6vLjQVLlC8sUbM3fzKMWR7976ZzfZKJwwBeYKrUXvLc");
    }
}
