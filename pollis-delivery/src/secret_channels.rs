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
//!
//! ## Roles (#2581)
//!
//! A secret channel may be given to roles of its group (`secret_channel_role`: `admin`, the
//! built-in Admin role, or a `group_tag`). Migration `000078`'s triggers keep the roster in step:
//! everyone holding one is a member (`direct = 0` when that is the only reason), and whoever loses
//! every role of the channel leaves it unless they were added directly. So `secret_channel_member`
//! stays the one roster, every gate below reads it unchanged, and no write path can leave a role
//! holder out. The MLS side is the one a direct add or a leave already uses: a joiner's own device
//! external-joins once it sees the channel listed, the next sender adds any device still missing,
//! and a removal is committed by a member device on the channel's `leave` wake or before its next
//! seal (the triggers bump the membership version). A role holder cannot leave ([`apply_leave`]):
//! only losing the role takes them out, as on Discord.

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
use pollis_api::groups::{AddSecretChannelMembersBody, LeaveSecretChannelBody, SetSecretChannelRolesBody};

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
/// transaction. The insert guard refuses anyone not in the group. Someone already in it through
/// a role becomes a direct member (#2581), so losing the role no longer takes them out.
pub async fn insert_members(
    tx: &Connection,
    channel_id: &str,
    members: &[String],
    added_by: &str,
) -> anyhow::Result<()> {
    let cursor = crate::messages::seeded_watermark_cursor();
    for user in members {
        tx.execute(
            "INSERT INTO secret_channel_member (channel_id, user_id, added_by, direct) \
             VALUES (?1, ?2, ?3, 1) \
             ON CONFLICT(channel_id, user_id) DO UPDATE SET direct = 1 WHERE direct = 0",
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
    for table in ["secret_channel_role", "secret_channel_member", "discord_move_secret_channel", "secret_channel_left"] {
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
    // #2581: a member the channel's roles keep in it is told why, so the app can say so. Only a
    // member hears it, who reads the channel's roles anyway.
    if is_secret_member(&conn, &parsed.channel_id, &user).await?
        && !roles_held(&conn, &parsed.channel_id, &user).await?.is_empty()
    {
        return Ok(crate::error::Refusal::ThroughRole.into_response());
    }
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
    // #2581: someone the channel's roles keep in it leaves only by losing them, so the roster
    // never drops a role holder. This is the one path that takes a single person out of a channel
    // while they stay in its group.
    if !roles_held(conn, &body.channel_id, &user).await?.is_empty() {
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
        return Ok(SecretChannelMembersResponse { authorized: false, members: Vec::new(), role_ids: Vec::new() });
    }
    let mut rows = conn
        .query(
            "SELECT scm.user_id, scm.added_by, scm.added_at, scm.direct FROM secret_channel_member scm \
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
            direct: row.get::<i64>(3)? != 0,
            role_ids: Vec::new(),
        });
    }
    drop(rows);
    let role_ids = channel_roles(conn, channel_id).await?;
    if !role_ids.is_empty() {
        for m in &mut members {
            m.role_ids = roles_held(conn, channel_id, &m.user_id).await?;
        }
    }
    Ok(SecretChannelMembersResponse { authorized: true, members, role_ids })
}

// ── Roles (#2581) ──────────────────────────────────────────────────────────────────────────────

/// The roles channel `?1` is given to, oldest first.
pub const CHANNEL_ROLES_SQL: &str =
    "SELECT role_id FROM secret_channel_role WHERE channel_id = ?1 ORDER BY added_at, role_id";

/// The roles of channel `?1` that user `?2` holds, by the triggers' own rule: the Admin role is
/// `group_member.role`, any other one a `group_tag_member` row, both only while in the group.
pub const ROLES_HELD_SQL: &str = "SELECT r.role_id FROM secret_channel_role r \
     JOIN channels c ON c.id = r.channel_id \
     JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = ?2 \
     WHERE r.channel_id = ?1 \
       AND ((r.role_id = 'admin' AND gm.role = 'admin') \
            OR EXISTS (SELECT 1 FROM group_tag_member tm WHERE tm.tag_id = r.role_id AND tm.user_id = ?2)) \
     ORDER BY r.added_at, r.role_id";

/// The secret channels of group `?1` given to at least one role.
pub const ROLE_SYNCED_CHANNELS_SQL: &str = "SELECT DISTINCT r.channel_id FROM secret_channel_role r \
     JOIN channels c ON c.id = r.channel_id WHERE c.group_id = ?1 AND c.visibility = 'secret'";

/// Who is in channel `?1`, for a role change's before-and-after.
pub const CHANNEL_ROSTER_SQL: &str = "SELECT user_id FROM secret_channel_member WHERE channel_id = ?1";

/// The most roles one channel is given to: every role a group may have, and Admin.
pub const MAX_ROLES_PER_CHANNEL: usize = pollis_api::roles::MAX_ROLES_PER_GROUP + 1;

/// The roles `channel_id` is given to, oldest first.
pub async fn channel_roles(conn: &Connection, channel_id: &str) -> anyhow::Result<Vec<String>> {
    crate::util::query_strings(conn, CHANNEL_ROLES_SQL, libsql::params![channel_id.to_string()]).await
}

/// The roles of `channel_id` that `user_id` holds: what keeps them in it, beyond a direct add.
pub async fn roles_held(conn: &Connection, channel_id: &str, user_id: &str) -> anyhow::Result<Vec<String>> {
    crate::util::query_strings(
        conn,
        ROLES_HELD_SQL,
        libsql::params![channel_id.to_string(), user_id.to_string()],
    )
    .await
}

/// Check the roles a secret channel of `group_id` is to be given: in range, no repeats, each one
/// `admin` or the group's own. `None` when fine, else the refusal.
pub async fn check_role_ids(
    conn: &Connection,
    group_id: &str,
    role_ids: &[String],
) -> anyhow::Result<Option<WriteOutcome>> {
    if role_ids.len() > MAX_ROLES_PER_CHANNEL {
        return Ok(Some(WriteOutcome::Invalid("role_ids out of range")));
    }
    let mut seen = std::collections::HashSet::new();
    if !role_ids.iter().all(|r| seen.insert(r.as_str())) {
        return Ok(Some(WriteOutcome::Invalid("role_ids repeat a role")));
    }
    for role in role_ids {
        if role != pollis_api::roles::ADMIN_ROLE_ID
            && crate::roles::role_group(conn, role).await?.as_deref() != Some(group_id)
        {
            return Ok(Some(WriteOutcome::Forbidden));
        }
    }
    Ok(None)
}

/// Give `channel_id` to exactly `role_ids`, inside the caller's transaction: the roles it no
/// longer has go first (their people leave, unless something else keeps them), then the new ones
/// (their people join). The triggers move the people.
pub async fn replace_roles(
    tx: &Connection,
    channel_id: &str,
    role_ids: &[String],
    added_by: &str,
) -> anyhow::Result<()> {
    let current = channel_roles(tx, channel_id).await?;
    for role in current.iter().filter(|r| !role_ids.contains(r)) {
        tx.execute(
            "DELETE FROM secret_channel_role WHERE channel_id = ?1 AND role_id = ?2",
            libsql::params![channel_id.to_string(), role.clone()],
        )
        .await?;
    }
    for role in role_ids.iter().filter(|r| !current.contains(r)) {
        tx.execute(
            "INSERT INTO secret_channel_role (channel_id, role_id, added_by) VALUES (?1, ?2, ?3)",
            libsql::params![channel_id.to_string(), role.clone(), added_by.to_string()],
        )
        .await?;
    }
    Ok(())
}

/// Who is in each role-synced secret channel of a group, read before a write that changes roles,
/// so [`settle_role_sync`] can tell who joined and who left.
pub struct RoleSyncRosters {
    group_id: String,
    rosters: Vec<(String, Vec<String>)>,
}

/// [`RoleSyncRosters`] of `group_id`'s role-synced secret channels, now.
pub async fn role_sync_rosters(conn: &Connection, group_id: &str) -> anyhow::Result<RoleSyncRosters> {
    let channels =
        crate::util::query_strings(conn, ROLE_SYNCED_CHANNELS_SQL, libsql::params![group_id.to_string()]).await?;
    rosters_of(conn, group_id, channels).await
}

async fn rosters_of(conn: &Connection, group_id: &str, channels: Vec<String>) -> anyhow::Result<RoleSyncRosters> {
    let mut rosters = Vec::with_capacity(channels.len());
    for channel in channels {
        let users = crate::util::query_strings(conn, CHANNEL_ROSTER_SQL, libsql::params![channel.clone()]).await?;
        rosters.push((channel, users));
    }
    Ok(RoleSyncRosters { group_id: group_id.to_string(), rosters })
}

/// What a role change did to its group's secret channels.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RoleSyncChange {
    /// Channels someone joined.
    pub joined: Vec<String>,
    /// Channels someone left, and who.
    pub left: Vec<(String, Vec<String>)>,
    /// Channels it emptied, torn down (their commit logs are the caller's to purge).
    pub torn_down: Vec<String>,
}

