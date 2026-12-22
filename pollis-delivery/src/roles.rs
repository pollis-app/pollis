//! Group roles (#294): named sets of a group's members that its admins manage. Wire types and
//! the name rule: `pollis_api::roles`.
//!
//! ## Where they live
//!
//!   - The built-in **Admin** role (`ADMIN_ROLE_ID`) is no row here: its members are
//!     `group_member.role = 'admin'`, changed only by the set-member-role write (`groups.rs`), and
//!     its one setting is `groups.admin_role_mentionable` (migration `000077_admin_role`). The read
//!     lists it first.
//!   - A group's own roles are the rows of `group_tag` / `group_tag_member` (migration
//!     `000075_group_tags`; the tables kept the feature's first name). Every query on those
//!     tables below reads or writes group roles.
//!
//! ## Authorization
//!
//!   - create, rename, change who may mention, delete, add and remove members: an admin of the
//!     role's group. Every member named must be a current, human member of it.
//!   - read: a current member of the group (roles and their members are group metadata, as the
//!     member list is).
//!
//! A group's own role grants no permission: no gate in the DS reads `group_tag`. The one thing a
//! role reaches is a secret channel given to it (#2581): migration `000078`'s triggers keep that
//! channel's `secret_channel_member` rows in step with who holds the role, and every role write
//! below wakes the channels it moved (`secret_channels::settle_role_sync_logged`). Leaving or
//! removal from the group takes the person out of its roles (explicitly, and the migration's
//! trigger as a backstop).
//!
//! ## From Discord (#1180)
//!
//! An admin's device makes the group's roles from the moving server's roles at configure
//! (`discord_role_id`). A claim's signed guild proof lists the Discord roles its holder has there;
//! the DS puts them in the roles made from those ([`admit_from_discord`], `added_by`
//! [`ADDED_BY_DISCORD`]) and remembers which Discord account they claimed
//! ([`remember_discord_member`]), so a role change on Discord the relay reports while the move is
//! live ([`relay_member_roles`]) follows. The memory goes at Finish, Undo, removal from the group
//! and account deletion. Who becomes an admin (and so is in the Admin role) is the claim's
//! `manage` (Administrator or Manage Server on Discord), never a Discord role's name.

use axum::{extract::State, response::Response};
use libsql::Connection;

use crate::error::AppError;
use crate::writes::{gate_and_parse, ok_response, outcome_response, resolve_actor, RawRequest, WriteOutcome};
use crate::AppState;
use pollis_api::roles::{
    is_role_name, CreateGroupRoleBody, DeleteGroupRoleBody, GroupRoleMembersBody, GroupRoleWire, GroupRolesBody,
    GroupRolesResponse, RelayMemberRolesBody, UpdateGroupRoleBody, ADDED_BY_DISCORD, ADMIN_ROLE_ID, MAX_ROLES_PER_GROUP,
    MAX_ROLE_MEMBERS_PER_REQUEST,
};

