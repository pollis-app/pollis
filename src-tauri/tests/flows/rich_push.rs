//! Rich push notifications decrypted on the device (#1599), end to end through the real
//! command pipeline and the in-process DS.
//!
//! The "extension" here is `pollis_core::notify::fetch::run` on a second `AppState` built from
//! the same keystore, data dir and config as the app's, exactly what `pollis_notify_fetch`
//! builds in a Notification Service Extension. The two hold separate descriptors on
//! `state.lock`, so they exclude each other the way two processes do.

use std::collections::HashSet;
use std::time::Duration;

use crate::harness::{
    ds_request_mark, ds_requests_since, parked_at, wipe, world, writable_remote,
    OldDeliveryService, TestClient, TEST_PIN,
};
use pollis_core::notify::escrow::{self, test_support, NotificationContent, ESCROW_SLOT};
use pollis_core::notify::fetch::{self, Outcome, Params, Reason};
use pollis_core::notify::lock::StateLock;
use pollis_core::notify::scope::settle;
use pollis_delivery::push::mint_push_handles;
use serial_test::serial;

/// Escrow is mobile-only; these tests stand in for a phone.
struct MobileBuild;

impl MobileBuild {
    fn on() -> Self {
        test_support::force_escrow_supported_globally(true);
        Self
    }
}

impl Drop for MobileBuild {
    fn drop(&mut self) {
        test_support::force_escrow_supported_globally(false);
    }
}

/// The fetch, then what the Android host does after posting: wait for the posts it deferred.
async fn headless(client: &TestClient, handle: Option<String>, budget: Duration) -> Outcome {
    let out = headless_unsettled(client, handle, budget).await;
    assert!(settle(Duration::from_secs(30)).await, "the deferred posts finished");
    out
}

async fn headless_unsettled(client: &TestClient, handle: Option<String>, budget: Duration) -> Outcome {
    client.activate();
    fetch::run(Params {
        keystore: client.state.keystore.clone(),
        config: world().await.config.clone(),
        handle,
        budget,
        local_dir: Some(client.state.local_data_dir()),
    })
    .await
}

async fn device_of(client: &TestClient) -> String {
    client.state.device_id.lock().await.clone().expect("device id")
}

async fn handle_for(user_id: &str, conversation_id: &str, kind: &str) -> String {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    let ids = vec![user_id.to_string()];
    mint_push_handles(&conn, &ids, conversation_id, kind).await[user_id].clone()
}

async fn set_content(client: &TestClient, mode: &str) {
    client.activate();
    escrow::set_notification_content(&client.state, mode)
        .await
        .unwrap_or_else(|e| panic!("set_notification_content({mode}): {e}"));
}

async fn escrowed(client: &TestClient) -> bool {
    client
        .state
        .keystore
        .load_for_user(ESCROW_SLOT, client.user_id())
        .await
        .expect("keystore")
        .is_some()
}

fn items(outcome: &Outcome) -> Vec<fetch::Item> {
    match outcome {
        Outcome::Ok { items, .. } => items.clone(),
        Outcome::Failed(r) => panic!("headless fetch failed: {r:?}"),
    }
}

/// `(id, content)` of every live message in a page.
fn contents(page: &[serde_json::Value]) -> Vec<(String, String)> {
    page.iter()
        .filter(|m| m["undecryptable"] != true)
        .map(|m| {
            (
                m["id"].as_str().unwrap_or_default().to_string(),
                m["content"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// The acceptance race: the app (sending AND fetching) and a headless fetch on the same data
/// dir, three rounds. Every message arrives exactly once on both sides, nothing is recorded as
/// lost (the harness asserts that on drop), and both directions keep decrypting afterwards, so
/// neither side's MLS state was rolled back by the other.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_app_and_a_headless_fetch_race_without_losing_or_rolling_back() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    assert!(escrowed(&bob).await, "the setting escrows the key on a phone");

    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    let mut sent_by_alice: Vec<String> = Vec::new();
    let mut sent_by_bob: Vec<String> = Vec::new();
    let mut shown: Vec<fetch::Item> = Vec::new();
    for round in 0..3 {
        for i in 0..6 {
            let text = format!("alice r{round} m{i}");
            alice.send_channel_message(&dm, &text).await;
            sent_by_alice.push(text);
        }
        let handle = handle_for(&bob_p.id, &dm, "dm").await;

        let app = async {
            for j in 0..3 {
                let text = format!("bob r{round} m{j}");
                bob.send_channel_message(&dm, &text).await;
                bob.fetch_dm_messages(&dm).await;
            }
        };
        let extension = headless(&bob, Some(handle), Duration::from_secs(20));
        let ((), outcome) = tokio::join!(app, extension);
        shown.extend(items(&outcome));
        for j in 0..3 {
            sent_by_bob.push(format!("bob r{round} m{j}"));
        }
    }

    // Bob holds every one of alice's messages, once each.
    let bob_view = contents(&bob.fetch_dm_messages(&dm).await);
    for text in &sent_by_alice {
        let n = bob_view.iter().filter(|(_, c)| c == text).count();
        assert_eq!(n, 1, "bob holds {text:?} exactly once: {bob_view:?}");
    }
    let ids: HashSet<&String> = bob_view.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), bob_view.len(), "no duplicate rows");

    // Alice decrypts everything bob sent while the extension was decrypting: bob's sender
    // ratchet was never rolled back under her.
    let alice_view = contents(&alice.fetch_dm_messages(&dm).await);
    for text in &sent_by_bob {
        assert!(
            alice_view.iter().any(|(_, c)| c == text),
            "alice decrypts {text:?}: {alice_view:?}"
        );
    }

    // Both directions still work after the race.
    alice.send_channel_message(&dm, "after the race").await;
    bob.send_channel_message(&dm, "still here").await;
    assert!(contents(&bob.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "after the race"));
    assert!(contents(&alice.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "still here"));

    // What the extension showed is alice's text, attributed to her, never bob's own, each once.
    assert!(!shown.is_empty(), "the extension showed something across three rounds");
    let ids: HashSet<&String> = shown.iter().map(|i| &i.message_id).collect();
    assert_eq!(ids.len(), shown.len(), "no message previewed twice: {shown:?}");
    for item in &shown {
        assert_eq!(item.conversation_id, dm);
        assert!(item.is_dm);
        assert_eq!(item.sender_name, alice_p.username);
        assert!(item.body.starts_with("alice r"), "{item:?}");
        assert!(!item.muted);
        assert_eq!(item.conversation_title, None);
    }
}

/// Deterministic exclusion: while the app is parked INSIDE an MLS section (its post-join
/// self-update staged, not yet submitted), the extension cannot touch the state; it waits out
/// its share of the budget and reports `lock_busy`. Once the app's section ends, it proceeds.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_extension_cannot_enter_while_the_app_is_mid_mls_step() {
    use pollis_core::commands::mls::rendezvous::{self, Point};
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;

    let dm = alice.create_dm(&[&bob_p.id]).await;
    let mut parked = rendezvous::arm(Point::SelfUpdateBeforeSubmit);
    let poll = {
        let state = bob.state.clone();
        let user = bob_p.id.clone();
        bob.activate();
        tokio::spawn(async move { pollis_core::commands::mls::poll_mls_welcomes(&state, user).await })
    };
    let release = tokio::time::timeout(Duration::from_secs(30), parked.recv())
        .await
        .expect("bob never staged his post-join self-update")
        .expect("rendezvous closed");

    alice.send_channel_message(&dm, "sent while bob was mid-commit").await;
    let handle = handle_for(&bob_p.id, &dm, "dm").await;
    let out = headless(&bob, Some(handle.clone()), Duration::from_millis(1500)).await;
    assert_eq!(
        out,
        Outcome::Failed(Reason::LockBusy),
        "the extension must not run while the app holds a staged commit"
    );

    rendezvous::disarm(Point::SelfUpdateBeforeSubmit);
    let _ = release.send(());
    poll.await.expect("poll task").expect("poll_mls_welcomes");

    let out = headless(&bob, Some(handle), Duration::from_secs(20)).await;
    assert!(matches!(out, Outcome::Ok { .. }), "{out:?}");
    bob.accept_dm_request(&dm).await;
    assert!(contents(&bob.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "sent while bob was mid-commit"));
}

/// #1610: Android's FCM service runs inside the app's process. While the app is unlocked there,
/// a push is fetched on the app's own state, sharing its hold on `state.lock` like any of its
/// ingests. The headless path would take the lock exclusively, so the app's own ingest of the
/// same message (started by the realtime wake-up that comes with the push) waited seconds
/// behind it, and the message reached the open chat that much later.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_in_process_fetch_shares_the_apps_lock_instead_of_excluding_it() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    alice.send_channel_message(&dm, "while the app is mid-step").await;
    let handle = handle_for(&bob_p.id, &dm, "dm").await;

    // The app is inside an MLS section: it holds its share of the cross-process lock.
    bob.activate();
    let app_section = bob.state.cross_process_lock().await.expect("the app's share");

    // A headless fetch is locked out until the app's section ends...
    let out = headless(&bob, Some(handle.clone()), Duration::from_millis(1500)).await;
    assert_eq!(out, Outcome::Failed(Reason::LockBusy));

    // ...but the in-process fetch runs alongside it, and stores and shows the message.
    bob.activate();
    let out = fetch::run_in_app(&bob.state, Some(&handle), Duration::from_secs(20))
        .await
        .expect("the app is unlocked in this process");
    let shown = items(&out);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].body, "while the app is mid-step");
    assert_eq!(shown[0].sender_name, alice_p.username);
    drop(app_section);

    // Stored once, and the app reads it from its own store.
    let view = contents(&bob.fetch_dm_messages(&dm).await);
    assert_eq!(
        view.iter().filter(|(_, c)| c == "while the app is mid-step").count(),
        1,
        "{view:?}"
    );

    // A locked app has no state to share: the host falls back to the headless fetch.
    bob.activate();
    pollis_core::commands::pin::lock(&bob.state).await.expect("lock");
    assert!(fetch::run_in_app(&bob.state, Some(&handle), Duration::from_secs(5))
        .await
        .is_none());
}

