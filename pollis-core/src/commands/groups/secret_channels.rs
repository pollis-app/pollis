//! Secret channels (#2555): channels of a group that only their own members see or read.
//!
//! Each one is its own MLS group keyed by the channel id, whose roster is the channel's member
//! list (the shape of a DM): the DS answers [`crate::commands::ds_reads::catch_up`] for it with
//! `mls_group_id == channel_id`, so sealing, the epoch gate, the call key and the realtime room
//! all follow the channel, never the group. Membership changes go through the usual reconcile,
//! staged commit and DS acceptance; a removal rekeys. Nobody is ever added without it showing in
//! the member list.

use std::sync::Arc;

use crate::error::Result;
use crate::state::AppState;

use super::types::{SecretChannelMember, SecretChannelMembers};

/// Stand a new secret channel's MLS group up and add everyone on its roster (the creator's
/// other devices included), then wake the group so its members list it. The DS already holds
/// the channel and its members.
pub(crate) async fn start_mls_group(
    state: &Arc<AppState>,
    group_id: &str,
    channel_id: &str,
    creator_id: &str,
) {
    match crate::commands::mls::init_mls_group(state, channel_id, creator_id).await {
        Ok(()) => {
            if let Err(e) =
                crate::commands::mls::reconcile_group_mls_impl(state, channel_id, creator_id).await
            {
                crate::diag!("[mls] secret channel: create-time reconcile failed: {e}");
            }
        }
        Err(e) => crate::diag!("[mls] secret channel: mls group init failed (non-fatal): {e}"),
    }
    notify_group(state, group_id, "create secret channel").await;
}

/// Add members of the group to a secret channel. Any member of the channel may add any member
/// of the group; the DS refuses anyone else. Their devices join through the reconcile's Welcome
/// and read from that epoch on.
pub async fn add_secret_channel_members(
    channel_id: String,
    user_ids: Vec<String>,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    if user_ids.is_empty() {
        return Ok(());
    }
    let body = pollis_api::groups::AddSecretChannelMembersBody {
        channel_id: channel_id.clone(),
        user_ids,
        requester_id: Some(requester_id.clone()),
    };
    if let Err(e) = crate::commands::mls::ds_post_ok(state, &body).await {
        return Err(needs_update_named(state, &channel_id, &requester_id, e).await);
    }

    // Ingest-before-advance (#440), then the reconcile adds the new devices.
    if let Err(e) = Box::pin(crate::commands::messages::catch_up_mls_group_interleaved(
        state,
        &channel_id,
        &requester_id,
    ))
    .await
    {
        crate::diag!("[mls] add_secret_channel_members: catch-up: {e}");
    }
    if let Err(e) = Box::pin(crate::commands::mls::reconcile_group_mls_impl(
        state,
        &channel_id,
        &requester_id,
    ))
    .await
    {
        crate::diag!("[mls] add_secret_channel_members: reconcile: {e}");
    }
    if let Some(group_id) = owning_group(state, &channel_id, &requester_id).await {
        notify_group(state, &group_id, "add secret channel members").await;
    }
    Ok(())
}

/// Leave a secret channel. The last member out deletes it, history and all.
///
/// The leaver cannot commit its own removal, so it forgets its local group and asks the members
/// still online to stage it (#1081); the DS's membership-version bump makes the next sender do
/// it before sealing either way (#1874).
pub async fn leave_secret_channel(
    channel_id: String,
    user_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    // Read while still a member: the group to wake once out.
    let group_id = owning_group(state, &channel_id, &user_id).await;
    let body = pollis_api::groups::LeaveSecretChannelBody {
        channel_id: channel_id.clone(),
        user_id: Some(user_id),
    };
    if let Err(e) = crate::commands::mls::ds_post_ok(state, &body).await {
        // #2581: in through one of its roles, which only an admin changes.
        if refusal_code(&e).as_deref() == Some(pollis_api::groups::SECRET_CHANNEL_THROUGH_ROLE) {
            return Err(crate::error::Error::User(crate::error::UserError::SecretChannelThroughRole));
        }
        return Err(e);
    }

    if let Err(e) = crate::commands::mls::leave_local_mls_group(state, &channel_id).await {
        crate::diag!("[mls] leave_secret_channel: forget local group: {e}");
    }
    if let Err(e) = crate::commands::livekit::publish_to_room_server(
        state,
        &channel_id,
        crate::commands::livekit_signalling::member_left_conversation_payload(&channel_id),
    )
    .await
    {
        crate::diag!("[realtime] leave_secret_channel: notify the channel: {e}");
    }
    if let Some(group_id) = group_id {
        notify_group(state, &group_id, "leave secret channel").await;
    }
    Ok(())
}

