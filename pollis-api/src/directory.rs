//! The directory and conversation READ surface (#987).
//!
//! Sidebar, conversation and envelope reads, asked of the DS (no client database token).
//!
//! # Why these shapes
//!
//! **They collapse dependent chains:** [`CatchUpBody`] answers four dependent questions in one request.
//!
//! **They are authorization-shaped:** scoped by the same predicates as the writes; [`UserWire`] has no `phone`, [`GroupPreview`] no `owner_id`.
//!
//! **They do not read `user_groups` / `user_dms`** (stale since #540); membership comes from `group_member` / `dm_channel_member`.

use serde::{Deserialize, Serialize};

/// Resolve a conversation to its MLS group, enumerate everything that group
/// backs, and (optionally) hand back the envelopes this device has not fetched.
///
/// `want_envelopes` is opt-in because the envelope scan is the expensive half.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatchUpBody {
    /// A group, channel or DM id (one namespace, #880); the server decides which.
    pub conversation_id: String,
    /// Fetch envelopes past each bound conversation's own watermark for this
    /// device.
    #[serde(default)]
    pub want_envelopes: bool,
    /// Include the DM row and its members. Ignored for groups.
    ///
    /// One flag for TOFU re-pinning and the DM screen's roster.
    #[serde(default)]
    pub want_dm: bool,
    /// Include the conversation's DESIRED MLS ROSTER: the user ids that should
    /// have a leaf in its tree.
    ///
    /// Members plus pending invitees (so they get a Welcome at invite time); the ONE definition `reconcile` and `migrate` share.
    #[serde(default)]
    pub want_roster: bool,
    /// Include [`CatchUpResponse::membership_version`] (#1874). Ignored by a DS
    /// that predates it.
    #[serde(default)]
    pub want_membership_version: bool,
    /// Also say whether anything is pending for THIS device (#2160): its undelivered Welcomes,
    /// across all conversations, and its KeyPackage pool in this suite. Answered only with
    /// `want_envelopes`, on [`CatchUpResponse::pending`]. Ignored by a DS that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_in_suite: Option<i64>,
    /// For a DM, also say whether the caller and another member block each other (#2160), on
    /// [`CatchUpResponse::blocked`]. Ignored for groups and by a DS that predates it.
    #[serde(default)]
    pub want_blocked: bool,
    /// This device's delivery cursors still owed to the DS (#2160), applied before the
    /// envelopes are read, each exactly as `/v1/watermarks/advance` applies one (the same
    /// membership check and `MAX` upsert). At most [`MAX_ADVANCES`]. A DS that predates the
    /// field ignores it and answers [`CatchUpResponse::advanced`] with `None`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advance: Vec<WatermarkAdvance>,
    /// No-auth (dev/test) path only; ignored when the DS enforces auth, though
    /// still signature-bound.
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
}

/// Most cursors one request may carry in [`CatchUpBody::advance`].
pub const MAX_ADVANCES: usize = 64;

/// One owed delivery cursor (#2160): what a `/v1/watermarks/advance` body says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatermarkAdvance {
    pub conversation_id: String,
    /// The device whose cursor this is, as on the watermark body. With auth on, the DS refuses
    /// one that is not the signing device, exactly as the watermark endpoint does, so a cursor
    /// owed by one device can never move another's.
    pub device_id: String,
    /// The cursor (#1087).
    pub last_seq: i64,
    /// The legacy column only, as on the watermark body.
    pub last_fetched_at: String,
}

/// What is pending for the requesting device (#2160), read with the log head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePending {
    /// An undelivered Welcome addresses this device, in any conversation: exactly whether
    /// `/v1/welcomes/fetch` would return one, read in the same log-DB statement as `head`.
    pub welcome_pending: bool,
    /// As [`crate::reads::FetchWelcomesResponse::unclaimed_key_packages`]; `None` when the
    /// count failed.
    #[serde(default)]
    pub unclaimed_key_packages: Option<i64>,
    /// As [`crate::reads::FetchWelcomesResponse::has_last_resort_key_package`].
    #[serde(default)]
    pub has_last_resort_key_package: Option<bool>,
}

/// The `(generation, epoch)` of the GroupInfo the log holds for a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfoHead {
    pub generation: i64,
    pub epoch: i64,
}