/// #1610: the in-process fetch and the app's own ingest of the same conversation, truly at the
/// same time (the push and its realtime wake-up arrive together), several rounds with alice
/// sending between them. Every message is stored exactly once, none is a placeholder, nothing is
/// recorded as lost (the harness asserts that on drop), and both directions still decrypt after,
/// so neither path rolled the shared MLS state back under the other.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_in_process_fetch_and_the_apps_ingest_race_on_one_conversation() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    let mut sent: Vec<String> = Vec::new();
    for round in 0..4 {
        for i in 0..3 {
            let text = format!("race r{round} m{i}");
            alice.send_channel_message(&dm, &text).await;
            sent.push(text);
        }
        let handle = handle_for(&bob_p.id, &dm, "dm").await;
        bob.activate();
        let app_ingest = bob.invoke_json(
            "ingest_dm_envelopes",
            serde_json::json!({ "userId": bob_p.id, "dmChannelId": dm }),
        );
        let in_app = fetch::run_in_app(&bob.state, Some(&handle), Duration::from_secs(20));
        let (_, outcome) = tokio::join!(app_ingest, in_app);
        let outcome = outcome.expect("the app is unlocked in this process");
        assert!(matches!(outcome, Outcome::Ok { .. }), "round {round}: {outcome:?}");
    }

    let page = bob.fetch_dm_messages(&dm).await;
    let undecryptable = page.iter().filter(|m| m["undecryptable"] == true).count();
    assert_eq!(undecryptable, 0, "a placeholder means an MLS failure: {page:#?}");
    let view = contents(&page);
    for text in &sent {
        let n = view.iter().filter(|(_, c)| c == text).count();
        assert_eq!(n, 1, "bob holds {text:?} exactly once: {view:?}");
    }
    let ids: HashSet<&String> = view.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), view.len(), "no duplicate rows");

    // Both directions still work: no MLS state was rolled back.
    bob.send_channel_message(&dm, "bob after the race").await;
    alice.send_channel_message(&dm, "alice after the race").await;
    assert!(contents(&alice.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "bob after the race"));
    assert!(contents(&bob.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "alice after the race"));
}

