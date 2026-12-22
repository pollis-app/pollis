//! Domain B — groups / channels / membership / invites / join-requests.
//!
//! All domain-B tables live in the MAIN DB.
//!
//! ## Authorization (the security core)
//!
//! `gate` proves *which user* signed; each `apply_*` then proves they're allowed:
//!   - create group: the actor is the creator (`owner_id` bound to the signer).
//!   - create channel: the actor is a current member of the group.
//!   - update/delete channel, update/delete group, role change, member remove,
//!     invite create, join-request approve/reject: the actor's role is
//!     **re-derived server-side** from `group_member` and must be `admin` (member
//!     remove additionally allows self-removal).
//!   - invite accept/decline: the actor is the invitee (writes are scoped
//!     `invitee_id = :actor`).
//!   - leave group: the actor is a current member (removes only their own row).
//!   - join-request create: the actor is the requester, the group exists, and
//!     the actor is not already a member (#917).
//!
//! With `authed == None` (auth off) the role/identity checks are skipped.

use crate::error::Refusal;
use axum::{
    extract::State,
    response::{IntoResponse as _, Response},
};
use libsql::Connection;

use crate::error::{AppError, AuthRejection};
use crate::writes::{
    claim_conversation_id,
    conversation_id_taken,
    gate_and_parse,
    outcome_response,
    resolve_actor,
    ConversationKind,
    RawRequest,
    WriteOutcome,
};
use crate::AppState;

/// The opt-in default channels a new group can start with.
const DEFAULT_TEXT_CHANNEL_NAME: &str = "General";
const DEFAULT_VOICE_CHANNEL_NAME: &str = "Voice Chat";

// Request bodies live in `pollis-api`, shared with pollis-core.
pub use pollis_api::groups::*;

/// The actor's role in `group_id`, re-derived server-side from `group_member`.
/// `None` when the actor is not a member. Every admin-gated domain-B write
/// re-derives this rather than trusting any client-supplied role.
/// SQL shared with the client preflight (#942); the only group-role read in the DS (#875).
pub(crate) async fn group_role(
    conn: &Connection,
    group_id: &str,
    user_id: &str,
) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            pollis_schema::authz::GROUP_ROLE_SQL,
            libsql::params![group_id.to_string(), user_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get::<String>(0)?),
        None => None,
    })
}

/// True when the actor is a current member of `group_id` (re-derived server-side).
pub(crate) async fn is_member(
    conn: &Connection,
    group_id: &str,
    user_id: &str,
) -> anyhow::Result<bool> {
    Ok(group_role(conn, group_id, user_id).await?.is_some())
}

/// True when the actor is a current admin of `group_id` (re-derived server-side).
pub(crate) async fn is_admin(conn: &Connection, group_id: &str, user_id: &str) -> anyhow::Result<bool> {
    Ok(group_role(conn, group_id, user_id).await?.as_deref() == Some("admin"))
}

/// True when `group_id` names a real group.
/// Needed because `foreign_keys=OFF`: `REFERENCES groups(id)` rejects nothing (#917).
pub(crate) async fn group_exists(conn: &Connection, group_id: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            pollis_schema::authz::GROUP_EXISTS_SQL,
            libsql::params![group_id.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// The group that owns a channel, or `None` if the channel doesn't exist.
pub(crate) async fn channel_group_id(conn: &Connection, channel_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT group_id FROM channels WHERE id = ?1",
            libsql::params![channel_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get::<String>(0)?),
        None => None,
    })
}

/// Add `user_id` to `group_id` as a plain member and seed their per-(channel,
/// device) watermarks.
async fn add_member_rows(conn: &Connection, group_id: &str, user_id: &str) -> anyhow::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO group_member (group_id, user_id, role) VALUES (?1, ?2, 'member')",
        libsql::params![group_id.to_string(), user_id.to_string()],
    )
    .await?;
    // Seeded with the membership, in its transaction, so pre-join messages
    // (the first accepted loss) don't block envelope GC (#685, #720, #908).
    // Not best-effort: a join without its seed must not commit.
    conn
        .execute(
            "INSERT OR IGNORE INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at)
             SELECT c.id, ?1, ud.device_id, ?3,
                    COALESCE((SELECT next_seq FROM conversation_seq WHERE conversation_id = c.id), 0),
                    datetime('now')
             FROM channels c
             JOIN user_device ud ON ud.user_id = ?1 AND ud.revoked_at IS NULL
             WHERE c.group_id = ?2 AND c.visibility = 'public'",
            libsql::params![
                user_id.to_string(),
                group_id.to_string(),
                crate::messages::seeded_watermark_cursor()
            ],
        )
        .await?;
    Ok(())
}

/// Seed a NEW channel's watermark for every live, certified device of every
/// group member, at its start (no counter yet: 0), in the transaction that
/// creates it. A device that has not published its cert yet is not real yet
/// (#1092); its first publish seeds it, as a new device.
///
/// Each of those devices is owed every envelope the channel will ever hold.
/// The row says so (0 = fetch everything, exactly what a missing row meant),
/// and makes the device pin the channel's retention under the #720 bound from
/// the start, so no later seed can place its cursor past mail it never
/// fetched: every seed is `INSERT OR IGNORE`, and this row is already there.
async fn seed_new_channel_watermarks(
    conn: &Connection,
    channel_id: &str,
    group_id: &str,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO conversation_watermark \
             (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
         SELECT ?1, gm.user_id, ud.device_id, ?3, \
                COALESCE((SELECT next_seq FROM conversation_seq WHERE conversation_id = ?1), 0), \
                datetime('now') \
         FROM group_member gm \
         JOIN user_device ud ON ud.user_id = gm.user_id AND ud.revoked_at IS NULL \
                            AND ud.mls_signature_pub IS NOT NULL \
         WHERE gm.group_id = ?2",
        libsql::params![
            channel_id.to_string(),
            group_id.to_string(),
            crate::messages::seeded_watermark_cursor()
        ],
    )
    .await?;
    Ok(())
}

pub async fn create_group(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateGroupBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<CreateGroupBody>(apply_create_group(&conn, authed.as_deref(), &parsed).await?)
}

