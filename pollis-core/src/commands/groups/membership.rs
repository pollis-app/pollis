use std::sync::Arc;

use crate::error::{Error, Result};
use crate::state::AppState;

use super::types::GroupMember;
use super::authz;

/// Every member of a group, with the profile fields the member list renders.
/// Members-only (#917): an outsider gets the error, not an empty list.
pub async fn get_group_members(
    group_id: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<GroupMember>> {
    let resp = crate::commands::ds_reads::group(state, &group_id, &requester_id, false).await?;
    if !resp.authorized {
        return Err(crate::error::Error::User(crate::error::UserError::NotGroupMember));
    }
    Ok(resp
        .members
        .into_iter()
        .map(|m| GroupMember {
            user_id: m.user_id,
            username: m.username,
            // #2085: the display name arrives with the roster row.
            display_name: m.preferred_name,
            avatar_url: m.avatar_url,
            role: m.role,
            joined_at: m.joined_at,
            is_bot: m.is_bot,
        })
        .collect())
}

pub async fn remove_member_from_group(
    group_id: String,
    user_id: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    // Admins can remove others; anyone can remove themselves (leave).
    let requester_role = authz::require_member(state, &group_id, &requester_id).await?;
    if requester_id != user_id && !requester_role.is_admin() {
        return Err(crate::error::Error::UserDetail(crate::error::UserError::GroupAdminOnly, "only group admins can remove other members".into()));
    }

    let body = pollis_api::groups::RemoveMemberBody {
        group_id: group_id.clone(),
        user_id,
        requester_id: Some(requester_id.clone()),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;

    // Ingest-before-advance (#440): catch up before reconcile, which holds `mls_group_lock` (re-acquired by the catch-up).
    if let Err(e) = crate::commands::messages::catch_up_mls_group_interleaved(
        state, &group_id, &requester_id,
    ).await {
        crate::diag!("[mls] remove_member_from_group: catch_up_mls_group for {group_id}: {e}");
    }

    // Reconcile removes the member's leaves from the MLS tree.
    if let Err(e) = crate::commands::mls::reconcile_group_mls_impl(
        state, &group_id, &requester_id,
    ).await {
        crate::diag!("[mls] remove_member_from_group: reconcile for group {group_id}: {e}");
    }

    // Notify group members so they refetch the member list.
    if let Err(e) = crate::commands::livekit::publish_membership_changed_to_room(
        state,
        &group_id,
    ).await {
        crate::diag!("[realtime] remove_member_from_group: notify group {group_id}: {e}");
    }

    Ok(())
}

pub async fn leave_group(
    group_id: String,
    user_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    // Any member may leave, admins included; there is no ownership to transfer.
    authz::require_member(state, &group_id, &user_id).await?;
    // Its secret channels (#2555), read while still a member: leaving the group
    // leaves them too, so their local groups go with the group's.
    let secret = super::secret_channels::mine_in_group(state, &group_id, &user_id).await;

    let body = pollis_api::groups::LeaveGroupBody {
        group_id: group_id.clone(),
        user_id: Some(user_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await?;

    // MLS forbids committing your own removal, so wipe local state; the next epoch locks the leaver out.
    match crate::commands::mls::leave_local_mls_group(state, &group_id).await {
        Ok(()) => {}
        Err(e) => crate::diag!("[mls] leave_group: forget local group {group_id}: {e}"),
    }
    // The DS took the leaver out of each secret channel and wakes their members.
    for channel_id in &secret {
        if let Err(e) = crate::commands::mls::leave_local_mls_group(state, channel_id).await {
            crate::diag!("[mls] leave_group: forget secret channel group: {e}");
        }
    }

    // `kind: "leave"` makes remaining members commit the removal the leaver cannot (#1081).
    if let Err(e) = crate::commands::livekit::publish_to_room_server(
        state,
        &group_id,
        crate::commands::livekit_signalling::member_left_group_payload(&group_id),
    ).await {
        crate::diag!("[realtime] leave_group: notify group {group_id}: {e}");
    }

    Ok(())
}

/// #2580: the DS's refusal to demote a group's only admin, as the error the apps word; any other
/// error unchanged.
fn last_admin_refusal(e: Error) -> Error {
    if let Error::Other(any) = &e {
        if let Some(refused) = any.downcast_ref::<crate::commands::mls::ds_client::DsRefused>() {
            if refused.status == reqwest::StatusCode::BAD_REQUEST
                && refused.body.contains(pollis_api::groups::LAST_ADMIN)
            {
                return Error::User(crate::error::UserError::LastAdmin);
            }
        }
    }
    e
}

/// Promote or demote a group member. Requester must be an admin.
/// Valid roles: 'admin', 'member'.
pub async fn set_member_role(
    group_id: String,
    user_id: String,
    role: String,
    requester_id: String,
    state: &Arc<AppState>,
) -> Result<()> {
    if role != "admin" && role != "member" {
        return Err(Error::Other(anyhow::anyhow!("invalid role: must be 'admin' or 'member'")));
    }

    authz::require_admin(state, &group_id, &requester_id, "change member roles").await?;
    authz::require_target_member(state, &group_id, &requester_id, &user_id).await?;

    let body = pollis_api::groups::SetMemberRoleBody {
        group_id: group_id.clone(),
        user_id,
        role,
        requester_id: Some(requester_id),
    };
    crate::commands::mls::ds_post_ok(state, &body).await.map_err(last_admin_refusal)?;

    // Notify other online group members so their members list refreshes.
    if let Err(e) = crate::commands::livekit::publish_member_role_changed_to_room(
        state,
        &group_id,
    )
    .await
    {
        crate::diag!("[role] publish MemberRoleChanged: {e}");
    }

    Ok(())
}