/// The fallback reasons, and the three settings.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn fallbacks_and_modes() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    // The first unlock on a phone escrows under the default setting (sign-up's set_pin here).
    assert!(escrowed(&bob).await, "the default setting escrows at unlock");
    assert_eq!(
        escrow::get_notification_content(&bob.state).await.unwrap(),
        NotificationContent::Full
    );

    // Without an escrow (an install not yet unlocked on this build): nothing to decrypt with.
    escrow::delete_escrow(bob.state.keystore.as_ref(), &bob_p.id).await.unwrap();
    let none = headless(&bob, None, Duration::from_secs(5)).await;
    assert_eq!(
        none,
        Outcome::Ok { mode: NotificationContent::None, items: vec![], dismissed: false, covered: false },
        "no escrow yet"
    );
    set_content(&bob, "full").await;

    // not_logged_in: no active account.
    pollis_core::accounts::clear_last_active_user().expect("clear active user");
    let out = fetch::run(Params {
        keystore: bob.state.keystore.clone(),
        config: world().await.config.clone(),
        handle: None,
        budget: Duration::from_secs(5),
        local_dir: Some(bob.state.local_data_dir()),
    })
    .await;
    assert_eq!(out, Outcome::Failed(Reason::NotLoggedIn));

    // lock_busy: the app is mid-step for longer than the extension may wait.
    alice.send_channel_message(&dm, "while locked").await;
    let handle = handle_for(&bob_p.id, &dm, "dm").await;
    {
        let _app_holds = StateLock::try_acquire_in(&bob.state.local_data_dir())
            .expect("lock file")
            .expect("free");
        let out = headless(&bob, Some(handle.clone()), Duration::from_millis(300)).await;
        assert_eq!(out, Outcome::Failed(Reason::LockBusy));
    }

    // timeout: a budget spent before the ingest would start, so nothing new is stored. (A 1 ms
    // budget raced: against the in-process DS the one-request fetch could store before the timer won.)
    let out = headless(&bob, Some(handle.clone()), Duration::ZERO).await;
    assert_eq!(out, Outcome::Failed(Reason::Timeout));

    // decrypt (a stale escrow): this harness links a plain sqlite, so a wrong key cannot fail
    // here; `a_wrong_key_is_refused_and_never_wipes` in pollis-core covers it on SQLCipher.

    // full: the message, with its sender.
    let out = headless(&bob, Some(handle), Duration::from_secs(20)).await;
    let shown = items(&out);
    assert!(matches!(out, Outcome::Ok { mode: NotificationContent::Full, .. }));
    let item = shown.iter().find(|i| i.body == "while locked").expect("the message is shown");
    assert_eq!(item.sender_name, alice_p.username);
    // ...and it is already in the app's history, before the app ran.
    assert!(contents(&bob.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "while locked"));

    // name: sender only.
    set_content(&bob, "name").await;
    alice.send_channel_message(&dm, "name only please").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    assert!(matches!(out, Outcome::Ok { mode: NotificationContent::Name, .. }));
    let shown = items(&out);
    assert!(!shown.is_empty());
    for i in &shown {
        assert_eq!(i.body, "", "name-only never carries the text");
        assert_eq!(i.body_key, None);
        assert_eq!(i.sender_name, alice_p.username);
    }

    // none: the escrow is gone and nothing is decrypted.
    set_content(&bob, "none").await;
    assert!(!escrowed(&bob).await, "Nothing deletes the escrow");
    alice.send_channel_message(&dm, "nothing to see").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(5)).await;
    assert_eq!(out, Outcome::Ok { mode: NotificationContent::None, items: vec![], dismissed: false, covered: false });
    assert_eq!(
        escrow::get_notification_content(&bob.state).await.unwrap(),
        NotificationContent::None
    );

    // "Nothing" with an escrow that outlived it (a failed delete): the extension still fetches
    // and decrypts nothing, and drops the escrow itself.
    bob.state
        .keystore
        .store_for_user(ESCROW_SLOT, &bob_p.id, &good_key(&bob).await)
        .await
        .unwrap();
    alice.send_channel_message(&dm, "still nothing").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    assert_eq!(out, Outcome::Ok { mode: NotificationContent::None, items: vec![], dismissed: false, covered: false });
    assert!(!escrowed(&bob).await, "the extension deletes a stale escrow under Nothing");
    assert!(
        !stored_contents(&bob).await.iter().any(|c| c == "still nothing"),
        "Nothing never decrypts in the extension"
    );
}

/// The DB key bob's state holds while unlocked, to plant a stale escrow with.
async fn good_key(client: &TestClient) -> Vec<u8> {
    client
        .state
        .unlock
        .lock()
        .await
        .as_ref()
        .expect("unlocked")
        .db_key
        .to_vec()
}

/// What bob's local database holds, read directly (no ingest).
async fn stored_contents(client: &TestClient) -> Vec<String> {
    let guard = client.state.local_db.lock().await;
    let db = guard.as_ref().expect("db open");
    let mut stmt = db
        .conn()
        .prepare("SELECT content FROM message WHERE content IS NOT NULL")
        .unwrap();
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();
    rows
}

/// A message is previewed by one fetch only: a second push for the same conversation shows
/// nothing new, and a message the app already ingested is offered once, then never again.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_message_is_never_previewed_twice() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    alice.send_channel_message(&dm, "first").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["first".to_string()]);
    let again = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    assert!(items(&again).is_empty(), "the same message is not shown twice: {again:?}");

    // The app ingests first (foreground, or a sibling fetch): offered once as the fallback.
    alice.send_channel_message(&dm, "second").await;
    bob.fetch_dm_messages(&dm).await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["second".to_string()]);
    let again = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    assert!(items(&again).is_empty(), "the fallback is offered once: {again:?}");
}

/// Creating and forgetting a group are MLS mutations too: they wait for the extension.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn group_creation_and_deletion_wait_for_the_extension() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    for step in ["init", "forget"] {
        let extension = StateLock::try_acquire_in(&bob.state.local_data_dir())
            .expect("lock file")
            .expect("free");
        bob.activate();
        let state = bob.state.clone();
        let user = bob_p.id.clone();
        let conv = dm.clone();
        let task = tokio::spawn(async move {
            if step == "init" {
                let _ = pollis_core::commands::mls::init_mls_group(&state, "01JTRICHPUSHINITGROUP00000", &user).await;
            } else {
                let _ = pollis_core::commands::mls::forget_local_mls_group(&state, &conv).await;
            }
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!task.is_finished(), "{step} must wait while the extension holds the lock");
        drop(extension);
        tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .expect("proceeds once the extension lets go")
            .expect("task");
    }
    // The forgotten DM's history placeholders are not this test's concern.
    crate::harness::expect_losses();
}

/// A muted channel's message is marked muted; a direct @mention pierces the mute, as the DS's
/// wake-up rule does.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_muted_channel_is_marked_unless_it_mentions_you() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;

    let group_id = alice.create_group("Rich Push").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.poll().await;
    let general = alice.general_channel_id(&group_id).await;
    bob.ingest_channel(&general).await;

    bob.invoke_json(
        "set_channel_muted",
        serde_json::json!({ "userId": bob_p.id, "channelId": general, "muted": true }),
    )
    .await;

    alice.send_channel_message(&general, "ordinary chatter").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &general, "channel").await), Duration::from_secs(20)).await;
    let shown = items(&out);
    let chatter = shown.iter().find(|i| i.body == "ordinary chatter").expect("decrypted");
    assert!(chatter.muted, "a muted channel's message is muted: {chatter:?}");
    assert!(!chatter.mention);
    assert!(!chatter.is_dm);

    // `@all` alone does not pierce a mute (the DS does not wake a muted member for it either).
    alice.send_channel_message(&general, "@all standup").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &general, "channel").await), Duration::from_secs(20)).await;
    let everyone = items(&out).into_iter().find(|i| i.body == "@all standup").expect("decrypted");
    assert!(everyone.muted && !everyone.mention, "{everyone:?}");

    let mention = format!("@{} look", bob_p.username);
    alice.send_channel_message(&general, &mention).await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &general, "channel").await), Duration::from_secs(20)).await;
    let shown = items(&out);
    let pinged = shown.iter().find(|i| i.body == mention).expect("decrypted");
    assert!(!pinged.muted, "a direct mention pierces the mute: {pinged:?}");
    assert!(pinged.mention, "and is flagged as a mention: {pinged:?}");

    // The same message's push really was sent to bob despite the mute: the two rules agree.
    let pushed = crate::harness::sent_push_audience(&pinged.message_id).expect("send reached the DS");
    let audience = pollis_delivery::push::PushAudience::from_send(pushed.push_to, pushed.push_mentions)
        .expect("a channel send asks for a push");
    assert!(audience.mentioned.contains(&bob_p.id));
}