/// INSERT the group, its creator's admin `group_member`, and any default
/// channels — all in one transaction. Authz: a signed request may only create a
/// group it owns (`owner_id` bound to the signer).
pub async fn apply_create_group(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateGroupBody,
) -> anyhow::Result<WriteOutcome> {
    let owner = match resolve_actor(authed, body.owner_id.as_deref()) {
        Ok(o) => o,
        Err(o) => return Ok(o),
    };
    // #1182: a bot creates no group (the schema refuses it as owner, too).
    if crate::bots::is_bot(conn, &owner).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // All these ids are attacker-chosen (#879, #880).
    let mut claims: Vec<(&str, ConversationKind)> =
        vec![(body.id.as_str(), ConversationKind::Group)];
    for channel_id in [
        body.default_text_channel_id.as_deref(),
        body.default_voice_channel_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        claims.push((channel_id, ConversationKind::Channel));
    }
    for (i, (id, _)) in claims.iter().enumerate() {
        // `is_member` ORs across kinds, so a reused id grants membership.
        if conversation_id_taken(conn, id).await? {
            return Ok(WriteOutcome::Forbidden);
        }
        // Refuse one request naming the same id twice.
        if claims[..i].iter().any(|(seen, _)| seen == id) {
            return Ok(WriteOutcome::Forbidden);
        }
    }

    // #1095: a group name reaches every member's notification banner. A 403 is
    // the answer this function already gives a malformed request (see the
    // duplicate-claim branch above).
    if !crate::profile::is_valid_display_name(&body.name) {
        return Ok(WriteOutcome::Forbidden);
    }

    let tx = crate::db::write_tx(conn).await?;
    // Claim the ids in the SAME transaction as the rows they name, so a claim
    // the registry refuses takes the whole creation with it.
    for (id, kind) in &claims {
        claim_conversation_id(&tx, id, *kind).await?;
    }
    tx.execute(
        "INSERT INTO groups (id, name, description, owner_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        libsql::params![
            body.id.clone(),
            body.name.clone(),
            body.description.clone(),
            owner.clone(),
            body.created_at.clone(),
        ],
    )
    .await?;
    tx.execute(
        "INSERT INTO group_member (group_id, user_id, role) VALUES (?1, ?2, 'admin')",
        libsql::params![body.id.clone(), owner.clone()],
    )
    .await?;
    for (channel_id, name, kind) in [
        (&body.default_text_channel_id, DEFAULT_TEXT_CHANNEL_NAME, "text"),
        (&body.default_voice_channel_id, DEFAULT_VOICE_CHANNEL_NAME, "voice"),
    ] {
        let Some(channel_id) = channel_id else {
            continue;
        };
        // #2523: assigned in the transaction, so the second default sees the first.
        let slug = crate::channel_slug::assign_slug(&tx, &body.id, name, None).await?;
        tx.execute(
            "INSERT INTO channels (id, group_id, name, description, channel_type, slug) \
             VALUES (?1, ?2, ?3, NULL, ?4, ?5)",
            libsql::params![channel_id.clone(), body.id.clone(), name, kind, slug],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn update_group(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<UpdateGroupBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // Return the updated row so the client needn't re-read it (#987).
    match apply_update_group(&conn, authed.as_deref(), &parsed).await? {
        WriteOutcome::Forbidden => Ok(AuthRejection::Forbidden.into_response()),
        WriteOutcome::EpochBehind {
            head_generation,
            head_epoch,
        } => Ok(crate::writes::epoch_behind_response(head_generation, head_epoch)),
        WriteOutcome::Invalid(msg) => Ok(crate::writes::bad_request(msg)),
        WriteOutcome::Ok => match crate::directory::group_row(&conn, &parsed.group_id).await? {
            Some(g) => Ok(crate::writes::ok_response::<UpdateGroupBody>(
                UpdatedGroup::Ok {
                    id: g.id,
                    name: g.name,
                    description: g.description,
                    owner_id: g.owner_id,
                    created_at: g.created_at,
                },
            )),
            None => Err(AppError(anyhow::anyhow!(
                "group {} vanished between its update and its read-back",
                parsed.group_id
            ))),
        },
    }
}

/// Update a group's mutable settings. Authz: the actor is a re-derived admin.
pub async fn apply_update_group(
    conn: &Connection,
    authed: Option<&str>,
    body: &UpdateGroupBody,
) -> anyhow::Result<WriteOutcome> {
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(o) => return Ok(o),
    };
    if authed.is_some() && !is_admin(conn, &body.group_id, &requester).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    if let Some(n) = &body.name {
        // #1095: same bound on rename as on create, or the rule is a formality.
        if !crate::profile::is_valid_display_name(n) {
            return Ok(WriteOutcome::Forbidden);
        }
        conn.execute(
            "UPDATE groups SET name = ?1 WHERE id = ?2",
            libsql::params![n.clone(), body.group_id.clone()],
        )
        .await?;
    }
    if let Some(d) = &body.description {
        conn.execute(
            "UPDATE groups SET description = ?1 WHERE id = ?2",
            libsql::params![d.clone(), body.group_id.clone()],
        )
        .await?;
    }
    if let Some(u) = &body.icon_url {
        conn.execute(
            "UPDATE groups SET icon_url = ?1 WHERE id = ?2",
            libsql::params![u.clone(), body.group_id.clone()],
        )
        .await?;
    }
    Ok(WriteOutcome::Ok)
}

pub async fn delete_group(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<DeleteGroupBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // #1182: the group's bots go with it.
    let bots = crate::bots::bots_of_group(&conn, &parsed.group_id).await?;
    let (outcome, dead_conversations) =
        apply_delete_group(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, WriteOutcome::Ok) && !dead_conversations.is_empty() {
        let log_conn = state.log_db.conn().await?;
        crate::teardown::purge_conversation_log(&log_conn, &dead_conversations).await?;
    }
    crate::account::evict_deleted_bots(&state, &conn, &bots).await?;
    outcome_response::<DeleteGroupBody>(outcome)
}

/// Delete a group and everything belonging to it, in one transaction. Authz:
/// admin.
///
/// Returns the destroyed conversation ids for the caller's post-commit
/// commit-log purge.
pub async fn apply_delete_group(
    conn: &Connection,
    authed: Option<&str>,
    body: &DeleteGroupBody,
) -> anyhow::Result<(WriteOutcome, Vec<String>)> {
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(o) => return Ok((o, Vec::new())),
    };
    if authed.is_some() && !is_admin(conn, &body.group_id, &requester).await? {
        return Ok((WriteOutcome::Forbidden, Vec::new()));
    }
    let tx = crate::db::write_tx(conn).await?;
    let mut dead = crate::teardown::purge_group(&tx, &body.group_id).await?;
    tx.commit().await?;
    dead.push(body.group_id.clone());
    Ok((WriteOutcome::Ok, dead))
}

pub async fn leave_group(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LeaveGroupBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // Read rooms BEFORE the leave: an empty group's teardown deletes its `channels` rows.
    let rooms = crate::broker::group_rooms(&conn, &parsed.group_id).await?;
    // #1182: the last person out takes the group's bots with it.
    let bots = crate::bots::bots_of_group(&conn, &parsed.group_id).await?;
    let (outcome, dead_conversations, left_secret) =
        apply_leave_group_noting(&conn, authed.as_deref(), &parsed).await?;
    crate::account::evict_deleted_bots(&state, &conn, &bots).await?;
    if matches!(outcome, WriteOutcome::Ok) && !dead_conversations.is_empty() {
        let log_conn = state.log_db.conn().await?;
        crate::teardown::purge_conversation_log(&log_conn, &dead_conversations).await?;
    }
    // #2555: the secret channels it left that still have members remove its leaves.
    let surviving: Vec<String> =
        left_secret.into_iter().filter(|c| !dead_conversations.contains(c)).collect();
    crate::secret_channels::spawn_leave_wakes(&state, surviving);
    // Same reason as `remove_member`: leaving deletes the membership row, not
    // the LiveKit session that row authorized.
    if matches!(outcome, WriteOutcome::Ok) {
        if let Some(user) = authed.clone().or_else(|| parsed.user_id.clone()) {
            crate::broker::evict_user_from_rooms(&state, &rooms, &user).await;
        }
    }
    outcome_response::<LeaveGroupBody>(outcome)
}

/// Remove the actor's own membership; if the group is now empty, tear it down.
/// Authz: the actor is a current member (a signed request may only remove its
/// OWN row — `user_id` is bound to the signer).
pub async fn apply_leave_group(
    conn: &Connection,
    authed: Option<&str>,
    body: &LeaveGroupBody,
) -> anyhow::Result<(WriteOutcome, Vec<String>)> {
    let (outcome, dead, _) = apply_leave_group_noting(conn, authed, body).await?;
    Ok((outcome, dead))
}

/// [`apply_leave_group`], also answering the secret channels (#2555) the leaver was in.
pub async fn apply_leave_group_noting(
    conn: &Connection,
    authed: Option<&str>,
    body: &LeaveGroupBody,
) -> anyhow::Result<(WriteOutcome, Vec<String>, Vec<String>)> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok((o, Vec::new(), Vec::new())),
    };
    if authed.is_some() && group_role(conn, &body.group_id, &user).await?.is_none() {
        return Ok((WriteOutcome::Forbidden, Vec::new(), Vec::new()));
    }
    // #1182: a bot leaves its group only by being deleted.
    if crate::bots::is_bot(conn, &user).await? {
        return Ok((WriteOutcome::Forbidden, Vec::new(), Vec::new()));
    }
    let tx = crate::db::write_tx(conn).await?;
    // #2555: out of every secret channel of the group first, explicitly.
    let left_secret = crate::secret_channels::leave_all_in_group(&tx, &body.group_id, &user).await?;
    // #294: and out of its roles.
    crate::roles::leave_all_in_group(&tx, &body.group_id, &user).await?;
    tx.execute(
        "DELETE FROM group_member WHERE group_id = ?1 AND user_id = ?2",
        libsql::params![body.group_id.clone(), user.clone()],
    )
    .await?;
    // #1874: senders re-check their tree before they next seal here.
    crate::directory::bump_membership_version(&tx, &body.group_id).await?;
    // The leaver's channel mutes (#1431) go with the membership they hung on.
    crate::teardown::purge_member_channel_mutes(&tx, &body.group_id, &user).await?;
    // People only (#1182): a group left with nothing but its bots goes too.
    let mut survivors = tx
        .query(
            "SELECT 1 FROM group_member gm WHERE gm.group_id = ?1 \
             AND NOT EXISTS (SELECT 1 FROM bot b WHERE b.user_id = gm.user_id) LIMIT 1",
            libsql::params![body.group_id.clone()],
        )
        .await?;
    let group_is_empty = survivors.next().await?.is_none();
    drop(survivors);
    let dead = if group_is_empty {
        let mut dead = crate::teardown::purge_group(&tx, &body.group_id).await?;
        dead.push(body.group_id.clone());
        dead
    } else {
        // The last member out of a secret channel deletes it (#2555).
        crate::secret_channels::reap_emptied(&tx, &left_secret).await?
    };
    tx.commit().await?;
    Ok((WriteOutcome::Ok, dead, left_secret))
}