// The SQL of every query below, by name, so `tests/group_roles_query_plan.rs` can check its plan
// (`group_tag` / `group_tag_member` hold the group's own roles).
pub const ROLE_GROUP_SQL: &str = "SELECT group_id FROM group_tag WHERE id = ?1";
pub const NAME_TAKEN_SQL: &str = "SELECT 1 FROM group_tag WHERE group_id = ?1 AND name = ?2 AND (?3 IS NULL OR id <> ?3)";
pub const INSERT_MEMBER_SQL: &str = "INSERT INTO group_tag_member (tag_id, user_id, added_by) VALUES (?1, ?2, ?3) ON CONFLICT(tag_id, user_id) DO UPDATE SET added_by = excluded.added_by WHERE group_tag_member.added_by = ?4 AND excluded.added_by <> ?4";
pub const ADMIN_ROLE_MENTIONABLE_SQL: &str = "SELECT CAST(admin_role_mentionable AS TEXT) FROM groups WHERE id = ?1";
pub const ADMIN_ROLE_MEMBERS_SQL: &str = "SELECT user_id FROM group_member WHERE group_id = ?1 AND role = 'admin' ORDER BY joined_at, user_id";
pub const ROLES_OF_GROUP_SQL: &str = "SELECT id, name, mentionable, discord_role_id FROM group_tag WHERE group_id = ?1 ORDER BY created_at, id";
pub const ROLE_MEMBERS_OF_GROUP_SQL: &str = "SELECT tm.tag_id, tm.user_id FROM group_tag_member tm JOIN group_tag t ON t.id = tm.tag_id JOIN group_member gm ON gm.group_id = t.group_id AND gm.user_id = tm.user_id WHERE t.group_id = ?1 ORDER BY tm.added_at, tm.user_id";
pub const SAME_ROLE_SQL: &str = "SELECT 1 FROM group_tag WHERE id = ?1 AND group_id = ?2 AND name = ?3";
pub const ROLE_COUNT_SQL: &str = "SELECT CAST(COUNT(*) AS TEXT) FROM group_tag WHERE group_id = ?1";
pub const DISCORD_ROLE_TAKEN_SQL: &str = "SELECT 1 FROM group_tag WHERE group_id = ?1 AND discord_role_id = ?2";
pub const INSERT_ROLE_SQL: &str = "INSERT INTO group_tag (id, group_id, name, mentionable, discord_role_id, created_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
pub const SET_ADMIN_ROLE_MENTIONABLE_SQL: &str = "UPDATE groups SET admin_role_mentionable = ?2 WHERE id = ?1";
pub const RENAME_ROLE_SQL: &str = "UPDATE group_tag SET name = ?2 WHERE id = ?1";
pub const SET_ROLE_MENTIONABLE_SQL: &str = "UPDATE group_tag SET mentionable = ?2 WHERE id = ?1";
pub const DELETE_ROLE_MEMBERS_SQL: &str = "DELETE FROM group_tag_member WHERE tag_id = ?1";
pub const DELETE_ROLE_SQL: &str = "DELETE FROM group_tag WHERE id = ?1";
pub const REMOVE_MEMBER_SQL: &str = "DELETE FROM group_tag_member WHERE tag_id = ?1 AND user_id = ?2";
pub const ADMIT_FROM_DISCORD_SQL: &str = "INSERT OR IGNORE INTO group_tag_member (tag_id, user_id, added_by) SELECT t.id, ?3, ?4 FROM group_tag t WHERE t.group_id = ?1 AND t.discord_role_id = ?2";
pub const REMEMBER_DISCORD_MEMBER_SQL: &str = "INSERT INTO discord_move_member (group_id, discord_user_id, user_id) VALUES (?1, ?2, ?3) ON CONFLICT(group_id, discord_user_id) DO UPDATE SET user_id = excluded.user_id, claimed_at = datetime('now')";
pub const FORGET_DISCORD_MEMBERS_SQL: &str = "DELETE FROM discord_move_member WHERE group_id = ?1";
pub const LEAVE_ROLES_IN_GROUP_SQL: &str = "DELETE FROM group_tag_member WHERE user_id = ?1 AND tag_id IN (SELECT id FROM group_tag WHERE group_id = ?2)";
pub const FORGET_DISCORD_MEMBER_SQL: &str = "DELETE FROM discord_move_member WHERE group_id = ?1 AND user_id = ?2";
pub const PURGE_GROUP_ROLE_MEMBERS_SQL: &str = "DELETE FROM group_tag_member WHERE tag_id IN (SELECT id FROM group_tag WHERE group_id = ?1)";
pub const PURGE_GROUP_ROLES_SQL: &str = "DELETE FROM group_tag WHERE group_id = ?1";
pub const PURGE_GROUP_DISCORD_MEMBERS_SQL: &str = "DELETE FROM discord_move_member WHERE group_id = ?1";
pub const PURGE_USER_ROLE_MEMBERS_SQL: &str = "DELETE FROM group_tag_member WHERE user_id = ?1";
pub const PURGE_USER_DISCORD_MEMBERS_SQL: &str = "DELETE FROM discord_move_member WHERE user_id = ?1";
pub const PURGE_USER_ROLE_CREATOR_SQL: &str = "UPDATE group_tag SET created_by = id WHERE created_by = ?1";
pub const PURGE_USER_ROLE_ADDER_SQL: &str = "UPDATE group_tag_member SET added_by = user_id WHERE added_by = ?1";
pub const CLAIMED_MEMBER_SQL: &str = "SELECT dm.user_id FROM discord_move_member dm JOIN group_member gm ON gm.group_id = dm.group_id AND gm.user_id = dm.user_id WHERE dm.group_id = ?1 AND dm.discord_user_id = ?2";
pub const DISCORD_ROWS_LEFT_SQL: &str = "DELETE FROM group_tag_member WHERE user_id = ?2 AND added_by = ?3 AND tag_id IN (SELECT id FROM group_tag WHERE group_id = ?1 AND discord_role_id IS NOT NULL AND discord_role_id NOT IN (SELECT value FROM json_each(?4)))";