/// #2429: a message from another platform (it carries an origin: a bridge's forward, or imported
/// history) reaches the notification extension only as a muted item, never a mention, so a push an
/// older sender still asked for posts nothing on Android. An ordinary message beside it is shown.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_message_from_another_platform_is_muted_for_the_extension() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;

    let group_id = alice.create_group("Rich Push").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.poll().await;
    let general = alice.general_channel_id(&group_id).await;
    bob.ingest_channel(&general).await;

    alice.activate();
    let origin = pollis_core::commands::messages::MessageOrigin::from_json(
        br#"{"source":"discord","author_id":"80351110224678912","author_name":"Ash","message_id":"1001","sent_at":1764000000000}"#,
    )
    .expect("a valid origin");
    let forwarded = pollis_core::commands::messages::send_message_with_origin(
        None,
        general.clone(),
        alice.user_id().to_string(),
        format!("from discord @{}", bob_p.username),
        origin,
        &alice.state,
    )
    .await
    .expect("forwarded")
    .id;
    let pushed = crate::harness::sent_push_audience(&forwarded).expect("send reached the DS");
    assert_eq!((pushed.push_to, pushed.push_mentions), (None, None), "the sender asks for no push");

    alice.send_channel_message(&general, "ordinary chatter").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &general, "channel").await), Duration::from_secs(20)).await;
    let shown = items(&out);
    let from_discord = shown.iter().find(|i| i.message_id == forwarded).expect("decrypted");
    assert!(from_discord.muted && !from_discord.mention, "{from_discord:?}");
    assert!(shown.iter().any(|i| i.body == "ordinary chatter" && !i.muted), "{shown:?}");
}

/// Every path that must drop the escrow does: logout, and the PIN-lockout nuke. ("Nothing" is
/// covered above; the wipe by `a_wipe_deletes_the_escrow` in pollis-core.)
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn logout_and_a_pin_lockout_delete_the_escrow() {
    wipe().await;
    let _mobile = MobileBuild::on();

    let mut bob = TestClient::new().await;
    bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    assert!(escrowed(&bob).await);
    let bob_id = bob.user_id().to_string();
    bob.invoke_json("logout", serde_json::json!({ "deleteData": false })).await;
    assert!(
        bob.state.keystore.load_for_user(ESCROW_SLOT, &bob_id).await.unwrap().is_none(),
        "logout drops the escrow"
    );

    let mut carol = TestClient::new().await;
    carol.sign_up("carol@test.local").await;
    set_content(&carol, "full").await;
    assert!(escrowed(&carol).await);
    carol.invoke_json("lock", serde_json::json!({})).await;
    let wrong = if TEST_PIN == "1111" { "2222" } else { "1111" };
    for _ in 0..pollis_core::commands::pin::MAX_FAILED_ATTEMPTS {
        let _ = carol
            .invoke_try("unlock", serde_json::json!({ "userId": carol.user_id(), "pin": wrong }))
            .await;
    }
    assert!(!escrowed(&carol).await, "a PIN lockout drops the escrow with the wrapped keys");
}

/// #1605: a safety-number change found by the headless fetch reaches the user. The extension
/// re-pins the peer's changed key (clearing `verified`) and records the durable notice; when the
/// app opens the DM afterwards, its own ingest sees the key already pinned, so there is exactly
/// one notice, not one per process.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_key_change_seen_headless_shows_once_in_the_app() {
    use serde_json::json;
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;

    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.send_channel_message(&dm, "before the change").await;
    bob.fetch_dm_messages(&dm).await;

    let ask = json!({ "peerUserIds": [alice_p.id] });
    let notices = bob.invoke_json("list_key_change_notices", ask.clone()).await;
    assert_eq!(
        notices.as_array().map(|a| a.len()),
        Some(0),
        "first sight of a key is a pin, not a change: {notices}"
    );
    bob.invoke_json(
        "set_contact_verified",
        json!({ "peerUserId": alice_p.id, "verified": true }),
    )
    .await;

    // The server swaps alice's account key.
    let conn = world().await.remote.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE users SET account_id_pub = ?1, identity_version = identity_version + 1 WHERE id = ?2",
        libsql::params![vec![9u8; 32], alice_p.id.clone()],
    )
    .await
    .expect("swap alice account_id_pub");

    // A push arrives; the extension's ingest re-pins with no live listener at all.
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    assert!(matches!(out, Outcome::Ok { .. }), "{out:?}");

    // The app opens: the notice is there, and verified is cleared.
    let found = bob.invoke_json("list_key_change_notices", ask.clone()).await;
    let found = found.as_array().cloned().expect("array");
    assert_eq!(found.len(), 1, "the headless re-pin left one notice: {found:?}");
    assert_eq!(found[0]["peer_user_id"], alice_p.id);
    let listed = bob.invoke_json("list_peer_verifications", json!({})).await;
    let entry = listed
        .as_array()
        .expect("array")
        .iter()
        .find(|e| e["peer_user_id"] == alice_p.id)
        .cloned()
        .expect("alice is pinned");
    assert_eq!(entry["verified"], false, "the change cleared verified");

    // The app's own ingest of the same DM sees the key already pinned: still one notice.
    bob.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;
    let again = bob.invoke_json("list_key_change_notices", ask).await;
    let again = again.as_array().cloned().expect("array");
    assert_eq!(again.len(), 1, "one change, one notice: {again:?}");
    assert_eq!(again[0]["id"], found[0]["id"]);
}

/// #1734: a push for a pending DM request shows who is asking, by display name, and nothing
/// they wrote: the fetch decrypts nothing for a request the user has not accepted, in either
/// content mode, and "Nothing" still shows nothing.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_dm_request_shows_the_requester_and_never_a_preview() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    alice.send_channel_message(&dm, "hello stranger").await;

    // No display name yet: the username, as the request list shows it.
    let handle = handle_for(&bob_p.id, &dm, "dm_request").await;
    let out = headless(&bob, Some(handle), Duration::from_secs(20)).await;
    assert!(matches!(out, Outcome::Ok { mode: NotificationContent::Full, .. }), "{out:?}");
    let shown = items(&out);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let item = &shown[0];
    assert_eq!(item.kind, fetch::KIND_DM_REQUEST);
    assert_eq!(item.conversation_id, dm);
    assert_eq!(item.sender_name, alice_p.username);
    assert!(item.is_dm && !item.muted);
    assert_eq!((item.body.as_str(), item.body_key, item.message_id.as_str()), ("", None, ""));
    assert!(
        !stored_contents(&bob).await.iter().any(|c| c == "hello stranger"),
        "nothing in a request is decrypted by the extension"
    );

    // With a display name, that; and the same in "Name only".
    writable_remote()
        .await
        .conn()
        .await
        .unwrap()
        .execute(
            "UPDATE users SET preferred_name = 'Alice L.' WHERE id = ?1",
            libsql::params![alice_p.id.clone()],
        )
        .await
        .unwrap();
    set_content(&bob, "name").await;
    let handle = handle_for(&bob_p.id, &dm, "dm_request").await;
    let shown = items(&headless(&bob, Some(handle), Duration::from_secs(20)).await);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].sender_name, "Alice L.");
    assert_eq!(shown[0].body, "");

    // "Nothing": no name either.
    set_content(&bob, "none").await;
    let handle = handle_for(&bob_p.id, &dm, "dm_request").await;
    let out = headless(&bob, Some(handle), Duration::from_secs(5)).await;
    assert_eq!(out, Outcome::Ok { mode: NotificationContent::None, items: vec![], dismissed: false, covered: false });

    // Accepted: the message reaches the app, as with any DM.
    set_content(&bob, "full").await;
    bob.accept_dm_request(&dm).await;
    assert!(contents(&bob.fetch_dm_messages(&dm).await)
        .iter()
        .any(|(_, c)| c == "hello stranger"));
}

