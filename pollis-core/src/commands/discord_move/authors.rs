//! Who wrote a moved group's imported messages, and which member each author's messages are
//! attributed to (#1180): the author's own accepted claim (`discord_claim`) first, else the
//! latest assignment by a current admin. Assignments are `0xFB` records like claims, so every
//! member sees who assigned what.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use pollis_api::ingest::IMPORT_SENDER_ID;

use super::{with_db, People};
use crate::commands::discord_claim::{self, WireRecord};
use crate::error::{Error, Result, UserError};
use crate::state::AppState;

/// One author of the group's imported messages, as the member list shows them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportedAuthor {
    pub source: String,
    pub external_id: String,
    pub display_name: String,
    pub message_count: i64,
    /// The member their messages are attributed to.
    pub claimed_by: Option<String>,
    /// That attribution is an admin's assignment, not the author's own claim.
    pub assigned_by_admin: bool,
    /// Discord's "Deleted User".
    pub deleted: bool,
    /// Their picture in the Discord server, stored in Pollis (`profiles`); `display_name` is
    /// their name there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<super::profiles::AuthorAvatar>,
}

/// Who a source author's messages are attributed to, for a group.
#[derive(Debug, Clone, Default)]
pub struct Attribution {
    by_author: HashMap<(String, String), (String, bool)>,
    members: HashSet<String>,
}

impl Attribution {
    /// `(member, by an admin's assignment)` for this author, if attributed.
    pub fn of(&self, source: &str, external_id: &str) -> Option<&(String, bool)> {
        self.by_author.get(&(source.to_string(), external_id.to_string()))
    }

    pub fn is_member(&self, user_id: &str) -> bool {
        self.members.contains(user_id)
    }
}