/// After a write that changed roles: compare `before` with now, tear down any channel the change
/// emptied (the last member out deletes it, as on a leave) and answer what moved.
pub async fn diff_role_sync(conn: &Connection, before: &RoleSyncRosters) -> anyhow::Result<RoleSyncChange> {
    let mut channels: Vec<String> = before.rosters.iter().map(|(c, _)| c.clone()).collect();
    let now_synced =
        crate::util::query_strings(conn, ROLE_SYNCED_CHANNELS_SQL, libsql::params![before.group_id.clone()]).await?;
    for c in now_synced {
        if !channels.contains(&c) {
            channels.push(c);
        }
    }
    let after = rosters_of(conn, &before.group_id, channels).await?;
    let mut change = RoleSyncChange::default();
    let mut emptied = Vec::new();
    for (channel, now) in &after.rosters {
        let was: &[String] = before
            .rosters
            .iter()
            .find(|(c, _)| c == channel)
            .map(|(_, u)| u.as_slice())
            .unwrap_or(&[]);
        if now.iter().any(|u| !was.contains(u)) {
            change.joined.push(channel.clone());
        }
        let gone: Vec<String> = was.iter().filter(|u| !now.contains(u)).cloned().collect();
        if !gone.is_empty() {
            if now.is_empty() {
                emptied.push(channel.clone());
            }
            change.left.push((channel.clone(), gone));
        }
    }
    if !emptied.is_empty() {
        let tx = crate::db::write_tx(conn).await?;
        change.torn_down = reap_emptied(&tx, &emptied).await?;
        tx.commit().await?;
    }
    Ok(change)
}

