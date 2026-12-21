//! Group tags (#294): named subsets of a group's members that its admins manage. Wire types and
//! the name rule: `pollis_api::tags`. Schema: migration `000075_group_tags`.
//!
//! ## Authorization
//!
//!   - create, rename, change who may mention, delete, add and remove members: an admin of the
//!     tag's group. Every member named must be a current, human member of it.
//!   - read: a current member of the group (tags and their members are group metadata, as the
//!     member list is).
//!
//! A tag grants nothing: no gate in the DS reads `group_tag`. Leaving or removal from the group
//! takes the person out of its tags (explicitly, and the migration's trigger as a backstop).
//!
//! ## From Discord (#1180)
//!
//! An admin's device seeds the group's tags from the moving server's roles at configure
//! (`discord_role_id`). A claim's signed guild proof lists the roles its holder has there; the DS
//! puts them in those tags ([`admit_from_discord`], `added_by` [`ADDED_BY_DISCORD`]) and remembers
//! which Discord account they claimed ([`remember_discord_member`]), so a role change the relay
//! reports while the move is live ([`relay_member_roles`]) reaches their tags. The memory goes at
//! Finish, Undo, removal from the group and account deletion.

use axum::{extract::State, response::Response};
use libsql::Connection;

use crate::error::AppError;
use crate::writes::{gate_and_parse, ok_response, outcome_response, resolve_actor, RawRequest, WriteOutcome};
use crate::AppState;
use pollis_api::tags::{
    is_tag_name, CreateGroupTagBody, DeleteGroupTagBody, GroupTagMembersBody, GroupTagWire, GroupTagsBody,
    GroupTagsResponse, RelayMemberRolesBody, UpdateGroupTagBody, ADDED_BY_DISCORD, MAX_TAGS_PER_GROUP,
    MAX_TAG_MEMBERS_PER_REQUEST,
};

/// The refusal for a name that breaks the rule.
pub const TAG_NAME_INVALID: &str = "a tag name is 1-32 of a-z, 0-9, _ and -, starting and ending with a letter or digit";
/// The refusal for a name another tag of the group has.
pub const TAG_NAME_TAKEN: &str = "the group already has a tag with that name";

/// The realtime nudge a group's rooms get when its tags change; clients read them again.
fn changed_event(group_id: &str) -> serde_json::Value {
    serde_json::json!({ "type": "tags_changed", "group_id": group_id })
}

/// Tell the group's rooms that its tags changed, in the background. Best-effort: clients also
/// read them again on their next visit.
pub fn spawn_changed_wakes(state: &AppState, group_id: String) {
    if state.broker.livekit_ready().is_none() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let Ok(conn) = state.db.conn().await else {
            return;
        };
        let rooms = crate::broker::group_rooms(&conn, &group_id)
            .await
            .unwrap_or_else(|_| vec![group_id.clone()]);
        let event = changed_event(&group_id);
        for room in rooms {
            if let Err(e) = crate::broker::room_send_data(&state, &room, &event).await {
                tracing::warn!("tags wake-up failed (non-fatal): {e}");
            }
        }
    });
}

/// The group of tag `tag_id`, or `None` for an unknown tag.
pub async fn tag_group(conn: &Connection, tag_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query("SELECT group_id FROM group_tag WHERE id = ?1", libsql::params![tag_id.to_string()])
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get(0)?),
        None => None,
    })
}

async fn name_taken(conn: &Connection, group_id: &str, name: &str, except: Option<&str>) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM group_tag WHERE group_id = ?1 AND name = ?2 AND (?3 IS NULL OR id <> ?3)",
            libsql::params![group_id.to_string(), name.to_string(), except.map(str::to_string)],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// Every name in `users` is a current, human member of `group_id`.
async fn all_human_members(conn: &Connection, group_id: &str, users: &[String]) -> anyhow::Result<bool> {
    crate::secret_channels::all_human_group_members(conn, group_id, users).await
}

