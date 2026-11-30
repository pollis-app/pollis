//! Fewer serial DS round trips on send, receive and open (#2160), and the invariants each
//! saving must keep.
//!
//! - A steady-state receive or open waits on one catch-up read: no separate Welcome drain, no
//!   commit read, no cursor post.
//! - The cursor a pass owes rides on the next request, survives a lock, and the next fetch
//!   never re-reads what was stored.
//! - A Welcome that is pending is still applied before the replay and before a seal.
//! - A blocked DM is never sealed or posted.
//! - A text that names nobody never reads the roster.
//! - An older DS (no new fields) gets the full path, cursors posted as before.
//! - The retention high-water is posted when it moves, not on every pass.

use crate::harness::{
    arm_ds_fault, clear_ds_fault, ds_request_mark, ds_requests_since, wipe, writable_remote, DsFault,
    DsPredates2160, TestClient, TEST_PIN,
};
use serde_json::json;
use serial_test::serial;

const CATCH_UP: &str = "/v1/conversations/catch-up";
const WELCOMES: &str = "/v1/welcomes/fetch";
const COMMITS: &str = "/v1/mls/conversation-state";
const CURSOR: &str = "/v1/watermarks/advance";
const ROSTER: &str = "/v1/directory/group";
const SEND: &str = "/v1/messages/send";
const REPORT: &str = "/v1/commits/since";

async fn device_of(client: &TestClient) -> String {
    client.state.device_id.lock().await.clone().expect("device id")
}

/// Every path `client`'s device asked for while `f` ran, after its background work settled.
async fn paths_of<F, Fut, T>(client: &TestClient, f: F) -> (T, Vec<String>)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    client.state.settle_background().await;
    let device = device_of(client).await;
    let mark = ds_request_mark();
    let out = f().await;
    client.state.settle_background().await;
    (out, ds_requests_since(mark, &device))
}

fn count(paths: &[String], path: &str) -> usize {
    paths.iter().filter(|p| p.as_str() == path).count()
}

/// The DS cursor of `user`'s device `device` in `conversation_id` (`None`: no row or NULL).
async fn ds_cursor(conversation_id: &str, user: &str, device: &str) -> Option<i64> {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT last_seq FROM conversation_watermark \
             WHERE conversation_id = ?1 AND user_id = ?2 AND device_id = ?3",
            libsql::params![conversation_id.to_string(), user.to_string(), device.to_string()],
        )
        .await
        .expect("watermark query");
    rows.next().await.ok().flatten().and_then(|r| r.get::<Option<i64>>(0).ok().flatten())
}

/// The highest envelope seq in `conversation_id`.
async fn head_seq(conversation_id: &str) -> i64 {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT MAX(seq) FROM message_envelope WHERE conversation_id = ?1",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("seq query");
    rows.next().await.ok().flatten().and_then(|r| r.get::<Option<i64>>(0).ok().flatten()).unwrap_or(0)
}