/// The refusal for a name that breaks the rule.
pub const ROLE_NAME_INVALID: &str =
    "a role name is 1-32 of a-z, 0-9, _ and -, starting and ending with a letter or digit, and not a reserved name";
/// The refusal for a name another role of the group has.
pub const ROLE_NAME_TAKEN: &str = "the group already has a role with that name";
/// The refusal for a rename, a delete or a member change of the built-in Admin role through the
/// role writes (its people change with the set-member-role write).
pub const ADMIN_ROLE_BUILT_IN: &str = "the Admin role is built in: only who may mention it changes here";

/// The realtime nudge a group's rooms get when its roles change; clients read them again.
fn changed_event(group_id: &str) -> serde_json::Value {
    serde_json::json!({ "type": "roles_changed", "group_id": group_id })
}

/// Tell the group's rooms that its roles changed, in the background. Best-effort: clients also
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

/// The group of role `role_id`, or `None` for an unknown role.
pub async fn role_group(conn: &Connection, role_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(ROLE_GROUP_SQL, libsql::params![role_id.to_string()])
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get(0)?),
        None => None,
    })
}

async fn name_taken(conn: &Connection, group_id: &str, name: &str, except: Option<&str>) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            NAME_TAKEN_SQL,
            libsql::params![group_id.to_string(), name.to_string(), except.map(str::to_string)],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// Every name in `users` is a current, human member of `group_id`.
async fn all_human_members(conn: &Connection, group_id: &str, users: &[String]) -> anyhow::Result<bool> {
    crate::secret_channels::all_human_group_members(conn, group_id, users).await
}

/// Put `users` in role `role_id` as `added_by`, inside the caller's transaction. A row already
/// there stays, except that an admin's add takes over a row Discord made (so a later role change
/// on Discord no longer takes them out).
async fn insert_members(tx: &Connection, role_id: &str, users: &[String], added_by: &str) -> anyhow::Result<()> {
    for user in users {
        tx.execute(
            INSERT_MEMBER_SQL,
            libsql::params![role_id.to_string(), user.clone(), added_by.to_string(), ADDED_BY_DISCORD],
        )
        .await?;
    }
    Ok(())
}

/// The built-in Admin role of `group_id`: the group's admins (`group_member.role`), oldest first,
/// and who may mention it (`groups.admin_role_mentionable`).
pub async fn admin_role(conn: &Connection, group_id: &str) -> anyhow::Result<GroupRoleWire> {
    let mentionable = crate::util::query_strings(
        conn,
        ADMIN_ROLE_MENTIONABLE_SQL,
        libsql::params![group_id.to_string()],
    )
    .await?
    .first()
    .is_some_and(|v| v == "1");
    let member_ids = crate::util::query_strings(
        conn,
        ADMIN_ROLE_MEMBERS_SQL,
        libsql::params![group_id.to_string()],
    )
    .await?;
    Ok(GroupRoleWire {
        id: ADMIN_ROLE_ID.to_string(),
        name: ADMIN_ROLE_ID.to_string(),
        mentionable,
        discord_role_id: None,
        member_ids,
        builtin: true,
    })
}