/// Put `users` in tag `tag_id` as `added_by`, inside the caller's transaction. A row already
/// there stays, except that an admin's add takes over a row Discord made (so a later role change
/// on Discord no longer takes them out).
async fn insert_members(tx: &Connection, tag_id: &str, users: &[String], added_by: &str) -> anyhow::Result<()> {
    for user in users {
        tx.execute(
            "INSERT INTO group_tag_member (tag_id, user_id, added_by) VALUES (?1, ?2, ?3) \
             ON CONFLICT(tag_id, user_id) DO UPDATE SET added_by = excluded.added_by \
             WHERE group_tag_member.added_by = ?4 AND excluded.added_by <> ?4",
            libsql::params![tag_id.to_string(), user.clone(), added_by.to_string(), ADDED_BY_DISCORD],
        )
        .await?;
    }
    Ok(())
}

/// The group's tags, oldest first, with their current members.
pub async fn list_tags(conn: &Connection, group_id: &str) -> anyhow::Result<Vec<GroupTagWire>> {
    let mut rows = conn
        .query(
            "SELECT id, name, mentionable, discord_role_id FROM group_tag WHERE group_id = ?1 \
             ORDER BY created_at, id",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut tags = Vec::new();
    while let Some(row) = rows.next().await? {
        tags.push(GroupTagWire {
            id: row.get(0)?,
            name: row.get(1)?,
            mentionable: row.get::<i64>(2)? != 0,
            discord_role_id: row.get(3)?,
            member_ids: Vec::new(),
        });
    }
    drop(rows);
    let mut rows = conn
        .query(
            "SELECT tm.tag_id, tm.user_id FROM group_tag_member tm \
             JOIN group_tag t ON t.id = tm.tag_id \
             JOIN group_member gm ON gm.group_id = t.group_id AND gm.user_id = tm.user_id \
             WHERE t.group_id = ?1 ORDER BY tm.added_at, tm.user_id",
            libsql::params![group_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let tag: String = row.get(0)?;
        let user: String = row.get(1)?;
        if let Some(t) = tags.iter_mut().find(|t| t.id == tag) {
            t.member_ids.push(user);
        }
    }
    Ok(tags)
}

/// `POST /v1/read/tags`.
pub async fn read_tags(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let parsed: GroupTagsBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    let who = match crate::reads::authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    Ok(ok_response::<GroupTagsBody>(tags_answer(&conn, &parsed.group_id, &who).await?))
}

/// The group's tags for `who`, a current member; otherwise nothing.
pub async fn tags_answer(conn: &Connection, group_id: &str, who: &str) -> anyhow::Result<GroupTagsResponse> {
    if !crate::groups::is_member(conn, group_id, who).await? {
        return Ok(GroupTagsResponse::default());
    }
    Ok(GroupTagsResponse { authorized: true, tags: list_tags(conn, group_id).await? })
}

/// `POST /v1/tags/create`.
pub async fn create_tag(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateGroupTagBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = apply_create_tag(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, WriteOutcome::Ok) {
        spawn_changed_wakes(&state, parsed.group_id.clone());
    }
    outcome_response::<CreateGroupTagBody>(outcome)
}

/// Create a tag. Authz: an admin of the group; every first member a human member of it. A
/// Discord role's tag only while the group has a move, once per role. Creating an id that is
/// already the same tag (a retry) succeeds without change.
pub async fn apply_create_tag(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateGroupTagBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if body.id.is_empty() || body.id.len() > 128 || body.member_ids.len() > MAX_TAG_MEMBERS_PER_REQUEST {
        return Ok(WriteOutcome::Invalid("id or member_ids out of range"));
    }
    if !is_tag_name(&body.name) {
        return Ok(WriteOutcome::Invalid(TAG_NAME_INVALID));
    }
    if body.discord_role_id.as_deref().is_some_and(|r| !pollis_api::discord_claim::is_snowflake(r)) {
        return Ok(WriteOutcome::Invalid("discord_role_id"));
    }
    if !crate::groups::is_admin(conn, &body.group_id, &actor).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    if !all_human_members(conn, &body.group_id, &body.member_ids).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // A retry of a create that landed.
    if tag_group(conn, &body.id).await?.is_some() {
        let same = conn
            .query(
                "SELECT 1 FROM group_tag WHERE id = ?1 AND group_id = ?2 AND name = ?3",
                libsql::params![body.id.clone(), body.group_id.clone(), body.name.clone()],
            )
            .await?
            .next()
            .await?
            .is_some();
        return Ok(if same { WriteOutcome::Ok } else { WriteOutcome::Forbidden });
    }
    if body.discord_role_id.is_some() && crate::ingest::move_guild(conn, &body.group_id).await?.is_none() {
        return Ok(WriteOutcome::Forbidden);
    }
    let tx = crate::db::write_tx(conn).await?;
    let count = crate::util::query_strings(
        &tx,
        "SELECT CAST(COUNT(*) AS TEXT) FROM group_tag WHERE group_id = ?1",
        libsql::params![body.group_id.clone()],
    )
    .await?
    .first()
    .and_then(|c| c.parse::<usize>().ok())
    .unwrap_or(0);
    if count >= MAX_TAGS_PER_GROUP {
        return Ok(WriteOutcome::Invalid("the group has as many tags as it may"));
    }
    if name_taken(&tx, &body.group_id, &body.name, None).await? {
        return Ok(WriteOutcome::Invalid(TAG_NAME_TAKEN));
    }
    if let Some(role) = body.discord_role_id.as_deref() {
        let mut rows = tx
            .query(
                "SELECT 1 FROM group_tag WHERE group_id = ?1 AND discord_role_id = ?2",
                libsql::params![body.group_id.clone(), role.to_string()],
            )
            .await?;
        if rows.next().await?.is_some() {
            return Ok(WriteOutcome::Invalid("the group already has a tag for that role"));
        }
    }
    tx.execute(
        "INSERT INTO group_tag (id, group_id, name, mentionable, discord_role_id, created_by) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        libsql::params![
            body.id.clone(),
            body.group_id.clone(),
            body.name.clone(),
            i64::from(body.mentionable),
            body.discord_role_id.clone(),
            actor.clone()
        ],
    )
    .await?;
    insert_members(&tx, &body.id, &body.member_ids, &actor).await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// The group of `tag_id` when `actor` is one of its admins.
async fn admin_tag_group(conn: &Connection, tag_id: &str, actor: &str) -> anyhow::Result<Option<String>> {
    let Some(group_id) = tag_group(conn, tag_id).await? else {
        return Ok(None);
    };
    if !crate::groups::is_admin(conn, &group_id, actor).await? {
        return Ok(None);
    }
    Ok(Some(group_id))
}

/// `POST /v1/tags/update`.
pub async fn update_tag(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<UpdateGroupTagBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let (outcome, group) = apply_update_tag(&conn, authed.as_deref(), &parsed).await?;
    if let (WriteOutcome::Ok, Some(group)) = (&outcome, group) {
        spawn_changed_wakes(&state, group);
    }
    outcome_response::<UpdateGroupTagBody>(outcome)
}

/// Rename a tag or change who may mention it. Authz: an admin of its group.
pub async fn apply_update_tag(
    conn: &Connection,
    authed: Option<&str>,
    body: &UpdateGroupTagBody,
) -> anyhow::Result<(WriteOutcome, Option<String>)> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok((o, None)),
    };
    if body.name.is_none() && body.mentionable.is_none() {
        return Ok((WriteOutcome::Invalid("nothing to change"), None));
    }
    if body.name.as_deref().is_some_and(|n| !is_tag_name(n)) {
        return Ok((WriteOutcome::Invalid(TAG_NAME_INVALID), None));
    }
    let Some(group_id) = admin_tag_group(conn, &body.tag_id, &actor).await? else {
        return Ok((WriteOutcome::Forbidden, None));
    };
    let tx = crate::db::write_tx(conn).await?;
    if let Some(name) = body.name.as_deref() {
        if name_taken(&tx, &group_id, name, Some(&body.tag_id)).await? {
            return Ok((WriteOutcome::Invalid(TAG_NAME_TAKEN), None));
        }
        tx.execute(
            "UPDATE group_tag SET name = ?2 WHERE id = ?1",
            libsql::params![body.tag_id.clone(), name.to_string()],
        )
        .await?;
    }
    if let Some(mentionable) = body.mentionable {
        tx.execute(
            "UPDATE group_tag SET mentionable = ?2 WHERE id = ?1",
            libsql::params![body.tag_id.clone(), i64::from(mentionable)],
        )
        .await?;
    }
    tx.commit().await?;
    Ok((WriteOutcome::Ok, Some(group_id)))
}

