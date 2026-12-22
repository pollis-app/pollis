use std::sync::Arc;
use ulid::Ulid;

use crate::error::Result;
use crate::state::AppState;

use super::types::{Channel, ChannelCategory};

/// Every channel in a group.
/// Members-only (#917): channel names are content-adjacent metadata.
pub async fn list_group_channels(
    group_id: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<Channel>> {
    let resp = crate::commands::ds_reads::group(state, &group_id, &requester_id, false).await?;
    if !resp.authorized {
        return Err(crate::error::Error::User(crate::error::UserError::NotGroupMember));
    }
    Ok(resp
        .channels
        .into_iter()
        .map(super::groups::channel_from_wire)
        .collect())
}

/// The channel of `channels` whose slug `name` would take (#2525), skipping
/// `except` (the channel being renamed). Slugs compare by
/// `pollis_api::channel_slug::derive_channel_slug`, so "General", "general" and
/// "GENERAL!" collide; a channel listed without a slug (a DS or row from before
/// #2523) counts by its name's slug.
pub(crate) fn channel_taking_slug<'a>(
    name: &str,
    channels: &'a [pollis_api::directory::ChannelWire],
    except: Option<&str>,
) -> Option<&'a pollis_api::directory::ChannelWire> {
    use pollis_api::channel_slug::derive_channel_slug;
    let wanted = derive_channel_slug(name);
    channels.iter().find(|c| {
        Some(c.id.as_str()) != except
            && c.slug.clone().unwrap_or_else(|| derive_channel_slug(&c.name)) == wanted
    })
}

/// Refuse a name another channel's slug already has (#2525), with the same
/// coded error on every client. The DS still suffixes (`-2`) a collision this
/// misses, from a race or an import.
fn refuse_taken_name(
    name: &str,
    channels: &[pollis_api::directory::ChannelWire],
    except: Option<&str>,
) -> Result<()> {
    match channel_taking_slug(name, channels, except) {
        Some(existing) => Err(crate::error::Error::UserDetail(
            crate::error::UserError::ChannelNameTaken,
            crate::error::channel_name_taken_english(&existing.name),
        )),
        None => Ok(()),
    }
}

/// Create a channel at the bottom of its block (#2031): of `category_id` when
/// given (admins only), else of the uncategorised block.
///
/// `visibility` `"secret"` (#2555) makes a channel only `member_ids` and the
/// creator see and read, as its own MLS group; absent or `"public"`, every
/// member of the group. It cannot change later.
#[allow(clippy::too_many_arguments)]
pub async fn create_channel(
    group_id: String,
    name: String,
    description: Option<String>,
    _creator_id: String,
    category_id: Option<String>,
    visibility: Option<String>,
    member_ids: Option<Vec<String>>,
    role_ids: Option<Vec<String>>,
    state: &Arc<AppState>,
) -> Result<Channel> {
    create_channel_for(group_id, name, description, _creator_id, category_id, visibility, member_ids, role_ids, false, state).await
}

/// [`create_channel`]; `discord_move` marks a secret channel a Discord move made for a channel
/// private on Discord (#2555), the only kind a claim may add its holder to.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_channel_for(
    group_id: String,
    name: String,
    description: Option<String>,
    _creator_id: String,
    category_id: Option<String>,
    visibility: Option<String>,
    member_ids: Option<Vec<String>>,
    role_ids: Option<Vec<String>>,
    discord_move: bool,
    state: &Arc<AppState>,
) -> Result<Channel> {
    let visibility = visibility.unwrap_or_else(pollis_api::directory::public_visibility);
    let secret = visibility == pollis_api::directory::CHANNEL_SECRET;
    if !secret && visibility != pollis_api::directory::CHANNEL_PUBLIC {
        return Err(crate::error::Error::Other(anyhow::anyhow!(
            "visibility must be public or secret"
        )));
    }
    let member_ids: Vec<String> = if secret {
        member_ids
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m != &_creator_id)
            .collect()
    } else {
        Vec::new()
    };
    // #2581: the roles a secret channel starts given to (an admin's; the DS checks).
    let role_ids: Vec<String> = if secret { role_ids.unwrap_or_default() } else { Vec::new() };
    let group = crate::commands::ds_reads::group(state, &group_id, &_creator_id, false).await?;
    if !group.authorized {
        return Err(crate::error::Error::User(crate::error::UserError::NotGroupMember));
    }
    refuse_taken_name(&name, &group.channels, None)?;

    let id = Ulid::new().to_string();

    let body = pollis_api::groups::CreateChannelBody {
        id: id.clone(),
        group_id: group_id.clone(),
        name: name.clone(),
        description: description.clone(),
        // One channel kind (#2557): the column keeps its default, never read.
        channel_type: "text".to_string(),
        creator_id: Some(_creator_id.clone()),
        category_id: category_id.clone(),
        visibility: secret.then(|| visibility.clone()),
        member_ids,
        discord_move: secret && discord_move,
        role_ids,
    };
    // The DS picks the slug (#2523): only it sees the group's other channels.
    let pollis_api::groups::CreatedChannel::Ok { slug } =
        match crate::commands::mls::ds_post_json(state, &body).await {
            Ok(created) => created,
            Err(e) => {
                return Err(super::secret_channels::needs_update_named(state, &group_id, &_creator_id, e).await)
            }
        };

    if secret {
        // Its own MLS group (#2555), its members added; wakes the group itself.
        super::secret_channels::start_mls_group(state, &group_id, &id, &_creator_id).await;
    } else {
        // Tell other members a channel appeared (#874).
        notify_group(state, &group_id, "create_channel").await;
    }

    Ok(Channel { id, group_id, name, description, slug, category_id, visibility })
}

