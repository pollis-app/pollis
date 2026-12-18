//! Secret channels (#2555): channels inside a group that only their own members see or read.
//!
//! A secret channel is its own MLS group, keyed by the channel id, whose roster is its
//! `secret_channel_member` rows (the shape of a DM). Every gate that admits a reader goes through
//! [`crate::writes::member_predicate`], whose secret leg is
//! [`crate::writes::secret_member_predicate`]: a member row AND a current membership of the
//! group. Group membership alone, admins included, never admits.
//!
//! What a NON-member admin learns is the channel's `admin_visibility` (a DS filter, never a key):
//! `none` nothing, `count` that it exists (so it counts and can be deleted), `details` also its
//! name and member count. Never its members or content.
//!
//! Removal from a group takes the person out of every secret channel in it, and the last member
//! out of a secret channel deletes it, history and all ([`reap_emptied`]).

use axum::{
    extract::State,
    response::{IntoResponse as _, Response},
};
use libsql::Connection;

use crate::error::AppError;
use crate::writes::{gate_and_parse, ok_response, outcome_response, resolve_actor, RawRequest, WriteOutcome};
use crate::AppState;
use pollis_api::directory::{
    HiddenSecretChannelWire, SecretChannelMemberWire, SecretChannelMembersBody,
    SecretChannelMembersResponse,
};
use pollis_api::groups::{AddSecretChannelMembersBody, LeaveSecretChannelBody};

/// Most people one create or add names at once.
pub const MAX_MEMBERS_PER_REQUEST: usize = 256;

/// `user_device.caps`: the device's build can show secret channels.
pub const CAP_SECRET_CHANNELS: i64 = 1;

/// The `caps` bits of a key-package publish's capability list; unknown names count for nothing.
pub fn caps_bits(caps: &[String]) -> i64 {
    if caps.iter().any(|c| c == pollis_api::devices::DEVICE_CAP_SECRET_CHANNELS) {
        CAP_SECRET_CHANNELS
    } else {
        0
    }
}