/// What kind of thing the requested id turned out to name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationKind {
    /// A DM channel. Its MLS group is keyed by the DM id itself.
    Dm,
    /// A channel inside a group. Every PUBLIC channel of a group shares ONE MLS
    /// group, keyed by the group id; a SECRET channel (#2555) is its own MLS
    /// group, keyed by the channel id (`mls_group_id` then equals the id asked).
    Channel,
    /// A group id given directly (the sweep and the MLS paths address groups
    /// this way).
    Group,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatchUpResponse {
    /// `false` → not a member; every other field is empty (an ordinary short-circuit, not a 403).
    pub authorized: bool,
    /// The MLS group backing the conversation: the group id for a channel, the
    /// DM id for a DM.
    pub mls_group_id: String,
    pub kind: ConversationKind,
    /// Every conversation the MLS group backs; all must be decrypted per epoch before it advances.
    pub conversation_ids: Vec<String>,
    /// Ordered `(conversation_id, sent_at, id)`, each past that conversation's own watermark for this device.
    #[serde(default)]
    pub envelopes: Vec<EnvelopeWire>,
    /// The DM and its members. `None` unless `want_dm` and `kind == Dm`.
    #[serde(default)]
    pub dm: Option<DmChannelWire>,
    /// The desired MLS roster. Empty unless `want_roster`.
    #[serde(default)]
    pub roster: Vec<String>,
    /// The commit log's head, read BEFORE `envelopes` was (#1041). `None` unless
    /// `want_envelopes` (or from a DS that predates the field).
    ///
    /// The receiver's half of the epoch gate: replaying only commits before this head never skips unfetched envelopes.
    #[serde(default)]
    pub head: Option<LogHead>,
    /// A counter the DS bumps whenever an account or device leaves this MLS
    /// group's roster (#1874). `None` unless `want_membership_version` (or from
    /// a DS that predates the field). A sender that sees it change re-checks its
    /// tree before sealing.
    #[serde(default)]
    pub membership_version: Option<i64>,
    /// What is pending for this device (#2160). `None` unless `pending_in_suite` and
    /// `want_envelopes` (or from a DS that predates the field): the client then drains.
    #[serde(default)]
    pub pending: Option<DevicePending>,
    /// The published GroupInfo's position, read in the same statement as `head` (#2160).
    /// `None` when there is none, when `pending_in_suite` was not asked, or from an older DS.
    #[serde(default)]
    pub group_info_head: Option<GroupInfoHead>,
    /// For a DM with `want_blocked`: whether the caller and another member block each other,
    /// in either direction (#2160). `None` otherwise, and from an older DS.
    #[serde(default)]
    pub blocked: Option<bool>,
    /// How many of [`CatchUpBody::advance`] the DS processed, from the front (#2160): each one
    /// applied, or refused exactly as the watermark endpoint refuses it. `Some` from every DS
    /// that knows the field, even for an empty list; `None` from an older DS.
    #[serde(default)]
    pub advanced: Option<u32>,
    /// For a group with imported records (#1180): where they stand, so a member's device
    /// fetches what it has not read. `None` for a group with none, and from an older DS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingest: Option<crate::ingest::IngestHead>,
    /// The group a channel belongs to (#2555), when the id named a channel: a secret channel's
    /// `mls_group_id` is the channel itself, not its group, whose imported records (`ingest`)
    /// it shares. `None` for a DM, a group id, and from an older DS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
}

/// A position in the commit log: the next epoch a commit in `generation` would
/// be accepted from (`MAX(epoch) + 1`, or `0` for an empty lineage).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogHead {
    pub generation: i64,
    pub epoch: i64,
}

/// One `message_envelope` row as it crosses the wire.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvelopeWire {
    pub conversation_id: String,
    pub id: String,
    pub sender_id: String,
    pub ciphertext: String,
    #[serde(default)]
    pub reply_to_id: Option<String>,
    #[serde(default)]
    pub target_message_id: Option<String>,
    /// DISPLAY metadata only since #1087; `seq` is the order, cursor and retention key.
    pub sent_at: String,
    /// The envelope's `type` column — `message`, `edit`, `delete`, …. Named
    /// `kind` here because `type` is a Rust keyword.
    pub kind: String,
    /// The DS-assigned delivery position (#1087), the cursor: next fetch is `seq > last_seq`.
    #[serde(default)]
    pub seq: Option<i64>,
    /// The DS's acceptance order across the group's conversations; decrypting per conversation loses messages.
    #[serde(default)]
    pub arrival: Option<i64>,
}

