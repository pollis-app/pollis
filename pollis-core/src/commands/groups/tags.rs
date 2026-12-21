//! Group tags (#294): named subsets of a group's members (`@moderators`, `@raid-team`) that its
//! admins manage, on the DS (`/v1/tags/*`, `/v1/read/tags`).
//!
//! A tag does two things and grants nothing:
//!   - `@name` in a channel mentions every member of the tag who can see the channel. The
//!     sender's device resolves it, as it does `@username` ([`mention_audience`]); a tag that is not
//!     `mentionable` resolves only for the group's admins.
//!   - an admin choosing members for a secret channel may pick a tag to choose all of its members
//!     (the renderers expand it from [`list_group_tags`]).
//!
//! A move from Discord seeds the tags from the server's roles ([`seed_from_discord_roles`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::error::{Error, Result, UserError};
use crate::state::AppState;

/// One tag, as the renderers read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTag {
    pub id: String,
    pub group_id: String,
    /// What follows `@`.
    pub name: String,
    /// `false`: only the group's admins may mention it.
    pub mentionable: bool,
    /// The Discord role a move seeded it from.
    pub discord_role_id: Option<String>,
    /// Its members, current members of the group.
    pub member_ids: Vec<String>,
}

impl GroupTag {
    fn from_wire(group_id: &str, w: pollis_api::tags::GroupTagWire) -> Self {
        GroupTag {
            id: w.id,
            group_id: group_id.to_string(),
            name: w.name,
            mentionable: w.mentionable,
            discord_role_id: w.discord_role_id,
            member_ids: w.member_ids,
        }
    }
}

async fn current_user(state: &Arc<AppState>) -> Result<String> {
    crate::commands::mls::current_user_id(state).await
}

/// Every tag of `group_id`, oldest first. Empty for a non-member.
pub async fn list_group_tags(state: &Arc<AppState>, group_id: String) -> Result<Vec<GroupTag>> {
    let user_id = current_user(state).await?;
    read_tags(state, &user_id, &group_id).await
}

pub(crate) async fn read_tags(state: &Arc<AppState>, user_id: &str, group_id: &str) -> Result<Vec<GroupTag>> {
    let resp = crate::commands::ds_reads::group_tags(state, user_id, group_id).await?;
    if !resp.authorized {
        return Ok(Vec::new());
    }
    Ok(resp.tags.into_iter().map(|t| GroupTag::from_wire(group_id, t)).collect())
}

/// The name a typed one becomes (`Raid Team` → `raid-team`), refused when nothing usable is left
/// or another tag of the group (other than `except`) already has it.
fn checked_name(raw: &str, tags: &[GroupTag], except: Option<&str>) -> Result<String> {
    let name = pollis_api::tags::tag_name_from(raw.trim_start_matches('@'))
        .ok_or(Error::User(UserError::TagNameInvalid))?;
    if tags.iter().any(|t| t.name == name && Some(t.id.as_str()) != except) {
        return Err(Error::User(UserError::TagNameTaken));
    }
    Ok(name)
}

/// Create a tag (admins). `name` is normalized (lower case, other characters to `-`); the answer
/// carries the name it got.
pub async fn create_group_tag(
    state: &Arc<AppState>,
    group_id: String,
    name: String,
    mentionable: bool,
    member_ids: Vec<String>,
) -> Result<GroupTag> {
    let user_id = current_user(state).await?;
    super::authz::require_admin(state, &group_id, &user_id, "manage tags").await?;
    let tags = read_tags(state, &user_id, &group_id).await?;
    let name = checked_name(&name, &tags, None)?;
    let member_ids = dedup(member_ids);
    let id = Ulid::new().to_string();
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::tags::CreateGroupTagBody {
            id: id.clone(),
            group_id: group_id.clone(),
            name: name.clone(),
            mentionable,
            discord_role_id: None,
            member_ids: member_ids.clone(),
            requester_id: Some(user_id),
        },
    )
    .await?;
    Ok(GroupTag { id, group_id, name, mentionable, discord_role_id: None, member_ids })
}