/// #1804: a DM push is answered by ONE request before the preview, not resolve, Welcome
/// drain, catch-up and key reads one after another; the delivered receipt goes after the
/// answer and still lands once the host settles, and the cursor rides the next request (#2160).
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_dm_push_reads_in_one_request_and_posts_the_rest_after() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;
    let bob_device = device_of(&bob).await;

    let m = alice.send_channel_message_id(&dm, "one trip").await;
    let mark = ds_request_mark();
    let handle = handle_for(&bob_p.id, &dm, "dm").await;
    let out = headless_unsettled(&bob, Some(handle), Duration::from_secs(20)).await;
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["one trip".to_string()]);

    assert!(settle(Duration::from_secs(30)).await, "the deferred posts finished");
    let paths = ds_requests_since(mark, &bob_device);
    assert_eq!(paths.first().map(String::as_str), Some("/v1/push/fetch"), "{paths:?}");
    assert_eq!(paths.iter().filter(|p| *p == "/v1/push/fetch").count(), 1, "{paths:?}");
    for separate in ["/v1/push/resolve", "/v1/welcomes/fetch", "/v1/read/account-keys"] {
        assert!(!paths.iter().any(|p| p == separate), "{separate} was answered by the prefetch: {paths:?}");
    }
    // The cursor is owed (#2160), not posted on its own: the next request carries it.
    assert!(!paths.iter().any(|p| p == "/v1/watermarks/advance"), "{paths:?}");

    // Nothing is fetched twice: the next push fetch carried the cursor, and the DS moved it
    // before it read the envelopes.
    let again = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    assert!(items(&again).is_empty(), "{again:?}");
    // (A headless fetch sends no delivered receipt: the device cannot compute a delete
    // capability while locked, and the app's next ingest sends it. The in-app fetch can.)
    let _ = m;

    // In the app's own process (Android, app unlocked): the same single request, and the
    // delivered receipt it deferred reaches alice once the host settles.
    let second = alice.send_channel_message_id(&dm, "in the app").await;
    let mark = ds_request_mark();
    bob.activate();
    let handle = handle_for(&bob_p.id, &dm, "dm").await;
    let out = fetch::run_in_app(&bob.state, Some(&handle), Duration::from_secs(20))
        .await
        .expect("the app is unlocked in this process");
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["in the app".to_string()]);
    assert!(settle(Duration::from_secs(30)).await, "the deferred posts finished");
    let paths = ds_requests_since(mark, &bob_device);
    assert_eq!(paths.first().map(String::as_str), Some("/v1/push/fetch"), "{paths:?}");
    assert!(!paths.iter().any(|p| p == "/v1/push/resolve"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "/v1/messages/send"), "the receipt envelope was posted: {paths:?}");
    alice.fetch_dm_messages(&dm).await;
    let delivered = (second, bob_p.id.clone(), "delivered".to_string());
    assert!(alice.receipts(&dm).await.contains(&delivered), "alice sees it delivered");
}

/// #1804: a Delivery Service that predates `/v1/push/fetch` still gets the preview, through
/// the separate requests (a store build may meet an older DS, and the other way round).
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_older_delivery_service_still_previews() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;
    let bob_device = device_of(&bob).await;

    let _old = OldDeliveryService::on();
    alice.send_channel_message(&dm, "from the old days").await;
    let mark = ds_request_mark();
    let out = headless(&bob, Some(handle_for(&bob_p.id, &dm, "dm").await), Duration::from_secs(20)).await;
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["from the old days".to_string()]);
    let paths = ds_requests_since(mark, &bob_device);
    assert!(paths.iter().any(|p| p == "/v1/push/resolve"), "fell back to resolve: {paths:?}");
    assert!(paths.iter().any(|p| p == "/v1/welcomes/fetch"), "and the Welcome drain: {paths:?}");
}

/// #1804: a channel push for a group whose Welcome is still waiting is not served from the
/// prefetch (that Welcome was read before the lock); it is drained fresh and the message shows.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_pending_welcome_is_drained_fresh_and_the_message_shows() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;

    let group_id = alice.create_group("Fresh Welcome").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    alice.poll().await;
    let general = alice.general_channel_id(&group_id).await;
    alice.send_channel_message(&general, "welcome aboard").await;

    let out = headless(&bob, Some(handle_for(&bob_p.id, &general, "channel").await), Duration::from_secs(20)).await;
    assert!(
        items(&out).iter().any(|i| i.body == "welcome aboard"),
        "the message after the Welcome shows: {out:?}"
    );
}

/// #2003: a group message's push names the sender as that group shows them.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_group_push_names_the_sender_by_their_alias_in_that_group() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;

    let group_id = alice.create_group("Alias Push").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.poll().await;
    let general = alice.general_channel_id(&group_id).await;
    bob.ingest_channel(&general).await;
    // Bob's app lists his groups, which fills the conversation cache the fetch reads.
    bob.invoke_json("list_user_groups_with_channels", serde_json::json!({ "userId": bob_p.id }))
        .await;

    alice
        .invoke_json(
            "set_group_alias",
            serde_json::json!({ "userId": alice_p.id, "groupId": group_id, "displayName": "Captain A" }),
        )
        .await;

    alice.send_channel_message(&general, "aliased hello").await;
    let out = headless(&bob, Some(handle_for(&bob_p.id, &general, "channel").await), Duration::from_secs(20)).await;
    let item = items(&out).into_iter().find(|i| i.body == "aliased hello").expect("decrypted");
    assert_eq!(item.sender_name, "Captain A", "{item:?}");
}

/// A settled DM for the push tests: bob's notifications show full content.
async fn push_dm() -> (TestClient, TestClient, String) {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;
    (alice, bob, dm)
}