pub async fn create_channel(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateChannelBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // #2555: a secret channel's first members must each have a device that can show it. Asked
    // only for a member of the group naming the group's own people: never an oracle.
    if parsed.visibility.as_deref() == Some("secret") {
        if let Ok(actor) = resolve_actor(authed.as_deref(), parsed.creator_id.as_deref()) {
            if is_member(&conn, &parsed.group_id, &actor).await?
                && crate::secret_channels::all_human_group_members(&conn, &parsed.group_id, &parsed.member_ids).await?
            {
                let behind = crate::secret_channels::users_needing_update(&conn, &parsed.member_ids).await?;
                if !behind.is_empty() {
                    return Ok(crate::secret_channels::needs_update_response(behind));
                }
            }
        }
    }
    match apply_create_channel(&conn, authed.as_deref(), &parsed).await? {
        // #2523: answer with the slug the DS chose, which the client cannot predict.
        WriteOutcome::Ok => {
            let slug = match channel_row(&conn, &parsed.id).await? {
                Some(UpdatedChannel::Ok { slug, .. }) => slug,
                None => None,
            };
            Ok(crate::writes::ok_response::<CreateChannelBody>(
                pollis_api::groups::CreatedChannel::Ok { slug },
            ))
        }
        WriteOutcome::Forbidden => Ok(AuthRejection::Forbidden.into_response()),
        WriteOutcome::EpochBehind {
            head_generation,
            head_epoch,
        } => Ok(crate::writes::epoch_behind_response(head_generation, head_epoch)),
        WriteOutcome::Invalid(msg) => Ok(crate::writes::bad_request(msg)),
    }
}