/// `POST /v1/tags/delete`.
pub async fn delete_tag(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<DeleteGroupTagBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let (outcome, group) = apply_delete_tag(&conn, authed.as_deref(), &parsed).await?;
    if let (WriteOutcome::Ok, Some(group)) = (&outcome, group) {
        spawn_changed_wakes(&state, group);
    }
    outcome_response::<DeleteGroupTagBody>(outcome)
}

/// Delete a tag and its member list. Authz: an admin of its group. A gone tag is a success.
pub async fn apply_delete_tag(
    conn: &Connection,
    authed: Option<&str>,
    body: &DeleteGroupTagBody,
) -> anyhow::Result<(WriteOutcome, Option<String>)> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok((o, None)),
    };
    if tag_group(conn, &body.tag_id).await?.is_none() {
        return Ok((WriteOutcome::Ok, None));
    }
    let Some(group_id) = admin_tag_group(conn, &body.tag_id, &actor).await? else {
        return Ok((WriteOutcome::Forbidden, None));
    };
    let tx = crate::db::write_tx(conn).await?;
    tx.execute("DELETE FROM group_tag_member WHERE tag_id = ?1", libsql::params![body.tag_id.clone()])
        .await?;
    tx.execute("DELETE FROM group_tag WHERE id = ?1", libsql::params![body.tag_id.clone()])
        .await?;
    tx.commit().await?;
    Ok((WriteOutcome::Ok, Some(group_id)))
}