/// A DM message a headless fetch stores while the app is locked still gets its delivered
/// receipt. The fetch cannot sign one (no delete capability while locked), so the receipt stays
/// owed, and the app's next pass sends it even though that pass fetches nothing new.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_message_a_headless_fetch_stored_is_acknowledged_by_the_apps_next_pass() {
    let _mobile = MobileBuild::on();
    let (alice, bob, dm) = push_dm().await;

    let m = alice.send_channel_message_id(&dm, "stored by the extension").await;
    let handle = handle_for(bob.user_id(), &dm, "dm").await;
    let out = headless(&bob, Some(handle), Duration::from_secs(20)).await;
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["stored by the extension".to_string()]);

    // The app's next pass has nothing new to fetch.
    bob.fetch_dm_messages(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    let delivered = (m, bob.user_id().to_string(), "delivered".to_string());
    assert!(
        alice.receipts(&dm).await.contains(&delivered),
        "the headless fetch stored it and nobody ever acknowledged it: {:?}",
        alice.receipts(&dm).await
    );
}

/// The same, on a file the app has not opened since the upgrade (no owed-receipt table): only
/// the headless open has run on it, and what it stored is still owed and sent by the app's next
/// unlock.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_message_stored_before_the_apps_first_unlock_after_the_upgrade_is_acknowledged() {
    let _mobile = MobileBuild::on();
    let (alice, bob, dm) = push_dm().await;
    {
        let guard = bob.state.local_db.lock().await;
        guard
            .as_ref()
            .expect("signed in")
            .conn()
            .execute_batch("DROP TABLE receipt_owed")
            .expect("drop the table, as before the upgrade");
    }

    let m = alice.send_channel_message_id(&dm, "stored before the app ran").await;
    let handle = handle_for(bob.user_id(), &dm, "dm").await;
    let out = headless(&bob, Some(handle), Duration::from_secs(20)).await;
    let bodies: Vec<String> = items(&out).into_iter().map(|i| i.body).collect();
    assert_eq!(bodies, vec!["stored before the app ran".to_string()]);

    // The app's next unlock (its outbox drain) sends what is owed.
    bob.relaunch().await;
    bob.invoke_json("flush_outbox", serde_json::json!({})).await;
    alice.fetch_dm_messages(&dm).await;
    let delivered = (m, bob.user_id().to_string(), "delivered".to_string());
    assert!(
        alice.receipts(&dm).await.contains(&delivered),
        "the headless fetch stored it on a pre-upgrade file and it was never acknowledged: {:?}",
        alice.receipts(&dm).await
    );
}

/// `catch_up_mls_group_interleaved` for `client` in its own task.
fn spawn_catch_up(client: &TestClient, dm: &str) -> tokio::task::JoinHandle<pollis_core::error::Result<()>> {
    let state = client.state.clone();
    let (dm, user) = (dm.to_string(), client.user_id().to_string());
    tokio::spawn(async move {
        pollis_core::commands::messages::catch_up_mls_group_interleaved(&state, &dm, &user).await
    })
}

/// A push fetch's one request is read before its catch-up waits its turn. A wake that asks for
/// a catch-up after that read is not answered by the pass that applies it: it gets a pass of
/// its own, which fetches what arrived since.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_wake_after_the_push_read_is_not_covered_by_the_push_pass() {
    use pollis_core::commands::mls::rendezvous::{self, Point};
    let _mobile = MobileBuild::on();
    let (alice, bob, dm) = push_dm().await;
    bob.activate();

    alice.send_channel_message(&dm, "first").await;

    // A pass already running in the app, parked inside its replay.
    let mut in_pass = rendezvous::arm(Point::ReplayStarted);
    let running = spawn_catch_up(&bob, &dm);
    let release_running = parked_at(&mut in_pass, "the running pass never started").await;
    rendezvous::disarm(Point::ReplayStarted);

    // The push reads "first" in its one request, then waits behind the running pass.
    let mut waiting = rendezvous::arm(Point::CatchUpWaiting);
    let push = {
        let state = bob.state.clone();
        let handle = handle_for(bob.user_id(), &dm, "dm").await;
        tokio::spawn(async move { fetch::run_in_app(&state, Some(&handle), Duration::from_secs(30)).await })
    };
    let release_push = parked_at(&mut waiting, "the push never waited for the running pass").await;

    // A message after the push's read, and its realtime wake, waiting too.
    alice.send_channel_message(&dm, "second").await;
    let wake = spawn_catch_up(&bob, &dm);
    let release_wake = parked_at(&mut waiting, "the wake never waited for the running pass").await;
    rendezvous::disarm(Point::CatchUpWaiting);

    // The running pass ends; the push's pass goes next, then the wake.
    let _ = release_running.send(());
    running.await.expect("running task").expect("running pass");
    let _ = release_push.send(());
    push.await.expect("push task").expect("the app is unlocked in this process");
    let _ = release_wake.send(());
    wake.await.expect("wake task").expect("wake catch-up");

    let stored = stored_contents(&bob).await;
    assert!(
        stored.contains(&"second".to_string()),
        "the wake for \"second\" returned without fetching it: {stored:?}"
    );
    assert!(settle(Duration::from_secs(30)).await, "the deferred posts finished");
}

// ── Reaction notifications (#2531) ──────────────────────────────────────────────────────────

/// Register `client`'s phone as a current build: rich, and knows the `reaction` kind.
async fn register_reaction_phone(client: &TestClient, token: &str) {
    client.activate();
    pollis_core::commands::push::register_push_token(
        client.user_id().to_string(),
        token.to_string(),
        "android".to_string(),
        vec!["rich".to_string(), "reaction".to_string()],
        None,
        &client.state,
    )
    .await
    .expect("register push token");
}

async fn react(client: &TestClient, message_id: &str, emoji: &str) {
    client.activate();
    pollis_core::commands::messages::add_reaction(
        message_id.to_string(),
        client.user_id().to_string(),
        emoji.to_string(),
        &client.state,
    )
    .await
    .expect("add_reaction");
}

async fn set_reaction_pref(client: &TestClient, value: &str) {
    client.activate();
    pollis_core::commands::user::save_preferences(
        client.user_id().to_string(),
        serde_json::json!({ "reaction_notifications": value }).to_string(),
        &client.state,
    )
    .await
    .expect("save_preferences");
}

/// `user`'s reaction handles, oldest first.
async fn reaction_handles(user: &str) -> Vec<String> {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    let mut rows = conn
        .query(
            "SELECT handle FROM push_handle WHERE user_id = ?1 AND kind = 'reaction' ORDER BY rowid",
            libsql::params![user.to_string()],
        )
        .await
        .expect("push_handle read");
    let mut out = Vec::new();
    while let Some(r) = rows.next().await.expect("row") {
        out.push(r.get::<String>(0).unwrap());
    }
    out
}

/// The notification runs off the request path; wait for `user` to have `n` reaction handles,
/// then a moment more so a wrong extra one would show up too.
async fn settled_reaction_handles(user: &str, n: usize) -> Vec<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while reaction_handles(user).await.len() < n && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    reaction_handles(user).await
}

