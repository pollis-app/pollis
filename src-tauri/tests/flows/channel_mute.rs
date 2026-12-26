//! Channel pushes by default and the per-channel mute (#1431), end to end
//! through the real command pipeline and the in-process DS.
//! The wire's push audience and the DS's `push_recipients` are tested together.

use crate::harness::{
    await_wake_up, enroll_second_device, sent_push_audience, wipe, writable_remote, TestClient,
};
use pollis_delivery::push::{push_recipients, PushAudience};
use serial_test::serial;

async fn muted(client: &TestClient) -> Vec<String> {
    client
        .invoke_json(
            "list_muted_channels",
            serde_json::json!({ "userId": client.user_id() }),
        )
        .await
        .as_array()
        .expect("muted channel list")
        .iter()
        .map(|v| v.as_str().expect("channel id").to_string())
        .collect()
}

async fn set_muted(client: &TestClient, channel_id: &str, muted: bool) {
    client
        .invoke_json(
            "set_channel_muted",
            serde_json::json!({
                "userId": client.user_id(),
                "channelId": channel_id,
                "muted": muted,
            }),
        )
        .await;
}

async fn woken(message_id: &str, sender_id: &str) -> Vec<String> {
    let sent = sent_push_audience(message_id).expect("the send reached the DS");
    let Some(audience) = PushAudience::from_send(sent.push_to, sent.push_mentions) else {
        return Vec::new();
    };
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    let mut ids = push_recipients(&conn, &sent.conversation_id, sender_id, &audience)
        .await
        .expect("push recipients");
    ids.sort();
    ids
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn channel_messages_push_everyone_and_a_mute_holds_except_for_a_direct_mention() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let carol_p = carol.sign_up("carol@test.local").await;

    let group_id = alice.create_group("Mute Test").await;
    for (who, profile) in [(&bob, &bob_p), (&carol, &carol_p)] {
        alice.invite(&group_id, &profile.username).await;
        let invite = who.first_pending_invite().await.expect("pending invite");
        who.accept_invite(invite["id"].as_str().expect("invite id")).await;
        who.poll().await;
    }
    alice.poll().await;
    let channel = alice.general_channel_id(&group_id).await;

    assert!(muted(&bob).await.is_empty());
    let chatter = alice.send_channel_message_id(&channel, "shipping the build now").await;
    let mut everyone = vec![bob_p.id.clone(), carol_p.id.clone()];
    everyone.sort();
    assert_eq!(woken(&chatter, &alice_p.id).await, everyone, "chatter pushes every other member");

    // Stored per account, so his second device reads the same mute.
    set_muted(&bob, &channel, true).await;
    assert_eq!(muted(&bob).await, vec![channel.clone()]);
    let bob2 = enroll_second_device(&bob, "bob@test.local").await;
    assert_eq!(muted(&bob2).await, vec![channel.clone()], "the mute syncs across bob's devices");
    assert!(muted(&carol).await.is_empty(), "a mute is per account");

    let chatter = alice.send_channel_message_id(&channel, "more chatter").await;
    assert_eq!(woken(&chatter, &alice_p.id).await, vec![carol_p.id.clone()]);
    let at_all = alice.send_channel_message_id(&channel, "@all standup in 5").await;
    assert_eq!(woken(&at_all, &alice_p.id).await, vec![carol_p.id.clone()]);
    let at_bob = alice
        .send_channel_message_id(&channel, &format!("can you look @{}", bob_p.username))
        .await;
    assert_eq!(woken(&at_bob, &alice_p.id).await, everyone, "a direct mention gets through");
    let sent = sent_push_audience(&at_bob).expect("sent");
    assert_eq!(sent.push_mentions, Some(vec![bob_p.id.clone()]));

    // Named inside an @all, bob gets the mute-piercing user_mention ping.
    let both = alice
        .send_channel_message_id(&channel, &format!("@all and @{} especially", bob_p.username))
        .await;
    assert_eq!(woken(&both, &alice_p.id).await, everyone);
    let bob_inbox = format!("inbox-{}", bob_p.id);
    let carol_inbox = format!("inbox-{}", carol_p.id);
    assert!(
        await_wake_up(&bob_inbox, |p| p["type"] == "user_mention").await.is_some(),
        "a directly named member is pinged as a user mention"
    );
    assert!(await_wake_up(&carol_inbox, |p| p["type"] == "all_mention").await.is_some());

    set_muted(&bob2, &channel, false).await;
    assert!(muted(&bob).await.is_empty(), "an unmute on one device clears it on the other");
    let chatter = alice.send_channel_message_id(&channel, "back to normal").await;
    assert_eq!(woken(&chatter, &alice_p.id).await, everyone);
}