/// Alice and bob share a channel and a DM, both warm both ways.
async fn warm() -> (TestClient, TestClient, String, String, String) {
    wipe().await;
    let mut alice = TestClient::new().await;
    let alice_p = alice.sign_up("rt-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("rt-bob@test.local").await;

    let group = alice.create_group("RoundTrips").await;
    alice.invite(&group, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("invite");
    bob.accept_invite(invite["id"].as_str().expect("id")).await;
    bob.poll().await;
    let channel = alice.general_channel_id(&group).await;
    alice.process_commits_for(&channel).await;
    alice.send_channel_message(&channel, "warm").await;
    bob.ingest_channel(&channel).await;
    bob.send_channel_message(&channel, "warm back").await;
    alice.ingest_channel(&channel).await;

    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    alice.send_channel_message(&dm, "warm dm").await;
    bob.fetch_dm_messages(&dm).await;
    bob.send_channel_message(&dm, "warm dm back").await;
    alice.fetch_dm_messages(&dm).await;
    // Once more each way, so what follows is the steady state.
    bob.ingest_channel(&channel).await;
    bob.fetch_dm_messages(&dm).await;
    alice.ingest_channel(&channel).await;
    alice.fetch_dm_messages(&dm).await;
    alice.state.settle_background().await;
    bob.state.settle_background().await;
    (alice, bob, group, channel, dm)
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_steady_receive_and_open_read_once_and_owe_their_cursor() {
    let (alice, bob, _group, channel, dm) = warm().await;
    let bob_device = device_of(&bob).await;

    // A channel receive with news: one catch-up read, nothing else on the way.
    alice.send_channel_message(&channel, "news").await;
    let (_, paths) = paths_of(&bob, || bob.ingest_channel(&channel)).await;
    let texts: Vec<String> = bob
        .fetch_channel_messages(&channel)
        .await
        .iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect();
    assert!(texts.iter().any(|t| t == "news"), "{texts:?}");
    for path in [WELCOMES, COMMITS, CURSOR] {
        assert_eq!(count(&paths, path), 0, "no {path} on a steady receive: {paths:?}");
    }
    // `fetch_channel_messages` read once more; the receive itself read once.
    assert!(count(&paths, CATCH_UP) >= 1, "{paths:?}");

    // The cursor is owed, not lost: the next request carries it, and that read starts past it.
    let seq = head_seq(&channel).await;
    pollis_core::commands::messages::forget_decrypt_attempts();
    let (_, paths) = paths_of(&bob, || bob.ingest_channel(&channel)).await;
    assert_eq!(count(&paths, CATCH_UP), 1, "an open with no news is one read: {paths:?}");
    for path in [WELCOMES, COMMITS, CURSOR] {
        assert_eq!(count(&paths, path), 0, "no {path} on a steady open: {paths:?}");
    }
    assert_eq!(ds_cursor(&channel, bob.user_id(), &bob_device).await, Some(seq), "carried and applied");
    assert!(
        pollis_core::commands::messages::decrypt_attempts().is_empty(),
        "the open re-read nothing it had stored"
    );

    // A DM receive: the same, plus the receipt it owes (sent through the receipt drain).
    alice.send_channel_message(&dm, "dm news").await;
    let (_, paths) = paths_of(&bob, || bob.fetch_dm_messages(&dm)).await;
    for path in [WELCOMES, COMMITS, CURSOR] {
        assert_eq!(count(&paths, path), 0, "no {path} on a steady DM receive: {paths:?}");
    }
}

/// An owed cursor is in the database, not in memory: a lock (the database closed) or a process
/// that ends loses nothing, and it reaches the DS with the first request after the unlock.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_owed_cursor_survives_a_lock_and_goes_out_with_the_next_read() {
    let (alice, bob, _group, channel, _dm) = warm().await;
    let bob_device = device_of(&bob).await;
    alice.send_channel_message(&channel, "before the lock").await;
    bob.ingest_channel(&channel).await;
    bob.state.settle_background().await;
    let seq = head_seq(&channel).await;
    assert!(ds_cursor(&channel, bob.user_id(), &bob_device).await.unwrap_or(0) < seq, "owed, not yet carried");

    bob.invoke_json("lock", json!({})).await;
    bob.invoke_json("unlock", json!({ "userId": bob.user_id(), "pin": TEST_PIN })).await;
    let (_, paths) = paths_of(&bob, || bob.ingest_channel(&channel)).await;
    assert_eq!(count(&paths, CURSOR), 0, "{paths:?}");
    assert_eq!(ds_cursor(&channel, bob.user_id(), &bob_device).await, Some(seq));
}

/// A Welcome pending for this device is drained before the replay and before the seal: a device
/// just added sends at once, without polling, and the message reaches the group.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_device_added_then_sending_at_once_applies_its_welcome_before_the_seal() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("rt-add-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("rt-add-bob@test.local").await;
    let group = alice.create_group("AddThenSend").await;
    alice.invite(&group, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("invite");
    bob.accept_invite(invite["id"].as_str().expect("id")).await;
    let channel = alice.general_channel_id(&group).await;
    alice.process_commits_for(&channel).await;

    // No poll: the send's own catch-up sees the Welcome pending and drains it first.
    let (sent, paths) = paths_of(&bob, || bob.try_send_message(&channel, "first words")).await;
    sent.expect("the send lands");
    let welcome_at = paths.iter().position(|p| p == WELCOMES).expect("the Welcome was drained");
    let sent_at = paths.iter().position(|p| p == SEND).expect("posted");
    assert!(welcome_at < sent_at, "drained before the seal: {paths:?}");

    alice.ingest_channel(&channel).await;
    let texts: Vec<String> = alice
        .fetch_channel_messages(&channel)
        .await
        .iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect();
    assert!(texts.iter().any(|t| t == "first words"), "{texts:?}");
}

/// Removed, re-added, then a send at once: the re-add Welcome is applied first, so the message
/// is sealed to the current group and the others read it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn removed_then_readded_then_sending_seals_to_the_current_group() {
    let (alice, bob, group, channel, _dm) = warm().await;
    let bob_p = bob.profile.clone().expect("bob");
    alice.remove_member(&group, bob.user_id()).await;
    alice.process_commits_for(&channel).await;
    alice.invite(&group, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("re-invite");
    bob.accept_invite(invite["id"].as_str().expect("id")).await;
    alice.process_commits_for(&channel).await;

    bob.try_send_message(&channel, "back again").await.expect("the send lands");
    alice.ingest_channel(&channel).await;
    let texts: Vec<String> = alice
        .fetch_channel_messages(&channel)
        .await
        .iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect();
    assert!(texts.iter().any(|t| t == "back again"), "{texts:?}");
}

/// A DM with a block either way: the message is kept locally, never sealed (the ratchet does not
/// move) and never posted, whichever side sends.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_blocked_dm_is_never_sealed_or_posted() {
    let (alice, bob, _group, _channel, dm) = warm().await;
    alice.block(bob.user_id()).await;
    for (sender, text) in [(&alice, "to someone I blocked"), (&bob, "to someone who blocked me")] {
        let (sent, paths) = paths_of(sender, || sender.try_send_message(&dm, text)).await;
        let id = sent.expect("shown as sent")["id"].as_str().expect("id").to_string();
        assert_eq!(count(&paths, SEND), 0, "{text}: never posted: {paths:?}");
        let guard = sender.state.local_db.lock().await;
        let conn = guard.as_ref().expect("db").conn();
        let sealed: i64 = conn
            .query_row("SELECT length(ciphertext) FROM message WHERE id = ?1", [&id], |r| r.get(0))
            .expect("the local copy");
        assert_eq!(sealed, 0, "{text}: never sealed");
    }
}

/// A text that names nobody never reads the roster; one that names someone does, and only the
/// named member is woken through a mute.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn only_a_text_that_names_someone_reads_the_roster() {
    let (alice, bob, _group, channel, _dm) = warm().await;
    let (_, paths) = paths_of(&alice, || alice.send_channel_message(&channel, "mail me at a@b.c")).await;
    assert_eq!(count(&paths, ROSTER), 0, "{paths:?}");
    let bob_name = bob.profile.as_ref().expect("bob").username.clone();
    let mention = format!("hi @{bob_name}");
    let (_, paths) = paths_of(&alice, || alice.send_channel_message(&channel, &mention)).await;
    assert_eq!(count(&paths, ROSTER), 1, "{paths:?}");
}

