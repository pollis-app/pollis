use std::collections::HashSet;
#[cfg(feature = "realtime")]
use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
#[cfg(feature = "realtime")]
use tokio::task::JoinHandle;

use crate::sink::EventSink;

/// Events pushed from the Rust backend to the frontend via an EventSink.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RealtimeEvent {
    /// New-message wake-up (§5): routing only; the sender comes from the MLS credential.
    NewMessage {
        channel_id: Option<String>,
        conversation_id: Option<String>,
    },
    /// Sent to a user's inbox room when a DM they belong to is created. `sender_username` names the requester.
    ///
    /// `sender_id` is the recipient's own id when another of their devices acted (#1410): refetch, no alert.
    DmCreated {
        conversation_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_username: Option<String>,
    },
    /// Sent to a user's inbox room when added to a group, or to a group room on membership change.
    /// `kind` decides whether to notify:
    /// - `Some("invite")`     — you've been invited to a group (ping/notify)
    /// - `Some("approval")`   — your join request was approved (silent — you asked for this)
    /// - `None` / other       — generic reconcile (silent — refetch only)
    MembershipChanged {
        conversation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        /// Inviter and group name for the `invite` alert; absent otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inviter_username: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_name: Option<String>,
    },
    /// Sent to a group room when a user joins a voice channel in that group.
    VoiceJoined {
        channel_id: String,
        user_id: String,
        display_name: String,
    },
    /// Sent to a group room when a user leaves a voice channel in that group.
    VoiceLeft {
        channel_id: String,
        user_id: String,
    },
    /// A peer in the voice channel saw the SFU drop someone: refetch the roster.
    VoiceRosterChanged {
        channel_id: String,
    },
    /// Sent to a group room when a member's role changes (admin ↔ member).
    MemberRoleChanged {
        group_id: String,
    },
    /// Sent to a group room when a join request is created; invalidates join requests, not members.
    JoinRequestsChanged {
        group_id: String,
    },
    /// The group's move from Discord changed (#1180): re-read `discord_move_status`. Sent by
    /// the DS (no participant) to the group's room.
    DiscordMoveStatus {
        group_id: String,
    },
    /// Sent to a group or DM room when a message is edited.
    EditedMessage {
        channel_id: Option<String>,
        conversation_id: Option<String>,
        message_id: String,
    },
    /// Sent to a group room when an admin deletes a message; durable path is the `type='delete'` envelope.
    DeletedMessage {
        channel_id: Option<String>,
        conversation_id: Option<String>,
        message_id: String,
    },
    /// Sent to a user's inbox room when another of their devices awaits enrollment approval.
    ///
    /// Carries no verification code (#1096): the approver must type what the new device shows.
    ///
    /// `link_id` marks a QR device link (#1207, #1361): suppress the typed-code prompt. It can only withhold a prompt.
    EnrollmentRequested {
        request_id: String,
        new_device_id: String,
        link_id: Option<String>,
    },
    /// This account's channel mutes changed (#1431); re-read them over the signed channel.
    ChannelMutesChanged,
    /// Aliases changed (#2003): someone's in `group_id`, or (no group) one of this
    /// account's own. DS-originated and content-free; re-read over the signed channel.
    GroupAliasesChanged {
        #[serde(skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
    },
    /// A group's roles (#294) or their members changed. DS-originated and content-free; re-read
    /// them (`list_group_roles`).
    RolesChanged {
        group_id: String,
    },
    /// A user's public profile (handle, display name, picture) changed (#2084). Sent by the DS
    /// to that user's inbox and to every group and DM room they are in; content-free, so
    /// re-read it over the signed channel (`get_user_profile`) and redraw what names them.
    ProfileChanged {
        user_id: String,
    },
    /// Another of this account's devices pushed read cursors (#1628); converge them
    /// (`refresh_read_cursors`). DS-originated and content-free.
    ReadCursorsChanged,
    /// Another of this account's devices pushed verification decisions (#2482); converge them
    /// (`refresh_verifications`). DS-originated and content-free.
    VerificationsChanged,
    /// Sent after a room's event stream recovers; missed events are not replayed, so resync.
    RealtimeReconnected {
        room_id: String,
    },
    /// Sent to the callee's personal inbox room when someone is calling them.
    /// `room_name` is the LiveKit room both sides will join on accept.
    CallInvite {
        call_id: String,
        room_name: String,
        caller_id: String,
        caller_username: String,
    },
    /// Sent when the caller hangs up before pickup, or the other side declines.
    CallCanceled {
        call_id: String,
    },
    /// #2531: someone reacted to one of this user's messages. DS-originated only (sent from
    /// `POST /v1/reactions/add` after every check the push makes); `sender_id` /
    /// `sender_username` are the VERIFIED reactor. A participant-published copy is dropped.
    Reaction {
        conversation_id: String,
        message_id: String,
        emoji: String,
        sender_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_username: Option<String>,
        /// A DM (true) or a group channel (false), as the DS knows it.
        is_dm: bool,
        /// A two-member DM: the only place a device without the message may say "your message".
        #[serde(default)]
        one_to_one: bool,
    },
    /// `@all` in a group channel (#267), to each member's inbox. The sender is the attributed
    /// actor (the DS's verified stamp, or the publishing participant), never a body claim.
    AllMention {
        group_id: String,
        channel_id: String,
        sender_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_username: Option<String>,
    },
    /// `@username` in a group channel (#843), to the named members' inboxes only. Attributed
    /// like [`RealtimeEvent::AllMention`].
    UserMention {
        group_id: String,
        channel_id: String,
        sender_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_username: Option<String>,
    },
    /// One of this account's devices was revoked: every device re-checks whether it is still
    /// registered (`is_current_device_registered`) and only the revoked one signs out. Carries
    /// nothing, so nothing in it needs trusting.
    DeviceRevoked,
    /// Ephemeral typing signal, re-sent every few seconds; receivers age entries out on a TTL.
    Typing {
        channel_id: Option<String>,
        conversation_id: Option<String>,
        user_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        is_typing: bool,
    },
    /// Presence inferred from LiveKit room participation; no heartbeats. `active` (#2110): some
    /// session of the user's in this room is in use; false = every one is running unused (away).
    PresenceChanged {
        user_id: String,
        room_id: String,
        present: bool,
        active: bool,
    },
    /// A peer's `account_id_pub` changed since the TOFU pin. Advisory; sends are not blocked.
    KeyChanged {
        peer_user_id: String,
        peer_identity_version: i64,
    },
    /// A history transfer this device takes part in moved (#1735): `event` is
    /// `requested` / `accepted` / `chunk` / `acked` / `declined` / `cancelled` /
    /// `completed`. DS-originated, content-free: re-read over the signed API.
    HistoryTransfer {
        transfer_id: String,
        event: String,
    },
    /// An admin approved another host for this bot (#1182), sent to the bot's
    /// inbox. DS-originated, content-free: a running host re-reads the pending
    /// requests over the signed API and verifies each one itself
    /// (`bots::handle_host_approvals`). Never sent to a person's inbox.
    BotHostApproval {
        request_id: String,
    },
    /// #2005: an admin approved an App for this bot (approval `seq`). Only a
    /// wake-up: the runtime reads and verifies the approval itself at its next
    /// job (`bots::apps::verify_installation_approval`). Never sent to a person's inbox.
    BotAppApproval {
        seq: i64,
    },
    /// A group's bots changed without this client doing it (#1182: another host
    /// of a bot was added). Sent to the group's admins' inboxes by the DS,
    /// content-free; re-read over the signed channel.
    BotsChanged {
        group_id: String,
    },
    /// After a non-empty reconcile commit: refetch hint only; names no one (#1506).
    RosterChanged {
        conversation_id: String,
        epoch_before: u64,
        epoch_after: u64,
    },
}