/// Tell the group's other members (and this account's other devices) that its
/// channel list changed, through the group-change event (#874). Best effort.
async fn notify_group(state: &Arc<AppState>, group_id: &str, what: &str) {
    if let Err(e) = crate::commands::livekit::publish_membership_changed_to_room(state, group_id).await {
        crate::diag!("[realtime] {what}: notify group {group_id}: {e}");
    }
}

/// Create a category at the bottom of the group's categories (#2031).
/// Admin-only (the DS re-derives the role); the name follows the group-name rule.
pub async fn create_channel_category(
    group_id: String,
    name: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<ChannelCategory> {
    let id = Ulid::new().to_string();
    let name = name.trim().to_string();
    let body = pollis_api::groups::CreateChannelCategoryBody {
        id: id.clone(),
        group_id: group_id.clone(),
        name: name.clone(),
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;
    notify_group(state, &group_id, "create_channel_category").await;
    Ok(ChannelCategory { id, group_id, name })
}

/// Rename a category (#2031). Admin-only.
pub async fn rename_channel_category(
    group_id: String,
    category_id: String,
    name: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::groups::RenameChannelCategoryBody {
        category_id,
        group_id: group_id.clone(),
        name: name.trim().to_string(),
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;
    notify_group(state, &group_id, "rename_channel_category").await;
    Ok(())
}

/// Delete a category (#2031). Its channels move to the end of the
/// uncategorised block; none is deleted. Admin-only.
pub async fn delete_channel_category(
    group_id: String,
    category_id: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::groups::DeleteChannelCategoryBody {
        category_id,
        group_id: group_id.clone(),
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;
    notify_group(state, &group_id, "delete_channel_category").await;
    Ok(())
}

/// Put a category at `position` (0 = top) among the group's categories
/// (#2031). Admin-only.
pub async fn move_channel_category(
    group_id: String,
    category_id: String,
    position: u32,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::groups::MoveChannelCategoryBody {
        category_id,
        group_id: group_id.clone(),
        position,
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;
    notify_group(state, &group_id, "move_channel_category").await;
    Ok(())
}

/// Move a channel to `position` (0 = top) in `category_id`'s block, or the
/// uncategorised block when `None` (#2031). Admin-only; the category must be
/// one of the channel's own group.
pub async fn move_channel(
    group_id: String,
    channel_id: String,
    category_id: Option<String>,
    position: u32,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::groups::MoveChannelBody {
        channel_id,
        group_id: group_id.clone(),
        category_id,
        position,
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;
    notify_group(state, &group_id, "move_channel").await;
    Ok(())
}

pub async fn update_channel(
    channel_id: String,
    requester_id: String,
    name: Option<String>,
    description: Option<String>,
    state: &Arc<AppState>,
) -> Result<Channel> {
    // The DS resolves the channel to its group, so this is one request; a
    // rename also needs the group's channels, to refuse a taken slug (#2525).
    let role = if name.is_some() {
        crate::commands::ds_reads::group(state, &channel_id, &requester_id, false).await?
    } else {
        crate::commands::ds_reads::group_role(state, &channel_id, &requester_id).await?
    };
    if !role.exists {
        return Err(crate::error::Error::UserDetail(crate::error::UserError::ChannelGone, "channel not found".into()));
    }
    let group_id = role.group_id.clone();
    if role.role.as_deref() != Some("admin") {
        return Err(crate::error::Error::UserDetail(crate::error::UserError::GroupAdminOnly, "only group admins can update channels".into()));
    }
    if let Some(new_name) = &name {
        refuse_taken_name(new_name, &role.channels, Some(&channel_id))?;
    }

    // Take the updated row from the DS response (#987).
    let body = pollis_api::groups::UpdateChannelBody {
        channel_id: channel_id.clone(),
        requester_id: Some(requester_id),
        name,
        description,
    };
    let pollis_api::groups::UpdatedChannel::Ok {
        id,
        group_id: updated_group_id,
        name,
        description,
        slug,
        ..
    } = crate::commands::mls::ds_post_json(state, &body).await?;
    let visibility = role
        .channels
        .iter()
        .find(|c| c.id == id)
        .map(|c| c.visibility.clone())
        .unwrap_or_else(pollis_api::directory::public_visibility);
    let group_id = if group_id.is_empty() {
        updated_group_id.clone()
    } else {
        group_id
    };

    // Announce the rename (#874).
    if let Err(e) = crate::commands::livekit::publish_membership_changed_to_room(
        state,
        &group_id,
    ).await {
        crate::diag!("[realtime] update_channel: notify group {group_id}: {e}");
    }

    Ok(Channel {
        id,
        group_id: updated_group_id,
        name,
        description,
        slug,
        // The update response does not carry it; callers re-read the list.
        category_id: None,
        visibility,
    })
}

pub async fn delete_channel(
    channel_id: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let role = crate::commands::ds_reads::group_role(state, &channel_id, &requester_id).await?;
    if !role.exists {
        return Err(crate::error::Error::UserDetail(crate::error::UserError::ChannelGone, "channel not found".into()));
    }
    if role.role.as_deref() != Some("admin") {
        return Err(crate::error::Error::UserDetail(crate::error::UserError::GroupAdminOnly, "only group admins can delete channels".into()));
    }
    let group_id = role.group_id.clone();

    let body = pollis_api::groups::DeleteChannelBody {
        channel_id,
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;

    if let Err(e) = crate::commands::livekit::publish_membership_changed_to_room(
        state,
        &group_id,
    ).await {
        crate::diag!("[realtime] delete_channel: notify group {group_id}: {e}");
    }

    Ok(())
}

/// Mute or unmute a group channel for this account (#1431).
/// Stored on the DS, whose push fan-out skips muted members unless `@username`-mentioned.
pub async fn set_channel_muted(
    user_id: String,
    channel_id: String,
    muted: bool,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::profile::SetChannelMuteBody {
        user_id,
        channel_id,
        muted,
    };
    crate::commands::mls::ds_post_ok(state, &body).await
}

/// The ids of every channel this account muted and is still a member of.
pub async fn list_muted_channels(user_id: String, state: &Arc<AppState>) -> Result<Vec<String>> {
    Ok(crate::commands::ds_reads::channel_mutes(state, &user_id)
        .await?
        .channel_ids)
}

#[cfg(test)]
mod name_taken_tests {
    use super::*;
    use pollis_api::directory::ChannelWire;

    fn ch(id: &str, name: &str, slug: Option<&str>) -> ChannelWire {
        ChannelWire {
            id: id.into(),
            group_id: "g".into(),
            name: name.into(),
            description: None,
            channel_type: "text".into(),
            slug: slug.map(Into::into),
            category_id: None,
            visibility: "public".into(),
        }
    }

    fn taker<'a>(name: &str, channels: &'a [ChannelWire], except: Option<&str>) -> Option<&'a str> {
        channel_taking_slug(name, channels, except).map(|c| c.id.as_str())
    }

    #[test]
    fn names_that_share_a_slug_collide() {
        let channels = [ch("a", "general", Some("general")), ch("b", "Café Talk", Some("cafe-talk"))];
        for name in ["general", "General", "GENERAL!", "  #general  "] {
            assert_eq!(taker(name, &channels, None), Some("a"), "{name}");
        }
        assert_eq!(taker("cafe talk", &channels, None), Some("b"));
        assert_eq!(taker("random", &channels, None), None);
        // general-2 is a slug of its own, not general's.
        assert_eq!(taker("general 2", &channels, None), None);
    }

    #[test]
    fn a_rename_ignores_the_channel_itself() {
        let channels = [ch("a", "general", Some("general")), ch("b", "random", Some("random"))];
        assert_eq!(taker("General", &channels, Some("a")), None);
        assert_eq!(taker("General", &channels, Some("b")), Some("a"));
    }

    #[test]
    fn a_channel_without_a_slug_counts_by_its_name() {
        let channels = [ch("a", "Off Topic", None)];
        assert_eq!(taker("off-topic", &channels, None), Some("a"));
    }

    #[test]
    fn a_stored_suffixed_slug_is_what_counts() {
        // The DS suffixed this one in a race: its name says general, its slug general-2.
        let channels = [ch("a", "general", Some("general-2"))];
        assert_eq!(taker("general", &channels, None), None);
        assert_eq!(taker("general-2", &channels, None), Some("a"));
    }

    #[test]
    fn the_refusal_is_coded_and_names_the_existing_channel() {
        let channels = [ch("a", "General", Some("general"))];
        let err = refuse_taken_name("general!", &channels, None).unwrap_err();
        assert_eq!(err.to_string(), "There's already a channel called General.");
        assert_eq!(err.wire(), "core_error:channel_name_taken: There's already a channel called General.");
        assert!(refuse_taken_name("random", &channels, None).is_ok());
    }
}
