// Generated shim file. Each #[tauri::command] forwards to pollis_core::commands::groups::*. Edit pollis-core, not here.

#![allow(unused_imports)]
use std::sync::Arc;
use tauri::State;

use crate::error::Result;
use crate::state::AppState;
pub use pollis_core::commands::groups::*;

#[tauri::command]
pub async fn list_user_groups(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<Group>> {
    pollis_core::commands::groups::list_user_groups(user_id, &state).await
}

#[tauri::command]
pub async fn list_user_groups_with_channels(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<GroupWithChannels>> {
    pollis_core::commands::groups::list_user_groups_with_channels(user_id, &state).await
}

#[tauri::command]
pub async fn list_group_channels(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<Channel>> {
    pollis_core::commands::groups::list_group_channels(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn list_muted_channels(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<String>> {
    pollis_core::commands::groups::list_muted_channels(user_id, &state).await
}

#[tauri::command]
pub async fn set_channel_muted(user_id: String, channel_id: String, muted: bool, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::set_channel_muted(user_id, channel_id, muted, &state).await
}

#[tauri::command]
pub async fn list_group_aliases(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<pollis_core::commands::groups::GroupAlias>> {
    pollis_core::commands::groups::list_group_aliases(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn list_my_aliases(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<pollis_core::commands::groups::GroupAlias>> {
    pollis_core::commands::groups::list_my_aliases(user_id, &state).await
}

#[tauri::command]
pub async fn set_group_alias(user_id: String, group_id: Option<String>, display_name: Option<String>, avatar_url: Option<String>, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::set_group_alias(user_id, group_id, display_name, avatar_url, &state).await
}

#[tauri::command]
pub async fn reset_group_alias(group_id: String, user_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::reset_group_alias(group_id, user_id, requester_id, &state).await
}

// #294: group roles.
#[tauri::command]
pub async fn list_group_roles(group_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<GroupRole>> {
    pollis_core::commands::groups::list_group_roles(&state, group_id).await
}

#[tauri::command]
pub async fn create_group_role(group_id: String, name: String, mentionable: bool, member_ids: Vec<String>, state: State<'_, Arc<AppState>>) -> Result<GroupRole> {
    pollis_core::commands::groups::create_group_role(&state, group_id, name, mentionable, member_ids).await
}

#[tauri::command]
pub async fn update_group_role(group_id: String, role_id: String, name: Option<String>, mentionable: Option<bool>, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::update_group_role(&state, group_id, role_id, name, mentionable).await
}

#[tauri::command]
pub async fn delete_group_role(group_id: String, role_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::delete_group_role(&state, group_id, role_id).await
}

#[tauri::command]
pub async fn set_group_role_members(group_id: String, role_id: String, add: Vec<String>, remove: Vec<String>, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::set_group_role_members(&state, group_id, role_id, add, remove).await
}

#[tauri::command]
pub async fn create_group(name: String, description: Option<String>, owner_id: String, create_default_text_channel: Option<bool>, state: State<'_, Arc<AppState>>) -> Result<Group> {
    pollis_core::commands::groups::create_group(name, description, owner_id, create_default_text_channel, &state).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn create_channel(group_id: String, name: String, description: Option<String>, _creator_id: String, category_id: Option<String>, visibility: Option<String>, member_ids: Option<Vec<String>>, role_ids: Option<Vec<String>>, state: State<'_, Arc<AppState>>) -> Result<Channel> {
    pollis_core::commands::groups::create_channel(group_id, name, description, _creator_id, category_id, visibility, member_ids, role_ids, &state).await
}

#[tauri::command]
pub async fn add_secret_channel_members(channel_id: String, user_ids: Vec<String>, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::add_secret_channel_members(channel_id, user_ids, requester_id, &state).await
}

#[tauri::command]
pub async fn leave_secret_channel(channel_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::leave_secret_channel(channel_id, user_id, &state).await
}

#[tauri::command]
pub async fn list_secret_channel_members(channel_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<SecretChannelMembers> {
    pollis_core::commands::groups::list_secret_channel_members(channel_id, requester_id, &state).await
}

#[tauri::command]
pub async fn set_secret_channel_roles(channel_id: String, role_ids: Vec<String>, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::set_secret_channel_roles(channel_id, role_ids, requester_id, &state).await
}

#[tauri::command]
pub async fn create_channel_category(group_id: String, name: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<ChannelCategory> {
    pollis_core::commands::groups::create_channel_category(group_id, name, requester_id, &state).await
}

#[tauri::command]
pub async fn rename_channel_category(group_id: String, category_id: String, name: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::rename_channel_category(group_id, category_id, name, requester_id, &state).await
}

#[tauri::command]
pub async fn delete_channel_category(group_id: String, category_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::delete_channel_category(group_id, category_id, requester_id, &state).await
}

#[tauri::command]
pub async fn move_channel_category(group_id: String, category_id: String, position: u32, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::move_channel_category(group_id, category_id, position, requester_id, &state).await
}

#[tauri::command]
pub async fn move_channel(group_id: String, channel_id: String, category_id: Option<String>, position: u32, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::move_channel(group_id, channel_id, category_id, position, requester_id, &state).await
}

#[tauri::command]
pub async fn send_group_invite(group_id: String, inviter_id: String, invitee_identifier: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::send_group_invite(group_id, inviter_id, invitee_identifier, &state).await
}

#[tauri::command]
pub async fn get_pending_invites(user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<PendingInvite>> {
    pollis_core::commands::groups::get_pending_invites(user_id, &state).await
}

#[tauri::command]
pub async fn accept_group_invite(invite_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::accept_group_invite(invite_id, user_id, &state).await
}

#[tauri::command]
pub async fn decline_group_invite(invite_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::decline_group_invite(invite_id, user_id, &state).await
}

#[tauri::command]
pub async fn list_group_invites(group_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<pollis_core::commands::groups::GroupInvite>> {
    pollis_core::commands::groups::list_group_invites(group_id, user_id, &state).await
}

#[tauri::command]
pub async fn revoke_group_invite(invite_id: String, group_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::revoke_group_invite(invite_id, group_id, user_id, &state).await
}

#[tauri::command]
pub async fn request_group_access(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::request_group_access(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn get_group_join_requests(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<JoinRequest>> {
    pollis_core::commands::groups::get_group_join_requests(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn get_my_join_request(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<Option<JoinRequest>> {
    pollis_core::commands::groups::get_my_join_request(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn approve_join_request(request_id: String, approver_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::approve_join_request(request_id, approver_id, &state).await
}

#[tauri::command]
pub async fn reject_join_request(request_id: String, approver_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::reject_join_request(request_id, approver_id, &state).await
}

#[tauri::command]
pub async fn update_group(group_id: String, requester_id: String, name: Option<String>, description: Option<String>, icon_url: Option<String>, state: State<'_, Arc<AppState>>) -> Result<Group> {
    pollis_core::commands::groups::update_group(group_id, requester_id, name, description, icon_url, &state).await
}

#[tauri::command]
pub async fn delete_group(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::delete_group(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn get_group_members(group_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<GroupMember>> {
    pollis_core::commands::groups::get_group_members(group_id, requester_id, &state).await
}

#[tauri::command]
pub async fn remove_member_from_group(group_id: String, user_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::remove_member_from_group(group_id, user_id, requester_id, &state).await
}

#[tauri::command]
pub async fn leave_group(group_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::leave_group(group_id, user_id, &state).await
}

#[tauri::command]
pub async fn update_channel(channel_id: String, requester_id: String, name: Option<String>, description: Option<String>, state: State<'_, Arc<AppState>>) -> Result<Channel> {
    pollis_core::commands::groups::update_channel(channel_id, requester_id, name, description, &state).await
}

#[tauri::command]
pub async fn delete_channel(channel_id: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::delete_channel(channel_id, requester_id, &state).await
}

#[tauri::command]
pub async fn set_member_role(group_id: String, user_id: String, role: String, requester_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::set_member_role(group_id, user_id, role, requester_id, &state).await
}

#[tauri::command]
pub async fn search_group_by_slug(slug: String, state: State<'_, Arc<AppState>>) -> Result<GroupPreview> {
    pollis_core::commands::groups::search_group_by_slug(slug, &state).await
}

#[tauri::command]
pub async fn create_group_invite_link(group_id: String, creator_id: String, expires_in_hours: Option<i64>, max_uses: Option<i64>, state: State<'_, Arc<AppState>>) -> Result<CreatedInviteLink> {
    pollis_core::commands::groups::create_group_invite_link(group_id, creator_id, expires_in_hours, max_uses, &state).await
}

#[tauri::command]
pub async fn list_group_invite_links(group_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<Vec<InviteLinkSummary>> {
    pollis_core::commands::groups::list_group_invite_links(group_id, user_id, &state).await
}

#[tauri::command]
pub async fn revoke_group_invite_link(link_id: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<()> {
    pollis_core::commands::groups::revoke_group_invite_link(link_id, user_id, &state).await
}

#[tauri::command]
pub async fn preview_group_invite_link(token: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<InvitePreview> {
    pollis_core::commands::groups::preview_group_invite_link(token, user_id, &state).await
}

#[tauri::command]
pub async fn redeem_group_invite_link(token: String, user_id: String, state: State<'_, Arc<AppState>>) -> Result<RedeemedInvite> {
    pollis_core::commands::groups::redeem_group_invite_link(token, user_id, &state).await
}