/// Can `device_id` of `user_id` show a secret channel? A device with no row, or a revoked one,
/// cannot.
pub async fn device_capable(conn: &Connection, user_id: &str, device_id: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM user_device WHERE user_id = ?1 AND device_id = ?2 \
               AND revoked_at IS NULL AND (caps & 1) != 0",
            libsql::params![user_id.to_string(), device_id.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// The people of `users` with no live device that can show a secret channel: adding them now
/// would put them in a channel none of their devices can open (#2555).
pub async fn users_needing_update(conn: &Connection, users: &[String]) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    for user in users {
        let mut rows = conn
            .query(
                "SELECT 1 FROM user_device WHERE user_id = ?1 AND revoked_at IS NULL AND (caps & 1) != 0 LIMIT 1",
                libsql::params![user.clone()],
            )
            .await?;
        if rows.next().await?.is_none() {
            out.push(user.clone());
        }
    }
    Ok(out)
}

/// Keep only the pairs whose device can show a secret channel, when `conversation` is one.
pub async fn retain_capable(
    conn: &Connection,
    conversation: Option<&str>,
    pairs: Vec<pollis_api::account_reads::DevicePair>,
) -> anyhow::Result<Vec<pollis_api::account_reads::DevicePair>> {
    let Some(conversation) = conversation else {
        return Ok(pairs);
    };
    if !crate::directory::is_secret_channel(conn, conversation).await? {
        return Ok(pairs);
    }
    let mut out = Vec::with_capacity(pairs.len());
    for p in pairs {
        if device_capable(conn, &p.user_id, &p.device_id).await? {
            out.push(p);
        }
    }
    Ok(out)
}

/// The 409 for a create or add naming people who must update first (#2555).
pub fn needs_update_response(user_ids: Vec<String>) -> Response {
    crate::error::Refusal::NeedsUpdate { user_ids }.into_response()
}

/// The `channels` filter a listing for `user` applies, over alias `c`: public channels, and with
/// `secret` the secret ones `user` is in. A client that never asked for secret channels gets
/// public ones only, so a build that predates them never mistakes one for public.
pub fn visible_channel_sql(alias: &str, user: &str, secret: bool) -> String {
    if !secret {
        return format!("{alias}.visibility = 'public'");
    }
    format!(
        "({alias}.visibility = 'public' OR {})",
        crate::writes::secret_member_predicate(&format!("{alias}.id"), user)
    )
}

/// The secret channels `user_id` is in, oldest first; within `group_id` when given.
pub async fn secret_channels_of(
    conn: &Connection,
    user_id: &str,
    group_id: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let sql = format!(
        "SELECT c.id FROM channels c \
         WHERE c.visibility = 'secret' AND (?2 IS NULL OR c.group_id = ?2) AND {} \
         ORDER BY c.created_at, c.id",
        crate::writes::secret_member_predicate("c.id", "?1"),
    );
    crate::util::query_strings(
        conn,
        &sql,
        libsql::params![user_id.to_string(), group_id.map(str::to_string)],
    )
    .await
}

/// The group a channel (public or secret) belongs to.
pub async fn owning_group(conn: &Connection, channel_id: &str) -> anyhow::Result<Option<String>> {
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

/// `(group_id, admin_visibility)` of a SECRET channel; `None` for a public or unknown id.
pub async fn secret_channel(
    conn: &Connection,
    channel_id: &str,
) -> anyhow::Result<Option<(String, String)>> {
    let mut rows = conn
        .query(
            "SELECT group_id, admin_visibility FROM channels \
             WHERE id = ?1 AND visibility = 'secret'",
            libsql::params![channel_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some((row.get(0)?, row.get(1)?)),
        None => None,
    })
}

/// Is `user_id` a member of the secret channel `channel_id`? The one predicate.
pub async fn is_secret_member(
    conn: &Connection,
    channel_id: &str,
    user_id: &str,
) -> anyhow::Result<bool> {
    let sql = format!("SELECT {}", crate::writes::secret_member_predicate("?1", "?2"));
    let mut rows = conn
        .query(&sql, libsql::params![channel_id.to_string(), user_id.to_string()])
        .await?;
    let row = rows
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("secret member predicate returned no row"))?;
    Ok(row.get::<i64>(0)? != 0)
}

/// What a group admin who is not in them may know of `group_id`'s secret channels, by each
/// channel's `admin_visibility`. Empty for anyone who is not an admin of the group.
pub async fn hidden_from_admin(
    conn: &Connection,
    group_id: &str,
    user_id: &str,
) -> anyhow::Result<Vec<HiddenSecretChannelWire>> {
    if !crate::groups::is_admin(conn, group_id, user_id).await? {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT c.id, c.name, c.admin_visibility, \
                (SELECT COUNT(*) FROM secret_channel_member scm \
                  JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = scm.user_id \
                  WHERE scm.channel_id = c.id) \
         FROM channels c \
         WHERE c.group_id = ?1 AND c.visibility = 'secret' AND c.admin_visibility <> 'none' \
           AND NOT {} \
         ORDER BY c.created_at, c.id",
        crate::writes::secret_member_predicate("c.id", "?2"),
    );
    let mut rows = conn
        .query(&sql, libsql::params![group_id.to_string(), user_id.to_string()])
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        let policy: String = row.get(2)?;
        out.push(hidden_wire(row.get(0)?, row.get(1)?, &policy, row.get::<i64>(3)?));
    }
    Ok(out)
}

/// One hidden channel as `policy` allows an admin to see it. `none` never reaches here.
pub fn hidden_wire(id: String, name: String, policy: &str, member_count: i64) -> HiddenSecretChannelWire {
    if policy == "details" {
        return HiddenSecretChannelWire {
            id,
            name: Some(name),
            member_count: Some(u32::try_from(member_count).unwrap_or(u32::MAX)),
        };
    }
    HiddenSecretChannelWire { id, name: None, member_count: None }
}

/// May `user_id` delete the secret channel `channel_id`? A group admin may, when it is a member
/// or the channel's policy lets it know the channel exists (`count`, `details`). Nobody else.
pub async fn may_delete(
    conn: &Connection,
    channel_id: &str,
    group_id: &str,
    admin_visibility: &str,
    user_id: &str,
) -> anyhow::Result<bool> {
    if !crate::groups::is_admin(conn, group_id, user_id).await? {
        return Ok(false);
    }
    if admin_visibility != "none" {
        return Ok(true);
    }
    is_secret_member(conn, channel_id, user_id).await
}