/// INSERT a channel. Authz: the actor is a current member of the owning group.
///
/// A secret channel (#2555) is created with its members in the same transaction: the creator
/// and `member_ids`, each a human member of the group. Nobody else is ever on it.
pub async fn apply_create_channel(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateChannelBody,
) -> anyhow::Result<WriteOutcome> {
    let creator = match resolve_actor(authed, body.creator_id.as_deref()) {
        Ok(c) => c,
        Err(o) => return Ok(o),
    };
    if authed.is_some() && group_role(conn, &body.group_id, &creator).await?.is_none() {
        return Ok(WriteOutcome::Forbidden);
    }
    let secret = match body.visibility.as_deref() {
        None | Some("public") => false,
        Some("secret") => true,
        Some(_) => return Ok(WriteOutcome::Invalid("visibility must be public or secret")),
    };
    // Everyone the secret channel starts with, the creator first.
    let mut members: Vec<String> = Vec::new();
    if secret {
        if body.member_ids.len() > crate::secret_channels::MAX_MEMBERS_PER_REQUEST {
            return Ok(WriteOutcome::Invalid("member_ids out of range"));
        }
        members.push(creator.clone());
        for m in &body.member_ids {
            if !members.contains(m) {
                members.push(m.clone());
            }
        }
        if !crate::secret_channels::all_human_group_members(conn, &body.group_id, &members).await? {
            return Ok(WriteOutcome::Forbidden);
        }
        // The creator included: an older build making one is refused (#2555).
        if !crate::secret_channels::users_needing_update(conn, &members).await?.is_empty() {
            return Ok(WriteOutcome::Forbidden);
        }
    } else if !body.member_ids.is_empty() {
        return Ok(WriteOutcome::Invalid("member_ids are for a secret channel"));
    }
    // #2581: giving a secret channel to roles is an admin's, as every role write is.
    if !body.role_ids.is_empty() {
        if !secret {
            return Ok(WriteOutcome::Invalid("role_ids are for a secret channel"));
        }
        if authed.is_some() && !is_admin(conn, &body.group_id, &creator).await? {
            return Ok(WriteOutcome::Forbidden);
        }
        if let Some(refused) =
            crate::secret_channels::check_role_ids(conn, &body.group_id, &body.role_ids).await?
        {
            return Ok(refused);
        }
    }
    // A Discord move's secret channel: made by an admin, for a move in review (#2555).
    if body.discord_move {
        if !secret {
            return Ok(WriteOutcome::Invalid("discord_move is for a secret channel"));
        }
        let in_review = crate::ingest::read_move(conn, &body.group_id)
            .await?
            .is_some_and(|m| m.state == pollis_api::ingest::MoveState::Review);
        if !in_review || (authed.is_some() && !is_admin(conn, &body.group_id, &creator).await?) {
            return Ok(WriteOutcome::Forbidden);
        }
    }
    // Placing a channel in a category is an arrangement (#2031): admins only.
    if body.category_id.is_some()
        && authed.is_some()
        && !is_admin(conn, &body.group_id, &creator).await?
    {
        return Ok(WriteOutcome::Forbidden);
    }
    // `is_member` ORs across kinds, so a reused id grants membership.
    if conversation_id_taken(conn, &body.id).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // One transaction, so the registry claim and the channel it names commit
    // together or not at all (#880).
    let tx = crate::db::write_tx(conn).await?;
    let category = body.category_id.as_deref();
    if let Some(cat) = category {
        if !crate::channel_order::category_in_group(&tx, cat, &body.group_id).await? {
            tx.rollback().await?;
            return Ok(WriteOutcome::Forbidden);
        }
    }
    // The block it joins, read before the insert: it goes at the bottom (#2031).
    let mut block = crate::channel_order::block_channels(&tx, &body.group_id, category).await?;
    claim_conversation_id(&tx, &body.id, ConversationKind::Channel).await?;
    // A secret channel's slug names nothing (#2555): it is drawn from its id, so a name it
    // holds never shows as a taken slug (`general-2`) to the group's other members.
    let slug = if secret {
        pollis_api::channel_slug::derive_channel_slug(&format!("secret {}", body.id))
    } else {
        crate::channel_slug::assign_slug(&tx, &body.group_id, &body.name, None).await?
    };
    tx.execute(
        "INSERT INTO channels (id, group_id, name, description, channel_type, category_id, slug, \
                               visibility) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        libsql::params![
            body.id.clone(),
            body.group_id.clone(),
            body.name.clone(),
            body.description.clone(),
            body.channel_type.clone(),
            body.category_id.clone(),
            slug,
            if secret { "secret" } else { "public" },
        ],
    )
    .await?;
    block.push(body.id.clone());
    crate::channel_order::renumber_block(&tx, category, &block).await?;
    if secret {
        crate::secret_channels::insert_members(&tx, &body.id, &members, &creator).await?;
        // Its roles' people join with it, in the same transaction (the triggers add them).
        crate::secret_channels::replace_roles(&tx, &body.id, &body.role_ids, &creator).await?;
        if body.discord_move {
            tx.execute(
                "INSERT INTO discord_move_secret_channel (channel_id, group_id) VALUES (?1, ?2)",
                libsql::params![body.id.clone(), body.group_id.clone()],
            )
            .await?;
        }
    } else {
        seed_new_channel_watermarks(&tx, &body.id, &body.group_id).await?;
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn update_channel(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<UpdateChannelBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    match apply_update_channel(&conn, authed.as_deref(), &parsed).await? {
        WriteOutcome::Forbidden => Ok(AuthRejection::Forbidden.into_response()),
        WriteOutcome::EpochBehind {
            head_generation,
            head_epoch,
        } => Ok(crate::writes::epoch_behind_response(head_generation, head_epoch)),
        WriteOutcome::Invalid(msg) => Ok(crate::writes::bad_request(msg)),
        WriteOutcome::Ok => match channel_row(&conn, &parsed.channel_id).await? {
            Some(c) => Ok(crate::writes::ok_response::<UpdateChannelBody>(c)),
            None => Err(AppError(anyhow::anyhow!(
                "channel {} vanished between its update and its read-back",
                parsed.channel_id
            ))),
        },
    }
}

/// One channel row, in the shape `/v1/channels/update` answers with.
async fn channel_row(
    conn: &Connection,
    channel_id: &str,
) -> anyhow::Result<Option<UpdatedChannel>> {
    let mut rows = conn
        .query(
            "SELECT id, group_id, name, description, channel_type, slug FROM channels WHERE id = ?1",
            libsql::params![channel_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(UpdatedChannel::Ok {
            id: row.get(0)?,
            group_id: row.get(1)?,
            name: row.get(2)?,
            description: row.get(3)?,
            channel_type: row
                .get::<Option<String>>(4)?
                .unwrap_or_else(|| "text".to_string()),
            slug: row.get(5)?,
        })),
        None => Ok(None),
    }
}

/// Update a channel's name/description. Authz: admin of the owning group.
pub async fn apply_update_channel(
    conn: &Connection,
    authed: Option<&str>,
    body: &UpdateChannelBody,
) -> anyhow::Result<WriteOutcome> {
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(o) => return Ok(o),
    };
    let group_id = match channel_group_id(conn, &body.channel_id).await? {
        Some(g) => g,
        None => return Ok(WriteOutcome::Forbidden),
    };
    // A secret channel (#2555) is named by its members, and only by them: an
    // admin who is not in it does not even see its name.
    let allowed = if crate::secret_channels::secret_channel(conn, &body.channel_id).await?.is_some() {
        crate::secret_channels::is_secret_member(conn, &body.channel_id, &requester).await?
    } else {
        is_admin(conn, &group_id, &requester).await?
    };
    if authed.is_some() && !allowed {
        return Ok(WriteOutcome::Forbidden);
    }
    let secret = crate::secret_channels::secret_channel(conn, &body.channel_id).await?.is_some();
    let tx = crate::db::write_tx(conn).await?;
    if let Some(n) = &body.name {
        if secret {
            // A secret channel's slug stays its id's (#2555): it never follows the name.
            tx.execute(
                "UPDATE channels SET name = ?1 WHERE id = ?2",
                libsql::params![n.clone(), body.channel_id.clone()],
            )
            .await?;
        } else {
            // #2523: the slug follows the name, still unique in the group.
            let slug =
                crate::channel_slug::assign_slug(&tx, &group_id, n, Some(&body.channel_id)).await?;
            tx.execute(
                "UPDATE channels SET name = ?1, slug = ?2 WHERE id = ?3",
                libsql::params![n.clone(), slug, body.channel_id.clone()],
            )
            .await?;
        }
    }
    if let Some(d) = &body.description {
        tx.execute(
            "UPDATE channels SET description = ?1 WHERE id = ?2",
            libsql::params![d.clone(), body.channel_id.clone()],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn delete_channel(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<DeleteChannelBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // A secret channel's members, read before the rows go: they leave its room (#2555).
    let secret_members = if crate::secret_channels::secret_channel(&conn, &parsed.channel_id)
        .await?
        .is_some()
    {
        crate::util::query_strings(
            &conn,
            "SELECT user_id FROM secret_channel_member WHERE channel_id = ?1",
            libsql::params![parsed.channel_id.clone()],
        )
        .await?
    } else {
        Vec::new()
    };
    let outcome = apply_delete_channel(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, WriteOutcome::Ok) {
        let room = std::slice::from_ref(&parsed.channel_id);
        for member in &secret_members {
            crate::broker::evict_user_from_rooms(&state, room, member).await;
        }
        let log_conn = state.log_db.conn().await?;
        crate::teardown::purge_conversation_log(
            &log_conn,
            std::slice::from_ref(&parsed.channel_id),
        )
        .await?;
    }
    outcome_response::<DeleteChannelBody>(outcome)
}

/// Delete a channel and its whole message history in one transaction. Authz:
/// admin of the owning group (a destructive op).
pub async fn apply_delete_channel(
    conn: &Connection,
    authed: Option<&str>,
    body: &DeleteChannelBody,
) -> anyhow::Result<WriteOutcome> {
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(o) => return Ok(o),
    };
    let group_id = match channel_group_id(conn, &body.channel_id).await? {
        Some(g) => g,
        None => return Ok(WriteOutcome::Forbidden),
    };
    // A secret channel (#2555): an admin may delete it when in it, or when its
    // policy lets admins know it exists.
    let allowed = match crate::secret_channels::secret_channel(conn, &body.channel_id).await? {
        Some((_, policy)) => {
            crate::secret_channels::may_delete(conn, &body.channel_id, &group_id, &policy, &requester)
                .await?
        }
        None => is_admin(conn, &group_id, &requester).await?,
    };
    if authed.is_some() && !allowed {
        return Ok(WriteOutcome::Forbidden);
    }
    let tx = crate::db::write_tx(conn).await?;
    crate::teardown::purge_conversation_rows(&tx, &body.channel_id).await?;
    crate::secret_channels::purge_secret_rows(&tx, &body.channel_id).await?;
    tx.execute(
        "DELETE FROM channels WHERE id = ?1",
        libsql::params![body.channel_id.clone()],
    )
    .await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn remove_member(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RemoveMemberBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // Read BEFORE the removal, whose teardown may delete emptied secret channels' rows.
    let rooms = crate::broker::group_rooms(&conn, &parsed.group_id).await?;
    let (outcome, left_secret, dead) =
        apply_remove_member_noting(&conn, authed.as_deref(), &parsed).await?;
    // A LiveKit token is checked only at JOIN, so evict the ex-member (#18).
    if matches!(outcome, WriteOutcome::Ok) {
        crate::broker::evict_user_from_rooms(&state, &rooms, &parsed.user_id).await;
        if !dead.is_empty() {
            let log_conn = state.log_db.conn().await?;
            crate::teardown::purge_conversation_log(&log_conn, &dead).await?;
        }
        // #2555: the secret channels it was in that still have members remove its leaves.
        let surviving: Vec<String> =
            left_secret.into_iter().filter(|c| !dead.contains(c)).collect();
        crate::secret_channels::spawn_leave_wakes(&state, surviving);
    }
    outcome_response::<RemoveMemberBody>(outcome)
}

/// Remove a member. Authz: the actor removes themselves (leave) OR is a
/// re-derived admin. A non-admin can never remove anyone but themselves.
pub async fn apply_remove_member(
    conn: &Connection,
    authed: Option<&str>,
    body: &RemoveMemberBody,
) -> anyhow::Result<WriteOutcome> {
    Ok(apply_remove_member_noting(conn, authed, body).await?.0)
}

/// [`apply_remove_member`], also answering the secret channels (#2555) the removed member was
/// in and the ones its removal emptied (torn down; the caller purges their commit log).
pub async fn apply_remove_member_noting(
    conn: &Connection,
    authed: Option<&str>,
    body: &RemoveMemberBody,
) -> anyhow::Result<(WriteOutcome, Vec<String>, Vec<String>)> {
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(o) => return Ok((o, Vec::new(), Vec::new())),
    };
    if authed.is_some()
        && requester != body.user_id
        && !is_admin(conn, &body.group_id, &requester).await?
    {
        return Ok((WriteOutcome::Forbidden, Vec::new(), Vec::new()));
    }
    // #1182: a bot leaves its group only by being deleted (`/v1/bots/delete`).
    if crate::bots::is_bot(conn, &body.user_id).await? {
        return Ok((WriteOutcome::Forbidden, Vec::new(), Vec::new()));
    }
    let tx = crate::db::write_tx(conn).await?;
    // #2555: out of every secret channel of the group, explicitly, with the membership.
    let left_secret =
        crate::secret_channels::leave_all_in_group(&tx, &body.group_id, &body.user_id).await?;
    // #294: and out of its roles.
    crate::roles::leave_all_in_group(&tx, &body.group_id, &body.user_id).await?;
    tx.execute(
        "DELETE FROM group_member WHERE group_id = ?1 AND user_id = ?2",
        libsql::params![body.group_id.clone(), body.user_id.clone()],
    )
    .await?;
    // #1874: senders re-check their tree before they next seal here.
    crate::directory::bump_membership_version(&tx, &body.group_id).await?;
    // The removed member's channel mutes (#1431) go with the membership.
    crate::teardown::purge_member_channel_mutes(&tx, &body.group_id, &body.user_id).await?;
    // The last member out of a secret channel deletes it (#2555).
    let dead = crate::secret_channels::reap_emptied(&tx, &left_secret).await?;
    tx.commit().await?;
    Ok((WriteOutcome::Ok, left_secret, dead))
}

pub async fn set_member_role(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<SetMemberRoleBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // #2581: secret channels given to the Admin role follow it.
    let before = crate::secret_channels::before_role_write(&conn, &parsed.group_id).await;
    let outcome = apply_set_member_role(&conn, authed.as_deref(), &parsed).await?;
    // The admins are the built-in Admin role's members (#294): the group's roles changed too.
    if matches!(outcome, WriteOutcome::Ok) {
        crate::roles::spawn_changed_wakes(&state, parsed.group_id.clone());
        crate::secret_channels::settle_role_sync_logged(&state, before).await;
    }
    outcome_response::<SetMemberRoleBody>(outcome)
}

/// Promote/demote a member. Authz: the actor is a re-derived admin, the target
/// is a current member, and the new role is valid (`admin` / `member`).
pub async fn apply_set_member_role(
    conn: &Connection,
    authed: Option<&str>,
    body: &SetMemberRoleBody,
) -> anyhow::Result<WriteOutcome> {
    if body.role != "admin" && body.role != "member" {
        return Ok(WriteOutcome::Forbidden);
    }
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(o) => return Ok(o),
    };
    if authed.is_some() && !is_admin(conn, &body.group_id, &requester).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    if group_role(conn, &body.group_id, &body.user_id)
        .await?
        .is_none()
    {
        return Ok(WriteOutcome::Forbidden);
    }
    // #1182: a bot is never an admin (the schema refuses it, too).
    if body.role == "admin" && crate::bots::is_bot(conn, &body.user_id).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // #2580: a group always has an admin. The schema's trigger refuses the write under any path
    // (two admins demoting each other at once included); here it is answered as `last_admin`.
    match conn
        .execute(
            "UPDATE group_member SET role = ?1 WHERE group_id = ?2 AND user_id = ?3",
            libsql::params![body.role.clone(), body.group_id.clone(), body.user_id.clone()],
        )
        .await
    {
        Ok(_) => Ok(WriteOutcome::Ok),
        Err(e) if e.to_string().contains(pollis_api::groups::LAST_ADMIN) => {
            Ok(WriteOutcome::Invalid(pollis_api::groups::LAST_ADMIN))
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn create_invite(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateInviteBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let answer = match apply_create_invite(&conn, authed.as_deref(), &parsed).await? {
        InviteOutcome::Created {
            invitee_id,
            inviter_username,
            group_name,
        } => InviteCreated::Ok {
            invitee_id,
            inviter_username,
            group_name,
        },
        InviteOutcome::NoSuchUser => InviteCreated::NoSuchUser,
        InviteOutcome::SelfInvite => InviteCreated::SelfInvite,
        InviteOutcome::Blocked => InviteCreated::Blocked,
        InviteOutcome::AlreadyMember => InviteCreated::AlreadyMember,
        InviteOutcome::AlreadyInvited => InviteCreated::AlreadyInvited,
        InviteOutcome::Forbidden => return Ok(AuthRejection::Forbidden.into_response()),
    };
    Ok(crate::writes::ok_response::<CreateInviteBody>(answer))
}

/// Resolve an invitee by username-or-email, check every precondition, and INSERT
/// the pending invite.
pub async fn apply_create_invite(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateInviteBody,
) -> anyhow::Result<InviteOutcome> {
    let inviter = match resolve_actor(authed, body.inviter_id.as_deref()) {
        Ok(i) => i,
        Err(_) => return Ok(InviteOutcome::Forbidden),
    };
    if authed.is_some() && !is_admin(conn, &body.group_id, &inviter).await? {
        return Ok(InviteOutcome::Forbidden);
    }

    // Exact match on email or username, never `username OR email` (see `user_by_identifier`).
    let Some(invitee) = crate::directory::user_by_identifier(conn, &body.invitee_identifier).await?
    else {
        return Ok(InviteOutcome::NoSuchUser);
    };
    let invitee_id = invitee.id;

    if invitee_id == inviter {
        return Ok(InviteOutcome::SelfInvite);
    }
    // A block answers exactly as a missing user does (L3), so it can't be probed.
    if crate::profile::is_blocked_either_way(conn, &inviter, &invitee_id).await? {
        return Ok(InviteOutcome::NoSuchUser);
    }
    if is_member(conn, &body.group_id, &invitee_id).await? {
        return Ok(InviteOutcome::AlreadyMember);
    }

    // The INSERT's own row count is the duplicate check: atomic, and no UNIQUE index exists.
    let inserted = conn
        .execute(
            "INSERT INTO group_invite (id, group_id, inviter_id, invitee_id) \
             SELECT ?1, ?2, ?3, ?4 \
             WHERE NOT EXISTS ( \
               SELECT 1 FROM group_invite WHERE group_id = ?2 AND invitee_id = ?4 \
             )",
            libsql::params![
                body.id.clone(),
                body.group_id.clone(),
                inviter.clone(),
                invitee_id.clone(),
            ],
        )
        .await?;
    if inserted == 0 {
        return Ok(InviteOutcome::AlreadyInvited);
    }

    // The alert names, read here because the caller would otherwise need a
    // sixth round trip for two public strings the DS has in hand.
    let (inviter_username, group_name) = invite_alert_names(conn, &body.group_id, &inviter).await?;
    Ok(InviteOutcome::Created {
        invitee_id,
        inviter_username,
        group_name,
    })
}

/// What `apply_create_invite` decided. Five refusals rather than one, because
/// the client's five reads existed to tell them apart for the user.
#[derive(Debug)]
pub enum InviteOutcome {
    Created {
        invitee_id: String,
        inviter_username: Option<String>,
        group_name: Option<String>,
    },
    NoSuchUser,
    SelfInvite,
    Blocked,
    AlreadyMember,
    AlreadyInvited,
    Forbidden,
}

/// The inviter's username and the group's name, for the invitee's status-bar
/// alert (#396). Public directory metadata; `None` for either that does not
/// resolve.
async fn invite_alert_names(
    conn: &Connection,
    group_id: &str,
    inviter_id: &str,
) -> anyhow::Result<(Option<String>, Option<String>)> {
    let mut rows = conn
        .query(
            "SELECT u.username, g.name FROM groups g LEFT JOIN users u ON u.id = ?2 WHERE g.id = ?1",
            libsql::params![group_id.to_string(), inviter_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok((row.get(0)?, row.get(1)?)),
        None => Ok((None, None)),
    }
}

pub async fn accept_invite(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AcceptInviteBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // Read before `apply_accept_invite` consumes the row (#987).
    let group_id = accepted_invite_group(&conn, authed.as_deref(), &parsed).await?;
    match apply_accept_invite(&conn, authed.as_deref(), &parsed).await? {
        WriteOutcome::Forbidden => Ok(AuthRejection::Forbidden.into_response()),
        WriteOutcome::EpochBehind {
            head_generation,
            head_epoch,
        } => Ok(crate::writes::epoch_behind_response(head_generation, head_epoch)),
        WriteOutcome::Invalid(msg) => Ok(crate::writes::bad_request(msg)),
        WriteOutcome::Ok => match group_id {
            Some(group_id) => Ok(crate::writes::ok_response::<AcceptInviteBody>(
                AcceptedInvite::Ok { group_id },
            )),
            // The row vanished between the two reads: error, never an invented id.
            None => Err(AppError(anyhow::anyhow!(
                "invite {} resolved to no group",
                parsed.invite_id
            ))),
        },
    }
}

/// The group an invite addressed to the actor names, read BEFORE the accept
/// consumes the row.
async fn accepted_invite_group(
    conn: &Connection,
    authed: Option<&str>,
    body: &AcceptInviteBody,
) -> anyhow::Result<Option<String>> {
    let Ok(user) = resolve_actor(authed, body.user_id.as_deref()) else {
        return Ok(None);
    };
    let mut rows = conn
        .query(
            "SELECT group_id FROM group_invite WHERE id = ?1 AND invitee_id = ?2",
            libsql::params![body.invite_id.clone(), user],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(row.get::<String>(0)?)),
        None => Ok(None),
    }
}

/// Accept an invite (add member, delete invite) in one transaction; it must name the signer.
pub async fn apply_accept_invite(
    conn: &Connection,
    authed: Option<&str>,
    body: &AcceptInviteBody,
) -> anyhow::Result<WriteOutcome> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok(o),
    };
    // #1182: a bot is never invited (the schema refuses the invite row, too).
    if crate::bots::is_bot(conn, &user).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    let mut rows = conn
        .query(
            "SELECT group_id FROM group_invite WHERE id = ?1 AND invitee_id = ?2",
            libsql::params![body.invite_id.clone(), user.clone()],
        )
        .await?;
    let group_id: String = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => return Ok(WriteOutcome::Forbidden),
    };
    drop(rows);

    let tx = crate::db::write_tx(conn).await?;
    add_member_rows(&tx, &group_id, &user).await?;
    tx.execute(
        "DELETE FROM group_invite WHERE id = ?1",
        libsql::params![body.invite_id.clone()],
    )
    .await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn decline_invite(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<DeclineInviteBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<DeclineInviteBody>(apply_decline_invite(&conn, authed.as_deref(), &parsed).await?)
}

/// Decline an invite. The DELETE is scoped `invitee_id = :actor`, so a signer can
/// only ever decline their own invite.
pub async fn apply_decline_invite(
    conn: &Connection,
    authed: Option<&str>,
    body: &DeclineInviteBody,
) -> anyhow::Result<WriteOutcome> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok(o),
    };
    conn.execute(
        "DELETE FROM group_invite WHERE id = ?1 AND invitee_id = ?2",
        libsql::params![body.invite_id.clone(), user],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

pub async fn revoke_invite(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RevokeInviteBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // Who to tell, read before the revoke consumes the row.
    let target = revoked_invite_target(&conn, &parsed.invite_id).await?;
    let outcome = apply_revoke_invite(&conn, authed.as_deref(), &parsed).await?;
    if let (WriteOutcome::Ok, Some((invitee, group_id))) = (&outcome, target) {
        // The DS sends this: once the row is gone the broker refuses the revoker's publish. Best-effort.
        let inbox = format!("inbox-{invitee}");
        let event = serde_json::json!({ "type": "membership_changed", "group_id": group_id });
        if let Err(e) = crate::broker::room_send_data(&state, &inbox, &event).await {
            tracing::warn!("revoked-invite inbox notify failed (non-fatal): {e}");
        }
    }
    outcome_response::<RevokeInviteBody>(outcome)
}

/// `(invitee_id, group_id)` of an invite, if it still exists.
async fn revoked_invite_target(
    conn: &Connection,
    invite_id: &str,
) -> anyhow::Result<Option<(String, String)>> {
    let mut rows = conn
        .query(
            "SELECT invitee_id, group_id FROM group_invite WHERE id = ?1",
            libsql::params![invite_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some((row.get(0)?, row.get(1)?))),
        None => Ok(None),
    }
}

/// Withdraw a pending invite (#1506). Authz: the actor is still a member of the
/// invite's group AND either sent this invite or is an admin of that group. The
/// group and the inviter are both read from the invite row, never from the
/// request, so an admin of group A cannot revoke group B's invite.
pub async fn apply_revoke_invite(
    conn: &Connection,
    authed: Option<&str>,
    body: &RevokeInviteBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.actor_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    let mut rows = conn
        .query(
            "SELECT group_id, inviter_id FROM group_invite WHERE id = ?1",
            libsql::params![body.invite_id.clone()],
        )
        .await?;
    let (group_id, inviter_id): (String, String) = match rows.next().await? {
        Some(row) => (row.get(0)?, row.get(1)?),
        None => return Ok(WriteOutcome::Forbidden),
    };
    drop(rows);

    if authed.is_some() {
        let allowed = match group_role(conn, &group_id, &actor).await? {
            Some(role) => role == "admin" || inviter_id == actor,
            None => false,
        };
        if !allowed {
            return Ok(WriteOutcome::Forbidden);
        }
    }
    conn.execute(
        "DELETE FROM group_invite WHERE id = ?1 AND group_id = ?2",
        libsql::params![body.invite_id.clone(), group_id],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

pub async fn create_join_request(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateJoinRequestBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let answer = match apply_create_join_request(&conn, authed.as_deref(), &parsed).await? {
        JoinRequestOutcome::Ok => JoinRequestCreated::Ok,
        JoinRequestOutcome::NoSuchGroup => JoinRequestCreated::NoSuchGroup,
        JoinRequestOutcome::AlreadyMember => JoinRequestCreated::AlreadyMember,
        JoinRequestOutcome::AlreadyPending => JoinRequestCreated::AlreadyPending,
        JoinRequestOutcome::Forbidden => return Ok(AuthRejection::Forbidden.into_response()),
    };
    Ok(crate::writes::ok_response::<CreateJoinRequestBody>(answer))
}

/// UPSERT a pending join request (or reset a prior rejected/approved row back to
/// pending). Authz: the actor requests for THEMSELVES (`requester_id` bound to
/// the signer), for a group that EXISTS, and only while they are NOT already in
/// it.
pub async fn apply_create_join_request(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateJoinRequestBody,
) -> anyhow::Result<JoinRequestOutcome> {
    let requester = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(r) => r,
        Err(_) => return Ok(JoinRequestOutcome::Forbidden),
    };
    // #1182: a bot joins no group but its own, which it is in from creation.
    if crate::bots::is_bot(conn, &requester).await? {
        return Ok(JoinRequestOutcome::Forbidden);
    }

    if !group_exists(conn, &body.group_id).await? {
        return Ok(JoinRequestOutcome::NoSuchGroup);
    }

    // Approving a member's request would re-run `add_member_rows`.
    if is_member(conn, &body.group_id, &requester).await? {
        return Ok(JoinRequestOutcome::AlreadyMember);
    }

    // A zero row count from the guarded upsert IS "already pending" (#987).
    let touched = conn
        .execute(
            "INSERT INTO group_join_request (id, group_id, requester_id, status, created_at)
             VALUES (?1, ?2, ?3, 'pending', datetime('now'))
             ON CONFLICT(group_id, requester_id) DO UPDATE SET
                 id         = excluded.id,
                 status     = 'pending',
                 created_at = excluded.created_at
             WHERE group_join_request.status <> 'pending'",
            libsql::params![body.id.clone(), body.group_id.clone(), requester],
        )
        .await?;
    if touched == 0 {
        return Ok(JoinRequestOutcome::AlreadyPending);
    }
    Ok(JoinRequestOutcome::Ok)
}

/// What `apply_create_join_request` decided.
#[derive(Debug)]
pub enum JoinRequestOutcome {
    Ok,
    NoSuchGroup,
    AlreadyMember,
    AlreadyPending,
    Forbidden,
}

pub async fn approve_join_request(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<ApproveJoinRequestBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    review_response::<ApproveJoinRequestBody>(
        apply_approve_join_request(&conn, authed.as_deref(), &parsed).await?,
    )
}

/// Approve a pending join request: add the requester as a member and flip the row
/// to `approved`, in one transaction. Authz: the approver is a re-derived admin.
pub async fn apply_approve_join_request(
    conn: &Connection,
    authed: Option<&str>,
    body: &ApproveJoinRequestBody,
) -> anyhow::Result<ReviewOutcome> {
    let approver = match resolve_actor(authed, body.approver_id.as_deref()) {
        Ok(a) => a,
        Err(_) => return Ok(ReviewOutcome::Forbidden),
    };
    let mut rows = conn
        .query(
            "SELECT group_id, requester_id FROM group_join_request WHERE id = ?1 AND status = 'pending'",
            libsql::params![body.request_id.clone()],
        )
        .await?;
    let (group_id, requester_id): (String, String) = match rows.next().await? {
        Some(row) => (row.get(0)?, row.get(1)?),
        None => return Ok(ReviewOutcome::Forbidden),
    };
    drop(rows);

    if authed.is_some() && !is_admin(conn, &group_id, &approver).await? {
        return Ok(ReviewOutcome::Forbidden);
    }

    let tx = crate::db::write_tx(conn).await?;
    add_member_rows(&tx, &group_id, &requester_id).await?;
    tx.execute(
        "UPDATE group_join_request SET status = 'approved', reviewed_by = ?1, reviewed_at = ?2 WHERE id = ?3",
        libsql::params![approver, body.reviewed_at.clone(), body.request_id.clone()],
    )
    .await?;
    tx.commit().await?;
    // Report what the write resolved, so the client needs no read (#987).
    Ok(ReviewOutcome::Reviewed {
        group_id,
        requester_id: Some(requester_id),
    })
}

/// What a join-request review resolved and did.
///
/// `Forbidden` covers no-such-request and not-admin alike, so an id can't probe groups.
#[derive(Debug)]
pub enum ReviewOutcome {
    Reviewed {
        group_id: String,
        requester_id: Option<String>,
    },
    Forbidden,
}

pub async fn reject_join_request(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RejectJoinRequestBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    review_response::<RejectJoinRequestBody>(
        apply_reject_join_request(&conn, authed.as_deref(), &parsed).await?,
    )
}

/// Map a [`ReviewOutcome`] to the HTTP response.
fn review_response<B>(outcome: ReviewOutcome) -> Result<Response, AppError>
where
    B: pollis_api::DsRequest<Response = ReviewedJoinRequest>,
{
    Ok(match outcome {
        ReviewOutcome::Reviewed {
            group_id,
            requester_id,
        } => crate::writes::ok_response::<B>(ReviewedJoinRequest::Ok {
            group_id,
            requester_id,
        }),
        ReviewOutcome::Forbidden => AuthRejection::Forbidden.into_response(),
    })
}

/// Reject a pending join request. Authz: the approver is a re-derived admin.
pub async fn apply_reject_join_request(
    conn: &Connection,
    authed: Option<&str>,
    body: &RejectJoinRequestBody,
) -> anyhow::Result<ReviewOutcome> {
    let approver = match resolve_actor(authed, body.approver_id.as_deref()) {
        Ok(a) => a,
        Err(_) => return Ok(ReviewOutcome::Forbidden),
    };
    let mut rows = conn
        .query(
            "SELECT group_id FROM group_join_request WHERE id = ?1 AND status = 'pending'",
            libsql::params![body.request_id.clone()],
        )
        .await?;
    let group_id: String = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => return Ok(ReviewOutcome::Forbidden),
    };
    drop(rows);

    if authed.is_some() && !is_admin(conn, &group_id, &approver).await? {
        return Ok(ReviewOutcome::Forbidden);
    }
    conn.execute(
        "UPDATE group_join_request SET status = 'rejected', reviewed_by = ?1, reviewed_at = ?2 WHERE id = ?3",
        libsql::params![approver, body.reviewed_at.clone(), body.request_id.clone()],
    )
    .await?;
    Ok(ReviewOutcome::Reviewed {
        group_id,
        requester_id: None,
    })
}

// #847: redemption adds members only via `add_member_rows`, and every token failure is one identical 403.

/// How far back the durable redemption rate limit counts failed attempts.
const REDEEM_FAILURE_WINDOW_SECS: i64 = 600;

/// Failed redemptions allowed per user within [`REDEEM_FAILURE_WINDOW_SECS`].
///
/// The durable per-user half of the bound; the per-IP tier is bypassed by rotating IPs.
const REDEEM_FAILURE_MAX: i64 = 10;

pub async fn create_invite_link(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateInviteLinkBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<CreateInviteLinkBody>(apply_create_invite_link(&conn, authed.as_deref(), &parsed).await?)
}

/// INSERT an invite link. Authz: the creator is a re-derived admin — the same bar
/// as `apply_create_invite`, because a link IS an invite with the addressee left
/// open.
pub async fn apply_create_invite_link(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateInviteLinkBody,
) -> anyhow::Result<WriteOutcome> {
    let creator = match resolve_actor(authed, body.created_by.as_deref()) {
        Ok(c) => c,
        Err(o) => return Ok(o),
    };
    if authed.is_some() && !is_admin(conn, &body.group_id, &creator).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // Must be a sha256 hex digest, or a client could plant a cheaply-preimaged hash.
    if body.secret_hash.len() != 64 || !body.secret_hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(WriteOutcome::Forbidden);
    }
    // `max_uses = 0` is rejected by the table CHECK; refuse it here too so the
    // caller gets a 403 rather than a 500 from a constraint violation.
    if body.max_uses.is_some_and(|m| m <= 0) {
        return Ok(WriteOutcome::Forbidden);
    }
    // A Discord-gated link (#1180) needs a move with a bound server to check claims against.
    if body.discord_gated && crate::ingest::move_guild(conn, &body.group_id).await?.is_none() {
        return Ok(WriteOutcome::Invalid("a Discord-gated link needs a moving Discord server"));
    }
    conn.execute(
        "INSERT INTO group_invite_link \
           (id, group_id, created_by, selector, secret_hash, expires_at, max_uses, discord_gated) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        libsql::params![
            body.id.clone(),
            body.group_id.clone(),
            creator,
            body.selector.clone(),
            body.secret_hash.clone(),
            body.expires_at.clone(),
            body.max_uses,
            i64::from(body.discord_gated),
        ],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

pub async fn revoke_invite_link(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RevokeInviteLinkBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<RevokeInviteLinkBody>(apply_revoke_invite_link(&conn, authed.as_deref(), &parsed).await?)
}

/// Revoke a link. Authz: the actor is a re-derived admin OF THE LINK'S OWN GROUP
/// — resolved from the link row, never from the request, so an admin of group A
/// cannot revoke group B's link. A one-way stamp; the row stays for the audit trail.
pub async fn apply_revoke_invite_link(
    conn: &Connection,
    authed: Option<&str>,
    body: &RevokeInviteLinkBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.actor_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    let mut rows = conn
        .query(
            "SELECT group_id FROM group_invite_link WHERE id = ?1",
            libsql::params![body.link_id.clone()],
        )
        .await?;
    let group_id: String = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => return Ok(WriteOutcome::Forbidden),
    };
    drop(rows);

    if authed.is_some() && !is_admin(conn, &group_id, &actor).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // `revoked_at IS NULL` keeps the first revocation's timestamp — re-revoking
    // must not rewrite when the link actually died.
    conn.execute(
        "UPDATE group_invite_link SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL",
        libsql::params![body.revoked_at.clone(), body.link_id.clone()],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

/// The result of a redemption attempt.
///
/// One `Rejected` for every failure is a security property (#847).
#[derive(Debug, PartialEq, Eq)]
pub enum RedeemOutcome {
    /// The actor is now a member of this group.
    Joined {
        group_id: String,
        group_name: Option<String>,
        /// Admitted by a Discord claim proving they manage the moving server (#1180).
        admin: bool,
    },
    /// The token did not yield a live link. Indistinguishable by construction.
    Rejected,
    /// The actor has failed too many times recently.
    RateLimited,
}

pub async fn redeem_invite_link(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RedeemInviteLinkBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let prod = state.discord_move.prod_claims;
    Ok(
        match apply_redeem_invite_link_with(&conn, authed.as_deref(), &parsed, prod).await? {
            RedeemOutcome::Joined {
                group_id,
                group_name,
                admin,
            } => crate::writes::ok_response::<RedeemInviteLinkBody>(
                RedeemInviteLinkResponse::Ok {
                    group_id,
                    group_name,
                    admin,
                },
            ),
            RedeemOutcome::Rejected => redeem_rejected(),
            RedeemOutcome::RateLimited => redeem_rate_limited(),
        },
    )
}

/// The single rejection response: one status, one body, for every way a token
/// can fail to be live.
fn redeem_rejected() -> Response {
    Refusal::InviteInvalid.into_response()
}

fn redeem_rate_limited() -> Response {
    Refusal::InviteTooManyAttempts.into_response()
}

/// What a presented token turned out to be, after the rate limit and every predicate.
enum LinkCheck {
    Live { link_id: String, group_id: String, discord_gated: bool },
    Rejected,
    RateLimited,
}

/// The shared front half of redeem and preview (#1972): rate limit, parse, look up,
/// evaluate every predicate. A failure is recorded against the caller's budget here,
/// so a preview is no cheaper an oracle than a redeem.
async fn check_link(
    conn: &Connection,
    user: &str,
    attempt_id: &str,
    token: &str,
) -> anyhow::Result<LinkCheck> {
    // Counted from the audit table so restarts and other instances share the budget.
    let mut rows = conn
        .query(
            "SELECT COUNT(*) FROM group_invite_link_redemption \
             WHERE user_id = ?1 AND succeeded = 0 \
               AND datetime(attempted_at) > datetime('now', ?2)",
            libsql::params![
                user.to_string(),
                format!("-{REDEEM_FAILURE_WINDOW_SECS} seconds"),
            ],
        )
        .await?;
    let recent_failures: i64 = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => 0,
    };
    drop(rows);
    if recent_failures >= REDEEM_FAILURE_MAX {
        return Ok(LinkCheck::RateLimited);
    }

    // A malformed token is recorded and rejected exactly like a wrong one.
    let Some((selector, secret)) = crate::invite_token::parse(token) else {
        record_redemption(conn, attempt_id, None, user, false).await?;
        return Ok(LinkCheck::Rejected);
    };

    let mut rows = conn
        .query(
            "SELECT id, group_id, secret_hash, expires_at, max_uses, uses, revoked_at, discord_gated \
             FROM group_invite_link WHERE selector = ?1",
            libsql::params![selector],
        )
        .await?;
    let found = rows.next().await?;
    #[allow(clippy::type_complexity)]
    let (link_id, group_id, secret_hash, expires_at, max_uses, uses, revoked_at, discord_gated): (
        String,
        String,
        String,
        Option<String>,
        Option<i64>,
        i64,
        Option<String>,
        i64,
    ) = match found {
        Some(row) => (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
            row.get(7)?,
        ),
        None => {
            drop(rows);
            record_redemption(conn, attempt_id, None, user, false).await?;
            return Ok(LinkCheck::Rejected);
        }
    };
    drop(rows);

    // Evaluate every predicate, THEN combine: no early return between secret compare and verdict.
    let secret_ok = crate::invite_token::hash_eq(
        &crate::invite_token::hash_secret(&secret),
        &secret_hash,
    );
    let not_revoked = revoked_at.is_none();
    let not_expired = match expires_at.as_deref() {
        Some(exp) => !expiry_passed(conn, exp).await?,
        None => true,
    };
    let uses_left = match max_uses {
        Some(max) => uses < max,
        None => true,
    };

    if !(secret_ok && not_revoked && not_expired && uses_left) {
        // Link id only when the secret matched, so admins see a live link being probed.
        let probed = if secret_ok { Some(link_id.as_str()) } else { None };
        record_redemption(conn, attempt_id, probed, user, false).await?;
        return Ok(LinkCheck::Rejected);
    }
    Ok(LinkCheck::Live { link_id, group_id, discord_gated: discord_gated != 0 })
}

/// Redeem an invite link, accepting only prod claim keys for a Discord-gated one.
///
/// Every time comparison uses the SERVER clock; `body.now` is accepted but ignored (H3).
pub async fn apply_redeem_invite_link(
    conn: &Connection,
    authed: Option<&str>,
    body: &RedeemInviteLinkBody,
) -> anyhow::Result<RedeemOutcome> {
    apply_redeem_invite_link_with(conn, authed, body, true).await
}

/// [`apply_redeem_invite_link`], where `prod_claims` says which claim keys count. A
/// Discord-gated link (#1180) admits only with a claim proving membership of the group's
/// moving server, fresh, and bound to this group and user; a claim proving the person
/// manages that server admits them as an admin. Any failure is the one rejection.
pub async fn apply_redeem_invite_link_with(
    conn: &Connection,
    authed: Option<&str>,
    body: &RedeemInviteLinkBody,
    prod_claims: bool,
) -> anyhow::Result<RedeemOutcome> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(_) => return Ok(RedeemOutcome::Rejected),
    };
    // #1182: a bot joins no group but its own.
    if crate::bots::is_bot(conn, &user).await? {
        return Ok(RedeemOutcome::Rejected);
    }

    let (link_id, group_id, discord_gated) =
        match check_link(conn, &user, &body.attempt_id, &body.token).await? {
            LinkCheck::Live { link_id, group_id, discord_gated } => (link_id, group_id, discord_gated),
            LinkCheck::Rejected => return Ok(RedeemOutcome::Rejected),
            LinkCheck::RateLimited => return Ok(RedeemOutcome::RateLimited),
        };

    // A gated link: the claim must prove membership of the moving server.
    let mut admin = false;
    // The secret channels the proof says they could view on Discord (#2555).
    let mut discord_channels: Vec<String> = Vec::new();
    // The checked proof, for the roles made from the Discord roles it lists (#294).
    let mut discord_att: Option<pollis_api::discord_claim::Attestation> = None;
    if discord_gated {
        let guild = crate::ingest::move_guild(conn, &group_id).await?;
        let checked = match (guild, body.discord_proof.as_ref()) {
            (Some((guild_id, _)), Some(proof)) => pollis_api::discord_claim::check_proof(
                proof,
                &group_id,
                &user,
                &guild_id,
                chrono::Utc::now().timestamp_millis(),
                prod_claims,
            )
            .ok(),
            _ => None,
        };
        let Some(att) = checked else {
            record_redemption(conn, &body.attempt_id, Some(&link_id), &user, false).await?;
            return Ok(RedeemOutcome::Rejected);
        };
        if let Some(g) = att.guild.as_ref() {
            admin = g.manage;
            discord_channels = g.channels.clone();
        }
        discord_att = Some(att);
    }

    // Already a member: idempotent success, no use burned.
    if is_member(conn, &group_id, &user).await? {
        if admin {
            conn.execute(
                "UPDATE group_member SET role = 'admin' WHERE group_id = ?1 AND user_id = ?2",
                libsql::params![group_id.clone(), user.clone()],
            )
            .await?;
        }
        crate::secret_channels::admit_from_discord(conn, &group_id, &user, &discord_channels).await?;
        if let Some(att) = discord_att.as_ref() {
            crate::roles::apply_discord_proof(conn, &group_id, &user, att).await?;
        }
        let group_name = group_name(conn, &group_id).await?;
        return Ok(RedeemOutcome::Joined {
            group_id,
            group_name,
            admin,
        });
    }

    let tx = crate::db::write_tx(conn).await?;
    // The shared membership primitive, so a link is not a second admission path.
    add_member_rows(&tx, &group_id, &user).await?;
    if admin {
        tx.execute(
            "UPDATE group_member SET role = 'admin' WHERE group_id = ?1 AND user_id = ?2",
            libsql::params![group_id.clone(), user.clone()],
        )
        .await?;
    }
    // Re-check bounds INSIDE the tx; the row count settles concurrent last-use redemptions.
    let updated = tx
        .execute(
            "UPDATE group_invite_link SET uses = uses + 1 \
             WHERE id = ?1 \
               AND revoked_at IS NULL \
               AND (expires_at IS NULL OR datetime(expires_at) > datetime('now')) \
               AND (max_uses IS NULL OR uses < max_uses)",
            libsql::params![link_id.clone()],
        )
        .await?;
    if updated == 0 {
        tx.rollback().await?;
        record_redemption(conn, &body.attempt_id, Some(&link_id), &user, false).await?;
        return Ok(RedeemOutcome::Rejected);
    }
    tx.execute(
        "INSERT INTO group_invite_link_redemption \
           (id, link_id, user_id, attempted_at, succeeded) \
         VALUES (?1, ?2, ?3, datetime('now'), 1)",
        libsql::params![body.attempt_id.clone(), link_id, user.clone()],
    )
    .await?;
    // Now a member: into the secret channels they could view on Discord (#2555).
    crate::secret_channels::admit_from_discord(&tx, &group_id, &user, &discord_channels).await?;
    // And into the roles of the Discord roles they hold (#294).
    if let Some(att) = discord_att.as_ref() {
        crate::roles::apply_discord_proof(&tx, &group_id, &user, att).await?;
    }
    tx.commit().await?;

    let group_name = group_name(conn, &group_id).await?;
    Ok(RedeemOutcome::Joined {
        group_id,
        group_name,
        admin,
    })
}