/// [`diff_role_sync`], then what follows from it: the emptied channels' commit logs purged, and
/// the wakes ([`spawn_role_sync_wakes`]).
pub async fn settle_role_sync(state: &AppState, conn: &Connection, before: &RoleSyncRosters) -> anyhow::Result<()> {
    let change = diff_role_sync(conn, before).await?;
    if !change.torn_down.is_empty() {
        let log_conn = state.log_db.conn().await?;
        crate::teardown::purge_conversation_log(&log_conn, &change.torn_down).await?;
    }
    spawn_role_sync_wakes(state, &before.group_id, change);
    Ok(())
}

/// [`settle_role_sync`] for a role write that already landed: a failure is logged, never the
/// write's answer.
pub async fn settle_role_sync_logged(state: &AppState, before: Option<RoleSyncRosters>) {
    let Some(before) = before else {
        return;
    };
    let conn = match state.db.conn().await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("secret channel roles: settle: {e}");
            return;
        }
    };
    if let Err(e) = settle_role_sync(state, &conn, &before).await {
        tracing::warn!("secret channel roles: settle: {e}");
    }
}

/// Wake whoever acts on a role change. A channel someone left: its room gets the `leave` wake, so
/// a member device still online commits the removal now (#1081), and those who left are put out
/// of its room (a LiveKit token is checked only at join). A channel someone joined: its room, so
/// its members' lists move, and the group's room, so the joiner's devices list the channel and
/// join its MLS group. An app before #2581 lists it too, and the next sender adds it, as after a
/// direct add.
pub fn spawn_role_sync_wakes(state: &AppState, group_id: &str, change: RoleSyncChange) {
    let surviving: Vec<(String, Vec<String>)> = change
        .left
        .into_iter()
        .filter(|(c, _)| !change.torn_down.contains(c))
        .collect();
    let joined: Vec<String> = change
        .joined
        .into_iter()
        .filter(|c| !change.torn_down.contains(c) && !surviving.iter().any(|(s, _)| s == c))
        .collect();
    let group_moved = !joined.is_empty() || !surviving.is_empty() || !change.torn_down.is_empty();
    spawn_leave_wakes(state, surviving.iter().map(|(c, _)| c.clone()).collect());
    if !group_moved || state.broker.livekit_ready().is_none() {
        return;
    }
    let state = state.clone();
    let group_id = group_id.to_string();
    tokio::spawn(async move {
        for (room, users) in &surviving {
            for user in users {
                crate::broker::evict_user_from_rooms(&state, std::slice::from_ref(room), user).await;
            }
        }
        for room in &joined {
            let payload = serde_json::json!({ "type": "membership_changed", "conversation_id": room });
            if let Err(e) = crate::broker::room_send_data(&state, room, &payload).await {
                tracing::warn!("secret channel role join wake-up failed: {e}");
            }
        }
        let payload = serde_json::json!({ "type": "membership_changed", "group_id": group_id });
        if let Err(e) = crate::broker::room_send_data(&state, &group_id, &payload).await {
            tracing::warn!("secret channel role change group wake-up failed: {e}");
        }
    });
}