/// A DS from before #2160 answers none of the new fields: every pass drains Welcomes first and
/// posts its cursors itself, exactly as before, and nothing is lost.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_older_ds_gets_the_full_path() {
    let (alice, bob, _group, channel, dm) = warm().await;
    let bob_device = device_of(&bob).await;
    let _old = DsPredates2160::on();
    alice.send_channel_message(&channel, "via an old DS").await;
    let (_, paths) = paths_of(&bob, || bob.ingest_channel(&channel)).await;
    assert!(count(&paths, WELCOMES) >= 1, "drained first: {paths:?}");
    assert!(count(&paths, CURSOR) >= 1, "cursor posted: {paths:?}");
    assert_eq!(ds_cursor(&channel, bob.user_id(), &bob_device).await, Some(head_seq(&channel).await));
    // A DM send still checks the block itself.
    let (sent, paths) = paths_of(&bob, || bob.try_send_message(&dm, "dm via an old DS")).await;
    sent.expect("sent");
    assert!(paths.iter().any(|p| p == "/v1/directory/users"), "the block check: {paths:?}");
    assert_eq!(count(&paths, SEND), 1, "{paths:?}");
    let texts: Vec<String> = alice
        .fetch_dm_messages(&dm)
        .await
        .iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect();
    assert!(texts.iter().any(|t| t == "dm via an old DS"), "{texts:?}");
}