/// #2531: a reaction in a DM pushes the message's author (and only their phone that knows the
/// kind), the push resolves to "alice reacted ❤️ to “good job”", nobody is told about their
/// own reaction, re-adding the same reaction says nothing, and "Off" is silent.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_dm_reaction_pushes_the_author_only() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    register_reaction_phone(&alice, "ExponentPushToken[react-alice]").await;
    register_reaction_phone(&bob, "ExponentPushToken[react-bob]").await;

    let good_job = bob.send_channel_message_id(&dm, "good job").await;
    let mine = alice.send_channel_message_id(&dm, "thanks").await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    react(&alice, &good_job, "❤️").await;
    let handles = settled_reaction_handles(&bob_p.id, 1).await;
    assert_eq!(handles.len(), 1, "the author is pushed once");
    assert_eq!(crate::fake_expo::pushed_for(&handles), vec!["ExponentPushToken[react-bob]"]);
    assert!(reaction_handles(&alice_p.id).await.is_empty(), "nothing for the reactor");

    let out = headless(&bob, Some(handles[0].clone()), Duration::from_secs(20)).await;
    let shown = items(&out);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let item = &shown[0];
    assert_eq!(item.kind, fetch::KIND_REACTION);
    assert_eq!(item.conversation_id, dm);
    assert_eq!(item.message_id, good_job);
    assert_eq!(item.sender_name, alice_p.username);
    assert_eq!(item.sender_id.as_deref(), Some(alice_p.id.as_str()));
    assert_eq!(item.emoji.as_deref(), Some("❤️"));
    assert_eq!(item.body, "good job");
    assert!(item.is_dm && !item.muted && !item.read && !item.mention, "{item:?}");
    assert!(item.channel_name.is_none());

    // #2531: reading the DM afterwards, and the late, coalesced dismissal that follows, clear
    // bob's message pushes but never the reaction.
    bob.invoke_json(
        "mark_conversation_read",
        serde_json::json!({ "conversationId": dm, "userId": bob_p.id }),
    )
    .await;
    // The core's 2 s debounce, the DS's 2 s coalescing, then the `{d}`.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(
        !crate::fake_expo::dismissed_handles().is_empty(),
        "the read did clear bob's message pushes"
    );
    assert!(
        !crate::fake_expo::dismissed_handles().contains(&handles[0]),
        "a read must never put a reaction in a {{d}}"
    );

    // Your own reaction to your own message tells nobody.
    react(&alice, &mine, "👍").await;
    // The same reaction again (already there) tells nobody either.
    react(&alice, &good_job, "❤️").await;
    assert_eq!(settled_reaction_handles(&bob_p.id, 2).await.len(), 1);
    assert!(reaction_handles(&alice_p.id).await.is_empty());

    // "Off": silent.
    set_reaction_pref(&bob, "off").await;
    let another = bob.send_channel_message_id(&dm, "another").await;
    alice.fetch_dm_messages(&dm).await;
    react(&alice, &another, "🎉").await;
    assert_eq!(settled_reaction_handles(&bob_p.id, 2).await.len(), 1, "off is silent");
}

/// #2531: in a group channel a reaction pushes only with "Direct messages and channels", and a
/// muted channel stays silent even then.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_channel_reaction_pushes_only_with_all_and_never_when_muted() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let group_id = alice.create_group("Reactions").await;
    alice.invite(&group_id, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.poll().await;
    let general = alice.general_channel_id(&group_id).await;
    bob.ingest_channel(&general).await;
    // The sidebar listing names the channel locally, as the app does at launch.
    bob.invoke_json("list_user_groups_with_channels", serde_json::json!({ "userId": bob_p.id })).await;
    register_reaction_phone(&bob, "ExponentPushToken[react-bob-ch]").await;

    let first = bob.send_channel_message_id(&general, "first").await;
    alice.ingest_channel(&general).await;
    react(&alice, &first, "❤️").await;
    assert!(settled_reaction_handles(&bob_p.id, 1).await.is_empty(), "the default is DMs only");

    set_reaction_pref(&bob, "all").await;
    let second = bob.send_channel_message_id(&general, "second").await;
    alice.ingest_channel(&general).await;
    react(&alice, &second, "🔥").await;
    let handles = settled_reaction_handles(&bob_p.id, 1).await;
    assert_eq!(handles.len(), 1, "\"all\" includes channels");
    assert_eq!(crate::fake_expo::pushed_for(&handles), vec!["ExponentPushToken[react-bob-ch]"]);
    let shown = items(&headless(&bob, Some(handles[0].clone()), Duration::from_secs(20)).await);
    let item = shown.first().expect("one item");
    assert_eq!(item.kind, fetch::KIND_REACTION);
    assert!(!item.is_dm);
    assert_eq!(item.channel_name.as_deref(), Some("General"));
    assert!(item.conversation_title.as_deref().is_some_and(|t| t.ends_with("#General")), "{item:?}");
    assert_eq!(item.body, "second");

    bob.invoke_json(
        "set_channel_muted",
        serde_json::json!({ "userId": bob_p.id, "channelId": general, "muted": true }),
    )
    .await;
    let third = bob.send_channel_message_id(&general, "third").await;
    alice.ingest_channel(&general).await;
    react(&alice, &third, "👀").await;
    assert_eq!(settled_reaction_handles(&bob_p.id, 2).await.len(), 1, "a muted channel is silent");
}