/// The group's attributions: accepted claims, then current admins' latest assignments.
pub async fn attribution(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<Attribution> {
    let members = crate::commands::groups::get_group_members(group_id.to_string(), user_id.to_string(), state).await?;
    let admins: HashSet<String> = members.iter().filter(|m| m.role == "admin").map(|m| m.user_id.clone()).collect();
    let (_, claims) = discord_claim::standing(state, group_id, user_id).await?;
    let assignments = with_db(state, |conn| load_assignments(conn, group_id)).await?;
    let mut out = Attribution { members: members.into_iter().map(|m| m.user_id).collect(), ..Default::default() };
    // Ids are ULIDs, so their order is their posting order: the last one stands.
    for a in assignments.iter().filter(|a| admins.contains(&a.poster)) {
        let key = (a.source.clone(), a.external_id.clone());
        match &a.user_id {
            Some(u) => {
                out.by_author.insert(key, (u.clone(), true));
            }
            None => {
                out.by_author.remove(&key);
            }
        }
    }
    for c in claims.iter().filter(|c| c.accepted) {
        out.by_author.insert(("discord".to_string(), c.discord_user_id.clone()), (c.user_id.clone(), false));
    }
    Ok(out)
}

struct Assignment {
    poster: String,
    source: String,
    external_id: String,
    user_id: Option<String>,
}

fn load_assignments(conn: &rusqlite::Connection, group_id: &str) -> Result<Vec<Assignment>> {
    let mut stmt = conn.prepare(
        "SELECT poster_id, source, external_id, user_id FROM imported_author_assignment WHERE group_id = ?1 ORDER BY id",
    )?;
    let rows = stmt.query_map(rusqlite::params![group_id], |r| {
        Ok(Assignment { poster: r.get(0)?, source: r.get(1)?, external_id: r.get(2)?, user_id: r.get(3)? })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// `(source, external id, name, count, is bot)`.
type AuthorRow = (String, String, String, i64, bool);

/// Every author of the group's imported rows.
fn authors_on(conn: &rusqlite::Connection, group_id: &str) -> Result<Vec<AuthorRow>> {
    let mut stmt = conn.prepare(
        "SELECT json_extract(m.forward_origin, '$.source'), json_extract(m.forward_origin, '$.author_id'),
                MAX(json_extract(m.forward_origin, '$.author_name')), COUNT(*),
                MAX(COALESCE(json_extract(m.forward_origin, '$.author_is_bot'), 0))
         FROM message m JOIN ingest_channel ic ON ic.conversation_id = m.conversation_id AND ic.group_id = ?1
         WHERE m.sender_id = ?2 AND m.forward_origin IS NOT NULL
         GROUP BY 1, 2
         ORDER BY 4 DESC, 3",
    )?;
    let rows = stmt.query_map(rusqlite::params![group_id, IMPORT_SENDER_ID], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, i64>(4)? != 0))
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// The group's imported authors, bots left out, most messages first.
pub async fn imported_authors(state: &Arc<AppState>, group_id: String) -> Result<Vec<ImportedAuthor>> {
    let user_id = crate::commands::mls::current_user_id(state).await?;
    let attribution = attribution(state, &group_id, &user_id).await?;
    let (rows, profiles) =
        with_db(state, |conn| Ok((authors_on(conn, &group_id)?, super::profiles::of_group(conn, &group_id)?))).await?;
    Ok(rows
        .into_iter()
        .filter(|(_, _, _, _, bot)| !bot)
        .map(|(source, external_id, name, count, _)| {
            let held = attribution.of(&source, &external_id).cloned();
            let deleted = name == super::ingest::DELETED_USER;
            let profile = (source == "discord" && !deleted).then(|| profiles.get(&external_id)).flatten();
            ImportedAuthor {
                deleted,
                avatar: profile.and_then(|p| p.avatar.clone()),
                display_name: profile.map(|p| p.name.clone()).unwrap_or(name),
                message_count: count,
                claimed_by: held.as_ref().map(|h| h.0.clone()),
                assigned_by_admin: held.is_some_and(|h| h.1),
                source,
                external_id,
            }
        })
        .collect())
}

/// People moved: authors attributed to a current member, of all the (non-bot) authors.
pub(crate) async fn people(state: &Arc<AppState>, group_id: &str, _user_id: &str) -> Result<People> {
    let authors = imported_authors(state, group_id.to_string()).await?;
    let total = authors.len() as i64;
    let moved = authors.iter().filter(|a| a.claimed_by.is_some()).count() as i64;
    Ok(People { moved, total })
}

/// An admin attributes `external_id`'s imported messages to member `user_id` (or clears it).
pub async fn assign_imported_author(
    state: &Arc<AppState>,
    group_id: String,
    source: String,
    external_id: String,
    user_id: Option<String>,
) -> Result<()> {
    let me = crate::commands::mls::current_user_id(state).await?;
    let members = crate::commands::groups::get_group_members(group_id.clone(), me.clone(), state).await?;
    if !members.iter().any(|m| m.user_id == me && m.role == "admin") {
        return Err(Error::UserDetail(UserError::GroupAdminOnly, "only group admins can assign imported messages".into()));
    }
    if let Some(u) = &user_id {
        if !members.iter().any(|m| &m.user_id == u) {
            return Err(Error::User(UserError::NotGroupMember));
        }
    }
    let conversation_id = discord_claim::first_channel(state, &group_id, &me).await?;
    let record = WireRecord::Assign { v: 1, source: source.clone(), external_id: external_id.clone(), user_id: user_id.clone() };
    discord_claim::post(state, &group_id, &conversation_id, &me, &record).await?;
    // The member joins the roles of the author's Discord roles (#294), while the bot can still
    // read them. Best-effort: the assignment stands either way.
    if let (Some(member), "discord") = (user_id.as_deref(), source.as_str()) {
        match author_roles(state, &group_id, &me, &external_id).await {
            Ok(roles) if !roles.is_empty() => {
                crate::commands::groups::add_to_discord_seeded_roles(state, &group_id, &me, member, &roles).await;
            }
            Ok(_) => {}
            Err(e) => crate::diag!("[discord_move] assign: the author's roles: {e}"),
        }
    }
    // An admin who assigns an author to themself owes their own alias from Discord.
    super::alias::apply_owed(state, &group_id, &me).await;
    Ok(())
}

/// The Discord roles `discord_user_id` holds on the group's moving server, as the relay reads
/// them (`/v1/moves/member-roles`, admins, while the move is copying or live). Empty when they
/// left the server.
async fn author_roles(state: &Arc<AppState>, group_id: &str, me: &str, discord_user_id: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Roles {
        #[serde(default)]
        roles: Vec<String>,
    }
    let ticket = super::ticket(state, group_id, me).await?;
    let raw = super::relay_post(
        state,
        "/v1/moves/member-roles",
        serde_json::json!({ "group_id": group_id, "ticket": ticket, "discord_user_id": discord_user_id }),
    )
    .await?;
    Ok(serde_json::from_value::<Roles>(raw).map(|r| r.roles).unwrap_or_default())
}