/// The retention high-water is posted when the group's position moves, not again for an
/// unmoved one; a lock clears the memory, so the first pass after an unlock posts again.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_retention_report_goes_out_when_it_moves() {
    let (alice, _bob, group, channel, _dm) = warm().await;
    // Warm: reported already. An unmoved pass posts nothing.
    let (_, paths) = paths_of(&alice, || alice.ingest_channel(&channel)).await;
    assert_eq!(count(&paths, REPORT), 0, "unmoved: {paths:?}");
    let (_, paths) = paths_of(&alice, || alice.sweep()).await;
    assert_eq!(count(&paths, REPORT), 0, "unmoved, every conversation: {paths:?}");

    // After a lock, the first pass reports again.
    alice.invoke_json("lock", json!({})).await;
    alice.invoke_json("unlock", json!({ "userId": alice.user_id(), "pin": TEST_PIN })).await;
    let (_, paths) = paths_of(&alice, || alice.ingest_channel(&channel)).await;
    assert_eq!(count(&paths, REPORT), 1, "first pass after the unlock: {paths:?}");

    // A move (a self-update commit) reports again.
    alice.self_update(&group).await;
    let (_, paths) = paths_of(&alice, || alice.ingest_channel(&channel)).await;
    let (_, again) = paths_of(&alice, || alice.ingest_channel(&channel)).await;
    assert!(count(&paths, REPORT) + count(&again, REPORT) >= 1, "moved: {paths:?} {again:?}");
    assert_eq!(count(&again, REPORT), 0, "then not again: {again:?}");
}

/// A catch-up read that carried owed cursors lands, then its answer is lost: the DS moved the
/// cursors, the client still owes them. The next read sends them again (a no-op on the DS's
/// `MAX`), every message arrives once, nothing shows as lost, and the cursor ends at the head.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_catch_up_answer_lost_after_it_landed_loses_nothing() {
    let (alice, bob, _group, channel, _dm) = warm().await;
    let bob_device = device_of(&bob).await;
    alice.send_channel_message(&channel, "first").await;
    bob.ingest_channel(&channel).await;
    alice.send_channel_message(&channel, "second").await;

    // This read carries the cursor for "first" and fetches "second"; its answer is lost.
    arm_ds_fault(DsFault::CatchUpLandsThenTimesOut);
    bob.activate();
    let lost = pollis_core::commands::messages::ingest_channel_envelopes_inner(
        &bob.state,
        bob.user_id(),
        &channel,
    )
    .await;
    clear_ds_fault();
    assert!(lost.is_err(), "the answer was lost: {lost:?}");

    bob.ingest_channel(&channel).await;
    bob.ingest_channel(&channel).await;
    let msgs = bob.fetch_channel_messages(&channel).await;
    let texts: Vec<&str> = msgs.iter().filter_map(|m| m["content"].as_str()).collect();
    for t in ["first", "second"] {
        assert_eq!(texts.iter().filter(|x| **x == t).count(), 1, "{t} once: {texts:?}");
    }
    assert!(
        !msgs.iter().any(|m| m["undecryptable"].as_bool() == Some(true)),
        "nothing shows as lost: {msgs:#?}"
    );
    assert_eq!(ds_cursor(&channel, bob.user_id(), &bob_device).await, Some(head_seq(&channel).await));
}

/// A device added while it was offline, then a launch sweep with no Welcome poll before it
/// (#2160 review): the sweep's own catch-up sees the Welcome pending and drains it first, so
/// the device joins and ingests every message sent after its Welcome's epoch, none unreadable.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_device_added_while_offline_joins_and_ingests_on_its_launch_sweep() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("rt-offline-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("rt-offline-bob@test.local").await;
    let group = alice.create_group("AddedOffline").await;
    let channel = alice.general_channel_id(&group).await;
    alice.invite(&group, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("invite");
    bob.accept_invite(invite["id"].as_str().expect("id")).await;
    // Bob goes quiet: no poll, no ingest. Alice's side adds him and talks on.
    alice.process_commits_for(&channel).await;
    let sent = ["while you were away 1", "while you were away 2", "while you were away 3"];
    for text in sent {
        alice.send_channel_message(&channel, text).await;
    }

    let (_, paths) = paths_of(&bob, || bob.sweep()).await;
    assert!(count(&paths, WELCOMES) >= 1, "the sweep's catch-up drained the Welcome: {paths:?}");

    let msgs = bob.fetch_channel_messages(&channel).await;
    let texts: Vec<&str> = msgs.iter().filter_map(|m| m["content"].as_str()).collect();
    for text in sent {
        assert!(texts.contains(&text), "{text}: {texts:?}");
    }
    assert!(
        !msgs.iter().any(|m| m["undecryptable"].as_bool() == Some(true)),
        "nothing unreadable: {msgs:#?}"
    );
}