/// The mention pings sent during an outage are lost, so the reconnect's own catch-up says which
/// conversations mention this user, even behind newer chatter (#2593).
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_catch_up_after_an_outage_reports_the_mentions_missed_in_it() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let group_id = alice.create_group("Missed").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.poll().await;
    let channel = alice.general_channel_id(&group_id).await;
    let missed = || async {
        let news = bob
            .invoke_json(
                "ingest_missed_channel_envelopes",
                serde_json::json!({ "userId": bob_p.id, "channelId": channel }),
            )
            .await;
        news.as_array()
            .expect("news")
            .iter()
            .map(|n| (n["id"].as_str().expect("id").to_string(), n["mention"].as_str().map(str::to_string)))
            .collect::<Vec<_>>()
    };

    alice.send_channel_message_id(&channel, "first").await;
    let chatter = alice.send_channel_message_id(&channel, "nobody named, not even `@all`").await;
    assert_eq!(missed().await, vec![(chatter, None)]);

    let at_all = alice.send_channel_message_id(&channel, "@all standup").await;
    alice.send_channel_message_id(&channel, "newer chatter").await;
    assert_eq!(missed().await, vec![(at_all, Some("all".to_string()))]);

    let named = alice.send_channel_message_id(&channel, &format!("look @{}", bob_p.username)).await;
    alice.send_channel_message_id(&channel, "@all lunch").await;
    assert_eq!(missed().await, vec![(named, Some("user".to_string()))]);

    alice
        .invoke_json(
            "create_group_role",
            serde_json::json!({ "groupId": group_id, "name": "cooks", "mentionable": true, "memberIds": [bob_p.id] }),
        )
        .await;
    let role = alice.send_channel_message_id(&channel, "@cooks dinner").await;
    alice.send_channel_message_id(&channel, "newer chatter again").await;
    assert_eq!(missed().await, vec![(role, Some("user".to_string()))]);

    assert!(missed().await.is_empty(), "nothing is reported twice");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn only_a_member_can_mute_and_leaving_drops_the_mute() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut mallory = TestClient::new().await;
    let _ = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let _ = mallory.sign_up("mallory@test.local").await;

    let group_id = alice.create_group("Mute Authz").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    let channel = alice.general_channel_id(&group_id).await;

    let refused = mallory
        .invoke_try(
            "set_channel_muted",
            serde_json::json!({ "userId": mallory.user_id(), "channelId": channel, "muted": true }),
        )
        .await;
    assert!(refused.is_err(), "a non-member's mute must be refused");
    assert!(muted(&mallory).await.is_empty());

    let dm = alice.create_dm(&[bob_p.id.as_str()]).await;
    let refused = alice
        .invoke_try(
            "set_channel_muted",
            serde_json::json!({ "userId": alice.user_id(), "channelId": dm, "muted": true }),
        )
        .await;
    assert!(refused.is_err(), "a DM is not mutable");

    set_muted(&bob, &channel, true).await;
    assert_eq!(muted(&bob).await, vec![channel.clone()]);
    bob.leave_group(&group_id).await;
    assert!(muted(&bob).await.is_empty(), "leaving the group drops its mutes");
}

/// What bob's desktop core hands its renderer for the ping the DS publishes to his inbox: the
/// client's payload as the DS sanitizes it (identity stripped, the verified signer stamped),
/// then the core's realtime dispatch. These were dropped by the dispatch, so desktop mention
/// notifications never fired. Needs the realtime dispatch (the `media` build; headless has a stub).
#[cfg(feature = "media")]
fn delivered_to_renderer(ping: &serde_json::Value, inbox: &str, signer_id: &str, signer_name: &str) -> serde_json::Value {
    use pollis_delivery::broker::{sanitize_client_payload, ClientPayloadKind, SendTarget, StampedSender};
    let kind = ClientPayloadKind::from_wire(ping["type"].as_str().expect("type")).expect("a client kind");
    let stamped = sanitize_client_payload(
        ping,
        kind,
        &SendTarget::classify(inbox, signer_id),
        &StampedSender { user_id: signer_id, username: Some(signer_name), group_name: None },
    );
    let events = pollis_core::commands::livekit::dispatch_ds_packet_for_test(&stamped);
    assert_eq!(events.len(), 1, "the ping reaches the renderer: {stamped}");
    serde_json::to_value(&events[0]).expect("event json")
}

#[cfg(feature = "media")]
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_mention_raises_the_named_members_desktop_event() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let carol_p = carol.sign_up("carol@test.local").await;
    let group_id = alice.create_group("Mention Pings").await;
    for (who, profile) in [(&bob, &bob_p), (&carol, &carol_p)] {
        alice.invite(&group_id, &profile.username).await;
        let invite = who.first_pending_invite().await.expect("pending invite");
        who.accept_invite(invite["id"].as_str().expect("invite id")).await;
        who.poll().await;
    }
    alice.poll().await;
    let channel = alice.general_channel_id(&group_id).await;
    let bob_inbox = format!("inbox-{}", bob_p.id);
    let carol_inbox = format!("inbox-{}", carol_p.id);

    alice
        .send_channel_message_id(&channel, &format!("@all and @{} especially", bob_p.username))
        .await;
    let to_bob = await_wake_up(&bob_inbox, |p| p["type"] == "user_mention").await.expect("bob is pinged");
    // Accepted by the DS's gate (503 = no LiveKit here to carry it, not a refusal).
    assert_eq!(to_bob.status, 503, "{to_bob:?}");
    let to_carol = await_wake_up(&carol_inbox, |p| p["type"] == "all_mention").await.expect("carol is pinged");
    assert_eq!(to_carol.status, 503, "{to_carol:?}");

    let bob_event = delivered_to_renderer(&to_bob.payload, &bob_inbox, &alice_p.id, &alice_p.username);
    assert_eq!(bob_event["type"], "user_mention");
    assert_eq!(bob_event["channel_id"], channel.as_str());
    assert_eq!(bob_event["group_id"], group_id.as_str());
    assert_eq!(bob_event["sender_id"], alice_p.id.as_str());
    assert_eq!(bob_event["sender_username"], alice_p.username.as_str());

    let carol_event = delivered_to_renderer(&to_carol.payload, &carol_inbox, &alice_p.id, &alice_p.username);
    assert_eq!(carol_event["type"], "all_mention");
    assert_eq!(carol_event["sender_id"], alice_p.id.as_str());
}