/// Which conversation an envelope belongs to.
///
/// Used by the delete path when this device holds no local copy of the target.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageLookupBody {
    pub message_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
    /// Also return the reactions on these messages, in `conversation_id`.
    ///
    /// Batched here because it is the same authorization question.
    #[serde(default)]
    pub reactions_for: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageLookupResponse {
    /// `None` when the envelope does not exist OR the caller is not a member of
    /// its conversation.
    ///
    /// Not a 403 for non-members: that would be an existence oracle for message ids.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// One entry per message in `reactions_for` that HAS reactions and is visible to the caller.
    #[serde(default)]
    pub reactions: Vec<MessageReactions>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageReactions {
    pub message_id: String,
    pub reactions: Vec<ReactionWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionWire {
    pub emoji: String,
    pub user_ids: Vec<String>,
}

/// Everything the sidebar needs at launch, actor-scoped, in one request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryBootstrapBody {
    #[serde(default)]
    pub user_id: Option<String>,
    /// List the secret channels the caller is in (#2555). An older client
    /// never asks, so it never meets one: it would treat one as public.
    #[serde(default)]
    pub secret_channels: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryBootstrapResponse {
    pub groups: Vec<GroupWithChannelsWire>,
    /// Accepted DMs, minus any whose other members the caller has blocked.
    pub dms: Vec<DmChannelWire>,
    /// Un-accepted DMs, same block filter.
    pub dm_requests: Vec<DmChannelWire>,
    pub pending_invites: Vec<PendingInviteWire>,
    pub blocks: Vec<BlockedUserWire>,
    /// The caller's stored preferences JSON, or `None` when they have never
    /// saved any.
    #[serde(default)]
    pub preferences: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupWire {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub owner_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelWire {
    pub id: String,
    pub group_id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The stored `channel_type`, still sent for clients from before #2557,
    /// which tell text and voice channels apart. Current clients ignore it:
    /// every channel holds text and can host a call.
    pub channel_type: String,
    /// Its slug, unique within the group (#2523; `crate::channel_slug`).
    /// `None` from a DS that predates slugs, or for a row not yet backfilled.
    #[serde(default)]
    pub slug: Option<String>,
    /// The category it sits in (#2031), `None` for the uncategorised block. A
    /// DS that predates categories omits it.
    #[serde(default)]
    pub category_id: Option<String>,
    /// [`CHANNEL_PUBLIC`] or [`CHANNEL_SECRET`] (#2555). A DS that predates
    /// secret channels omits it: every channel it lists is public.
    #[serde(default = "public_visibility")]
    pub visibility: String,
}

/// [`ChannelWire::visibility`] when absent.
pub fn public_visibility() -> String {
    CHANNEL_PUBLIC.to_string()
}

/// [`ChannelWire::visibility`] of a channel every group member sees.
pub const CHANNEL_PUBLIC: &str = "public";
/// [`ChannelWire::visibility`] of a channel only its own members see (#2555).
pub const CHANNEL_SECRET: &str = "secret";

/// A secret channel the caller is NOT in, as a group admin learns of it under
/// the channel's `admin_visibility` (#2555): under `count` only its id, so it
/// counts and can be deleted; under `details` its name and member count too.
/// Under `none` it is not listed at all. Never a member list, never content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenSecretChannelWire {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub member_count: Option<u32>,
}

/// One member of a secret channel (#2555).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretChannelMemberWire {
    pub user_id: String,
    pub added_by: String,
    pub added_at: String,
    /// Added directly (#2581): by a member, at creation, or by a Discord claim. `false` when they
    /// are in it only through its roles. Absent from a DS before roles: direct.
    #[serde(default = "direct_default")]
    pub direct: bool,
    /// The channel's roles they hold, which keep them in it (#2581).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_ids: Vec<String>,
}

fn direct_default() -> bool {
    true
}

/// `POST /v1/read/secret-channel-members` — a secret channel's members, for
/// its members only (#2555).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretChannelMembersBody {
    pub channel_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretChannelMembersResponse {
    /// `false` when the caller is not a member, or there is no such secret
    /// channel; `members` is then empty. The two are not told apart.
    pub authorized: bool,
    pub members: Vec<SecretChannelMemberWire>,
    /// The roles the channel is given to (#2581): `admin` or ids of the group's roles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_ids: Vec<String>,
}

/// A group's channel category (#2031). Lists carry them in display order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelCategoryWire {
    pub id: String,
    pub group_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupWithChannelsWire {
    #[serde(flatten)]
    pub group: GroupWire,
    /// In display order (#2031): uncategorised first, then category by category.
    pub channels: Vec<ChannelWire>,
    /// The CALLER's role in this group (`admin` / `member`).
    pub role: String,
    /// In display order (#2031). Absent from a DS that predates categories.
    #[serde(default)]
    pub categories: Vec<ChannelCategoryWire>,
    /// Admins only, when asked for secret channels (#2555): the group's secret
    /// channels the caller is not in, as each one's `admin_visibility` allows.
    #[serde(default)]
    pub hidden_secret_channels: Vec<HiddenSecretChannelWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmChannelWire {
    pub id: String,
    pub created_by: String,
    pub created_at: String,
    pub members: Vec<DmMemberWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DmMemberWire {
    pub user_id: String,
    #[serde(default)]
    pub username: Option<String>,
    /// #2085: the display name, carried with the row so it never loads separately.
    #[serde(default)]
    pub preferred_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub added_by: Option<String>,
    #[serde(default)]
    pub added_at: Option<String>,
    #[serde(default)]
    pub accepted_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingInviteWire {
    pub id: String,
    pub group_id: String,
    pub group_name: String,
    pub inviter_id: String,
    #[serde(default)]
    pub inviter_username: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockedUserWire {
    pub user_id: String,
    #[serde(default)]
    pub username: Option<String>,
    pub blocked_at: String,
}

/// One group's detail page, gated per section: members and channels need
/// membership, invite links and join requests need admin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryGroupBody {
    /// A group or CHANNEL id, resolved server-side so a moderation preflight is one request.
    pub group_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
    /// Answer only `exists` / `authorized` / `role` and skip every list.
    #[serde(default)]
    pub role_only: bool,
    /// Include the group's custom emoji set (members-only).
    #[serde(default)]
    pub want_emoji: bool,
    /// Include pending invites (#1506); opt-in, and an older DS answers none.
    #[serde(default)]
    pub want_invites: bool,
    /// List the secret channels the caller is in, and (admins) the ones it is
    /// not, as [`DirectoryBootstrapBody::secret_channels`] (#2555).
    #[serde(default)]
    pub secret_channels: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryGroupResponse {
    /// The GROUP id the request resolved to.
    ///
    /// Echoed always, so a caller that passed a CHANNEL id learns the group without resolving twice.
    pub group_id: String,
    /// The id resolved to a real GROUP.
    ///
    /// Separate from `authorized`: "no such group" and "already a member" are different refusals.
    pub exists: bool,
    /// `false` → not a member; everything below is empty.
    pub authorized: bool,
    /// The caller's role, `None` when not a member.
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub group: Option<GroupWire>,
    /// In display order (#2031): uncategorised first, then category by category.
    pub channels: Vec<ChannelWire>,
    /// In display order (#2031); empty when not a member.
    #[serde(default)]
    pub categories: Vec<ChannelCategoryWire>,
    pub members: Vec<GroupMemberWire>,
    /// Admin-only; empty for a plain member.
    pub invite_links: Vec<InviteLinkWire>,
    /// Admin-only; empty for a plain member.
    pub join_requests: Vec<JoinRequestWire>,
    #[serde(default)]
    pub emoji: Vec<CustomEmojiWire>,
    /// Pending invites when asked (#1506); visible to every member, as invitees are in the roster.
    #[serde(default)]
    pub invites: Vec<GroupInviteWire>,
    /// As [`GroupWithChannelsWire::hidden_secret_channels`] (#2555).
    #[serde(default)]
    pub hidden_secret_channels: Vec<HiddenSecretChannelWire>,
}

/// A pending invite as the group's member page lists it (#1506): who was
/// invited, by whom, and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupInviteWire {
    pub id: String,
    pub invitee_id: String,
    #[serde(default)]
    pub invitee_username: Option<String>,
    /// #2085: the invitee's display name, with the row.
    #[serde(default)]
    pub invitee_preferred_name: Option<String>,
    pub inviter_id: String,
    #[serde(default)]
    pub inviter_username: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupMemberWire {
    pub user_id: String,
    #[serde(default)]
    pub username: Option<String>,
    /// #2085: the display name, carried with the row so it never loads separately.
    #[serde(default)]
    pub preferred_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub role: String,
    pub joined_at: String,
    /// #1182: the account is a bot (`users.kind = 'bot'`); the client shows a
    /// Bot badge. Absent from a DS that predates bots, so it defaults to false.
    #[serde(default)]
    pub is_bot: bool,
}

/// An invite link, minus its token.
///
/// Neither the secret (never stored) nor the selector is returned.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InviteLinkWire {
    pub id: String,
    pub created_at: String,
    #[serde(default)]
    pub creator_username: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub max_uses: Option<i64>,
    pub uses: i64,
    #[serde(default)]
    pub revoked_at: Option<String>,
    /// Same `datetime()` normalisation as redeem, so the badge matches redemption.
    pub is_live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequestWire {
    pub id: String,
    pub group_id: String,
    pub requester_id: String,
    #[serde(default)]
    pub requester_username: Option<String>,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomEmojiWire {
    pub group_id: String,
    pub group_name: String,
    pub shortcode: String,
    pub content_hash: String,
    pub content_type: String,
    pub animated: bool,
    pub size_bytes: i64,
    pub created_by: String,
}

/// The Cmd+K fan-out: member lists for several groups at once.
///
/// Each group is authorized independently, so one group the caller left does not fail the batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryMembersBody {
    pub group_ids: Vec<String>,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryMembersResponse {
    pub groups: Vec<GroupMembersWire>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupMembersWire {
    pub group_id: String,
    /// `false` → not a member of THIS group; `members` is empty.
    pub authorized: bool,
    pub members: Vec<GroupMemberWire>,
}

/// Profile hydration and username/email lookup.
///
/// One endpoint for both; the caller supplies ids, an identifier, or both.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryUsersBody {
    /// Hydrate these ids.
    #[serde(default)]
    pub user_ids: Vec<String>,
    /// Resolve one username-or-email to a user (exact match).
    #[serde(default)]
    pub identifier: Option<String>,
    /// Which of these users are in a block relationship with the CALLER, in
    /// EITHER direction.
    ///
    /// Direction-blind, so neither party can infer who blocked whom.
    #[serde(default)]
    pub block_check: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryUsersResponse {
    /// Everyone found, from ids and identifier together, deduplicated. A
    /// requested id that does not resolve is simply absent.
    pub users: Vec<UserWire>,
    /// The subset of `block_check` that is blocked in either direction.
    #[serde(default)]
    pub blocked: Vec<String>,
}

/// A user's public directory projection.
///
/// **No `phone`:** nothing renders it, and it is the most re-identifying field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserWire {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub preferred_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    /// #1182: the account is a bot (`users.kind = 'bot'`); the client shows a
    /// Bot badge. Absent from a DS that predates bots, so it defaults to false.
    #[serde(default)]
    pub is_bot: bool,
}

/// Slug discovery — the join flow's first step.
///
/// Deliberately NOT membership-gated (#917); the protection is the narrow projection plus a rate limit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupBySlugBody {
    pub slug: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupBySlugResponse {
    #[serde(default)]
    pub group: Option<GroupPreview>,
}

/// Exactly what a join prompt needs to name a group, and nothing else — no
/// `owner_id` (a named user), no `created_at`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPreview {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}


/// A group's URL slug, derived from its display name.
///
/// Shared (#987) so client and DS derive identical slugs; it cannot be expressed in SQL.
///
/// Lowercase, keep ASCII alnum/whitespace/`-`, whitespace → `-`, collapse and trim `-`; non-ASCII is DROPPED.
pub fn derive_slug(name: &str) -> String {
    let lower = name.to_lowercase();
    let cleaned: String = lower
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || c.is_ascii_whitespace() || *c == '-')
        .collect();
    let with_hyphens = cleaned.split_ascii_whitespace().collect::<Vec<_>>().join("-");
    let mut result = String::new();
    let mut prev_hyphen = false;
    for c in with_hyphens.chars() {
        if c == '-' {
            if !prev_hyphen {
                result.push('-');
            }
            prev_hyphen = true;
        } else {
            result.push(c);
            prev_hyphen = false;
        }
    }
    result.trim_matches('-').to_string()
}

/// The name a group moved from Discord takes (#2545): the server's name, made a valid group
/// name, with the channel-slug collision rule (` 2`, ` 3`, … so the slug gains `-2`, `-3`)
/// when another group's name already derives to its slug.
///
/// `taken(slug)` answers whether another group's name derives to `slug` (join-by-slug finds
/// the first such group, so a twin would be unreachable). `None`: nothing usable is left of
/// the name, and the group keeps the one it has.
pub fn unique_group_name(server_name: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    let max = crate::profile::DISPLAY_NAME_MAX_LEN;
    // Also the invisible marks a display name allows but a server name has no use for: the
    // Arabic letter mark and the zero-width characters.
    let cleaned: String = server_name
        .chars()
        .filter(|c| !crate::profile::is_refused_display_char(*c))
        .filter(|c| !matches!(c, '\u{061C}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'))
        .collect();
    let clean: String = cleaned.trim().chars().take(max).collect::<String>().trim_end().to_string();
    if clean.is_empty() {
        return None;
    }
    let base = derive_slug(&clean);
    // A name with no slug (all emoji, say) is never found by slug, so it collides with nothing.
    if base.is_empty() || !taken(&base) {
        return Some(clean);
    }
    let mut n: u32 = 2;
    loop {
        let suffix = format!(" {n}");
        let head: String = clean.chars().take(max - suffix.chars().count()).collect();
        let candidate = format!("{}{suffix}", head.trim_end());
        if !taken(&derive_slug(&candidate)) {
            return Some(candidate);
        }
        n += 1;
    }
}

/// Id-only enumeration of everything the caller participates in.
///
/// For the cold-launch sweep, account deletion and enrollment finalization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryConversationsBody {
    #[serde(default)]
    pub user_id: Option<String>,
    /// Also resolve the 1:1 DM channel between the caller and this user.
    ///
    /// For `call-*` rooms, whose MLS group is the DM's; scoped to the caller's own DMs.
    #[serde(default)]
    pub dm_with_user_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryConversationsResponse {
    pub group_ids: Vec<String>,
    pub dm_ids: Vec<String>,
    /// The 1:1 DM channel with `dm_with_user_id`, if one exists. `None` when
    /// the caller did not ask, or when the two share no two-person DM.
    #[serde(default)]
    pub dm_with: Option<String>,
    /// The secret channels the caller is in (#2555): each is its own MLS group,
    /// keyed by the channel id, as a DM is. Absent from an older DS.
    #[serde(default)]
    pub secret_channel_ids: Vec<String>,
}

#[cfg(test)]
mod unique_group_name_tests {
    use super::*;
    use std::collections::HashSet;

    fn taken(set: &[&str]) -> impl Fn(&str) -> bool {
        let set: HashSet<String> = set.iter().map(|s| s.to_string()).collect();
        move |s: &str| set.contains(s)
    }

    #[test]
    fn a_free_name_is_kept() {
        assert_eq!(unique_group_name("Gardeners Club", taken(&[])).as_deref(), Some("Gardeners Club"));
    }

    #[test]
    fn a_taken_name_gains_the_channel_style_suffix() {
        assert_eq!(unique_group_name("Gardeners", taken(&["gardeners"])).as_deref(), Some("Gardeners 2"));
        assert_eq!(
            unique_group_name("Gardeners", taken(&["gardeners", "gardeners-2", "gardeners-3"])).as_deref(),
            Some("Gardeners 4")
        );
    }

    #[test]
    fn refused_characters_go_and_the_result_is_a_valid_name() {
        let got = unique_group_name("  <Gardeners>\u{202E} ", taken(&[])).unwrap();
        assert_eq!(got, "Gardeners");
        assert!(crate::profile::is_valid_display_name(&got));
    }

    #[test]
    fn a_long_taken_name_is_shortened_to_fit_its_suffix() {
        let long = "a".repeat(100);
        let got = unique_group_name(&long, taken(&[long.as_str()])).unwrap();
        assert_eq!(got.chars().count(), 100);
        assert!(got.ends_with(" 2"));
        assert!(crate::profile::is_valid_display_name(&got));
    }

    #[test]
    fn invisible_marks_go() {
        assert_eq!(unique_group_name("Gar\u{200B}deners\u{061C}\u{FEFF}", taken(&[])).as_deref(), Some("Gardeners"));
        assert_eq!(unique_group_name("\u{200D}\u{2060}", taken(&[])), None);
    }

    #[test]
    fn nothing_usable_keeps_the_provisional_name() {
        assert_eq!(unique_group_name("  \u{202E}<>  ", taken(&[])), None);
    }

    #[test]
    fn a_name_without_a_slug_collides_with_nothing() {
        assert_eq!(unique_group_name("🎮🎮", taken(&[""])).as_deref(), Some("🎮🎮"));
    }
}
