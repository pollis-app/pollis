//! Forwarded messages (#1180) through the real send, ingest, edit and delete
//! paths: a message posted with an origin reaches another member carrying it
//! inside the ciphertext, a forwarded reply links to the forwarded message it
//! answers, and an edit keeps the origin.

use crate::harness::{sent_push_audience, wake_up_count, wipe, TestClient};
use pollis_core::commands::messages::{find_forwarded_message, send_message_with_origin, MessageOrigin};
use serial_test::serial;

async fn pair() -> (TestClient, TestClient, String) {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("forward-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("forward-bob@test.local").await;
    let group_id = alice.create_group("Forwards").await;
    let channel_id = alice.general_channel_id(&group_id).await;
    alice.invite(&group_id, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.expect("bob has an invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.process_commits_for(&channel_id).await;
    (alice, bob, channel_id)
}

fn origin(message_id: &str, reply_to: Option<&str>) -> MessageOrigin {
    MessageOrigin {
        source: "discord".into(),
        author_id: "80351110224678912".into(),
        author_name: "Ash".into(),
        author_username: Some("ash_k".into()),
        author_is_bot: false,
        message_id: message_id.into(),
        sent_at: 1_764_000_000_000,
        edited_at: None,
        reply_to: reply_to.map(Into::into),
        thread_parent: None,
        reactions: Vec::new(),
    }
}

async fn forward(client: &TestClient, channel_id: &str, text: &str, origin: MessageOrigin) -> String {
    send_message_with_origin(None, channel_id.to_string(), client.user_id().to_string(), text.to_string(), origin, &client.state)
        .await
        .expect("forwarded")
        .id
}

async fn row(client: &TestClient, channel_id: &str, id: &str) -> serde_json::Value {
    client
        .fetch_channel_messages(channel_id)
        .await
        .into_iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_forwarded_message_carries_its_origin_and_replies_link_by_source_id() {
    let (alice, bob, channel_id) = pair().await;

    let first = forward(&alice, &channel_id, "hello from discord", origin("1001", None)).await;
    let got = row(&bob, &channel_id, &first).await;
    assert_eq!(got["content"], "hello from discord");
    assert_eq!(got["sender_id"], alice.user_id(), "the sender is still the poster");
    assert_eq!(
        serde_json::from_value::<MessageOrigin>(got["origin"].clone()).expect("an origin"),
        origin("1001", None)
    );
    assert_eq!(got["origin"]["author_id"], "80351110224678912", "snake_case on the wire");
    assert_eq!(row(&alice, &channel_id, &first).await["origin"], got["origin"], "the sender's copy matches");

    // A forwarded reply names the Discord message it answers; each client links it.
    let reply = forward(&alice, &channel_id, "a reply", origin("1002", Some("1001"))).await;
    let got = row(&bob, &channel_id, &reply).await;
    assert_eq!(got["reply_to_id"], first, "linked to the forwarded message by its Discord id");
    assert_eq!(got["origin"]["reply_to"], "1001");

    // A reply to a Discord message nobody forwarded links to nothing.
    let orphan = forward(&alice, &channel_id, "to nowhere", origin("1003", Some("999"))).await;
    assert!(row(&bob, &channel_id, &orphan).await["reply_to_id"].is_null());

    // An ordinary message has no origin.
    let plain = alice.send_channel_message_id(&channel_id, "just alice").await;
    let got = row(&bob, &channel_id, &plain).await;
    assert!(got.get("origin").is_none() || got["origin"].is_null(), "{got}");

    // The bot runtime finds a forwarded message by its Discord id, on the sender's own store only.
    let found = |client: &TestClient, source: &str| {
        let (state, channel, user, source) =
            (client.state.clone(), channel_id.clone(), alice.user_id().to_string(), source.to_string());
        async move { find_forwarded_message(channel, source, user, &state).await.expect("lookup") }
    };
    assert_eq!(found(&alice, "1001").await.as_deref(), Some(first.as_str()));
    assert_eq!(found(&alice, "4242").await, None);

    drop(alice);
    drop(bob);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_edit_keeps_the_origin_and_a_delete_clears_it() {
    let (alice, bob, channel_id) = pair().await;
    let id = forward(&alice, &channel_id, "typo", origin("2001", None)).await;
    assert_eq!(row(&bob, &channel_id, &id).await["origin"]["message_id"], "2001");

    alice.edit_message(&channel_id, &id, "fixed").await;
    let got = row(&bob, &channel_id, &id).await;
    assert_eq!(got["content"], "fixed");
    assert!(got["edited_at"].is_string());
    assert_eq!(got["origin"]["author_name"], "Ash", "who wrote it does not change with its text");
    assert_eq!(row(&alice, &channel_id, &id).await["origin"]["author_name"], "Ash");

    alice.delete_message(&id).await;
    let got = row(&bob, &channel_id, &id).await;
    assert!(got["deleted_at"].is_string());
    assert!(got["content"].is_null());
    assert!(got.get("origin").is_none() || got["origin"].is_null(), "a deleted message keeps no author name: {got}");
    let gone = find_forwarded_message(channel_id.clone(), "2001".into(), alice.user_id().to_string(), &alice.state)
        .await
        .expect("lookup");
    assert_eq!(gone, None, "a deleted forward is not found again");

    drop(alice);
    drop(bob);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_invalid_origin_is_refused_before_anything_is_stored() {
    let (alice, _bob, channel_id) = pair().await;
    let mut bad = origin("3001", None);
    bad.author_id = "not digits".into();
    let err = send_message_with_origin(None, channel_id.clone(), alice.user_id().to_string(), "x".into(), bad, &alice.state)
        .await
        .expect_err("refused");
    assert!(err.to_string().contains("author_id"), "{err}");
    assert!(alice.fetch_channel_messages(&channel_id).await.iter().all(|m| m["content"] != "x"));
}

/// #2429: a message from another platform never notifies. The sender asks the DS for no push and
/// sends no mention ping, even for an `@name` in its text; the recipient's ingest announces nothing
/// and its unread count leaves it out. An ordinary message beside it still does all of that.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_message_from_another_platform_never_notifies() {
    let (alice, bob, channel_id) = pair().await;
    bob.activate();
    let bob_name = bob.invoke_json("get_user_profile", serde_json::json!({ "userId": bob.user_id() })).await["username"]
        .as_str()
        .expect("bob's handle")
        .to_string();
    let bob_inbox = format!("inbox-{}", bob.user_id());
    let pings = || wake_up_count(&bob_inbox, |p| p["type"] == "user_mention" || p["type"] == "all_mention");
    let before = pings();

    let forwarded = forward(&alice, &channel_id, &format!("@{bob_name} @all from discord"), origin("2001", None)).await;
    let sent = sent_push_audience(&forwarded).expect("the send reached the DS");
    assert_eq!((sent.push_to, sent.push_mentions), (None, None), "no push asked for");

    bob.activate();
    let news = bob
        .invoke_json("ingest_channel_envelopes", serde_json::json!({ "userId": bob.user_id(), "channelId": channel_id }))
        .await;
    assert!(
        !news.as_array().expect("news").iter().any(|m| m["id"] == forwarded),
        "a wake announces nothing for it: {news:?}"
    );
    let unread = |counts: serde_json::Value| {
        counts
            .as_array()
            .expect("unread counts")
            .iter()
            .find(|u| u["conversation_id"] == channel_id)
            .map(|u| u["count"].as_i64().expect("count"))
            .unwrap_or(0)
    };
    let counts = bob.invoke_json("get_unread_counts", serde_json::json!({ "userId": bob.user_id() })).await;
    assert_eq!(unread(counts), 0, "it never counts as unread");
    assert_eq!(row(&bob, &channel_id, &forwarded).await["origin"]["message_id"], "2001", "it is in the channel");

    // An ordinary message still pushes, pings and counts.
    alice.activate();
    let plain = alice.send_channel_message_id(&channel_id, &format!("@{bob_name} ordinary")).await;
    let sent = sent_push_audience(&plain).expect("sent");
    assert_eq!(sent.push_to, Some(Vec::new()));
    assert_eq!(sent.push_mentions, Some(vec![bob.user_id().to_string()]));
    assert!(
        crate::harness::await_wake_up(&bob_inbox, |p| p["type"] == "user_mention").await.is_some(),
        "the ordinary mention pings"
    );
    assert_eq!(pings(), before + 1, "only the ordinary message pinged");
    bob.activate();
    let news = bob
        .invoke_json("ingest_channel_envelopes", serde_json::json!({ "userId": bob.user_id(), "channelId": channel_id }))
        .await;
    assert!(news.as_array().expect("news").iter().any(|m| m["id"] == plain), "{news:?}");
    let counts = bob.invoke_json("get_unread_counts", serde_json::json!({ "userId": bob.user_id() })).await;
    assert_eq!(unread(counts), 1, "only the ordinary message counts");
}

/// #2430: a pinned message from another platform is listed under its original author and time,
/// for every member, and from the origin sealed with the pin once this device no longer holds
/// the message. An ordinary pin carries no origin.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_pinned_message_from_another_platform_names_its_original_author() {
    use pollis_core::commands::pinned_messages::{list_pinned_messages, pin_message};
    let (alice, bob, channel_id) = pair().await;
    let forwarded = forward(&alice, &channel_id, "pin me", origin("3001", None)).await;
    let plain = alice.send_channel_message_id(&channel_id, "and me").await;
    alice.activate();
    for id in [&forwarded, &plain] {
        pin_message(channel_id.clone(), id.to_string(), alice.user_id().to_string(), &alice.state)
            .await
            .expect("pinned");
    }

    bob.fetch_channel_messages(&channel_id).await;
    bob.activate();
    let pins = list_pinned_messages(channel_id.clone(), bob.user_id().to_string(), &bob.state).await.expect("pins");
    let pin = pins.iter().find(|p| p.message_id == forwarded).expect("the forwarded pin");
    let o = pin.origin.as_ref().expect("the pin carries the origin");
    assert_eq!((o.author_name.as_str(), o.message_id.as_str(), o.sent_at), ("Ash", "3001", 1_764_000_000_000));
    assert_eq!(pin.sender_id, alice.user_id(), "the poster is still the sender");
    let ordinary = pins.iter().find(|p| p.message_id == plain).expect("the ordinary pin");
    assert!(ordinary.origin.is_none());
    let json = serde_json::to_value(pin).expect("serializes");
    assert_eq!(json["origin"]["author_name"], "Ash", "snake_case on the wire, as a message row's");

    // The sealed origin alone is enough: this device's copy of the message is gone.
    {
        let guard = bob.state.local_db.lock().await;
        guard
            .as_ref()
            .expect("signed in")
            .conn()
            .execute("DELETE FROM message WHERE id = ?1", [&forwarded])
            .expect("drop the local copy");
    }
    let pins = list_pinned_messages(channel_id.clone(), bob.user_id().to_string(), &bob.state).await.expect("pins");
    let pin = pins.iter().find(|p| p.message_id == forwarded).expect("still listed");
    assert_eq!(pin.origin.as_ref().map(|o| o.author_name.as_str()), Some("Ash"));
}