/// `POST /v1/tags/members`.
pub async fn set_members(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<GroupTagMembersBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let (outcome, group) = apply_set_members(&conn, authed.as_deref(), &parsed).await?;
    if let (WriteOutcome::Ok, Some(group)) = (&outcome, group) {
        spawn_changed_wakes(&state, group);
    }
    outcome_response::<GroupTagMembersBody>(outcome)
}

/// Add and remove a tag's members. Authz: an admin of its group; everyone added a human member
/// of it (anyone may be removed, so a stale row can always go).
pub async fn apply_set_members(
    conn: &Connection,
    authed: Option<&str>,
    body: &GroupTagMembersBody,
) -> anyhow::Result<(WriteOutcome, Option<String>)> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok((o, None)),
    };
    let total = body.add.len() + body.remove.len();
    if total == 0 || total > MAX_TAG_MEMBERS_PER_REQUEST {
        return Ok((WriteOutcome::Invalid("add and remove out of range"), None));
    }
    let Some(group_id) = admin_tag_group(conn, &body.tag_id, &actor).await? else {
        return Ok((WriteOutcome::Forbidden, None));
    };
    if !all_human_members(conn, &group_id, &body.add).await? {
        return Ok((WriteOutcome::Forbidden, None));
    }
    let tx = crate::db::write_tx(conn).await?;
    for user in &body.remove {
        tx.execute(
            "DELETE FROM group_tag_member WHERE tag_id = ?1 AND user_id = ?2",
            libsql::params![body.tag_id.clone(), user.clone()],
        )
        .await?;
    }
    insert_members(&tx, &body.tag_id, &body.add, &actor).await?;
    tx.commit().await?;
    Ok((WriteOutcome::Ok, Some(group_id)))
}

