//! Domain D — key-packages, device-cert re-signing, and push tokens.
//!
//! **Owner-scoped** client writes (#419 §D), in the domain-A shape of [`crate::messages`].
//!
//! ## Authorization
//!
//! Every write binds `user_id = actor` ([`resolve_actor`]); on the no-auth path, the body actor.
//!
//! **Key-package CLAIM** is NOT owner-scoped: you claim someone else's package to add them.

use crate::error::Refusal;
use axum::{
    extract::State,
    response::Response,
};
use libsql::Connection;

use crate::error::AppError;
use crate::writes::{
    bad_request,
    gate,
    gate_and_parse,
    outcome_response,
    resolve_actor,
    RawRequest,
    WriteOutcome,
};
use crate::AppState;
use crate::leaf_cert;
use crate::util::b64_decode;

// Request bodies live in `pollis-api`, shared with pollis-core; re-exported here.
pub use pollis_api::devices::*;

/// POST /v1/key-packages — publish (insert-only, idempotent) packages for the actor's own device.
pub async fn publish_key_packages(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<PublishKeyPackagesBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<PublishKeyPackagesBody>(apply_publish_key_packages(&conn, authed.as_deref(), &parsed).await?)
}

/// INSERT OR IGNORE each key package bound to the actor; a mismatched body `user_id` is `Forbidden`.
pub async fn apply_publish_key_packages(
    conn: &Connection,
    authed: Option<&str>,
    body: &PublishKeyPackagesBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if let Some(why) = last_resort_shape_error(&body.packages) {
        return Ok(WriteOutcome::Invalid(why));
    }
    // Decode every package before touching the DB, so a bad blob writes nothing.
    let mut decoded: Vec<(&KeyPackageEntry, Vec<u8>)> = Vec::with_capacity(body.packages.len());
    for pkg in &body.packages {
        decoded.push((pkg, b64_decode(&pkg.key_package)?));
    }
    // #1851: every package must be the actor's own certified device, or none is stored.
    for (pkg, kp) in &decoded {
        if let Err(why) =
            refuse_uncertified_package(conn, &actor, &body.device_id, pkg, kp).await?
        {
            return Ok(WriteOutcome::Invalid(why));
        }
    }
    let tx = crate::db::write_tx(conn).await?;
    for (pkg, kp) in decoded {
        if pkg.last_resort {
            // A device has ONE last-resort package per suite (the partial
            // unique index enforces it). Publishing a new one replaces the old.
            tx.execute(
                "DELETE FROM mls_key_package \
                 WHERE user_id = ?1 AND device_id = ?2 AND ciphersuite = ?3 AND last_resort = 1",
                libsql::params![actor.clone(), body.device_id.clone(), pkg.suite()],
            )
            .await?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO mls_key_package \
             (ref_hash, user_id, key_package, device_id, ciphersuite, last_resort) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            libsql::params![
                pkg.ref_hash.clone(),
                actor.clone(),
                kp,
                body.device_id.clone(),
                pkg.suite(),
                i64::from(pkg.last_resort),
            ],
        )
        .await?;
    }
    // #2555: what this build can do, as it reports each time it publishes.
    tx.execute(
        "UPDATE user_device SET caps = ?3 WHERE user_id = ?1 AND device_id = ?2",
        libsql::params![actor.clone(), body.device_id.clone(), crate::secret_channels::caps_bits(&body.caps)],
    )
    .await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// #1851: a package is stored only if it is the publishing device's own,
/// filed under its real KeyPackageRef and suite, flagged last-resort exactly
/// when it carries the extension, and certified ([`leaf_cert`]).
async fn refuse_uncertified_package(
    conn: &Connection,
    actor: &str,
    device_id: &str,
    entry: &KeyPackageEntry,
    bytes: &[u8],
) -> anyhow::Result<Result<(), leaf_cert::Refusal>> {
    let kp = match leaf_cert::inspect_key_package(bytes) {
        Ok(kp) => kp,
        Err(why) => return Ok(Err(why)),
    };
    if kp.last_resort != entry.last_resort {
        return Ok(Err("last_resort does not match the key package"));
    }
    leaf_cert::check_published_key_package(
        conn,
        actor,
        device_id,
        &entry.ref_hash,
        entry.suite(),
        &kp,
    )
    .await
}

/// At most ONE last-resort package per suite per request (#1571): a clean 400, not a 500.
fn last_resort_shape_error(packages: &[KeyPackageEntry]) -> Option<&'static str> {
    let mut suites: Vec<i64> = packages
        .iter()
        .filter(|p| p.last_resort)
        .map(KeyPackageEntry::suite)
        .collect();
    let n = suites.len();
    suites.sort_unstable();
    suites.dedup();
    if suites.len() != n {
        return Some("more than one last-resort key package per ciphersuite");
    }
    None
}

