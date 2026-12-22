//! Groups, channels, membership, invites, invite links and join requests.
//!
//! Wire types only; see `pollis-delivery` for handling.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct CreateGroupBody {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The creator; bound to the authenticated user when signed.
    #[serde(default)]
    pub owner_id: Option<String>,
    /// When present, also create a default `#General` text channel with this id.
    #[serde(default)]
    pub default_text_channel_id: Option<String>,
    /// When present, also create a second default channel, `Voice Chat`, with
    /// this id. Only clients from before #2557 send it: there is one channel
    /// kind now, and any channel can host a call.
    #[serde(default)]
    pub default_voice_channel_id: Option<String>,
    pub created_at: String,
}

#[derive(Serialize, Deserialize)]
pub struct UpdateGroupBody {
    pub group_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct DeleteGroupBody {
    pub group_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct LeaveGroupBody {
    pub group_id: String,
    /// The leaver; bound to the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct CreateChannelBody {
    pub id: String,
    pub group_id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Stored in the `channel_type` column and never read by a current client:
    /// there is one channel kind (#2557). Current clients send `"text"`; only
    /// older ones may send `"voice"`.
    pub channel_type: String,
    /// The creator; bound to the authenticated user when signed.
    #[serde(default)]
    pub creator_id: Option<String>,
    /// The category to create it in, at the bottom (#2031); `None` puts it at
    /// the bottom of the uncategorised block. Placing it in a category is an
    /// arrangement, so it needs an admin; an older client never sends it.
    #[serde(default)]
    pub category_id: Option<String>,
    /// `"public"` (absent: every group member sees it) or `"secret"` (#2555): only
    /// its members see it. Fixed at creation.
    #[serde(default)]
    pub visibility: Option<String>,
    /// A secret channel's first members besides the creator, each a member of
    /// the group. Must be empty for a public channel.
    #[serde(default)]
    pub member_ids: Vec<String>,
    /// A secret channel made by a Discord move for a channel private on Discord
    /// (#2555): the only kind a claim may add its holder to. Admins only, while
    /// the group's move is in review.
    #[serde(default)]
    pub discord_move: bool,
    /// The roles a secret channel is given to from the start (#2581): `admin` or roles of the
    /// group. Everyone holding one joins, now and whenever they are given it. Admins only; must
    /// be empty for a public channel. An older client never sends it.
    #[serde(default)]
    pub role_ids: Vec<String>,
}

/// `POST /v1/channels/secret/add` — add group members to a secret channel (#2555).
/// Any current member of the channel may add any other member of its group.
#[derive(Serialize, Deserialize)]
pub struct AddSecretChannelMembersBody {
    pub channel_id: String,
    pub user_ids: Vec<String>,
    /// The adder; bound to the authenticated user when signed.
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// The code of a refused secret-channel create or add (#2555, 409): some of the people named
/// have no device whose build can show a secret channel. The body lists them as `user_ids`.
pub const SECRET_CHANNEL_NEEDS_UPDATE: &str = "needs_update";

/// `POST /v1/channels/secret/roles` — the roles a secret channel is given to (#2581), as a whole
/// new set: `admin` (the built-in Admin role) or roles of its group. Everyone holding one is in
/// the channel; someone who loses every one of them leaves it, unless they were added directly.
/// An admin of the group who is in the channel.
#[derive(Serialize, Deserialize)]
pub struct SetSecretChannelRolesBody {
    pub channel_id: String,
    pub role_ids: Vec<String>,
    /// The admin; bound to the authenticated user when signed.
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// The code of a refused secret-channel leave (#2581, 409): the leaver is in the channel through
/// one of its roles, so only losing the role takes them out (Discord's model).
pub const SECRET_CHANNEL_THROUGH_ROLE: &str = "through_role";

/// `POST /v1/channels/secret/leave` — leave a secret channel (#2555). The last
/// member out deletes it, history and all.
#[derive(Serialize, Deserialize)]
pub struct LeaveSecretChannelBody {
    pub channel_id: String,
    /// The leaver; bound to the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct UpdateChannelBody {
    pub channel_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct DeleteChannelBody {
    pub channel_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/channels/move` — place a channel in a block of its group (#2031).
///
/// `category_id: None` is the uncategorised block. `position` is the channel's
/// index in the target block once it is there (0 = top); past the end means the
/// bottom. Admin-only; the DS renumbers every block it touches in one
/// transaction.
#[derive(Serialize, Deserialize)]
pub struct MoveChannelBody {
    pub channel_id: String,
    pub group_id: String,
    #[serde(default)]
    pub category_id: Option<String>,
    pub position: u32,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/channel-categories/create` — a new category at the bottom of the
/// group's categories (#2031). The client mints the id. Admin-only.
#[derive(Serialize, Deserialize)]
pub struct CreateChannelCategoryBody {
    pub id: String,
    pub group_id: String,
    pub name: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/channel-categories/rename` (#2031). Admin-only.
#[derive(Serialize, Deserialize)]
pub struct RenameChannelCategoryBody {
    pub category_id: String,
    pub group_id: String,
    pub name: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/channel-categories/delete` (#2031). Its channels move to the end
/// of the uncategorised block, in their order; none is deleted. Admin-only.
#[derive(Serialize, Deserialize)]
pub struct DeleteChannelCategoryBody {
    pub category_id: String,
    pub group_id: String,
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// `POST /v1/channel-categories/move` — put a category at `position` among its
/// group's categories (#2031); past the end means the bottom. Admin-only.
#[derive(Serialize, Deserialize)]
pub struct MoveChannelCategoryBody {
    pub category_id: String,
    pub group_id: String,
    pub position: u32,
    #[serde(default)]
    pub requester_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct RemoveMemberBody {
    pub group_id: String,
    /// The member being removed.
    pub user_id: String,
    /// The actor; bound to the authenticated user when signed.
    #[serde(default)]
    pub requester_id: Option<String>,
}

/// #2580: the 400 a [`SetMemberRoleBody`] gets for demoting the group's only admin (a group always
/// has one; the schema's `group_member_keeps_an_admin` trigger holds it).
pub const LAST_ADMIN: &str = "last_admin";

#[derive(Serialize, Deserialize)]
pub struct SetMemberRoleBody {
    pub group_id: String,
    /// The member whose role is being changed.
    pub user_id: String,
    pub role: String,
    /// The actor; bound to the authenticated user when signed.
    #[serde(default)]
    pub requester_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct CreateInviteBody {
    pub id: String,
    pub group_id: String,
    /// The inviter; bound to the authenticated user when signed.
    #[serde(default)]
    pub inviter_id: Option<String>,
    /// Who to invite, as the USER TYPED IT — a username or an email (#987).
    pub invitee_identifier: String,
}

/// `POST /v1/invites/create` — the outcome of inviting someone (#987).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InviteCreated {
    Ok {
        /// The resolved invitee, for the caller's follow-up inbox nudge.
        invitee_id: String,
        /// The inviter's username and the group's name, for the invitee's
        /// status-bar alert (#396) — public directory metadata the DS has
        /// already read to authorize the invite.
        #[serde(default)]
        inviter_username: Option<String>,
        #[serde(default)]
        group_name: Option<String>,
    },
    /// No user matches the identifier.
    NoSuchUser,
    /// The inviter named themselves.
    SelfInvite,
    /// A block exists in either direction. One generic outcome for both
    /// directions, so neither side can infer who blocked whom.
    Blocked,
    /// The invitee is already in the group.
    AlreadyMember,
    /// A pending invite for this pair already exists.
    AlreadyInvited,
}

#[derive(Serialize, Deserialize)]
pub struct AcceptInviteBody {
    pub invite_id: String,
    /// The invitee; bound to the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct DeclineInviteBody {
    pub invite_id: String,
    /// The invitee; bound to the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
}

/// Withdraw a pending invite (#1506). Allowed to the member who sent it and to
/// any admin of the invite's group, both re-derived server-side from the invite
/// row — never from the request.
#[derive(Serialize, Deserialize)]
pub struct RevokeInviteBody {
    pub invite_id: String,
    /// The revoker; bound to the authenticated user when signed.
    #[serde(default)]
    pub actor_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct CreateJoinRequestBody {
    pub id: String,
    pub group_id: String,
    /// The requester; bound to the authenticated user when signed.
    #[serde(default)]
    pub requester_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ApproveJoinRequestBody {
    pub request_id: String,
    /// The approver; bound to the authenticated user when signed.
    #[serde(default)]
    pub approver_id: Option<String>,
    pub reviewed_at: String,
}

#[derive(Serialize, Deserialize)]
pub struct RejectJoinRequestBody {
    pub request_id: String,
    /// The approver; bound to the authenticated user when signed.
    #[serde(default)]
    pub approver_id: Option<String>,
    pub reviewed_at: String,
}

#[derive(Serialize, Deserialize)]
pub struct CreateInviteLinkBody {
    pub id: String,
    pub group_id: String,
    /// The creator; bound to the authenticated user when signed.
    #[serde(default)]
    pub created_by: Option<String>,
    /// Public lookup handle. Generated client-side.
    pub selector: String,
    /// `sha256(secret)`, hex. The DS never receives the secret at create time —
    /// the client mints the token and hashes it locally.
    pub secret_hash: String,
    /// RFC3339. `None` = never expires.
    #[serde(default)]
    pub expires_at: Option<String>,
    /// `None` = unlimited.
    #[serde(default)]
    pub max_uses: Option<i64>,
    /// A Discord-gated link (#1180): it admits only someone whose Discord claim proves they
    /// are a member of the group's moving server. Needs a move with a bound server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discord_gated: bool,
}

#[derive(Serialize, Deserialize)]
pub struct RevokeInviteLinkBody {
    pub link_id: String,
    /// The revoker; bound to the authenticated user when signed.
    #[serde(default)]
    pub actor_id: Option<String>,
    pub revoked_at: String,
}

#[derive(Serialize, Deserialize)]
pub struct RedeemInviteLinkBody {
    /// The full `<selector>.<secret>` token as presented by the user.
    pub token: String,
    /// The redeemer; bound to the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Client-generated id for the audit row.
    pub attempt_id: String,
    /// **IGNORED by the server, and kept only for wire compatibility.**
    ///
    /// Expiry and rate limits use the server clock; shipped clients still send it.
    pub now: String,
    /// The Discord claim a Discord-gated link needs (#1180).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discord_proof: Option<crate::discord_claim::DiscordProof>,
}

/// `POST /v1/invite-links/redeem` — the group the token admitted the caller to.
///
/// Every failure is one indistinguishable status (#847), so this is the success case only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum RedeemInviteLinkResponse {
    Ok {
        group_id: String,
        /// The group's display name, for the caller's confirmation UI (#987).
        ///
        /// `None` only if the row vanished between the join and this read.
        #[serde(default)]
        group_name: Option<String>,
        /// The Discord claim that admitted them proved they manage the server, so they
        /// joined as an admin (#1180).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        admin: bool,
    },
}

/// `POST /v1/invite-links/preview` (#1972): the name of the group a live token
/// would admit the caller to, so the landing can ask "Join <name>?" before the
/// press. Joins nothing and burns no use; fails exactly like a redeem, and a
/// failure counts against the same per-user budget.
#[derive(Serialize, Deserialize)]
pub struct PreviewInviteLinkBody {
    /// The full `<selector>.<secret>` token as presented by the user.
    pub token: String,
    /// The caller; bound to the authenticated user when signed.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Client-generated id, used for the audit row if the preview fails.
    pub attempt_id: String,
}

/// `POST /v1/invite-links/preview` — the success case only, like redeem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum PreviewInviteLinkResponse {
    Ok {
        /// `None` only if the group row is gone.
        #[serde(default)]
        group_name: Option<String>,
        /// Set for a Discord-gated link (#1180): redeeming it needs a Discord claim.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        discord: Option<crate::ingest::DiscordInviteWire>,
    },
}

/// `POST /v1/groups/update` — the row as it now stands (#987).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum UpdatedGroup {
    Ok {
        id: String,
        name: String,
        #[serde(default)]
        description: Option<String>,
        owner_id: String,
        created_at: String,
    },
}

/// `POST /v1/channels/update` — the row as it now stands (#987). Same reasoning
/// as [`UpdatedGroup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum UpdatedChannel {
    Ok {
        id: String,
        group_id: String,
        name: String,
        #[serde(default)]
        description: Option<String>,
        channel_type: String,
        /// The slug the rename produced (#2523). `None` from a DS that
        /// predates slugs.
        #[serde(default)]
        slug: Option<String>,
    },
}

/// `POST /v1/channels/create` — the slug the DS assigned (#2523), which only
/// it can choose: a name that collides in the group gets a `-2`, `-3`, …
/// suffix. A DS that predates slugs answers a bare `{"status":"ok"}`, read as
/// `None`; a client that predates this reads only the status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum CreatedChannel {
    Ok {
        #[serde(default)]
        slug: Option<String>,
    },
}

/// `POST /v1/invites/accept` — which group the invite admitted the caller to
/// (#987).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum AcceptedInvite {
    Ok { group_id: String },
}

/// `POST /v1/join-requests/{approve,reject}` — who the reviewed request was
/// for (#987).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum ReviewedJoinRequest {
    Ok {
        group_id: String,
        /// The user the request was from. Absent on the reject path, which has
        /// no follow-up that needs it.
        #[serde(default)]
        requester_id: Option<String>,
    },
}

/// `POST /v1/join-requests/create` — the outcome of asking to join (#987).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum JoinRequestCreated {
    /// Created, or an earlier rejected/approved row reset to pending.
    Ok,
    /// No such group.
    NoSuchGroup,
    /// The requester is already a member — there is nothing to request.
    AlreadyMember,
    /// A pending request already exists. Distinct from `Ok` because re-asking
    /// is not an error the user should see as success, and distinct from
    /// `AlreadyMember` because it is a different thing to tell them.
    AlreadyPending,
}