/// Owns the frontend event sink and all active LiveKit room connections.
pub struct LiveKitState {
    /// Set by `subscribe_realtime`; replaced on re-login.
    pub channel: Option<Arc<dyn EventSink<RealtimeEvent>>>,

    /// Arc so a Room can be cloned out without holding the lock across an await. Desktop only.
    #[cfg(feature = "realtime")]
    pub rooms: HashMap<String, (Arc<livekit::Room>, JoinHandle<()>)>,

    /// Rooms mid-connect, so concurrent `connect_rooms` calls don't duplicate.
    pub connecting: HashSet<String>,

    /// Report events only (#1182): never act on a membership wake here. The bot
    /// runtime's wake source sets it, so MLS state changes only inside a job.
    pub wake_only: bool,

    /// Held while a room's roster is read and reported, so a seed and a departure can't interleave.
    pub presence_lane: Arc<tokio::sync::Mutex<()>>,

    /// #2110: the renderer says the user is at this app (focused or recently used, not idle).
    pub renderer_active: bool,

    /// #2110: the shell hid the window (closed to the tray or Dock); cleared when it shows again.
    pub window_hidden: bool,

    /// Held while this device's `active` attribute is written to its rooms, so writes land in order.
    pub activity_lane: Arc<tokio::sync::Mutex<()>>,
}

impl LiveKitState {
    pub fn new() -> Self {
        Self {
            channel: None,
            #[cfg(feature = "realtime")]
            rooms: HashMap::new(),
            connecting: HashSet::new(),
            wake_only: false,
            presence_lane: Arc::new(tokio::sync::Mutex::new(())),
            renderer_active: true,
            window_hidden: false,
            activity_lane: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Whether this device's user is at the app (#2110): the window is shown and the renderer
    /// reports use. What its rooms' `active` attribute says.
    pub fn in_use(&self) -> bool {
        self.renderer_active && !self.window_hidden
    }
}

impl Default for LiveKitState {
    fn default() -> Self {
        Self::new()
    }
}