/// Insert `members` into secret channel `channel_id` and seed each one's live devices' watermarks
/// at the channel's head: history from the join, as on joining a group. Inside the caller's
/// transaction. The insert guard refuses anyone not in the group.
pub async fn insert_members(
    tx: &Connection,
    channel_id: &str,
    members: &[String],
    added_by: &str,
) -> anyhow::Result<()> {
    let cursor = crate::messages::seeded_watermark_cursor();
    for user in members {
        tx.execute(
            "INSERT OR IGNORE INTO secret_channel_member (channel_id, user_id, added_by) \
             VALUES (?1, ?2, ?3)",
            libsql::params![channel_id.to_string(), user.clone(), added_by.to_string()],
        )
        .await?;
        tx.execute(
            "DELETE FROM secret_channel_left WHERE channel_id = ?1 AND user_id = ?2",
            libsql::params![channel_id.to_string(), user.clone()],
        )
        .await?;
        tx.execute(
            "INSERT OR IGNORE INTO conversation_watermark \
                 (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
             SELECT ?1, ?2, ud.device_id, ?3, \
                    COALESCE((SELECT next_seq FROM conversation_seq WHERE conversation_id = ?1), 0), \
                    datetime('now') \
             FROM user_device ud \
             WHERE ud.user_id = ?2 AND ud.revoked_at IS NULL AND ud.mls_signature_pub IS NOT NULL",
            libsql::params![channel_id.to_string(), user.clone(), cursor.clone()],
        )
        .await?;
    }
    Ok(())
}

/// Every name in `users` is a current, human member of `group_id`. A bot never joins a secret
/// channel: its runtime listens only in the group's own room.
pub async fn all_human_group_members(
    conn: &Connection,
    group_id: &str,
    users: &[String],
) -> anyhow::Result<bool> {
    for user in users {
        if !crate::groups::is_member(conn, group_id, user).await? {
            return Ok(false);
        }
        if crate::bots::is_bot(conn, user).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Delete `user_id`'s rows in the secret channels of `group_id`, for a removal from or a leave of
/// the group, BEFORE the `group_member` row goes (the cascade trigger is the backstop). Returns
/// the channels it was in, which the caller hands to [`reap_emptied`] and wakes.
pub async fn leave_all_in_group(
    tx: &Connection,
    group_id: &str,
    user_id: &str,
) -> anyhow::Result<Vec<String>> {
    let channels = secret_channels_of(tx, user_id, Some(group_id)).await?;
    for channel in &channels {
        tx.execute(
            "DELETE FROM secret_channel_member WHERE channel_id = ?1 AND user_id = ?2",
            libsql::params![channel.clone(), user_id.to_string()],
        )
        .await?;
        crate::directory::bump_membership_version(tx, channel).await?;
        tx.execute(
            "DELETE FROM channel_mute WHERE channel_id = ?1 AND user_id = ?2",
            libsql::params![channel.clone(), user_id.to_string()],
        )
        .await?;
        // Out of the group is out of the channel: a later Discord claim does not put them back.
        tx.execute(
            "INSERT OR IGNORE INTO secret_channel_left (channel_id, user_id) VALUES (?1, ?2)",
            libsql::params![channel.clone(), user_id.to_string()],
        )
        .await?;
    }
    Ok(channels)
}

/// Add `user_id` to the channels of `channels` that are secret channels of `group_id`: the ones
/// a Discord claim proves they could view on Discord (#2555, the relay's signed list). Anything
/// else in the list (a public channel, another group's, a gone one) is ignored. The caller has
/// checked the proof; `user_id` must be a member of the group already. Their devices join the
/// channel's MLS group by external commit, which membership now admits.
pub async fn admit_from_discord(
    conn: &Connection,
    group_id: &str,
    user_id: &str,
    channels: &[String],
) -> anyhow::Result<Vec<String>> {
    let mut admitted = Vec::new();
    for channel in channels.iter().take(MAX_MEMBERS_PER_REQUEST) {
        match secret_channel(conn, channel).await? {
            Some((g, _)) if g == group_id => {}
            _ => continue,
        }
        // Only a channel the move made for a private Discord channel, and never back into one
        // its holder left.
        let mut rows = conn
            .query(
                "SELECT (SELECT 1 FROM discord_move_secret_channel WHERE channel_id = ?1 AND group_id = ?2), \
                        (SELECT 1 FROM secret_channel_left WHERE channel_id = ?1 AND user_id = ?3)",
                libsql::params![channel.clone(), group_id.to_string(), user_id.to_string()],
            )
            .await?;
        let (moved, left) = match rows.next().await? {
            Some(row) => (row.get::<Option<i64>>(0)?.is_some(), row.get::<Option<i64>>(1)?.is_some()),
            None => (false, false),
        };
        drop(rows);
        if !moved || left {
            continue;
        }
        if is_secret_member(conn, channel, user_id).await? {
            continue;
        }
        insert_members(conn, channel, std::slice::from_ref(&user_id.to_string()), user_id).await?;
        admitted.push(channel.clone());
    }
    Ok(admitted)
}

/// Tear down every channel of `candidates` that is a secret channel with no member left, history
/// and all, inside the caller's transaction. Returns the ones torn down, whose commit-log rows the
/// caller purges after commit. A candidate that still has a member, or is gone, is left alone.
pub async fn reap_emptied(tx: &Connection, candidates: &[String]) -> anyhow::Result<Vec<String>> {
    let mut dead = Vec::new();
    for channel in candidates {
        let mut rows = tx
            .query(
                "SELECT 1 FROM channels c WHERE c.id = ?1 AND c.visibility = 'secret' \
                   AND NOT EXISTS (SELECT 1 FROM secret_channel_member scm \
                                   JOIN group_member gm ON gm.group_id = c.group_id \
                                                       AND gm.user_id = scm.user_id \
                                   WHERE scm.channel_id = c.id)",
                libsql::params![channel.clone()],
            )
            .await?;
        let empty = rows.next().await?.is_some();
        drop(rows);
        if !empty {
            continue;
        }
        crate::teardown::purge_conversation_rows(tx, channel).await?;
        purge_secret_rows(tx, channel).await?;
        tx.execute("DELETE FROM channels WHERE id = ?1", libsql::params![channel.clone()])
            .await?;
        dead.push(channel.clone());
    }
    Ok(dead)
}

/// Every row naming secret channel `channel_id` beyond its history: members, its Discord move
/// mark, who left it. For every teardown of it.
pub async fn purge_secret_rows(conn: &Connection, channel_id: &str) -> anyhow::Result<()> {
    for table in ["secret_channel_member", "discord_move_secret_channel", "secret_channel_left"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE channel_id = ?1"),
            libsql::params![channel_id.to_string()],
        )
        .await?;
    }
    Ok(())
}

/// Tell each secret channel in `channels` that a member left, so a member still online stages
/// the removal now (#1081): the leaver cannot remove its own leaf. Best-effort, as the clients'
/// own wake-ups are; the membership version bumped with the removal makes the next seal wait
/// for it either way.
pub fn spawn_leave_wakes(state: &AppState, channels: Vec<String>) {
    if channels.is_empty() || state.broker.livekit_ready().is_none() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        for room in &channels {
            let payload = serde_json::json!({
                "type": "membership_changed",
                "conversation_id": room,
                "kind": "leave",
            });
            if let Err(e) = crate::broker::room_send_data(&state, room, &payload).await {
                tracing::warn!("secret channel leave wake-up failed: {e}");
            }
        }
    });
}