/// The group's roles: the built-in Admin role, then its own, oldest first, with their current
/// members.
pub async fn list_roles(conn: &Connection, group_id: &str) -> anyhow::Result<Vec<GroupRoleWire>> {
    let mut rows = conn
        .query(
            ROLES_OF_GROUP_SQL,
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut tags = vec![admin_role(conn, group_id).await?];
    while let Some(row) = rows.next().await? {
        tags.push(GroupRoleWire {
            id: row.get(0)?,
            name: row.get(1)?,
            mentionable: row.get::<i64>(2)? != 0,
            discord_role_id: row.get(3)?,
            member_ids: Vec::new(),
            builtin: false,
        });
    }
    drop(rows);
    let mut rows = conn
        .query(
            ROLE_MEMBERS_OF_GROUP_SQL,
            libsql::params![group_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let tag: String = row.get(0)?;
        let user: String = row.get(1)?;
        if let Some(t) = tags.iter_mut().find(|t| !t.builtin && t.id == tag) {
            t.member_ids.push(user);
        }
    }
    Ok(tags)
}

/// `POST /v1/read/roles`.
pub async fn read_roles(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let parsed: GroupRolesBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(crate::writes::bad_request("invalid body")),
    };
    let who = match crate::reads::authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    Ok(ok_response::<GroupRolesBody>(roles_answer(&conn, &parsed.group_id, &who).await?))
}

/// The group's roles for `who`, a current member; otherwise nothing.
pub async fn roles_answer(conn: &Connection, group_id: &str, who: &str) -> anyhow::Result<GroupRolesResponse> {
    if !crate::groups::is_member(conn, group_id, who).await? {
        return Ok(GroupRolesResponse::default());
    }
    Ok(GroupRolesResponse { authorized: true, roles: list_roles(conn, group_id).await? })
}

/// `POST /v1/roles/create`.
pub async fn create_role(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<CreateGroupRoleBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = apply_create_role(&conn, authed.as_deref(), &parsed).await?;
    if matches!(outcome, WriteOutcome::Ok) {
        spawn_changed_wakes(&state, parsed.group_id.clone());
    }
    outcome_response::<CreateGroupRoleBody>(outcome)
}

/// Create a role. Authz: an admin of the group; every first member a human member of it. A
/// Discord role's role only while the group has a move, once per role. Creating an id that is
/// already the same role (a retry) succeeds without change.
pub async fn apply_create_role(
    conn: &Connection,
    authed: Option<&str>,
    body: &CreateGroupRoleBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.requester_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if body.id.is_empty() || body.id.len() > 128 || body.id == ADMIN_ROLE_ID || body.member_ids.len() > MAX_ROLE_MEMBERS_PER_REQUEST {
        return Ok(WriteOutcome::Invalid("id or member_ids out of range"));
    }
    if !is_role_name(&body.name) {
        return Ok(WriteOutcome::Invalid(ROLE_NAME_INVALID));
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
    if role_group(conn, &body.id).await?.is_some() {
        let same = conn
            .query(
                SAME_ROLE_SQL,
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
        ROLE_COUNT_SQL,
        libsql::params![body.group_id.clone()],
    )
    .await?
    .first()
    .and_then(|c| c.parse::<usize>().ok())
    .unwrap_or(0);
    if count >= MAX_ROLES_PER_GROUP {
        return Ok(WriteOutcome::Invalid("the group has as many tags as it may"));
    }
    if name_taken(&tx, &body.group_id, &body.name, None).await? {
        return Ok(WriteOutcome::Invalid(ROLE_NAME_TAKEN));
    }
    if let Some(role) = body.discord_role_id.as_deref() {
        let mut rows = tx
            .query(
                DISCORD_ROLE_TAKEN_SQL,
                libsql::params![body.group_id.clone(), role.to_string()],
            )
            .await?;
        if rows.next().await?.is_some() {
            return Ok(WriteOutcome::Invalid("the group already has a tag for that role"));
        }
    }
    tx.execute(
        INSERT_ROLE_SQL,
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

/// The handler of an admin's write to an existing role: parse, apply, wake the role's group.
macro_rules! role_write_handler {
    ($(#[$doc:meta])* $name:ident, $body:ty, $apply:ident) => {
        $(#[$doc])*
        pub async fn $name(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
            let (authed, parsed) = match gate_and_parse::<$body>(&state, &req).await? {
                Ok(v) => v,
                Err(resp) => return Ok(resp),
            };
            let conn = state.db.conn().await?;
            // #2581: the secret channels given to roles follow their people.
            let before = crate::secret_channels::before_role_write(&conn, &parsed.group_id).await;
            let (outcome, group) = $apply(&conn, authed.as_deref(), &parsed).await?;
            if let (WriteOutcome::Ok, Some(group)) = (&outcome, group) {
                spawn_changed_wakes(&state, group);
                crate::secret_channels::settle_role_sync_logged(&state, before).await;
            }
            outcome_response::<$body>(outcome)
        }
    };
}

/// `(actor, group)` of a write to `role_id` by one of its group's admins, or the refusal.
async fn admin_of_role(
    conn: &Connection,
    authed: Option<&str>,
    requester: Option<&str>,
    group_id: &str,
    role_id: &str,
) -> anyhow::Result<Result<(String, String), WriteOutcome>> {
    let actor = match resolve_actor(authed, requester) {
        Ok(a) => a,
        Err(o) => return Ok(Err(o)),
    };
    // The Admin role is every group's; any other role must be this group's own.
    if role_id != ADMIN_ROLE_ID && role_group(conn, role_id).await?.as_deref() != Some(group_id) {
        return Ok(Err(WriteOutcome::Forbidden));
    }
    let group_id = group_id.to_string();
    if !crate::groups::is_admin(conn, &group_id, &actor).await? {
        return Ok(Err(WriteOutcome::Forbidden));
    }
    Ok(Ok((actor, group_id)))
}

role_write_handler!(
    /// `POST /v1/roles/update`.
    update_role, UpdateGroupRoleBody, apply_update_role
);

/// Rename a role or change who may mention it. Authz: an admin of its group.
pub async fn apply_update_role(
    conn: &Connection,
    authed: Option<&str>,
    body: &UpdateGroupRoleBody,
) -> anyhow::Result<(WriteOutcome, Option<String>)> {
    if body.name.is_none() && body.mentionable.is_none() {
        return Ok((WriteOutcome::Invalid("nothing to change"), None));
    }
    if body.name.as_deref().is_some_and(|n| !is_role_name(n)) {
        return Ok((WriteOutcome::Invalid(ROLE_NAME_INVALID), None));
    }
    let group_id = match admin_of_role(conn, authed, body.requester_id.as_deref(), &body.group_id, &body.role_id).await? {
        Ok((_, g)) => g,
        Err(o) => return Ok((o, None)),
    };
    if body.role_id == ADMIN_ROLE_ID {
        if body.name.is_some() {
            return Ok((WriteOutcome::Invalid(ADMIN_ROLE_BUILT_IN), None));
        }
        if let Some(mentionable) = body.mentionable {
            conn.execute(
                SET_ADMIN_ROLE_MENTIONABLE_SQL,
                libsql::params![group_id.clone(), i64::from(mentionable)],
            )
            .await?;
        }
        return Ok((WriteOutcome::Ok, Some(group_id)));
    }
    let tx = crate::db::write_tx(conn).await?;
    if let Some(name) = body.name.as_deref() {
        if name_taken(&tx, &group_id, name, Some(&body.role_id)).await? {
            return Ok((WriteOutcome::Invalid(ROLE_NAME_TAKEN), None));
        }
        tx.execute(
            RENAME_ROLE_SQL,
            libsql::params![body.role_id.clone(), name.to_string()],
        )
        .await?;
    }
    if let Some(mentionable) = body.mentionable {
        tx.execute(
            SET_ROLE_MENTIONABLE_SQL,
            libsql::params![body.role_id.clone(), i64::from(mentionable)],
        )
        .await?;
    }
    tx.commit().await?;
    Ok((WriteOutcome::Ok, Some(group_id)))
}

role_write_handler!(
    /// `POST /v1/roles/delete`.
    delete_role, DeleteGroupRoleBody, apply_delete_role
);

/// Delete a role and its member list. Authz: an admin of its group. A gone role is a success.
pub async fn apply_delete_role(
    conn: &Connection,
    authed: Option<&str>,
    body: &DeleteGroupRoleBody,
) -> anyhow::Result<(WriteOutcome, Option<String>)> {
    if body.role_id == ADMIN_ROLE_ID {
        return Ok((WriteOutcome::Invalid(ADMIN_ROLE_BUILT_IN), None));
    }
    if role_group(conn, &body.role_id).await?.is_none() {
        return Ok((WriteOutcome::Ok, None));
    }
    let group_id = match admin_of_role(conn, authed, body.requester_id.as_deref(), &body.group_id, &body.role_id).await? {
        Ok((_, g)) => g,
        Err(o) => return Ok((o, None)),
    };
    let tx = crate::db::write_tx(conn).await?;
    tx.execute(DELETE_ROLE_MEMBERS_SQL, libsql::params![body.role_id.clone()])
        .await?;
    tx.execute(DELETE_ROLE_SQL, libsql::params![body.role_id.clone()])
        .await?;
    tx.commit().await?;
    Ok((WriteOutcome::Ok, Some(group_id)))
}

role_write_handler!(
    /// `POST /v1/roles/members`.
    set_members, GroupRoleMembersBody, apply_set_members
);

/// Add and remove a role's members. Authz: an admin of its group; everyone added a human member
/// of it (anyone may be removed, so a stale row can always go).
pub async fn apply_set_members(
    conn: &Connection,
    authed: Option<&str>,
    body: &GroupRoleMembersBody,
) -> anyhow::Result<(WriteOutcome, Option<String>)> {
    let total = body.add.len() + body.remove.len();
    if total == 0 || total > MAX_ROLE_MEMBERS_PER_REQUEST {
        return Ok((WriteOutcome::Invalid("add and remove out of range"), None));
    }
    if body.role_id == ADMIN_ROLE_ID {
        return Ok((WriteOutcome::Invalid(ADMIN_ROLE_BUILT_IN), None));
    }
    let (actor, group_id) = match admin_of_role(conn, authed, body.requester_id.as_deref(), &body.group_id, &body.role_id).await? {
        Ok(v) => v,
        Err(o) => return Ok((o, None)),
    };
    if !all_human_members(conn, &group_id, &body.add).await? {
        return Ok((WriteOutcome::Forbidden, None));
    }
    let tx = crate::db::write_tx(conn).await?;
    for user in &body.remove {
        tx.execute(
            REMOVE_MEMBER_SQL,
            libsql::params![body.role_id.clone(), user.clone()],
        )
        .await?;
    }
    insert_members(&tx, &body.role_id, &body.add, &actor).await?;
    tx.commit().await?;
    Ok((WriteOutcome::Ok, Some(group_id)))
}

/// Put `user_id`, a current member of `group_id`, in each of the group's roles seeded from one of
/// `roles` (the roles a claim's signed proof says they hold on the moving server). Returns how
/// many roles they joined. Inside the caller's transaction, if any.
pub async fn admit_from_discord(conn: &Connection, group_id: &str, user_id: &str, roles: &[String]) -> anyhow::Result<usize> {
    let mut joined = 0;
    for role in roles.iter().take(MAX_ROLES_PER_GROUP) {
        let changed = conn
            .execute(
                ADMIT_FROM_DISCORD_SQL,
                libsql::params![group_id.to_string(), role.clone(), user_id.to_string(), ADDED_BY_DISCORD],
            )
            .await?;
        joined += usize::try_from(changed).unwrap_or(0);
    }
    Ok(joined)
}

/// Remember that `user_id` claimed Discord account `discord_user_id` in moving group `group_id`,
/// so the relay's later role changes reach their roles. A later claim of the same account by
/// someone else replaces it (the DS refuses a second live claim elsewhere; this is the backstop).
pub async fn remember_discord_member(
    conn: &Connection,
    group_id: &str,
    discord_user_id: &str,
    user_id: &str,
) -> anyhow::Result<()> {
    conn.execute(
        REMEMBER_DISCORD_MEMBER_SQL,
        libsql::params![group_id.to_string(), discord_user_id.to_string(), user_id.to_string()],
    )
    .await?;
    Ok(())
}

/// A claim's proof checked out: put its holder in their roles' roles and remember the account.
/// Returns whether any role changed, for the caller's wake-up.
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
    conn.execute(FORGET_DISCORD_MEMBERS_SQL, libsql::params![group_id.to_string()])
        .await?;
    Ok(())
}

/// `user_id` leaves `group_id` (a leave or a removal), before the `group_member` row goes: out
/// of its roles (the trigger is the backstop) and out of its Discord claim memory.
pub async fn leave_all_in_group(tx: &Connection, group_id: &str, user_id: &str) -> anyhow::Result<()> {
    tx.execute(
        LEAVE_ROLES_IN_GROUP_SQL,
        libsql::params![user_id.to_string(), group_id.to_string()],
    )
    .await?;
    tx.execute(
        FORGET_DISCORD_MEMBER_SQL,
        libsql::params![group_id.to_string(), user_id.to_string()],
    )
    .await?;
    Ok(())
}

/// Every row of `group_id`'s roles, for the group's teardown.
pub async fn purge_group(conn: &Connection, group_id: &str) -> anyhow::Result<()> {
    let gid = || libsql::params![group_id.to_string()];
    conn.execute(
        PURGE_GROUP_ROLE_MEMBERS_SQL,
        gid(),
    )
    .await?;
    conn.execute(PURGE_GROUP_ROLES_SQL, gid()).await?;
    conn.execute(PURGE_GROUP_DISCORD_MEMBERS_SQL, gid()).await?;
    Ok(())
}

/// Every row naming `user_id`, for account deletion. `group_tag.created_by` is an audit field:
/// it collapses to the role's id rather than naming someone gone.
pub async fn purge_user(conn: &Connection, user_id: &str) -> anyhow::Result<()> {
    let uid = || libsql::params![user_id.to_string()];
    conn.execute(PURGE_USER_ROLE_MEMBERS_SQL, uid()).await?;
    conn.execute(PURGE_USER_DISCORD_MEMBERS_SQL, uid()).await?;
    conn.execute(PURGE_USER_ROLE_CREATOR_SQL, uid()).await?;
    conn.execute(PURGE_USER_ROLE_ADDER_SQL, uid())
        .await?;
    Ok(())
}

/// `POST /v1/relay/member-roles`: a claimed member's roles changed on Discord while the move is
/// live. Their Discord-made rows follow: in the roles of `roles`, out of the other Discord-seeded
/// roles where Discord put them (an admin's own add stands). An account nobody claimed is a
/// success that changes nothing, so the relay learns nothing about who has moved.
pub async fn relay_member_roles(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let (parsed, conn, move_state) =
        match crate::ingest::relay_gate::<RelayMemberRolesBody>(&state, &req, |b| &b.group_id).await? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
    if !pollis_api::discord_claim::is_snowflake(&parsed.discord_user_id)
        || parsed.roles.len() > MAX_ROLES_PER_GROUP
        || parsed.roles.iter().any(|r| !pollis_api::discord_claim::is_snowflake(r))
    {
        return Ok(crate::writes::bad_request("invalid discord ids"));
    }
    if !matches!(move_state, pollis_api::ingest::MoveState::Copying | pollis_api::ingest::MoveState::Live) {
        return Ok(ok_response::<RelayMemberRolesBody>(pollis_api::StatusOk::Ok));
    }
    let before = crate::secret_channels::before_role_write(&conn, &parsed.group_id).await;
    if apply_member_roles(&conn, &parsed).await? {
        spawn_changed_wakes(&state, parsed.group_id.clone());
        crate::secret_channels::settle_role_sync_logged(&state, before).await;
    }
    Ok(ok_response::<RelayMemberRolesBody>(pollis_api::StatusOk::Ok))
}

/// [`relay_member_roles`]'s write. Returns whether any role changed.
pub async fn apply_member_roles(conn: &Connection, body: &RelayMemberRolesBody) -> anyhow::Result<bool> {
    let user = crate::util::query_strings(
        conn,
        CLAIMED_MEMBER_SQL,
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
            DISCORD_ROWS_LEFT_SQL,
            libsql::params![body.group_id.clone(), user.clone(), ADDED_BY_DISCORD, held],
        )
        .await?;
    let added = admit_from_discord(&tx, &body.group_id, &user, &body.roles).await?;
    tx.commit().await?;
    Ok(removed > 0 || added > 0)
}