/// Put `user_id`, a current member of `group_id`, in each of the group's tags seeded from one of
/// `roles` (the roles a claim's signed proof says they hold on the moving server). Returns how
/// many tags they joined. Inside the caller's transaction, if any.
pub async fn admit_from_discord(conn: &Connection, group_id: &str, user_id: &str, roles: &[String]) -> anyhow::Result<usize> {
    let mut joined = 0;
    for role in roles.iter().take(MAX_TAGS_PER_GROUP) {
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO group_tag_member (tag_id, user_id, added_by) \
                 SELECT t.id, ?3, ?4 FROM group_tag t WHERE t.group_id = ?1 AND t.discord_role_id = ?2",
                libsql::params![group_id.to_string(), role.clone(), user_id.to_string(), ADDED_BY_DISCORD],
            )
            .await?;
        joined += usize::try_from(changed).unwrap_or(0);
    }
    Ok(joined)
}

/// Remember that `user_id` claimed Discord account `discord_user_id` in moving group `group_id`,
/// so the relay's later role changes reach their tags. A later claim of the same account by
/// someone else replaces it (the DS refuses a second live claim elsewhere; this is the backstop).
pub async fn remember_discord_member(
    conn: &Connection,
    group_id: &str,
    discord_user_id: &str,
    user_id: &str,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO discord_move_member (group_id, discord_user_id, user_id) VALUES (?1, ?2, ?3) \
         ON CONFLICT(group_id, discord_user_id) DO UPDATE SET user_id = excluded.user_id, \
             claimed_at = datetime('now')",
        libsql::params![group_id.to_string(), discord_user_id.to_string(), user_id.to_string()],
    )
    .await?;
    Ok(())
}

/// A claim's proof checked out: put its holder in their roles' tags and remember the account.
/// Returns whether any tag changed, for the caller's wake-up.
pub async fn apply_discord_proof(
    conn: &Connection,
    group_id: &str,
    user_id: &str,
    att: &pollis_api::discord_claim::Attestation,
) -> anyhow::Result<bool> {
    let Some(guild) = att.guild.as_ref() else {
        return Ok(false);
    };
    remember_discord_member(conn, group_id, &att.discord_user_id, user_id).await?;
    Ok(admit_from_discord(conn, group_id, user_id, &guild.roles).await? > 0)
}

/// Forget who claimed what in `group_id` (Finish, Undo).
pub async fn forget_discord_members(conn: &Connection, group_id: &str) -> anyhow::Result<()> {
    conn.execute("DELETE FROM discord_move_member WHERE group_id = ?1", libsql::params![group_id.to_string()])
        .await?;
    Ok(())
}

/// `user_id` leaves `group_id` (a leave or a removal), before the `group_member` row goes: out
/// of its tags (the trigger is the backstop) and out of its Discord claim memory.
pub async fn leave_all_in_group(tx: &Connection, group_id: &str, user_id: &str) -> anyhow::Result<()> {
    tx.execute(
        "DELETE FROM group_tag_member WHERE user_id = ?1 \
           AND tag_id IN (SELECT id FROM group_tag WHERE group_id = ?2)",
        libsql::params![user_id.to_string(), group_id.to_string()],
    )
    .await?;
    tx.execute(
        "DELETE FROM discord_move_member WHERE group_id = ?1 AND user_id = ?2",
        libsql::params![group_id.to_string(), user_id.to_string()],
    )
    .await?;
    Ok(())
}