/// `POST /v1/channels/secret/add`.
pub async fn add_members(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AddSecretChannelMembersBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // Only for an authorized add of the group's own people: never an oracle on other accounts.
    if let Ok(actor) = resolve_actor(authed.as_deref(), parsed.requester_id.as_deref()) {
        if let Some((group_id, _)) = secret_channel(&conn, &parsed.channel_id).await? {
            if is_secret_member(&conn, &parsed.channel_id, &actor).await?
                && all_human_group_members(&conn, &group_id, &parsed.user_ids).await?
            {
                let behind = users_needing_update(&conn, &parsed.user_ids).await?;
                if !behind.is_empty() {
                    return Ok(needs_update_response(behind));
                }
            }
        }
    }
    let outcome = apply_add_members(&conn, authed.as_deref(), &parsed).await?;
    outcome_response::<AddSecretChannelMembersBody>(outcome)
}

/// Add group members to a secret channel. Authz: the actor is a member of the channel; every
/// name is a human member of its group.
pub async fn apply_add_members(
    conn: &Connection,
    authed: Option<&str>,
    body: &AddSecretChannelMembersBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if body.user_ids.is_empty() || body.user_ids.len() > MAX_MEMBERS_PER_REQUEST {
        return Ok(WriteOutcome::Invalid("user_ids out of range"));
    }
    let Some((group_id, _)) = secret_channel(conn, &body.channel_id).await? else {
        return Ok(WriteOutcome::Forbidden);
    };
    if !is_secret_member(conn, &body.channel_id, &actor).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    if !all_human_group_members(conn, &group_id, &body.user_ids).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // Nobody whose devices cannot show it (#2555).
    if !users_needing_update(conn, &body.user_ids).await?.is_empty() {
        return Ok(WriteOutcome::Forbidden);
    }
    let tx = crate::db::write_tx(conn).await?;
    insert_members(&tx, &body.channel_id, &body.user_ids, &actor).await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// `POST /v1/channels/secret/leave`.
pub async fn leave(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<LeaveSecretChannelBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let user = authed.clone().or_else(|| parsed.user_id.clone()).unwrap_or_default();
    let channel = std::slice::from_ref(&parsed.channel_id);
    // Read BEFORE the leave, whose teardown may delete them.
    let handles = crate::push::outstanding_handles(&conn, &user, channel).await;
    let (outcome, torn_down) = apply_leave(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, WriteOutcome::Ok) {
        crate::push::dismiss_conversations_now(state.db.clone(), &conn, &user, channel, handles)
            .await;
        // A LiveKit token is checked only at join: out of the channel's room (and its call) now.
        crate::broker::evict_user_from_rooms(&state, channel, &user).await;
    }
    if matches!(outcome, WriteOutcome::Ok) && torn_down {
        let log_conn = state.log_db.conn().await?;
        crate::teardown::purge_conversation_log(&log_conn, channel).await?;
    }
    outcome_response::<LeaveSecretChannelBody>(outcome)
}

/// Leave a secret channel (self only); the last member out deletes it. `(outcome, torn_down)`.
pub async fn apply_leave(
    conn: &Connection,
    authed: Option<&str>,
    body: &LeaveSecretChannelBody,
) -> anyhow::Result<(WriteOutcome, bool)> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok((o, false)),
    };
    if secret_channel(conn, &body.channel_id).await?.is_none()
        || !is_secret_member(conn, &body.channel_id, &user).await?
    {
        return Ok((WriteOutcome::Forbidden, false));
    }
    let tx = crate::db::write_tx(conn).await?;
    tx.execute(
        "DELETE FROM secret_channel_member WHERE channel_id = ?1 AND user_id = ?2",
        libsql::params![body.channel_id.clone(), user.clone()],
    )
    .await?;
    // A leave is a choice: no later Discord claim puts them back.
    tx.execute(
        "INSERT OR IGNORE INTO secret_channel_left (channel_id, user_id) VALUES (?1, ?2)",
        libsql::params![body.channel_id.clone(), user.clone()],
    )
    .await?;
    // #1874: senders re-check their tree before they next seal here.
    crate::directory::bump_membership_version(&tx, &body.channel_id).await?;
    tx.execute(
        "DELETE FROM channel_mute WHERE channel_id = ?1 AND user_id = ?2",
        libsql::params![body.channel_id.clone(), user.clone()],
    )
    .await?;
    let dead = reap_emptied(&tx, std::slice::from_ref(&body.channel_id)).await?;
    tx.commit().await?;
    Ok((WriteOutcome::Ok, !dead.is_empty()))
}