/// Rename a tag and/or change who may mention it (admins).
pub async fn update_group_tag(
    state: &Arc<AppState>,
    group_id: String,
    tag_id: String,
    name: Option<String>,
    mentionable: Option<bool>,
) -> Result<()> {
    let user_id = current_user(state).await?;
    super::authz::require_admin(state, &group_id, &user_id, "manage tags").await?;
    let name = match name {
        Some(raw) => {
            let tags = read_tags(state, &user_id, &group_id).await?;
            let name = checked_name(&raw, &tags, Some(&tag_id))?;
            // The same name again is no change.
            match tags.iter().find(|t| t.id == tag_id) {
                Some(t) if t.name == name => None,
                _ => Some(name),
            }
        }
        None => None,
    };
    if name.is_none() && mentionable.is_none() {
        return Ok(());
    }
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::tags::UpdateGroupTagBody { tag_id, name, mentionable, requester_id: Some(user_id) },
    )
    .await
}

/// Delete a tag (admins). Its members stay in the group.
pub async fn delete_group_tag(state: &Arc<AppState>, group_id: String, tag_id: String) -> Result<()> {
    let user_id = current_user(state).await?;
    super::authz::require_admin(state, &group_id, &user_id, "manage tags").await?;
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::tags::DeleteGroupTagBody { tag_id, requester_id: Some(user_id) },
    )
    .await
}

/// Add and remove members of a tag (admins).
pub async fn set_group_tag_members(
    state: &Arc<AppState>,
    group_id: String,
    tag_id: String,
    add: Vec<String>,
    remove: Vec<String>,
) -> Result<()> {
    let user_id = current_user(state).await?;
    super::authz::require_admin(state, &group_id, &user_id, "manage tags").await?;
    let (add, remove) = (dedup(add), dedup(remove));
    if add.is_empty() && remove.is_empty() {
        return Ok(());
    }
    crate::commands::mls::ds_post_ok(
        state,
        &pollis_api::tags::GroupTagMembersBody { tag_id, add, remove, requester_id: Some(user_id) },
    )
    .await
}

fn dedup(ids: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    ids.into_iter().filter(|id| !id.is_empty() && seen.insert(id.clone())).collect()
}

/// The members a message's `@tag` mentions reach, from `tags`: for each token that names a tag
/// the sender may mention (it is `mentionable`, or the sender is an admin), its members who are
/// in `roster` (the people who can see the channel, the sender left out), in roster order.
pub(crate) fn mention_audience(
    tokens: &[String],
    tags: &[GroupTag],
    sender_is_admin: bool,
    roster: &[(String, String)],
) -> Vec<String> {
    let mut reached: BTreeSet<&str> = BTreeSet::new();
    for tag in tags {
        if (tag.mentionable || sender_is_admin) && tokens.contains(&tag.name) {
            reached.extend(tag.member_ids.iter().map(String::as_str));
        }
    }
    roster
        .iter()
        .filter(|(id, _)| reached.contains(id.as_str()))
        .map(|(id, _)| id.clone())
        .collect()
}

/// The tags of `group_id` a message's tokens may name, read only when a token names no member
/// (`roster` holds every member who can see the channel): a message naming only people costs no
/// read. Best-effort: a DS without tags, or a failed read, means no tag mentions.
pub(crate) async fn tags_for_tokens(
    state: &Arc<AppState>,
    user_id: &str,
    group_id: &str,
    tokens: &[String],
    usernames: &[String],
) -> Vec<GroupTag> {
    if tokens.iter().all(|t| usernames.contains(t)) {
        return Vec::new();
    }
    match read_tags(state, user_id, group_id).await {
        Ok(tags) => tags,
        Err(e) => {
            crate::diag!("[tags] read for mentions in {group_id}: {e}");
            Vec::new()
        }
    }
}