/// What a preview found (#1972). `Rejected` and `RateLimited` mirror redeem's.
#[derive(Debug, PartialEq, Eq)]
pub enum PreviewOutcome {
    /// The token is live; this is the group it would admit the caller to, and for a
    /// Discord-gated link (#1180) the server a claim must prove.
    Live {
        group_name: Option<String>,
        discord: Option<pollis_api::ingest::DiscordInviteWire>,
    },
    /// Indistinguishable from redeem's rejection, by construction.
    Rejected,
    RateLimited,
}

pub async fn preview_invite_link(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<PreviewInviteLinkBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    Ok(
        match apply_preview_invite_link(&conn, authed.as_deref(), &parsed).await? {
            PreviewOutcome::Live { group_name, discord } => {
                crate::writes::ok_response::<PreviewInviteLinkBody>(
                    PreviewInviteLinkResponse::Ok { group_name, discord },
                )
            }
            PreviewOutcome::Rejected => redeem_rejected(),
            PreviewOutcome::RateLimited => redeem_rate_limited(),
        },
    )
}

/// Name the group a live token would admit the caller to, without joining it (#1972).
///
/// Anyone holding a live token can join and read the name, so naming it first
/// discloses nothing new; it joins nothing, burns no use and records no success.
pub async fn apply_preview_invite_link(
    conn: &Connection,
    authed: Option<&str>,
    body: &PreviewInviteLinkBody,
) -> anyhow::Result<PreviewOutcome> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(_) => return Ok(PreviewOutcome::Rejected),
    };
    match check_link(conn, &user, &body.attempt_id, &body.token).await? {
        LinkCheck::Live { group_id, discord_gated, .. } => {
            let discord = if discord_gated {
                crate::ingest::move_guild(conn, &group_id).await?.map(|(guild_id, server_name)| {
                    pollis_api::ingest::DiscordInviteWire { group_id: group_id.clone(), server_name, guild_id }
                })
            } else {
                None
            };
            Ok(PreviewOutcome::Live { group_name: group_name(conn, &group_id).await?, discord })
        }
        LinkCheck::Rejected => Ok(PreviewOutcome::Rejected),
        LinkCheck::RateLimited => Ok(PreviewOutcome::RateLimited),
    }
}