/// #2531: the mobile reaction-push check's own sequence, end to end. A phone install whose push
/// token moved from an earlier account (#2219), a DM the phone opened and the peer accepted, the
/// phone's two messages, 30 filler messages from the peer that the phone reads, then one
/// reaction on each message. Both reactions are pushed to the phone, in the same envelope as a
/// rich Android message push (data-only `{h}`, high priority), and the decision counts say so.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_reaction_push_harness_sequence_pushes_both_reactions() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut earlier = TestClient::new().await;
    let mut peer = TestClient::new().await;
    let mut phone = TestClient::new().await;
    let _ = earlier.sign_up("earlier@test.local").await;
    let peer_p = peer.sign_up("peer@test.local").await;
    let phone_p = phone.sign_up("phone@test.local").await;
    set_content(&phone, "full").await;

    // The install's token belonged to an earlier account; the install secret moves it.
    const TOKEN: &str = "ExponentPushToken[react-harness]";
    let secret = pollis_core::commands::push::new_push_install_secret();
    let caps = vec!["rich".to_string(), "dm_request".to_string(), "reaction".to_string()];
    for who in [&earlier, &phone] {
        who.activate();
        pollis_core::commands::push::register_push_token(
            who.user_id().to_string(),
            TOKEN.to_string(),
            "android".to_string(),
            caps.clone(),
            Some(secret.clone()),
            &who.state,
        )
        .await
        .expect("register push token");
    }

    // The phone opens the DM (a request); the peer accepts it.
    let dm = phone.create_dm(&[phone_p.id.as_str(), peer_p.id.as_str()]).await;
    peer.accept_dm_request(&dm).await;
    let good_job = phone.send_channel_message_id(&dm, "good job").await;
    let second = phone.send_channel_message_id(&dm, "second one").await;
    peer.fetch_dm_messages(&dm).await;
    for n in 1..=30 {
        peer.send_channel_message(&dm, &format!("filler {n}")).await;
    }
    phone.fetch_dm_messages(&dm).await;
    phone.invoke_json(
        "mark_conversation_read",
        serde_json::json!({ "conversationId": dm, "userId": phone_p.id }),
    )
    .await;
    // The read's debounce and dismissal coalescing, as on the phone.
    tokio::time::sleep(Duration::from_secs(5)).await;

    let before = pollis_delivery::reaction_notify::stats().snapshot();
    react(&peer, &good_job, "❤️").await;
    react(&peer, &second, "🎉").await;
    let handles = settled_reaction_handles(&phone_p.id, 2).await;
    assert_eq!(handles.len(), 2, "both reactions are pushed");
    assert_eq!(crate::fake_expo::pushed_for(&handles), vec![TOKEN.to_string(), TOKEN.to_string()]);
    for push in crate::fake_expo::sent_for(&handles) {
        assert_eq!(push["priority"], "high", "{push}");
        assert!(push.get("title").is_none() && push.get("notification").is_none(), "data-only: {push}");
        assert_eq!(push["data"].as_object().map(|o| o.len()), Some(1), "only {{h}}: {push}");
    }
    assert!(!crate::fake_expo::dismissed_handles().iter().any(|h| handles.contains(h)));
    let after = pollis_delivery::reaction_notify::stats().snapshot();
    let pushed = |v: &serde_json::Value| v["outcomes"]["pushed"].as_u64().unwrap_or(0);
    assert_eq!(pushed(&after) - pushed(&before), 2);

    // And the phone's fetch shows each.
    for (h, text) in [(&handles[0], "good job"), (&handles[1], "second one")] {
        let shown = items(&headless(&phone, Some(h.clone()), Duration::from_secs(20)).await);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].kind, fetch::KIND_REACTION);
        assert_eq!(shown[0].body, text);
        assert!(!shown[0].muted, "{shown:?}");
    }
}

/// A push that lands after its conversation was read: the DS says the handle was dismissed,
/// nothing in the answer is left to show, so the fetch says `dismissed` and hosts post nothing.
/// A push for a message not yet read is not.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_push_after_the_read_says_dismissed() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    alice.send_channel_message(&dm, "read before the push lands").await;
    // The push for it, minted when it was sent; its delivery is late.
    let late = handle_for(&bob_p.id, &dm, "dm").await;
    bob.fetch_dm_messages(&dm).await;
    // The read's report covers handles minted before it (its age rounds up, plus a second).
    tokio::time::sleep(Duration::from_secs(3)).await;
    bob.invoke_json(
        "mark_conversation_read",
        serde_json::json!({ "conversationId": dm, "userId": bob_p.id }),
    )
    .await;
    let remote = writable_remote().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let conn = remote.conn().await.unwrap();
        let mut rows = conn
            .query(
                "SELECT dismissed_at IS NOT NULL FROM push_handle WHERE handle = ?1",
                libsql::params![late.clone()],
            )
            .await
            .unwrap();
        let done = rows.next().await.unwrap().is_some_and(|r| r.get::<i64>(0).unwrap() != 0);
        if done {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the read never dismissed the handle");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let out = headless(&bob, Some(late), Duration::from_secs(20)).await;
    let Outcome::Ok { items, dismissed, .. } = &out else {
        panic!("fetch failed: {out:?}");
    };
    assert!(*dismissed, "{out:?}");
    assert!(items.iter().all(|i| i.muted), "{items:?}");
    let json: serde_json::Value = serde_json::from_str(&out.to_json()).unwrap();
    assert_eq!(json["dismissed"], true);

    // A message not read yet: its push is live, and the answer is not dismissed.
    alice.send_channel_message(&dm, "not read yet").await;
    let live = handle_for(&bob_p.id, &dm, "dm").await;
    let out = headless(&bob, Some(live), Duration::from_secs(20)).await;
    let Outcome::Ok { items, dismissed, .. } = &out else {
        panic!("fetch failed: {out:?}");
    };
    assert!(!*dismissed, "{out:?}");
    assert!(items.iter().any(|i| i.body == "not read yet" && !i.muted), "{items:?}");
}

/// The handle the DS mints for `message_id` (#2056), as a send does.
async fn message_handle_for(user_id: &str, conversation_id: &str, message_id: &str) -> String {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    let message = pollis_delivery::push::PushMessage {
        id: message_id.to_string(),
        sent_at: chrono::Utc::now().to_rfc3339(),
    };
    pollis_delivery::push::mint_push_handles_for(
        &conn,
        &[user_id.to_string()],
        conversation_id,
        "dm",
        Some(&message),
    )
    .await[user_id]
        .clone()
}

/// A burst: two messages back to back, two pushes. The first fetch shows both; the second
/// push's own message was among them, so its fetch says `covered` with no items (no generic
/// "New message" after the banner that already showed it). A message the app stored itself and
/// never offered is not covered.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_second_push_of_a_burst_is_covered_by_the_first() {
    wipe().await;
    let _mobile = MobileBuild::on();
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let bob_p = bob.sign_up("bob@test.local").await;
    set_content(&bob, "full").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.fetch_dm_messages(&dm).await;
    bob.fetch_dm_messages(&dm).await;

    let m1 = alice.send_channel_message_id(&dm, "first of two").await;
    let m2 = alice.send_channel_message_id(&dm, "second of two").await;
    let h1 = message_handle_for(&bob_p.id, &dm, &m1).await;
    let h2 = message_handle_for(&bob_p.id, &dm, &m2).await;

    let out = headless(&bob, Some(h1), Duration::from_secs(20)).await;
    let Outcome::Ok { items, covered, .. } = &out else { panic!("{out:?}") };
    assert_eq!(items.len(), 2, "the first push shows both: {items:?}");
    assert!(!*covered);

    let out = headless(&bob, Some(h2), Duration::from_secs(20)).await;
    let Outcome::Ok { items, covered, dismissed, .. } = &out else { panic!("{out:?}") };
    assert!(items.is_empty(), "{items:?}");
    assert!(*covered, "its message was already shown: {out:?}");
    assert!(!*dismissed, "unread, so not dismissed");
    let json: serde_json::Value = serde_json::from_str(&out.to_json()).unwrap();
    assert_eq!(json["covered"], true);

    // Stored by the app, never offered by a fetch: shown once (the fallback), not covered.
    let m3 = alice.send_channel_message_id(&dm, "the app had it").await;
    bob.fetch_dm_messages(&dm).await;
    let h3 = message_handle_for(&bob_p.id, &dm, &m3).await;
    let out = headless(&bob, Some(h3), Duration::from_secs(20)).await;
    let Outcome::Ok { items, covered, .. } = &out else { panic!("{out:?}") };
    assert!(!*covered, "{out:?}");
    assert!(items.iter().any(|i| i.message_id == m3), "{items:?}");
}
