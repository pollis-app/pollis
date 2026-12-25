//! LiveKit integration: realtime data-channel fanout and the room connect loop.
//!
//! Tokens and RoomService calls are minted by the DS (#393); no API secret here.

use crate::realtime::RealtimeEvent;

mod identity;
mod legacy;
mod participants;
mod publish;
mod realtime;
mod sfu_gate;
// The self-hosted server's TLS trust for LiveKit signalling (#2400).
pub(crate) mod transport;

// The voice and call paths are their users; a realtime-only build has neither.
#[cfg_attr(not(feature = "media"), allow(unused_imports))]
pub(crate) use identity::{
    is_view_identity, lookup_avatar_url_for_identity, lookup_avatar_urls_for_identities,
    pin_local_identity, resolve_participant, resolve_participants,
};

pub use legacy::{get_livekit_token, LivekitCredential};
pub use participants::{
    list_voice_participants, list_voice_room_counts, VoiceParticipantInfo, VoiceRoomCount,
};
pub use publish::{
    cancel_call, dismiss_call_on_my_devices, publish_deleted_message_to_room,
    publish_edited_message_to_room, publish_join_requests_changed_to_room,
    publish_member_role_changed_to_room,
    publish_membership_changed_to_room, publish_new_message_to_room, publish_sent_message_to_room,
    publish_to_room_server, publish_to_user_inbox, publish_typing, publish_voice_presence,
    publish_voice_roster_changed,
    start_call, StartCallResult,
};
pub use realtime::{connect_rooms, set_presence_active, set_window_hidden, subscribe_realtime};
pub use sfu_gate::{sfu_gate, Role as SfuRole, SfuGate};

/// Whether a failed `Room::connect` means the SFU itself could not be reached
/// (as opposed to a rejected token or an internal failure): signal/connection
/// errors only, the same split `voice::join::classify_connect_error` makes.
pub(crate) fn sfu_unreachable(e: &livekit::RoomError) -> bool {
    use livekit::rtc_engine::EngineError;
    use livekit_signaling::SignalError;
    match e {
        livekit::RoomError::Engine(EngineError::Signal(SignalError::Client(status, _))) => {
            !matches!(status.as_u16(), 401 | 403)
        }
        livekit::RoomError::Engine(EngineError::Signal(_))
        | livekit::RoomError::Engine(EngineError::Connection(_)) => true,
        _ => false,
    }
}

/// A data packet's publisher, resolved from its pseudonym (#836); `None` = DS/unresolved.
///
/// Shared-room actors come from here, never the body (§5): the SFU saw it connect.
pub(super) struct PacketSender {
    pub user_id: String,
    pub username: Option<String>,
}

/// Who a packet is FROM, for the private-inbox events that name their actor
/// (DM request, group invite, incoming call).
///
/// Only two sources: the publishing participant, or the DS's verified stamp.
/// Body claims (`caller_id`, …) are never read: they let anyone spoof a ring.
fn attributed(source: PacketSource<'_>, data: &serde_json::Value) -> Option<PacketSender> {
    let sender = match source {
        PacketSource::Participant(sender) => sender,
        PacketSource::Server => None,
    };
    if let Some(who) = sender {
        return Some(PacketSender {
            user_id: who.user_id.clone(),
            username: who.username.clone(),
        });
    }
    // A participant we could not resolve is nobody: its body claims are never read.
    if !source.is_server() {
        return None;
    }
    let user_id = data.get("sender_id").and_then(|v| v.as_str())?;
    Some(PacketSender {
        user_id: user_id.to_owned(),
        username: data
            .get("sender_username")
            .and_then(|v| v.as_str())
            .map(str::to_owned),
    })
}

/// Where a data packet came from. A packet with NO participant was sent by the server (the DS's
/// `SendData`); a packet WITH one came from a client, whether or not its identity resolved. The
/// DS-only kinds trust only the first: an unresolved participant (a failed identity lookup, or
/// one the SDK does not know yet) is still a client, never the DS.
#[derive(Clone, Copy)]
pub(super) enum PacketSource<'a> {
    Server,
    Participant(Option<&'a PacketSender>),
}

impl<'a> PacketSource<'a> {
    pub(super) fn is_server(self) -> bool {
        matches!(self, PacketSource::Server)
    }

    /// The resolved publishing participant, if any.
    pub(super) fn sender(self) -> Option<&'a PacketSender> {
        match self {
            PacketSource::Participant(sender) => sender,
            PacketSource::Server => None,
        }
    }
}

/// What a `membership_changed` wake-up asks the receiving device to do, beyond
/// forwarding the event to the UI.
pub(super) struct MembershipWake {
    /// The `mls_group_id` — `group_id` for channels, `dm_channel_id` for DMs.
    pub(super) conversation_id: String,
    /// `true` for a leave: the leaver can't commit its removal, so we must (#1081).
    pub(super) is_leave: bool,
    /// `true` when the wake named a GROUP (`group_id`): one of its secret channels may have taken
    /// this account in through a role (#2581), so the device joins any it holds no group for.
    pub(super) names_group: bool,
}