/// POST /v1/key-packages/replenish — atomically clear this device's stale
/// unclaimed key packages and publish a fresh pool. One transaction so the pool
/// is never observed empty mid-refill.
pub async fn replenish_key_packages(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<ReplenishKeyPackagesBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<ReplenishKeyPackagesBody>(apply_replenish_key_packages(&conn, authed.as_deref(), &parsed).await?)
}

/// DELETE the actor's stale unclaimed packages for `device_id`, then INSERT the pool, atomically.
pub async fn apply_replenish_key_packages(
    conn: &Connection,
    authed: Option<&str>,
    body: &ReplenishKeyPackagesBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if let Some(why) = last_resort_shape_error(&body.packages) {
        return Ok(WriteOutcome::Invalid(why));
    }
    // Decode every package up front so a bad blob aborts before we touch the DB.
    let mut decoded: Vec<(String, Vec<u8>, i64, bool)> = Vec::with_capacity(body.packages.len());
    for pkg in &body.packages {
        let kp = b64_decode(&pkg.key_package)?;
        // #1851: refused before the stale pool is cleared, so a refusal leaves it as it was.
        if let Err(why) =
            refuse_uncertified_package(conn, &actor, &body.device_id, pkg, &kp).await?
        {
            return Ok(WriteOutcome::Invalid(why));
        }
        decoded.push((pkg.ref_hash.clone(), kp, pkg.suite(), pkg.last_resort));
    }
    // A rotation replaces only the SUITES it publishes; an empty request clears the whole device.
    let mut suites: Vec<i64> = decoded.iter().map(|(_, _, s, _)| *s).collect();
    suites.sort_unstable();
    suites.dedup();

    let tx = crate::db::write_tx(conn).await?;
    // Remove THIS device's unclaimed packages (their keys may be gone), plus legacy NULL-device rows.
    // Including the last-resort package (#1571); a current client sends a fresh one alongside.
    if suites.is_empty() {
        tx.execute(
            "DELETE FROM mls_key_package WHERE user_id = ?1 AND claimed = 0 \
             AND (device_id = ?2 OR device_id IS NULL)",
            libsql::params![actor.clone(), body.device_id.clone()],
        )
        .await?;
    }
    for suite in &suites {
        tx.execute(
            "DELETE FROM mls_key_package WHERE user_id = ?1 AND claimed = 0 \
             AND (device_id = ?2 OR device_id IS NULL) AND ciphersuite = ?3",
            libsql::params![actor.clone(), body.device_id.clone(), *suite],
        )
        .await?;
    }
    for (ref_hash, kp, suite, last_resort) in &decoded {
        tx.execute(
            "INSERT OR IGNORE INTO mls_key_package \
             (ref_hash, user_id, key_package, device_id, ciphersuite, last_resort) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            libsql::params![
                ref_hash.clone(),
                actor.clone(),
                kp.clone(),
                body.device_id.clone(),
                *suite,
                i64::from(*last_resort),
            ],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// How far back the durable claim budget counts.
const CLAIM_WINDOW_SECS: i64 = 3600;

/// Claims one account may make against ONE other account's pool per
/// [`CLAIM_WINDOW_SECS`].
const CLAIM_MAX_PER_PAIR: i64 = 60;

/// Claims ALL accounts together may make against one target device's pool per
/// [`CLAIM_WINDOW_SECS`]. The pair budget catches one attacker; this catches a
/// handful of accounts splitting the work between them.
const CLAIM_MAX_PER_TARGET: i64 = 300;

/// The result of a key-package claim.
///
/// `NoKeyPackage` is normal control flow (404); the two refusals are about the CALLER.
#[derive(Debug)]
pub enum ClaimOutcome {
    Claimed { ref_hash: String, key_package: Vec<u8> },
    NoKeyPackage,
    /// The claimer may not draw from this target's pool at all (→ 403).
    Forbidden,
    /// The claimer is over a durable claim budget (→ 429).
    RateLimited,
}

/// POST /v1/key-packages/claim — atomically claim one of a TARGET's unclaimed packages.
pub async fn claim_key_package(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let claimer = match gate(&state, &req).await? {
        Ok(c) => c,
        Err(resp) => return Ok(resp),
    };
    let parsed: ClaimKeyPackageBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    let conn = state.db.conn().await?;
    Ok(claim_outcome_response::<ClaimKeyPackageBody>(
        apply_claim_key_package(&conn, claimer.as_deref(), &parsed).await?,
    ))
}

/// Map a [`ClaimOutcome`] to its HTTP response (200 / 404 / 403 / 429).
pub fn claim_outcome_response<B>(outcome: ClaimOutcome) -> Response
where
    B: pollis_api::DsRequest<Response = ClaimKeyPackageResponse>,
{
    
    use axum::response::IntoResponse;
    use base64::Engine as _;
    match outcome {
        ClaimOutcome::Claimed { ref_hash, key_package } => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(key_package);
            crate::writes::ok_response::<B>(ClaimKeyPackageResponse {
                ref_hash,
                key_package: b64,
            })
        }
        ClaimOutcome::NoKeyPackage => Refusal::NoKeyPackage.into_response(),
        ClaimOutcome::Forbidden => crate::error::AuthRejection::Forbidden.into_response(),
        ClaimOutcome::RateLimited => Refusal::TooManyClaims.into_response(),
    }
}

/// May `claimer` draw from `target`'s key-package pool at all?
///
/// Claiming is cross-account by construction, so the gate cannot be "the target is you".
///
/// A pool is five one-way claims, so any unblocked stranger could empty it.
///
/// So the two must share a conversation's DESIRED ROSTER (or be one account):
///
///   * group invite: the invitee is in the roster before accepting;
///   * join-request approval and invite-link redemption write the member row
///     first, then the client reconciles;
///   * DM: `/v1/dm/create` writes every member row before the client reconciles;
///   * suite migration — the roster is the group's existing members;
///   * a user's own second device — `claimer == target`.
///
/// The block check stays underneath it: being in a roster with someone you have
/// since blocked is not a license to drain their pool.
///
/// An inviter can still claim, but visibly and rate-limited; last-resort packages (#1571) do the rest.
async fn may_claim_from(
    conn: &Connection,
    claimer: &str,
    target: &str,
) -> anyhow::Result<bool> {
    if claimer == target {
        return Ok(true);
    }
    // #1182: a bot's devices are reachable only by admins of its group, who
    // add it to that group — not by every member who shares its roster.
    if crate::bots::is_bot(conn, target).await? {
        return crate::bots::is_admin_of_bot(conn, claimer, target).await;
    }
    if crate::profile::is_blocked_either_way(conn, claimer, target).await? {
        return Ok(false);
    }
    shares_a_desired_roster(conn, claimer, target).await
}

/// Do these two accounts sit in any one conversation's desired roster?
///
/// Groups (pending invitees count, either direction) and DM channels.
async fn shares_a_desired_roster(
    conn: &Connection,
    a: &str,
    b: &str,
) -> anyhow::Result<bool> {
    // Four EXISTS legs, not a `UNION` CTE, so `idx_gm_user` / `idx_invite_invitee` are used.
    // No `status` filter on `group_invite`: this must agree with `directory::desired_roster`.
    let mut rows = conn
        .query(
            "SELECT 1 WHERE \
                EXISTS (SELECT 1 FROM group_member ga \
                        JOIN group_member gb ON gb.group_id = ga.group_id \
                        WHERE ga.user_id = ?1 AND gb.user_id = ?2) \
             OR EXISTS (SELECT 1 FROM group_member ga \
                        JOIN group_invite gi ON gi.group_id = ga.group_id \
                        WHERE ga.user_id = ?1 AND gi.invitee_id = ?2) \
             OR EXISTS (SELECT 1 FROM group_invite gi \
                        JOIN group_member gb ON gb.group_id = gi.group_id \
                        WHERE gi.invitee_id = ?1 AND gb.user_id = ?2) \
             OR EXISTS (SELECT 1 FROM group_invite gi \
                        JOIN group_invite gj ON gj.group_id = gi.group_id \
                        WHERE gi.invitee_id = ?1 AND gj.invitee_id = ?2) \
             OR EXISTS (SELECT 1 FROM dm_channel_member da \
                        JOIN dm_channel_member db ON db.dm_channel_id = da.dm_channel_id \
                        WHERE da.user_id = ?1 AND db.user_id = ?2) \
             LIMIT 1",
            libsql::params![a.to_string(), b.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// Recent claims by `claimer` against `target`, and against that target device
/// from everyone.
async fn recent_claims(
    conn: &Connection,
    claimer: &str,
    body: &ClaimKeyPackageBody,
) -> anyhow::Result<(i64, i64)> {
    let cutoff = format!("-{CLAIM_WINDOW_SECS} seconds");
    let mut rows = conn
        .query(
            "SELECT \
                 COUNT(*) FILTER (WHERE claimer_id = ?1), \
                 COUNT(*) FILTER (WHERE ?3 IS NULL OR target_device_id = ?3) \
             FROM mls_key_package_claim \
             WHERE target_user_id = ?2 \
               AND datetime(claimed_at) > datetime('now', ?4)",
            libsql::params![
                claimer.to_string(),
                body.target_user_id.clone(),
                body.target_device_id.clone(),
                cutoff,
            ],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => (row.get(0)?, row.get(1)?),
        None => (0, 0),
    })
}

/// Delete claim records older than [`CLAIM_WINDOW_SECS`]: the budget counts
/// only that window, so nothing reads an older row. Run by the retention sweep.
/// Returns the number of rows deleted.
pub async fn sweep_key_package_claims(conn: &Connection) -> anyhow::Result<u64> {
    let cutoff = format!("-{CLAIM_WINDOW_SECS} seconds");
    Ok(conn
        .execute(
            "DELETE FROM mls_key_package_claim \
             WHERE datetime(claimed_at) <= datetime('now', ?1)",
            libsql::params![cutoff],
        )
        .await?)
}

/// Atomically claim one unclaimed package for the target: oldest first, requested suite (default PQ).
///
/// Exactly one winner per row: the `WHERE claimed = 0` subquery runs under the single writer.
///
/// A claim is a ONE-WAY flip, so it costs the claimer:
///
///   * it must be allowed to reach the target at all ([`may_claim_from`]);
///   * a DURABLE per-(claimer, target) and per-device budget (`mls_key_package_claim`, #847);
///   * only SUCCESSFUL claims count, so an empty pool doesn't lock out honest adders.
///
/// `claimer` is `None` only on the no-auth path, which skips the budget.
///
/// #1851: a package is handed out only while its leaf is certified right now
/// ([`leaf_cert::leaf_verdict`]), checked lazily at claim time, so rows stored
/// before the publish-time check are judged by the same rule. One that fails
/// is skipped, not deleted or spent: if its device's cert is put right (a
/// re-sign after an identity reset), the package is served again.
pub async fn apply_claim_key_package(
    conn: &Connection,
    claimer: Option<&str>,
    body: &ClaimKeyPackageBody,
) -> anyhow::Result<ClaimOutcome> {
    apply_claim_key_package_with(conn, claimer, body, leaf_cert::LeafCheck::Enforce).await
}

/// Most packages one claim skips as uncertified before answering `NoKeyPackage`.
const CLAIM_MAX_SKIPPED: usize = 16;

/// [`apply_claim_key_package`] with the leaf check selectable. Production
/// always enforces; [`leaf_cert::LeafCheck::Skip`] is for the integration
/// harness, to model a DS that serves whatever is in the table.
pub async fn apply_claim_key_package_with(
    conn: &Connection,
    claimer: Option<&str>,
    body: &ClaimKeyPackageBody,
    check: leaf_cert::LeafCheck,
) -> anyhow::Result<ClaimOutcome> {
    if let Some(claimer) = claimer {
        if !may_claim_from(conn, claimer, &body.target_user_id).await? {
            return Ok(ClaimOutcome::Forbidden);
        }
        let (by_pair, by_target) = recent_claims(conn, claimer, body).await?;
        if by_pair >= CLAIM_MAX_PER_PAIR || by_target >= CLAIM_MAX_PER_TARGET {
            return Ok(ClaimOutcome::RateLimited);
        }
    }

    let suite = body.ciphersuite.unwrap_or(CIPHERSUITE_PQ);
    let mut claimed = None;
    let mut skipped: Vec<String> = Vec::new();
    while skipped.len() < CLAIM_MAX_SKIPPED {
        let Some((ref_hash, key_package)) = oldest_regular(conn, body, suite, &skipped).await? else {
            break;
        };
        if !serveable(conn, body, &key_package, check).await? {
            skipped.push(ref_hash);
            continue;
        }
        // The one-way flip; a concurrent claimer may have taken it since the read.
        if flip_claimed(conn, &ref_hash).await? {
            claimed = Some((ref_hash, key_package));
            break;
        }
    }
    // Empty pool: fall back to the last-resort package (#1571), read, never flipped. Device-scoped only.
    if claimed.is_none() {
        if let Some(device_id) = &body.target_device_id {
            if let Some(hit) =
                last_resort_package(conn, &body.target_user_id, device_id, suite).await?
            {
                if serveable(conn, body, &hit.1, check).await? {
                    claimed = Some(hit);
                }
            }
        }
    }

    let Some((ref_hash, key_package)) = claimed else {
        return Ok(ClaimOutcome::NoKeyPackage);
    };

    if let Some(claimer) = claimer {
        conn.execute(
            "INSERT INTO mls_key_package_claim \
                 (id, claimer_id, target_user_id, target_device_id) \
             VALUES (?1, ?2, ?3, ?4)",
            libsql::params![
                ulid::Ulid::new().to_string(),
                claimer.to_string(),
                body.target_user_id.clone(),
                body.target_device_id.clone(),
            ],
        )
        .await?;
    }

    Ok(ClaimOutcome::Claimed {
        ref_hash,
        key_package,
    })
}

/// May this claimed package go to the claimer (#1851)? Its leaf must be the
/// target the claim named, and still certified.
async fn serveable(
    conn: &Connection,
    body: &ClaimKeyPackageBody,
    key_package: &[u8],
    check: leaf_cert::LeafCheck,
) -> anyhow::Result<bool> {
    if check == leaf_cert::LeafCheck::Skip {
        return Ok(true);
    }
    let Some(leaf) = leaf_cert::stored_key_package_leaf(key_package) else {
        return Ok(false);
    };
    if leaf.user_id != body.target_user_id {
        return Ok(false);
    }
    if let Some(device_id) = &body.target_device_id {
        if &leaf.device_id != device_id {
            return Ok(false);
        }
    }
    Ok(leaf_cert::leaf_verdict(conn, &leaf).await?.is_ok())
}

/// The OLDEST unclaimed REGULAR package for the target, outside `skip`: the
/// pre-#1571 claim order, narrowed to `last_resort = 0` so the pool is spent
/// before the package that never may be. A read; [`flip_claimed`] claims it.
async fn oldest_regular(
    conn: &Connection,
    body: &ClaimKeyPackageBody,
    suite: i64,
    skip: &[String],
) -> anyhow::Result<Option<(String, Vec<u8>)>> {
    let skip = serde_json::to_string(skip)?;
    let mut rows = conn
        .query(
            "SELECT ref_hash, key_package FROM mls_key_package \
             WHERE user_id = ?1 AND (?2 IS NULL OR device_id = ?2) AND claimed = 0 \
               AND ciphersuite = ?3 AND last_resort = 0 \
               AND ref_hash NOT IN (SELECT value FROM json_each(?4)) \
             ORDER BY created_at ASC LIMIT 1",
            libsql::params![body.target_user_id.clone(), body.target_device_id.clone(), suite, skip],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some((row.get::<String>(0)?, row.get::<Vec<u8>>(1)?)),
        None => None,
    })
}

/// Atomically claim one package: exactly one claimer flips a row, since the
/// `claimed = 0` guard runs under the single writer. `false`: someone else won.
async fn flip_claimed(conn: &Connection, ref_hash: &str) -> anyhow::Result<bool> {
    let flipped = conn
        .execute(
            "UPDATE mls_key_package SET claimed = 1 \
             WHERE ref_hash = ?1 AND claimed = 0 AND last_resort = 0",
            libsql::params![ref_hash.to_string()],
        )
        .await?;
    Ok(flipped == 1)
}

/// The device's last-resort package in `suite` (#1571); a plain SELECT, so it serves repeatedly.
async fn last_resort_package(
    conn: &Connection,
    user_id: &str,
    device_id: &str,
    suite: i64,
) -> anyhow::Result<Option<(String, Vec<u8>)>> {
    let mut rows = conn
        .query(
            "SELECT ref_hash, key_package FROM mls_key_package \
             WHERE user_id = ?1 AND device_id = ?2 AND ciphersuite = ?3 \
               AND last_resort = 1 \
             LIMIT 1",
            libsql::params![user_id.to_string(), device_id.to_string(), suite],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some((row.get::<String>(0)?, row.get::<Vec<u8>>(1)?)),
        None => None,
    })
}

/// POST /v1/devices/resign — re-stamp the cross-signing certs the client signed
/// (with the account identity key) onto the actor's own `user_device` rows after
/// an identity rotation. Does NOT touch `mls_signature_pub` — only the cert
/// columns — so it cannot change any device's auth credential.
pub async fn resign_device_certs(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<ResignDeviceCertsBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = apply_resign_device_certs(&conn, authed.as_deref(), &parsed).await?;
    // Evict the user's cached pubkeys (#658), in case this ever touches the key columns.
    if let Ok(owner) = resolve_actor(authed.as_deref(), parsed.user_id.as_deref()) {
        state.device_keys.invalidate_user(&owner);
    }
    outcome_response::<ResignDeviceCertsBody>(outcome)
}

/// UPDATE each device's cert columns, scoped `WHERE device_id = ? AND user_id = actor`.
pub async fn apply_resign_device_certs(
    conn: &Connection,
    authed: Option<&str>,
    body: &ResignDeviceCertsBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    let tx = crate::db::write_tx(conn).await?;
    for cert in &body.certs {
        let cert_bytes = b64_decode(&cert.device_cert)?;
        tx.execute(
            "UPDATE user_device \
             SET device_cert = ?1, cert_issued_at = ?2, cert_identity_version = ?3 \
             WHERE device_id = ?4 AND user_id = ?5",
            libsql::params![
                cert_bytes,
                cert.cert_issued_at.clone(),
                cert.cert_identity_version,
                cert.device_id.clone(),
                actor.clone(),
            ],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// POST /v1/push-tokens — upsert this device's Expo push token. Keyed on the
/// token (unique per install), so re-registering after an account switch
/// reassigns ownership rather than duplicating (when the install proves it is
/// the holder, #2219).
pub async fn register_push_token(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    // #1090: the device id comes from the verified credential, never the body.
    let (authed, cred) = match crate::writes::gate_or_session_kind(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let parsed: PushTokenBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    let device_id = match &cred {
        crate::writes::GateCredential::Signature { device_id }
        | crate::writes::GateCredential::Session { device_id } => Some(device_id.as_str()),
        crate::writes::GateCredential::None => None,
    };
    let conn = state.db.conn().await?;
    outcome_response::<PushTokenBody>(
        apply_register_push_token(&conn, authed.as_deref(), device_id, &parsed).await?,
    )
}

/// Push tokens kept per user (#1090); extras are reinstall churn.
pub const PUSH_TOKENS_PER_USER: i64 = 10;

/// Whether `token` is shaped like the Expo push token this fan-out can actually
/// deliver to (`push::EXPO_ENDPOINT` takes nothing else).
///
/// Shape-only: it can't tell live from dead, but refuses junk that would pad fan-out.
pub fn is_expo_push_token(token: &str) -> bool {
    let inner = token
        .strip_prefix("ExponentPushToken[")
        .or_else(|| token.strip_prefix("ExpoPushToken["))
        .and_then(|rest| rest.strip_suffix(']'));
    match inner {
        // Expo's opaque id: non-empty, bounded, and no structural characters.
        Some(id) => {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        }
        None => false,
    }
}

/// Whether `secret` is shaped like an install secret (#2219): bounded base64url.
pub fn is_push_install_secret(secret: &str) -> bool {
    (pollis_api::devices::PUSH_INSTALL_SECRET_MIN_LEN..=pollis_api::devices::PUSH_INSTALL_SECRET_MAX_LEN)
        .contains(&secret.len())
        && secret
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Upsert the push token with `user_id = actor`.
///
/// #1090, three bounds on top of that:
///
/// * **Shape.** Non-Expo strings are refused.
/// * **Binding.** Another account may take a token over only from the install holding it:
///   one presenting the install secret whose hash the row keeps (#2219), or, for a row with
///   no hash, the device that registered it (legacy unbound rows adopt).
/// * **Cap.** At most [`PUSH_TOKENS_PER_USER`], oldest evicted first.
///
/// `caps` (#1599) is reduced to the known capabilities; anything else is dropped.
pub async fn apply_register_push_token(
    conn: &Connection,
    authed: Option<&str>,
    device_id: Option<&str>,
    body: &PushTokenBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if !is_expo_push_token(&body.token) {
        return Ok(WriteOutcome::Forbidden);
    }
    let presented = match body.install_secret.as_deref() {
        // What the DS keeps of it: the SHA-256, hex.
        Some(s) if is_push_install_secret(s) => Some(crate::broker::sha256_hex(s.as_bytes())),
        Some(_) => return Ok(WriteOutcome::Invalid("invalid install_secret")),
        None => None,
    };
    // #1182: a bot is reached through realtime, never a push (the schema
    // refuses its token row, too).
    if crate::bots::is_bot(conn, &actor).await? {
        return Ok(WriteOutcome::Forbidden);
    }

    // Who, if anyone, already holds this token.
    let mut rows = conn
        .query(
            "SELECT user_id, device_id, install_secret_hash FROM push_token WHERE token = ?1",
            libsql::params![body.token.clone()],
        )
        .await?;
    let existing: Option<(String, Option<String>, Option<String>)> = match rows.next().await? {
        Some(row) => Some((
            row.get(0)?,
            row.get::<Option<String>>(1)?,
            row.get::<Option<String>>(2)?,
        )),
        None => None,
    };
    drop(rows);

    if let Some((owner, bound_device, held_hash)) = &existing {
        let holder = match held_hash {
            // #2219: the install holding the token, whichever account it is signed into now.
            // A device id is per account, so it never says that.
            Some(held) => presented.as_deref().is_some_and(|p| {
                use subtle::ConstantTimeEq;
                bool::from(p.as_bytes().ct_eq(held.as_bytes()))
            }),
            // #1090, for a row no install secret has reached yet: the device that registered it.
            // `None` is a pre-#1090 row with no binding: adopt it.
            None => match (bound_device.as_deref(), device_id) {
                (Some(bound), Some(asking)) => bound == asking,
                (None, _) => true,
                (Some(_), None) => false,
            },
        };
        if owner != &actor && !holder {
            return Ok(WriteOutcome::Forbidden);
        }
    }

    // #1599: `caps` is overwritten on every register, never merged, so an install
    // that goes back to a build without the capability goes back to today's payload.
    conn.execute(
        "INSERT INTO push_token (token, user_id, platform, updated_at, device_id, caps, install_secret_hash) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(token) DO UPDATE SET \
             user_id = excluded.user_id, \
             platform = excluded.platform, \
             updated_at = excluded.updated_at, \
             device_id = COALESCE(excluded.device_id, push_token.device_id), \
             caps = excluded.caps, \
             install_secret_hash = COALESCE(excluded.install_secret_hash, push_token.install_secret_hash)",
        libsql::params![
            body.token.clone(),
            actor.clone(),
            body.platform.clone(),
            body.updated_at.clone(),
            device_id.map(|d| d.to_string()),
            crate::push::PushCaps::from_wire(&body.caps).bits(),
            presented,
        ],
    )
    .await?;

    // Cap with oldest-first eviction. Ordered by `updated_at` then `token` so the
    // victim is deterministic when several rows share a stamp.
    conn.execute(
        "DELETE FROM push_token WHERE user_id = ?1 AND token NOT IN ( \
             SELECT token FROM push_token WHERE user_id = ?1 \
             ORDER BY updated_at DESC, token DESC LIMIT ?2 \
         )",
        libsql::params![actor, PUSH_TOKENS_PER_USER],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

/// POST /v1/push-tokens/release — sign-out drops this install's push token (#2259), so the
/// signed-out account's pushes stop reaching the phone.
pub async fn release_push_token(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) =
        match crate::writes::gate_or_session_and_parse::<ReleasePushTokenBody>(&state, &req).await? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
    let conn = state.db.conn().await?;
    outcome_response::<ReleasePushTokenBody>(
        apply_release_push_token(&conn, authed.as_deref(), &parsed).await?,
    )
}

/// Delete the push token row that is both `body.token` AND held by the actor.
///
/// Scoped by both columns, so a caller can only ever drop its own token: another account's
/// row, or a token this account does not hold, matches nothing. Idempotent, and the answer
/// is the same whether or not a row went, so it tells the caller nothing about other rows.
pub async fn apply_release_push_token(
    conn: &Connection,
    authed: Option<&str>,
    body: &ReleasePushTokenBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    conn.execute(
        "DELETE FROM push_token WHERE token = ?1 AND user_id = ?2",
        libsql::params![body.token.clone(), actor],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}