/// A group's display name, for the redeem confirmation. `None` if the row is
/// gone — best-effort, and never a reason to fail a completed join.
async fn group_name(conn: &Connection, group_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT name FROM groups WHERE id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(row.get::<String>(0)?)),
        None => Ok(None),
    }
}

/// Whether `expires_at` <= the SERVER clock, compared in SQLite so `+00:00` and `Z` agree (H3).
async fn expiry_passed(conn: &Connection, expires_at: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT datetime(?1) <= datetime('now')",
            libsql::params![expires_at.to_string()],
        )
        .await?;
    // NULL (unparseable) counts as expired: fail closed.
    Ok(match rows.next().await? {
        Some(row) => row.get::<Option<i64>>(0)?.unwrap_or(1) == 1,
        None => true,
    })
}

/// Append a redemption audit row on the SERVER clock; it is also the rate-limit counter (H3).
async fn record_redemption(
    conn: &Connection,
    attempt_id: &str,
    link_id: Option<&str>,
    user_id: &str,
    succeeded: bool,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO group_invite_link_redemption \
           (id, link_id, user_id, attempted_at, succeeded) \
         VALUES (?1, ?2, ?3, datetime('now'), ?4)",
        libsql::params![
            attempt_id.to_string(),
            link_id.map(|s| s.to_string()),
            user_id.to_string(),
            i64::from(succeeded),
        ],
    )
    .await?;
    Ok(())
}