/// What the renderer receives for one data packet the DS published with no participant (the
/// inbox send path), for the flows harness, which has no LiveKit to carry it.
#[cfg(any(test, feature = "test-harness"))]
pub fn dispatch_ds_packet_for_test(payload: &serde_json::Value) -> Vec<RealtimeEvent> {
    struct Recording(std::sync::Mutex<Vec<RealtimeEvent>>);
    impl crate::sink::EventSink<RealtimeEvent> for Recording {
        fn send(&self, event: RealtimeEvent) -> Result<(), String> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push(event);
            Ok(())
        }
    }
    let sink = Recording(std::sync::Mutex::new(Vec::new()));
    dispatch_data(payload.to_string().as_bytes(), PacketSource::Server, &sink);
    sink.0.into_inner().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn dispatch_data(
    payload: &[u8],
    source: PacketSource<'_>,
    channel: &dyn crate::sink::EventSink<RealtimeEvent>,
) -> Option<MembershipWake> {
    let sender = source.sender();
    let text = match std::str::from_utf8(payload) {
        Ok(s) => s,
        Err(_) => return None,
    };
    let data: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return None,
    };

    match data.get("type").and_then(|v| v.as_str()) {
        Some("new_message") => {
            // §5: no sender; attributed from the MLS credential. Old `sender_*` ignored.
            let event = RealtimeEvent::NewMessage {
                channel_id: data
                    .get("channel_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
                conversation_id: data
                    .get("conversation_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
            };
            // Errors here mean the frontend channel was dropped (e.g. logout). Ignore.
            let _ = channel.send(event);
        }
        Some("dm_created") => {
            if let Some(conversation_id) = data
                .get("conversation_id")
                .and_then(|v| v.as_str())
            {
                let who = attributed(source, &data);
                let _ = channel.send(RealtimeEvent::DmCreated {
                    conversation_id: conversation_id.to_owned(),
                    sender_id: who.as_ref().map(|w| w.user_id.clone()),
                    sender_username: who.and_then(|w| w.username),
                });
            }
        }
        Some("membership_changed") => {
            let names_group = data.get("group_id").and_then(|v| v.as_str()).is_some();
            let conv_id = data
                .get("group_id")
                .or_else(|| data.get("conversation_id"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let kind = data.get("kind").and_then(|v| v.as_str()).map(str::to_owned);
            let is_leave =
                kind.as_deref() == Some(crate::commands::livekit_signalling::LEAVE_KIND);
            // The inviter is the attributed actor (see `attributed`); the DS
            // resolves `group_name` from the group row the invite names.
            let _ = channel.send(RealtimeEvent::MembershipChanged {
                conversation_id: conv_id.clone(),
                kind,
                inviter_username: attributed(source, &data).and_then(|who| who.username),
                group_name: data
                    .get("group_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
            });
            return conv_id.map(|conversation_id| MembershipWake {
                conversation_id,
                is_leave,
                names_group,
            });
        }
        Some("discord_move_status") => {
            if let Some(group_id) = data.get("group_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::DiscordMoveStatus { group_id: group_id.to_owned() });
            }
        }
        Some("join_requests_changed") => {
            if let Some(group_id) = data.get("group_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::JoinRequestsChanged {
                    group_id: group_id.to_owned(),
                });
            }
        }
        Some("voice_joined") => {
            // §5/#836: the actor is the sender; old body fields are ignored.
            if let (Some(channel_id), Some(who)) = (
                data.get("channel_id").and_then(|v| v.as_str()),
                sender,
            ) {
                let _ = channel.send(RealtimeEvent::VoiceJoined {
                    channel_id: channel_id.to_owned(),
                    user_id: who.user_id.clone(),
                    display_name: who
                        .username
                        .clone()
                        .unwrap_or_else(|| who.user_id.clone()),
                });
            }
        }
        Some("voice_left") => {
            if let (Some(channel_id), Some(who)) = (
                data.get("channel_id").and_then(|v| v.as_str()),
                sender,
            ) {
                let _ = channel.send(RealtimeEvent::VoiceLeft {
                    channel_id: channel_id.to_owned(),
                    user_id: who.user_id.clone(),
                });
            }
        }
        Some("voice_roster_changed") => {
            if let Some(channel_id) = data.get("channel_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::VoiceRosterChanged {
                    channel_id: channel_id.to_owned(),
                });
            }
        }
        Some("edited_message") => {
            // §5: editor re-derived from the edit envelope on ingest.
            if let Some(message_id) = data.get("message_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::EditedMessage {
                    channel_id: data.get("channel_id").and_then(|v| v.as_str()).map(str::to_owned),
                    conversation_id: data.get("conversation_id").and_then(|v| v.as_str()).map(str::to_owned),
                    message_id: message_id.to_owned(),
                });
            }
        }
        Some("deleted_message") => {
            // §5: actor re-derived from the tombstone on ingest.
            if let Some(message_id) = data.get("message_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::DeletedMessage {
                    channel_id: data.get("channel_id").and_then(|v| v.as_str()).map(str::to_owned),
                    conversation_id: data.get("conversation_id").and_then(|v| v.as_str()).map(str::to_owned),
                    message_id: message_id.to_owned(),
                });
            }
        }
        Some("member_role_changed") => {
            if let Some(group_id) = data.get("group_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::MemberRoleChanged {
                    group_id: group_id.to_owned(),
                });
            }
        }
        Some("enrollment_requested") => {
            // DS-originated only; a participant copy (own device) is dropped.
            if !source.is_server() {
                return None;
            }
            // Never read `verification_code` (#1096): no server-supplied pre-fill.
            if let (Some(request_id), Some(new_device_id)) = (
                data.get("request_id").and_then(|v| v.as_str()),
                data.get("new_device_id").and_then(|v| v.as_str()),
            ) {
                // `link_id` (#1207/#1361) marks a QR-link request (no typed code).
                let link_id = data
                    .get("link_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let _ = channel.send(RealtimeEvent::EnrollmentRequested {
                    request_id: request_id.to_owned(),
                    new_device_id: new_device_id.to_owned(),
                    link_id,
                });
            }
        }
        Some("channel_mutes_changed") => {
            // DS-originated only, like `enrollment_requested`.
            if !source.is_server() {
                return None;
            }
            let _ = channel.send(RealtimeEvent::ChannelMutesChanged);
        }
        Some("group_aliases_changed") => {
            // DS-originated only (#2003), like `channel_mutes_changed`.
            if !source.is_server() {
                return None;
            }
            let _ = channel.send(RealtimeEvent::GroupAliasesChanged {
                group_id: data.get("group_id").and_then(|v| v.as_str()).map(str::to_owned),
            });
        }
        Some("history_transfer") => {
            // DS-originated only (#1735), like `read_cursors_changed`.
            if !source.is_server() {
                return None;
            }
            if let (Some(transfer_id), Some(event)) = (
                data.get("transfer_id").and_then(|v| v.as_str()),
                data.get("event").and_then(|v| v.as_str()),
            ) {
                // Wake a waiting run now rather than at its next backoff step.
                crate::commands::history_transfer::wake();
                let _ = channel.send(RealtimeEvent::HistoryTransfer {
                    transfer_id: transfer_id.to_owned(),
                    event: event.to_owned(),
                });
            }
        }
        Some("bot_host_approval") => {
            // DS-originated only (#1182), like `enrollment_requested`.
            if !source.is_server() {
                return None;
            }
            if let Some(request_id) = data.get("request_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::BotHostApproval {
                    request_id: request_id.to_owned(),
                });
            }
        }
        Some("bot_app_approval") => {
            // DS-originated only (#2005), like `bot_host_approval`.
            if !source.is_server() {
                return None;
            }
            let seq = data.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
            let _ = channel.send(RealtimeEvent::BotAppApproval { seq });
        }
        Some("bots_changed") => {
            // DS-originated only (#1182), like `group_aliases_changed`.
            if !source.is_server() {
                return None;
            }
            if let Some(group_id) = data.get("group_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::BotsChanged {
                    group_id: group_id.to_owned(),
                });
            }
        }
        Some("roles_changed") => {
            // DS-originated only (#294), like `bots_changed`.
            if !source.is_server() {
                return None;
            }
            if let Some(group_id) = data.get("group_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::RolesChanged {
                    group_id: group_id.to_owned(),
                });
            }
        }
        Some("profile_changed") => {
            // DS-originated only (#2084), like `group_aliases_changed`.
            if !source.is_server() {
                return None;
            }
            if let Some(user_id) = data.get("user_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::ProfileChanged {
                    user_id: user_id.to_owned(),
                });
            }
        }
        Some("read_cursors_changed") => {
            // DS-originated only (#1628), like `channel_mutes_changed`.
            if !source.is_server() {
                return None;
            }
            let _ = channel.send(RealtimeEvent::ReadCursorsChanged);
        }
        Some("verifications_changed") => {
            // DS-originated only (#2482), like `read_cursors_changed`.
            if !source.is_server() {
                return None;
            }
            let _ = channel.send(RealtimeEvent::VerificationsChanged);
        }
        Some("call_invite") => {
            // The caller is the attributed actor — a ring with no attributable
            // caller is dropped, never shown as "from" whoever the body names.
            if let (Some(call_id), Some(room_name), Some(caller)) = (
                data.get("call_id").and_then(|v| v.as_str()),
                data.get("room_name").and_then(|v| v.as_str()),
                attributed(source, &data),
            ) {
                let caller_username = caller.username.unwrap_or_else(|| caller.user_id.clone());
                let _ = channel.send(RealtimeEvent::CallInvite {
                    call_id: call_id.to_owned(),
                    room_name: room_name.to_owned(),
                    caller_id: caller.user_id,
                    caller_username,
                });
            }
        }
        Some("reaction") => {
            // #2531: DS-originated only, so its sender is the verified reactor; a participant
            // copy is dropped, whatever it claims.
            if !source.is_server() {
                return None;
            }
            let field = |k: &str| data.get(k).and_then(|v| v.as_str()).map(str::to_owned);
            if let (Some(conversation_id), Some(message_id), Some(emoji), Some(sender_id)) = (
                field("conversation_id"),
                field("message_id"),
                field("emoji"),
                field("sender_id"),
            ) {
                let _ = channel.send(RealtimeEvent::Reaction {
                    conversation_id,
                    message_id,
                    emoji,
                    sender_id,
                    sender_username: field("sender_username"),
                    is_dm: data.get("is_dm").and_then(|v| v.as_bool()).unwrap_or(false),
                    one_to_one: data.get("one_to_one").and_then(|v| v.as_bool()).unwrap_or(false),
                });
            }
        }
        Some(kind @ ("all_mention" | "user_mention")) => {
            // DS-originated only: a real mention goes through `/v1/livekit/send-data` to the
            // named member's inbox, where the DS checks both are in the channel's group and
            // stamps the verified signer. Any participant can publish into a shared room, so a
            // participant copy (a blocked member, say) is dropped, whatever it claims.
            if !source.is_server() {
                return None;
            }
            let field = |k: &str| data.get(k).and_then(|v| v.as_str()).map(str::to_owned);
            if let (Some(group_id), Some(channel_id), Some(who)) =
                (field("group_id"), field("channel_id"), attributed(source, &data))
            {
                let event = if kind == "all_mention" {
                    RealtimeEvent::AllMention {
                        group_id,
                        channel_id,
                        sender_id: who.user_id,
                        sender_username: who.username,
                    }
                } else {
                    RealtimeEvent::UserMention {
                        group_id,
                        channel_id,
                        sender_id: who.user_id,
                        sender_username: who.username,
                    }
                };
                let _ = channel.send(event);
            }
        }
        Some("device_revoked") => {
            // DS-originated only (the DS accepts it only for the signer's own inbox); content-free,
            // and the renderer re-checks with the DS before acting.
            if !source.is_server() {
                return None;
            }
            let _ = channel.send(RealtimeEvent::DeviceRevoked);
        }
        Some("call_canceled") => {
            if let Some(call_id) = data.get("call_id").and_then(|v| v.as_str()) {
                let _ = channel.send(RealtimeEvent::CallCanceled {
                    call_id: call_id.to_owned(),
                });
            }
        }
        Some("roster_changed") => {
            // Mirror of the RosterChanged variant in realtime.rs: a bare
            // refetch hint (§5.3) — the conversation and its epochs, no ids.
            let conversation_id = data
                .get("conversation_id")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let epoch_before = data.get("epoch_before").and_then(|v| v.as_u64());
            let epoch_after = data.get("epoch_after").and_then(|v| v.as_u64());
            if let (Some(conversation_id), Some(epoch_before), Some(epoch_after)) =
                (conversation_id, epoch_before, epoch_after)
            {
                let _ = channel.send(RealtimeEvent::RosterChanged {
                    conversation_id,
                    epoch_before,
                    epoch_after,
                });
            }
        }
        Some("typing") => {
            // §5/#836: the typist is the sender; unattributable packets are dropped.
            if let Some(who) = sender {
                let _ = channel.send(RealtimeEvent::Typing {
                    channel_id: data.get("channel_id").and_then(|v| v.as_str()).map(str::to_owned),
                    conversation_id: data.get("conversation_id").and_then(|v| v.as_str()).map(str::to_owned),
                    user_id: who.user_id.clone(),
                    username: who.username.clone(),
                    is_typing: data.get("is_typing").and_then(|v| v.as_bool()).unwrap_or(false),
                });
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Recording(Mutex<Vec<RealtimeEvent>>);

    impl crate::sink::EventSink<RealtimeEvent> for Recording {
        fn send(&self, event: RealtimeEvent) -> Result<(), String> {
            self.0.lock().unwrap().push(event);
            Ok(())
        }
    }

    /// `None` = the server sent it; `Some` = a resolved participant published it.
    fn run(payload: serde_json::Value, sender: Option<&PacketSender>) -> Vec<RealtimeEvent> {
        let source = match sender {
            Some(who) => PacketSource::Participant(Some(who)),
            None => PacketSource::Server,
        };
        run_from(payload, source)
    }

    fn run_from(payload: serde_json::Value, source: PacketSource<'_>) -> Vec<RealtimeEvent> {
        let sink = Recording(Mutex::new(Vec::new()));
        dispatch_data(payload.to_string().as_bytes(), source, &sink);
        sink.0.into_inner().unwrap()
    }

    fn wake(payload: serde_json::Value) -> Option<MembershipWake> {
        let sink = Recording(Mutex::new(Vec::new()));
        dispatch_data(payload.to_string().as_bytes(), PacketSource::Server, &sink)
    }

    fn payload_for_unresolved() -> serde_json::Value {
        serde_json::json!({
            "type": "reaction", "conversation_id": "dm1", "message_id": "m1", "emoji": "❤️",
            "sender_id": "ceo", "sender_username": "ceo", "is_dm": true, "one_to_one": true,
        })
    }

    /// A participant whose identity did not resolve is still a client: no DS-only kind is
    /// taken from it, and no actor-naming kind trusts its body's sender.
    #[test]
    fn an_unresolved_participant_is_never_the_ds() {
        let unresolved = PacketSource::Participant(None);
        let ds_only = [
            serde_json::json!({ "type": "user_mention", "group_id": "g1", "channel_id": "c1", "sender_id": "ceo", "sender_username": "ceo" }),
            serde_json::json!({ "type": "all_mention", "group_id": "g1", "channel_id": "c1", "sender_id": "ceo" }),
            serde_json::json!({ "type": "device_revoked" }),
            serde_json::json!({ "type": "channel_mutes_changed" }),
            serde_json::json!({ "type": "read_cursors_changed" }),
            serde_json::json!({ "type": "verifications_changed" }),
            serde_json::json!({ "type": "enrollment_requested", "request_id": "r1", "new_device_id": "d2" }),
            serde_json::json!({ "type": "group_aliases_changed", "group_id": "g1" }),
            serde_json::json!({ "type": "profile_changed", "user_id": "u1" }),
            serde_json::json!({ "type": "bots_changed", "group_id": "g1" }),
            serde_json::json!({ "type": "bot_host_approval", "request_id": "r1" }),
            serde_json::json!({ "type": "bot_app_approval", "seq": 1 }),
            serde_json::json!({ "type": "history_transfer", "transfer_id": "t1", "event": "x" }),
        ];
        for payload in ds_only {
            assert!(!run(payload.clone(), None).is_empty(), "the DS's copy arrives: {payload}");
            assert!(run_from(payload.clone(), unresolved).is_empty(), "taken from an unresolved participant: {payload}");
        }
        // A ring claiming a caller in its body, from a participant we could not resolve: dropped.
        let ring = serde_json::json!({
            "type": "call_invite", "call_id": "c1", "room_name": "call-c1",
            "sender_id": "ceo", "sender_username": "The CEO",
        });
        assert!(run_from(ring, unresolved).is_empty());
        let request = serde_json::json!({ "type": "dm_created", "conversation_id": "dm1", "sender_id": "ceo", "sender_username": "ceo" });
        let events = serde_json::to_value(run_from(request, unresolved)).unwrap();
        assert!(events[0].get("sender_id").is_none(), "{events}");
    }

    /// Every client-published wake-up type must reach the renderer.
    #[test]
    fn every_published_wake_up_reaches_the_renderer() {
        use crate::commands::livekit_signalling as sig;
        let published = [
            sig::new_message_payload(Some("c1"), Some("g1")),
            sig::edited_message_payload(Some("c1"), Some("g1"), "m1"),
            sig::deleted_message_payload(Some("c1"), Some("g1"), "m1"),
            sig::membership_changed_payload("g1"),
            sig::voice_roster_changed_payload("c1"),
            serde_json::json!({ "type": "join_requests_changed", "group_id": "g1" }),
            serde_json::to_value(RealtimeEvent::MemberRoleChanged { group_id: "g1".into() })
                .unwrap(),
        ];
        for payload in published {
            let got = run(payload.clone(), None);
            assert_eq!(got.len(), 1, "dropped on receipt: {payload}");
            let event = serde_json::to_value(&got[0]).unwrap();
            assert_eq!(event["type"], payload["type"], "forwarded as the wrong event");
        }
    }

    /// #1081: a leave must be distinguishable (it has no committer).
    #[test]
    fn only_a_leave_wake_asks_the_receiver_to_commit() {
        let leave = wake(crate::commands::livekit_signalling::member_left_group_payload("g1"))
            .expect("a leave names its conversation");
        assert_eq!(leave.conversation_id, "g1");
        assert!(leave.is_leave);

        let dm_leave = wake(
            crate::commands::livekit_signalling::member_left_conversation_payload("dm1"),
        )
        .expect("a DM leave names its conversation");
        assert_eq!(dm_leave.conversation_id, "dm1");
        assert!(dm_leave.is_leave);

        // Everything else was committed by the device that made it.
        let plain = wake(crate::commands::livekit_signalling::membership_changed_payload("g1"))
            .expect("a plain membership change still names its conversation");
        assert!(!plain.is_leave, "a plain membership change needs no remove commit here");
        assert!(plain.names_group, "a group's wake: its secret channels may have taken us in (#2581)");
        assert!(!dm_leave.names_group);

        let invite = wake(crate::commands::livekit_signalling::group_invite_inbox_payload(
            "g1",
            Some("alice"),
            Some("Group"),
        ))
        .expect("an invite names its conversation");
        assert!(!invite.is_leave);

        // An unknown kind must not trigger a remove commit.
        let unknown = wake(serde_json::json!({
            "type": "membership_changed",
            "group_id": "g1",
            "kind": "something-new",
        }))
        .expect("names its conversation");
        assert!(!unknown.is_leave);
    }

    fn forged_call_invite() -> serde_json::Value {
        serde_json::json!({
            "type": "call_invite",
            "call_id": "c1",
            "room_name": "call-c1",
            "caller_id": "ceo",
            "caller_username": "The CEO",
        })
    }

    /// The spoof: a server-relayed packet naming a caller in its body, with no
    /// DS stamp. It must not ring at all — not as "The CEO", not as anyone.
    #[test]
    fn call_invite_with_only_body_identity_is_dropped() {
        assert!(run(forged_call_invite(), None).is_empty());
    }

    /// A DS-relayed packet is attributed from the stamp the DS added, and the
    /// body's own `caller_*` claims are ignored even when present.
    #[test]
    fn call_invite_is_attributed_from_the_ds_stamp() {
        let mut payload = forged_call_invite();
        payload["sender_id"] = "alice".into();
        payload["sender_username"] = "alice-name".into();
        let events = run(payload, None);
        assert_eq!(events.len(), 1);
        match &events[0] {
            RealtimeEvent::CallInvite { call_id, room_name, caller_id, caller_username } => {
                assert_eq!(call_id, "c1");
                assert_eq!(room_name, "call-c1");
                assert_eq!(caller_id, "alice");
                assert_eq!(caller_username, "alice-name");
            }
            _ => panic!("expected CallInvite"),
        }
    }

    /// A participant-published packet is attributed to the participant, and the
    /// body — `caller_*` and even a fake `sender_id` — is ignored.
    #[test]
    fn call_invite_from_a_participant_is_attributed_to_that_participant() {
        let mut payload = forged_call_invite();
        payload["sender_id"] = "not-bob".into();
        let bob = PacketSender {
            user_id: "bob".into(),
            username: Some("bob-name".into()),
        };
        let events = run(payload, Some(&bob));
        match &events[0] {
            RealtimeEvent::CallInvite { caller_id, caller_username, .. } => {
                assert_eq!(caller_id, "bob");
                assert_eq!(caller_username, "bob-name");
            }
            _ => panic!("expected CallInvite"),
        }
    }

    /// `dm_created` / invite pings name their actor the same way: the stamp, or
    /// the participant — never `inviter_username` / `sender_username` alone.
    #[test]
    fn inbox_pings_take_their_name_from_the_attribution() {
        let events = run(
            serde_json::json!({
                "type": "membership_changed",
                "group_id": "g-1",
                "kind": "invite",
                "inviter_username": "Trusted Admin",
                "group_name": "Design",
            }),
            None,
        );
        match &events[0] {
            RealtimeEvent::MembershipChanged { inviter_username, group_name, kind, .. } => {
                assert_eq!(kind.as_deref(), Some("invite"));
                assert_eq!(inviter_username, &None, "unstamped inviter must not be named");
                assert_eq!(group_name.as_deref(), Some("Design"));
            }
            _ => panic!("expected MembershipChanged"),
        }

        let events = run(
            serde_json::json!({
                "type": "dm_created",
                "conversation_id": "dm-1",
                "sender_id": "alice",
                "sender_username": "alice-name",
            }),
            None,
        );
        match &events[0] {
            RealtimeEvent::DmCreated { sender_id, sender_username, .. } => {
                assert_eq!(sender_id.as_deref(), Some("alice"));
                assert_eq!(sender_username.as_deref(), Some("alice-name"));
            }
            _ => panic!("expected DmCreated"),
        }
    }

    /// The enrollment-approval takeover is honoured only from the DS's own
    /// emitter (no participant); a participant-published copy is dropped.
    #[test]
    fn enrollment_requested_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({
            "type": "enrollment_requested",
            "request_id": "r1",
            "new_device_id": "d2",
            "verification_code": "123456",
        });
        assert_eq!(run(payload.clone(), None).len(), 1);
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #2531: the reaction ping is forwarded from the DS with its verified reactor, dropped
    /// from a participant (a client cannot forge one), and dropped when it names no message.
    #[test]
    fn a_reaction_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({
            "type": "reaction", "conversation_id": "dm1", "message_id": "m1", "emoji": "❤️",
            "sender_id": "alice", "sender_username": "alice", "is_dm": true,
        });
        let events = run(payload.clone(), None);
        let [RealtimeEvent::Reaction { conversation_id, message_id, emoji, sender_id, sender_username, is_dm, .. }] =
            &events[..]
        else {
            panic!("expected one reaction event");
        };
        assert_eq!(
            (conversation_id.as_str(), message_id.as_str(), emoji.as_str(), sender_id.as_str()),
            ("dm1", "m1", "❤️", "alice")
        );
        assert_eq!(sender_username.as_deref(), Some("alice"));
        assert!(*is_dm);
        let someone = PacketSender {
            user_id: "mallory".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
        assert!(run(serde_json::json!({ "type": "reaction", "sender_id": "alice" }), None).is_empty());
        // A participant whose identity did not resolve is a client too, never the DS.
        assert!(run_from(payload_for_unresolved(), PacketSource::Participant(None)).is_empty());
    }

    /// @all and @username pings reach the renderer from the DS (its verified stamp, on the inbox
    /// path); a participant-published copy is dropped whatever it claims, and one with no sender
    /// or no channel is dropped. Before this they were dropped for every kind.
    #[test]
    fn mention_pings_reach_the_renderer_attributed() {
        for kind in ["all_mention", "user_mention"] {
            let stamped = serde_json::json!({
                "type": kind, "group_id": "g1", "channel_id": "c1",
                "sender_id": "alice", "sender_username": "alice",
            });
            let events = run(stamped, None);
            let event = serde_json::to_value(&events[..]).unwrap();
            assert_eq!(
                event,
                serde_json::json!([{
                    "type": kind, "group_id": "g1", "channel_id": "c1",
                    "sender_id": "alice", "sender_username": "alice",
                }]),
                "{kind}"
            );

            // Published by a participant into a shared room (any member can): dropped, so a
            // member the user blocked cannot raise a mute-proof mention past the DS's gate.
            let published = serde_json::json!({ "type": kind, "group_id": "g1", "channel_id": "c1" });
            let mallory = PacketSender { user_id: "mallory".into(), username: Some("mallory".into()) };
            assert!(run(published, Some(&mallory)).is_empty(), "{kind}");

            // No attributable sender, or no channel: dropped.
            assert!(run(serde_json::json!({ "type": kind, "group_id": "g1", "channel_id": "c1" }), None).is_empty());
            assert!(run(serde_json::json!({ "type": kind, "group_id": "g1", "sender_id": "alice" }), None).is_empty());
        }
    }

    /// Every realtime `type` the core or the DS sends (a `"type": "<kind>"` literal in either
    /// crate's source) has an arm in `dispatch_data`, so none is dropped silently. The mention
    /// pings and the device-revoked nudge were, for as long as they existed.
    #[test]
    fn every_sent_kind_has_a_dispatch_arm() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let dispatch = std::fs::read_to_string(root.join("src/commands/livekit/mod.rs")).unwrap();
        let arms = &dispatch[dispatch.find("pub(super) fn dispatch_data").unwrap()..dispatch.find("#[cfg(test)]").unwrap()];
        let mut sent = std::collections::BTreeSet::new();
        let mut stack = vec![root.join("src"), root.join("../pollis-delivery/src")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("#[cfg(test)]").next().unwrap_or_default();
                for piece in code.split("\"type\": \"").skip(1) {
                    if let Some(kind) = piece.split('"').next() {
                        if !kind.is_empty() && kind.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                            sent.insert(kind.to_string());
                        }
                    }
                }
            }
        }
        assert!(sent.contains("user_mention") && sent.contains("new_message"), "scan found {sent:?}");
        let missing: Vec<&String> = sent.iter().filter(|k| !arms.contains(&format!("\"{k}\""))).collect();
        assert!(missing.is_empty(), "sent but never dispatched: {missing:?}");
    }

    /// The device-revoked nudge reaches the renderer from the DS only; a participant copy (any
    /// member of a shared room could publish one) is dropped.
    #[test]
    fn device_revoked_reaches_the_renderer_only_from_the_ds() {
        let payload = crate::commands::livekit_signalling::device_revoked_payload();
        assert!(matches!(run(payload.clone(), None)[..], [RealtimeEvent::DeviceRevoked]));
        let someone = PacketSender { user_id: "mallory".into(), username: None };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #1431: the mute nudge is forwarded from the DS, dropped from a participant.
    #[test]
    fn channel_mutes_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "channel_mutes_changed" });
        let events = run(payload.clone(), None);
        assert!(matches!(events[..], [RealtimeEvent::ChannelMutesChanged]));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #1182: the bots nudge is forwarded from the DS, with its group; dropped from a participant.
    #[test]
    fn bots_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "bots_changed", "group_id": "g1" });
        let events = run(payload.clone(), None);
        assert!(matches!(&events[..], [RealtimeEvent::BotsChanged { group_id }] if group_id == "g1"));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #2003: the alias nudge is forwarded from the DS, with its group; dropped from a participant.
    #[test]
    fn group_aliases_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "group_aliases_changed", "group_id": "g1" });
        let events = run(payload.clone(), None);
        assert!(matches!(
            &events[..],
            [RealtimeEvent::GroupAliasesChanged { group_id: Some(g) }] if g == "g1"
        ));
        let own = run(serde_json::json!({ "type": "group_aliases_changed" }), None);
        assert!(matches!(own[..], [RealtimeEvent::GroupAliasesChanged { group_id: None }]));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #294: the roles nudge is forwarded from the DS with its group; dropped from a participant.
    #[test]
    fn roles_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "roles_changed", "group_id": "g1" });
        let events = run(payload.clone(), None);
        assert!(matches!(&events[..], [RealtimeEvent::RolesChanged { group_id }] if group_id == "g1"));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #2084: the profile nudge is forwarded from the DS with its user; dropped from a participant.
    #[test]
    fn profile_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "profile_changed", "user_id": "u1" });
        let events = run(payload.clone(), None);
        assert!(matches!(&events[..], [RealtimeEvent::ProfileChanged { user_id }] if user_id == "u1"));
        assert!(run(serde_json::json!({ "type": "profile_changed" }), None).is_empty());
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #1628: the read-cursor nudge is forwarded from the DS, dropped from a participant.
    #[test]
    fn read_cursors_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "read_cursors_changed" });
        let events = run(payload.clone(), None);
        assert!(matches!(events[..], [RealtimeEvent::ReadCursorsChanged]));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #2482: the verification nudge is forwarded from the DS, dropped from a participant.
    #[test]
    fn verifications_changed_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "verifications_changed" });
        let events = run(payload.clone(), None);
        assert!(matches!(events[..], [RealtimeEvent::VerificationsChanged]));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #1182: the bot host-approval nudge is forwarded from the DS, dropped from a participant.
    #[test]
    fn bot_host_approval_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "bot_host_approval", "request_id": "R" });
        let events = run(payload.clone(), None);
        assert!(matches!(&events[..], [RealtimeEvent::BotHostApproval { request_id }] if request_id == "R"));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #2005: the App approval nudge is forwarded from the DS, dropped from a participant.
    #[test]
    fn bot_app_approval_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "bot_app_approval", "seq": 3 });
        let events = run(payload.clone(), None);
        assert!(matches!(&events[..], [RealtimeEvent::BotAppApproval { seq: 3 }]));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #1735: the transfer nudge is forwarded from the DS, dropped from a participant.
    #[test]
    fn history_transfer_is_honoured_only_from_the_ds() {
        let payload = serde_json::json!({ "type": "history_transfer", "transfer_id": "T", "event": "chunk" });
        let events = run(payload.clone(), None);
        assert!(matches!(&events[..], [RealtimeEvent::HistoryTransfer { transfer_id, event }] if transfer_id == "T" && event == "chunk"));
        let json = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(json, serde_json::json!({ "type": "history_transfer", "transfer_id": "T", "event": "chunk" }));
        let someone = PacketSender {
            user_id: "alice".into(),
            username: None,
        };
        assert!(run(payload, Some(&someone)).is_empty());
    }

    /// #1096: the dispatch must DROP the server's copy of the verification code.
    #[test]
    fn an_enrollment_takeover_carries_no_server_supplied_code() {
        let events = run(
            serde_json::json!({
                "type": "enrollment_requested",
                "request_id": "r1",
                "new_device_id": "d2",
                "verification_code": "ABCD2345",
            }),
            None,
        );
        let [RealtimeEvent::EnrollmentRequested { request_id, new_device_id, link_id }] = &events[..] else {
            panic!("expected exactly one EnrollmentRequested, got {} event(s)", events.len());
        };
        assert_eq!(request_id, "r1");
        assert_eq!(new_device_id, "d2");
        assert_eq!(link_id, &None, "a typed-code request carries no link id");
        // No code field (compile-time half); a packet WITH a code must still dispatch.
        let serialized = serde_json::to_string(&events[0]).expect("serialize");
        assert!(
            !serialized.contains("ABCD2345"),
            "the server's code reached the UI event: {serialized}"
        );
    }

    /// And a packet with NO code must still raise the takeover — a future DS
    /// that stops sending it cannot be allowed to silence enrollment prompts.
    #[test]
    fn an_enrollment_takeover_needs_no_code_in_the_packet() {
        let events = run(
            serde_json::json!({
                "type": "enrollment_requested",
                "request_id": "r1",
                "new_device_id": "d2",
            }),
            None,
        );
        assert_eq!(events.len(), 1, "a packet with no code must still raise the takeover");
    }

    /// A QR-link request must reach the UI WITH its `link_id`.
    #[test]
    fn a_qr_link_enrollment_nudge_keeps_its_link_id() {
        let events = run(
            serde_json::json!({
                "type": "enrollment_requested",
                "request_id": "r1",
                "new_device_id": "d2",
                "verification_code": "ABCD2345",
                "link_id": "link-1",
            }),
            None,
        );
        let [RealtimeEvent::EnrollmentRequested { link_id, .. }] = &events[..] else {
            panic!("expected exactly one EnrollmentRequested, got {} event(s)", events.len());
        };
        assert_eq!(link_id.as_deref(), Some("link-1"));
        // The renderer reads it off the serialized event.
        let serialized = serde_json::to_value(&events[0]).expect("serialize");
        assert_eq!(serialized["link_id"], "link-1");

        // A null or empty id is a typed-code request — the takeover's default.
        for absent in [serde_json::Value::Null, serde_json::json!("")] {
            let events = run(
                serde_json::json!({
                    "type": "enrollment_requested",
                    "request_id": "r1",
                    "new_device_id": "d2",
                    "link_id": absent,
                }),
                None,
            );
            let [RealtimeEvent::EnrollmentRequested { link_id, .. }] = &events[..] else {
                panic!("expected exactly one EnrollmentRequested");
            };
            assert_eq!(link_id, &None);
        }
    }
}