/// One Discord role as the move's preview reads it (`GET /guilds/{id}` → `roles`).
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DiscordRole {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub managed: bool,
    #[serde(default)]
    pub mentionable: bool,
    #[serde(default)]
    pub position: i64,
    /// Set on the roles an integration owns (a bot's own role, a booster role, a linked role).
    #[serde(default)]
    pub tags: Option<serde_json::Value>,
}

/// The roles of a server worth a tag, highest first (Discord's own list order): not `@everyone`
/// (its id is the server's), not one an integration manages (a bot's role, the booster role,
/// a linked role), and with a name a tag can take.
pub(crate) fn taggable_roles(guild_id: &str, roles: Vec<DiscordRole>) -> Vec<(DiscordRole, String)> {
    let mut roles: Vec<DiscordRole> = roles
        .into_iter()
        .filter(|r| r.id != guild_id && !r.managed && r.tags.as_ref().is_none_or(|t| t.as_object().is_none_or(|o| o.is_empty())))
        .filter(|r| pollis_api::discord_claim::is_snowflake(&r.id))
        .collect();
    roles.sort_by(|a, b| b.position.cmp(&a.position).then_with(|| a.id.cmp(&b.id)));
    roles
        .into_iter()
        .filter_map(|r| pollis_api::tags::tag_name_from(&r.name).map(|n| (r, n)))
        .take(pollis_api::tags::MAX_TAGS_PER_GROUP)
        .collect()
}

/// At a move's configure (admins): one tag per role of the server worth one
/// ([`taggable_roles`]), named after it (a name the group already uses gets `-2`, `-3`, …) and
/// mentionable by everyone when the role is on Discord. A role that already has its tag (a
/// configure tried again) is left alone. Members join as they claim their Discord account
/// (the DS, from the claim's proof). Best-effort: a tag the DS refuses is left out, and the move
/// never fails over one. Answers the tags made.
pub(crate) async fn seed_from_discord_roles(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    guild_id: &str,
    roles: Vec<DiscordRole>,
) -> usize {
    let existing = match read_tags(state, user_id, group_id).await {
        Ok(t) => t,
        Err(e) => {
            crate::diag!("[tags] discord seed: read {group_id}: {e}");
            return 0;
        }
    };
    let mut taken: Vec<String> = existing.iter().map(|t| t.name.clone()).collect();
    let mut made = 0;
    for (role, base) in taggable_roles(guild_id, roles) {
        if existing.iter().any(|t| t.discord_role_id.as_deref() == Some(role.id.as_str())) {
            continue;
        }
        if taken.len() >= pollis_api::tags::MAX_TAGS_PER_GROUP {
            break;
        }
        let name = pollis_api::tags::unique_tag_name(&base, |n| taken.iter().any(|t| t == n));
        let body = pollis_api::tags::CreateGroupTagBody {
            id: Ulid::new().to_string(),
            group_id: group_id.to_string(),
            name: name.clone(),
            mentionable: role.mentionable,
            discord_role_id: Some(role.id.clone()),
            member_ids: Vec::new(),
            requester_id: Some(user_id.to_string()),
        };
        match crate::commands::mls::ds_post_ok(state, &body).await {
            Ok(()) => {
                taken.push(name);
                made += 1;
            }
            Err(e) => crate::diag!("[tags] discord seed: role tag refused: {e}"),
        }
    }
    made
}