/// Every row of `group_id`'s tags, for the group's teardown.
pub async fn purge_group(conn: &Connection, group_id: &str) -> anyhow::Result<()> {
    let gid = || libsql::params![group_id.to_string()];
    conn.execute(
        "DELETE FROM group_tag_member WHERE tag_id IN (SELECT id FROM group_tag WHERE group_id = ?1)",
        gid(),
    )
    .await?;
    conn.execute("DELETE FROM group_tag WHERE group_id = ?1", gid()).await?;
    conn.execute("DELETE FROM discord_move_member WHERE group_id = ?1", gid()).await?;
    Ok(())
}

/// Every row naming `user_id`, for account deletion. `group_tag.created_by` is an audit field:
/// it collapses to the tag's id rather than naming someone gone.
pub async fn purge_user(conn: &Connection, user_id: &str) -> anyhow::Result<()> {
    let uid = || libsql::params![user_id.to_string()];
    conn.execute("DELETE FROM group_tag_member WHERE user_id = ?1", uid()).await?;
    conn.execute("DELETE FROM discord_move_member WHERE user_id = ?1", uid()).await?;
    conn.execute("UPDATE group_tag SET created_by = id WHERE created_by = ?1", uid()).await?;
    conn.execute("UPDATE group_tag_member SET added_by = user_id WHERE added_by = ?1", uid())
        .await?;
    Ok(())
}

/// `POST /v1/relay/member-roles`: a claimed member's roles changed on Discord while the move is
/// live. Their Discord-made rows follow: in the tags of `roles`, out of the other Discord-seeded
/// tags where Discord put them (an admin's own add stands). An account nobody claimed is a
/// success that changes nothing, so the relay learns nothing about who has moved.
pub async fn relay_member_roles(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, move_state) =
        match crate::ingest::relay_gate::<RelayMemberRolesBody>(&state, &req, |b| &b.group_id).await? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
    if !pollis_api::discord_claim::is_snowflake(&parsed.discord_user_id)
        || parsed.roles.len() > MAX_TAGS_PER_GROUP
        || parsed.roles.iter().any(|r| !pollis_api::discord_claim::is_snowflake(r))
    {
        return Ok(crate::writes::bad_request("invalid discord ids"));
    }
    if !matches!(move_state, pollis_api::ingest::MoveState::Copying | pollis_api::ingest::MoveState::Live) {
        return Ok(ok_response::<RelayMemberRolesBody>(pollis_api::StatusOk::Ok));
    }
    if apply_member_roles(&conn, &parsed).await? {
        spawn_changed_wakes(&state, parsed.group_id.clone());
    }
    Ok(ok_response::<RelayMemberRolesBody>(pollis_api::StatusOk::Ok))
}

/// [`relay_member_roles`]'s write. Returns whether any tag changed.
pub async fn apply_member_roles(conn: &Connection, body: &RelayMemberRolesBody) -> anyhow::Result<bool> {
    let user = crate::util::query_strings(
        conn,
        "SELECT dm.user_id FROM discord_move_member dm \
         JOIN group_member gm ON gm.group_id = dm.group_id AND gm.user_id = dm.user_id \
         WHERE dm.group_id = ?1 AND dm.discord_user_id = ?2",
        libsql::params![body.group_id.clone(), body.discord_user_id.clone()],
    )
    .await?;
    let Some(user) = user.into_iter().next() else {
        return Ok(false);
    };
    let tx = crate::db::write_tx(conn).await?;
    let held = serde_json::to_string(&body.roles)?;
    let removed = tx
        .execute(
            "DELETE FROM group_tag_member WHERE user_id = ?2 AND added_by = ?3 \
               AND tag_id IN (SELECT id FROM group_tag WHERE group_id = ?1 AND discord_role_id IS NOT NULL \
                              AND discord_role_id NOT IN (SELECT value FROM json_each(?4)))",
            libsql::params![body.group_id.clone(), user.clone(), ADDED_BY_DISCORD, held],
        )
        .await?;
    let added = admit_from_discord(&tx, &body.group_id, &user, &body.roles).await?;
    tx.commit().await?;
    Ok(removed > 0 || added > 0)
}