/// A secret channel's members, with their profile fields, and the roles it is given to (#2581).
/// Members only: anyone else gets the same refusal as for a channel that does not exist.
pub async fn list_secret_channel_members(
    channel_id: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<SecretChannelMembers> {
    let resp =
        crate::commands::ds_reads::secret_channel_members(state, &channel_id, &requester_id).await?;
    if !resp.authorized {
        return Err(crate::error::Error::UserDetail(
            crate::error::UserError::ChannelGone,
            "channel not found".into(),
        ));
    }
    // The group's roster carries the profile fields; the channel's members are all in it.
    let group = crate::commands::ds_reads::group(state, &channel_id, &requester_id, false).await?;
    let members = resp
        .members
        .into_iter()
        .map(|m| {
            let profile = group.members.iter().find(|g| g.user_id == m.user_id);
            SecretChannelMember {
                username: profile.and_then(|p| p.username.clone()),
                display_name: profile.and_then(|p| p.preferred_name.clone()),
                avatar_url: profile.and_then(|p| p.avatar_url.clone()),
                user_id: m.user_id,
                added_by: m.added_by,
                added_at: m.added_at,
                direct: m.direct,
                role_ids: m.role_ids,
            }
        })
        .collect();
    Ok(SecretChannelMembers { members, role_ids: resp.role_ids })
}

/// Give a secret channel to exactly `role_ids` (#2581): `admin` (the built-in Admin role) or
/// roles of its group. Everyone holding one joins it; whoever loses every one of them leaves,
/// unless they were added directly. An admin of the group who is in the channel.
///
/// The DS moves the member list. The MLS side is the usual one: the people who joined join the
/// channel's MLS group from their own devices (the DS wakes them; [`join_unjoined`]), this
/// device adds any of their devices still missing, and removes whoever left, before it next
/// seals here and now.
pub async fn set_secret_channel_roles(
    channel_id: String,
    role_ids: Vec<String>,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let body = pollis_api::groups::SetSecretChannelRolesBody {
        channel_id: channel_id.clone(),
        role_ids,
        requester_id: Some(requester_id.clone()),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;
    // Ingest-before-advance (#440), then the reconcile adds and removes devices.
    if let Err(e) = Box::pin(crate::commands::messages::catch_up_mls_group_interleaved(
        state,
        &channel_id,
        &requester_id,
    ))
    .await
    {
        crate::diag!("[mls] set_secret_channel_roles: catch-up: {e}");
    }
    if let Err(e) = Box::pin(crate::commands::mls::reconcile_group_mls_impl(
        state,
        &channel_id,
        &requester_id,
    ))
    .await
    {
        crate::diag!("[mls] set_secret_channel_roles: reconcile: {e}");
    }
    Ok(())
}

/// Join the MLS group of every secret channel of `group_id` the DS lists this account in but
/// this device holds no group for (#2581): a channel a role just brought them into, which no
/// member has Welcomed them to yet. By external commit, as a Discord claim joins one (#2555);
/// membership admits it. Run when the group's room says its membership moved, so a role grant
/// reaches the joiner's open app without waiting for a sender. Best effort; the launch sweep
/// catches every listed conversation up the same way.
pub(crate) async fn join_unjoined(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    let listed = mine_in_group(state, group_id, user_id).await;
    for channel in listed {
        let held = {
            let guard = state.local_db.lock().await;
            guard
                .as_ref()
                .is_some_and(|db| crate::commands::mls::has_local_group(db.conn(), &channel))
        };
        if held {
            continue;
        }
        if let Err(e) =
            Box::pin(crate::commands::messages::catch_up_mls_group_interleaved(state, &channel, user_id)).await
        {
            crate::diag!("[mls] join secret channel {channel}: {e}");
        }
    }
}

/// [`join_unjoined`] for the apps (mobile's realtime runs in JS): a `membership_changed` naming
/// `group_id` reached this device.
pub async fn join_new_secret_channels(group_id: String, user_id: String, state: &Arc<AppState>) {
    join_unjoined(state, &group_id, &user_id).await;
}

/// The `code` of a DS refusal, when `e` is one.
fn refusal_code(e: &crate::error::Error) -> Option<String> {
    let crate::error::Error::Other(inner) = e else {
        return None;
    };
    let refused = inner.downcast_ref::<crate::commands::mls::ds_client::DsRefused>()?;
    let body: serde_json::Value = serde_json::from_str(&refused.body).ok()?;
    body["code"].as_str().map(str::to_string)
}

/// The ids of a secret channel's members, for the send path's mention audience (#2555:
/// `@everyone` in a secret channel means its members). `None` when it is not a secret channel
/// the caller is in.
pub(crate) async fn member_ids(
    state: &Arc<AppState>,
    channel_id: &str,
    requester_id: &str,
) -> Result<Option<Vec<String>>> {
    let resp =
        crate::commands::ds_reads::secret_channel_members(state, channel_id, requester_id).await?;
    Ok(resp
        .authorized
        .then(|| resp.members.into_iter().map(|m| m.user_id).collect()))
}

/// The DS's "they need to update first" (#2555) as the coded error the apps show, naming the
/// people by the group's display names; any other error passes through.
pub(crate) async fn needs_update_named(
    state: &Arc<AppState>,
    group_or_channel: &str,
    requester_id: &str,
    e: crate::error::Error,
) -> crate::error::Error {
    let Some(user_ids) = needs_update_ids(&e) else {
        return e;
    };
    let members = crate::commands::ds_reads::group(state, group_or_channel, requester_id, false)
        .await
        .map(|g| g.members)
        .unwrap_or_default();
    let names: Vec<String> = user_ids
        .iter()
        .map(|id| {
            members
                .iter()
                .find(|m| &m.user_id == id)
                .and_then(|m| m.preferred_name.clone().or_else(|| m.username.clone()))
                .unwrap_or_else(|| id.clone())
        })
        .collect();
    crate::error::Error::UserDetail(
        crate::error::UserError::SecretChannelNeedsUpdate,
        crate::error::secret_channel_needs_update_english(&names.join(", ")),
    )
}

/// The people a 409 `needs_update` names, when `e` is that refusal.
fn needs_update_ids(e: &crate::error::Error) -> Option<Vec<String>> {
    let crate::error::Error::Other(inner) = e else {
        return None;
    };
    let refused = inner.downcast_ref::<crate::commands::mls::ds_client::DsRefused>()?;
    if refused.status != reqwest::StatusCode::CONFLICT {
        return None;
    }
    let body: serde_json::Value = serde_json::from_str(&refused.body).ok()?;
    if body["code"] != pollis_api::groups::SECRET_CHANNEL_NEEDS_UPDATE {
        return None;
    }
    Some(
        body["user_ids"]
            .as_array()?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    )
}

/// The group that owns `channel_id`, as the DS resolves it for the caller.
async fn owning_group(state: &Arc<AppState>, channel_id: &str, user_id: &str) -> Option<String> {
    match crate::commands::ds_reads::group_role(state, channel_id, user_id).await {
        Ok(r) if r.exists => Some(r.group_id),
        Ok(_) => None,
        Err(e) => {
            crate::diag!("[groups] secret channel: owning group read failed: {e}");
            None
        }
    }
}

/// Wake the group's room: its members re-read the channel list (a secret channel appears for
/// its members only; an admin's count moves). Names nothing. Best effort.
async fn notify_group(state: &Arc<AppState>, group_id: &str, what: &str) {
    if let Err(e) =
        crate::commands::livekit::publish_membership_changed_to_room(state, group_id).await
    {
        crate::diag!("[realtime] {what}: notify group {group_id}: {e}");
    }
}

/// The secret channels `user_id` is in within `group_id`, as the DS lists them for it.
pub(crate) async fn mine_in_group(
    state: &Arc<AppState>,
    group_id: &str,
    user_id: &str,
) -> Vec<String> {
    match crate::commands::ds_reads::group(state, group_id, user_id, false).await {
        Ok(g) => g
            .channels
            .into_iter()
            .filter(|c| c.visibility == pollis_api::directory::CHANNEL_SECRET)
            .map(|c| c.id)
            .collect(),
        Err(e) => {
            crate::diag!("[groups] secret channels of group: read failed: {e}");
            Vec::new()
        }
    }
}