/// Put `member_id` in the group's tags seeded from `roles` (an admin assigning a Discord author
/// to a member, with the author's roles as the relay read them). Best-effort, as the assignment
/// itself already stands.
pub(crate) async fn add_to_role_tags(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
    member_id: &str,
    roles: &[String],
) {
    let tags = match read_tags(state, user_id, group_id).await {
        Ok(t) => t,
        Err(e) => {
            crate::diag!("[tags] assign: read {group_id}: {e}");
            return;
        }
    };
    for tag in tags {
        let Some(role) = tag.discord_role_id.as_deref() else {
            continue;
        };
        if !roles.iter().any(|r| r == role) || tag.member_ids.iter().any(|m| m == member_id) {
            continue;
        }
        let body = pollis_api::tags::GroupTagMembersBody {
            tag_id: tag.id.clone(),
            add: vec![member_id.to_string()],
            remove: Vec::new(),
            requester_id: Some(user_id.to_string()),
        };
        if let Err(e) = crate::commands::mls::ds_post_ok(state, &body).await {
            crate::diag!("[tags] assign: add to a role tag refused: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, mentionable: bool, members: &[&str]) -> GroupTag {
        GroupTag {
            id: format!("t_{name}"),
            group_id: "g".into(),
            name: name.into(),
            mentionable,
            discord_role_id: None,
            member_ids: members.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn roster() -> Vec<(String, String)> {
        vec![("u_ann".into(), "ann".into()), ("u_bo".into(), "bo".into()), ("u_cy".into(), "cy".into())]
    }

    fn tokens(s: &[&str]) -> Vec<String> {
        s.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn a_tag_mention_reaches_its_members_who_can_see_the_channel_once_each() {
        let tags = vec![tag("mods", true, &["u_bo", "u_out"]), tag("raid", true, &["u_bo", "u_cy"])];
        // `u_out` is not in the roster (cannot see the channel, or is the sender): never reached.
        assert_eq!(mention_audience(&tokens(&["mods"]), &tags, false, &roster()), vec!["u_bo".to_string()]);
        assert_eq!(
            mention_audience(&tokens(&["mods", "raid"]), &tags, false, &roster()),
            vec!["u_bo".to_string(), "u_cy".to_string()]
        );
        assert!(mention_audience(&tokens(&["nobody"]), &tags, false, &roster()).is_empty());
    }

    #[test]
    fn a_tag_only_admins_may_mention_reaches_nobody_from_a_member() {
        let tags = vec![tag("staff", false, &["u_ann"])];
        assert!(mention_audience(&tokens(&["staff"]), &tags, false, &roster()).is_empty());
        assert_eq!(mention_audience(&tokens(&["staff"]), &tags, true, &roster()), vec!["u_ann".to_string()]);
    }

    #[test]
    fn a_typed_name_is_normalized_and_a_taken_one_refused() {
        let tags = vec![tag("raid-team", true, &[])];
        assert_eq!(checked_name("Mods", &tags, None).unwrap(), "mods");
        assert_eq!(checked_name("@Night Shift", &tags, None).unwrap(), "night-shift");
        assert!(matches!(checked_name("Raid Team", &tags, None), Err(Error::User(UserError::TagNameTaken))));
        assert_eq!(checked_name("Raid Team", &tags, Some("t_raid-team")).unwrap(), "raid-team");
        assert!(matches!(checked_name("!!!", &tags, None), Err(Error::User(UserError::TagNameInvalid))));
        assert!(matches!(checked_name("everyone", &tags, None), Err(Error::User(UserError::TagNameInvalid))));
    }

    fn role(id: &str, name: &str, position: i64) -> DiscordRole {
        DiscordRole { id: id.into(), name: name.into(), managed: false, mentionable: false, position, tags: None }
    }

    #[test]
    fn everyone_managed_and_integration_roles_are_skipped_and_the_rest_named() {
        let mut bot = role("13", "Pollis", 5);
        bot.managed = true;
        let mut booster = role("14", "Server Booster", 4);
        booster.tags = Some(serde_json::json!({ "premium_subscriber": null }));
        let mut mods = role("11", "Moderators", 3);
        mods.mentionable = true;
        let roles = vec![role("10", "@everyone", 0), mods, role("12", "Raid Team", 2), bot, booster, role("15", "🎮", 1)];
        let kept: Vec<(String, String, bool)> = taggable_roles("10", roles)
            .into_iter()
            .map(|(r, n)| (r.id, n, r.mentionable))
            .collect();
        assert_eq!(
            kept,
            vec![("11".into(), "moderators".into(), true), ("12".into(), "raid-team".into(), false)]
        );
    }
}