/// The rosters a role write in `group_id` may move, for [`settle_role_sync_logged`]. `None` when
/// they cannot be read, which only costs the wakes.
pub async fn before_role_write(conn: &Connection, group_id: &str) -> Option<RoleSyncRosters> {
    match role_sync_rosters(conn, group_id).await {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::warn!("secret channel roles: rosters before a role write: {e}");
            None
        }
    }
}

/// `POST /v1/channels/secret/roles`.
pub async fn set_roles(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<SetSecretChannelRolesBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let before = match secret_channel(&conn, &parsed.channel_id).await? {
        Some((group_id, _)) => before_role_write(&conn, &group_id).await,
        None => None,
    };
    let outcome = apply_set_roles(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, WriteOutcome::Ok) {
        settle_role_sync_logged(&state, before).await;
    }
    outcome_response::<SetSecretChannelRolesBody>(outcome)
}

/// Give a secret channel to exactly `role_ids`. Authz: an admin of its group who is in the
/// channel; every role `admin` or the group's own. An admin outside the channel may not: giving
/// it to a role they hold would let themselves in.
pub async fn apply_set_roles(
    conn: &Connection,
    authed: Option<&str>,
    body: &SetSecretChannelRolesBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    let Some((group_id, _)) = secret_channel(conn, &body.channel_id).await? else {
        return Ok(WriteOutcome::Forbidden);
    };
    if !crate::groups::is_admin(conn, &group_id, &actor).await?
        || !is_secret_member(conn, &body.channel_id, &actor).await?
    {
        return Ok(WriteOutcome::Forbidden);
    }
    if let Some(refused) = check_role_ids(conn, &group_id, &body.role_ids).await? {
        return Ok(refused);
    }
    let tx = crate::db::write_tx(conn).await?;
    replace_roles(&tx, &body.channel_id, &body.role_ids, &actor).await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}