/// `POST /v1/read/secret-channel-members`.
pub async fn members(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let parsed: SecretChannelMembersBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    let who = match crate::reads::authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    Ok(ok_response::<SecretChannelMembersBody>(
        members_answer(&conn, &parsed.channel_id, &who).await?,
    ))
}

/// A secret channel's members for `who`, a member; otherwise nothing, told apart from no such
/// channel by nothing.
pub async fn members_answer(
    conn: &Connection,
    channel_id: &str,
    who: &str,
) -> anyhow::Result<SecretChannelMembersResponse> {
    if !is_secret_member(conn, channel_id, who).await? {
        return Ok(SecretChannelMembersResponse { authorized: false, members: Vec::new() });
    }
    let mut rows = conn
        .query(
            "SELECT scm.user_id, scm.added_by, scm.added_at FROM secret_channel_member scm \
             JOIN channels c ON c.id = scm.channel_id \
             JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = scm.user_id \
             WHERE scm.channel_id = ?1 ORDER BY scm.added_at, scm.user_id",
            libsql::params![channel_id.to_string()],
        )
        .await?;
    let mut members = Vec::new();
    while let Some(row) = rows.next().await? {
        members.push(SecretChannelMemberWire {
            user_id: row.get(0)?,
            added_by: row.get(1)?,
            added_at: row.get(2)?,
        });
    }
    Ok(SecretChannelMembersResponse { authorized: true, members })
}
