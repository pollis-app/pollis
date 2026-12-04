//! #2158: what a stored group's rows say, through the real catch-up path.
//!
//! - A group whose rows are present and cannot be read holds everything (no replay, no join
//!   over it, no cursor moved, no placeholder), and reads again once its rows do.
//! - A group whose tree alone is gone, as a delete interrupted between its rows leaves it,
//!   still recovers through the join gate (it is no group), never by replaying it.
//! - A JSON tree row an older build wrote loads and works, and is rewritten compact.
//! - An idle catch-up pass decodes the tree only where it must.

use crate::harness::{
    arm_ds_fault, ds_head_epoch, ds_head_generation, expect_losses, local_generation_of,
    republish_key_packages, set_current_suite, wipe, writable_remote, DsFault, TestClient,
    SUITE_LEGACY,
};
use pollis_core::signal::mls_storage::{counters, tree_rows};
use pollis_lib::commands::auth::UserProfile;
use serial_test::serial;

fn contents(msgs: &[serde_json::Value]) -> Vec<&str> {
    msgs.iter().filter_map(|m| m["content"].as_str()).collect()
}

fn placeholders(msgs: &[serde_json::Value]) -> Vec<&serde_json::Value> {
    msgs.iter()
        .filter(|m| m["undecryptable"].as_bool() == Some(true))
        .collect()
}

/// The reasons of `client`'s placeholders in `conversation_id` (`message.undecryptable`).
async fn placeholder_reasons(client: &TestClient, conversation_id: &str) -> Vec<String> {
    let guard = client.state.local_db.lock().await;
    let conn = guard.as_ref().expect("signed in").conn();
    let mut stmt = conn
        .prepare("SELECT undecryptable FROM message WHERE conversation_id = ?1 AND undecryptable IS NOT NULL")
        .expect("prepare");
    stmt.query_map([conversation_id], |r| r.get::<_, String>(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

async fn add_member(admin: &TestClient, group_id: &str, channel_id: &str, member: &TestClient, profile: &UserProfile) {
    admin.invite(group_id, &profile.username).await;
    let invite_id = member.first_pending_invite().await.expect("pending invite")["id"]
        .as_str()
        .expect("invite id")
        .to_string();
    member.accept_invite(&invite_id).await;
    member.poll().await;
    admin.process_commits_for(channel_id).await;
}

/// Alice's group with Bob in it, both caught up.
async fn two_members(name: &str) -> (TestClient, TestClient, String, String) {
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let group_id = alice.create_group(name).await;
    let channel_id = alice.general_channel_id(&group_id).await;
    add_member(&alice, &group_id, &channel_id, &bob, &bob_p).await;
    alice.send_channel_message(&channel_id, "hello").await;
    let seen = bob.fetch_channel_messages(&channel_id).await;
    assert!(contents(&seen).contains(&"hello"), "{seen:#?}");
    (alice, bob, group_id, channel_id)
}

async fn tree_row(client: &TestClient, group_id: &str) -> Option<Vec<u8>> {
    tree_row_at(client, group_id, 0).await
}

async fn set_tree_row(client: &TestClient, group_id: &str, bytes: &[u8]) {
    set_tree_row_at(client, group_id, 0, bytes).await
}

async fn tree_row_at(client: &TestClient, group_id: &str, generation: i64) -> Option<Vec<u8>> {
    let guard = client.state.local_db.lock().await;
    tree_rows::get(guard.as_ref().expect("signed in").conn(), group_id, generation)
}

async fn set_tree_row_at(client: &TestClient, group_id: &str, generation: i64, bytes: &[u8]) {
    let guard = client.state.local_db.lock().await;
    tree_rows::set(guard.as_ref().expect("signed in").conn(), group_id, generation, bytes);
}

/// A damaged compact body: rows present, tree unreadable.
const DAMAGED: [u8; 5] = [0x00, 0x01, 0xff, 0xff, 0xff];

/// Move the suite off `SUITE_LEGACY`, as a release does, and let both devices publish
/// KeyPackages in the new one (`pq_migration`'s `ship_the_new_build`).
async fn ship_the_new_build(clients: [&TestClient; 2]) {
    set_current_suite(None);
    for client in clients {
        republish_key_packages(client).await;
    }
}

/// The highest cursor `user_id` reported for `conversation_id`.
async fn cursor(conversation_id: &str, user_id: &str) -> Option<i64> {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT MAX(last_seq) FROM conversation_watermark WHERE conversation_id = ?1 AND user_id = ?2",
            libsql::params![conversation_id.to_string(), user_id.to_string()],
        )
        .await
        .expect("watermark query");
    match rows.next().await {
        Ok(Some(r)) => r.get::<Option<i64>>(0).unwrap_or(None),
        _ => None,
    }
}

/// The seq of the newest envelope in `conversation_id`.
async fn newest_seq(conversation_id: &str) -> i64 {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT MAX(seq) FROM message_envelope WHERE conversation_id = ?1",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("envelope query");
    rows.next().await.expect("row").expect("row").get::<i64>(0).expect("seq")
}

/// Rows present, tree undecodable (a damaged compact body here; a damaged JSON row reads the
/// same way): every path holds, and nothing is lost once the rows read again.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_unreadable_group_holds_everything_until_it_reads_again() {
    wipe().await;
    let (alice, bob, group_id, channel_id) = two_members("Unreadable").await;
    let good = tree_row(&bob, &group_id).await.expect("bob's tree row");
    let head = ds_head_epoch(&group_id).await;
    // What bob had handled before the damage: his cursor may reach the DS up to here (it is
    // owed, #2160, and rides on his next request), never past it.
    let handled = newest_seq(&channel_id).await;

    let damaged = [0x00u8, 0x01, 0xff, 0xff, 0xff];
    set_tree_row(&bob, &group_id, &damaged).await;
    alice.send_channel_message(&channel_id, "sent while unreadable").await;
    let sealed = newest_seq(&channel_id).await;

    // Every entry point: a channel read, a launch sweep, a bare replay, a join attempt, a forget.
    let msgs = bob.fetch_channel_messages(&channel_id).await;
    bob.sweep().await;
    pollis_core::commands::mls::process_pending_commits_inner(&bob.state, &group_id, bob.user_id())
        .await
        .expect("replay");
    pollis_core::commands::mls::external_join_group(&bob.state, &group_id, bob.user_id())
        .await
        .expect("an external join stands down");
    pollis_core::commands::mls::forget_local_mls_group(&bob.state, &group_id)
        .await
        .expect("a forget keeps the rows");

    assert!(!contents(&msgs).contains(&"sent while unreadable"), "{msgs:#?}");
    assert!(placeholders(&msgs).is_empty(), "no placeholder for a held envelope: {msgs:#?}");
    assert_eq!(tree_row(&bob, &group_id).await.as_deref(), Some(&damaged[..]), "rows kept as they were");
    assert_eq!(ds_head_epoch(&group_id).await, head, "no join or commit over the group");
    let held_at = cursor(&channel_id, bob.user_id()).await;
    assert!(held_at.is_none_or(|c| c <= handled), "the cursor did not pass the held envelope: {held_at:?}");
    assert!(handled < sealed);

    // A build that reads the rows again delivers what was held.
    set_tree_row(&bob, &group_id, &good).await;
    let msgs = bob.fetch_channel_messages(&channel_id).await;
    assert!(contents(&msgs).contains(&"sent while unreadable"), "{msgs:#?}");
    assert!(placeholders(&msgs).is_empty(), "{msgs:#?}");
    // The cursor that read owes rides on bob's next request (#2160).
    bob.fetch_channel_messages(&channel_id).await;
    assert!(cursor(&channel_id, bob.user_id()).await.is_some_and(|c| c >= sealed));
}

/// A delete killed between its Tree row and its GroupContext row leaves the context and
/// state behind. That is no group: the pass recovers through the join gate (an external
/// join here). It never replays the remains, so the envelope at the lost epoch is never
/// "attempted" against a missing group.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_tree_lost_mid_delete_recovers_through_the_join_gate() {
    wipe().await;
    // The envelope sealed at the epoch whose keys went with the tree cannot be opened.
    expect_losses();
    let (alice, bob, group_id, channel_id) = two_members("HalfDeleted").await;
    let head = ds_head_epoch(&group_id).await;
    {
        let guard = bob.state.local_db.lock().await;
        tree_rows::delete(guard.as_ref().expect("signed in").conn(), &group_id, 0);
    }
    alice.send_channel_message(&channel_id, "sealed at the lost epoch").await;

    let msgs = bob.fetch_channel_messages(&channel_id).await;
    assert_eq!(ds_head_epoch(&group_id).await, head + 1, "bob re-joined by external commit");
    assert!(tree_row(&bob, &group_id).await.is_some(), "bob holds the group again");
    let reasons = placeholder_reasons(&bob, &channel_id).await;
    assert!(
        !reasons.iter().any(|r| r == "failed"),
        "no envelope was tried against a group that is not there: {reasons:?} {msgs:#?}"
    );

    alice.send_channel_message(&channel_id, "after the recovery").await;
    let msgs = bob.fetch_channel_messages(&channel_id).await;
    assert!(contents(&msgs).contains(&"after the recovery"), "{msgs:#?}");
}

/// A JSON tree row an older build wrote loads under this one: Bob reads, sends and applies a
/// commit over it with nothing lost, and the commit rewrites it compact.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_json_tree_row_from_an_older_build_reads_and_works() {
    wipe().await;
    let (alice, bob, group_id, channel_id) = two_members("Compact").await;
    assert_eq!(tree_row(&bob, &group_id).await.expect("row")[0], 0x00, "this build writes compact");
    {
        let guard = bob.state.local_db.lock().await;
        tree_rows::rewrite_json(guard.as_ref().expect("signed in").conn(), &group_id, 0);
    }
    assert_eq!(tree_row(&bob, &group_id).await.expect("row")[0], b'{');

    alice.send_channel_message(&channel_id, "to a compact tree").await;
    bob.send_channel_message(&channel_id, "from a compact tree").await;
    let mut carol = TestClient::new().await;
    let carol_p = carol.sign_up("carol@test.local").await;
    add_member(&alice, &group_id, &channel_id, &carol, &carol_p).await;
    alice.send_channel_message(&channel_id, "after a commit").await;

    let bob_msgs = bob.fetch_channel_messages(&channel_id).await;
    for want in ["to a compact tree", "from a compact tree", "after a commit"] {
        assert!(contents(&bob_msgs).contains(&want), "{want}: {bob_msgs:#?}");
    }
    let alice_msgs = alice.fetch_channel_messages(&channel_id).await;
    assert!(contents(&alice_msgs).contains(&"from a compact tree"), "{alice_msgs:#?}");
    assert_eq!(tree_row(&bob, &group_id).await.expect("row")[0], 0x00, "the commit wrote it compact");
}

/// An idle catch-up decodes the tree only where a full load decides something: the
/// held-before check, the replay start, the recovery gate and the applied-epoch report. The
/// GroupInfo backstop, the dangling-commit clear and the pin/file re-wraps read the head.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_idle_catch_up_decodes_the_tree_four_times() {
    wipe().await;
    let (_alice, bob, _group_id, channel_id) = two_members("Idle").await;
    // Settle: the first idle pass may still publish or report something.
    bob.ingest_channel(&channel_id).await;
    let before = counters::tree_reads_all_threads();
    bob.ingest_channel(&channel_id).await;
    let loads = counters::tree_reads_all_threads() - before;
    assert_eq!(loads, 4, "full group loads in an idle catch-up pass");
}

/// A migration moved the group to generation 1 and Bob's Welcome was lost, while Bob's
/// generation 0 cannot be read. No external join takes him onto generation 1 (that would
/// leave generation 0's unread mail behind for good), whichever path asks for one. Once his
/// rows read again he reads what generation 0 held and then reaches generation 1.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_external_join_never_leaves_an_unreadable_lineage_behind() {
    wipe().await;
    set_current_suite(Some(SUITE_LEGACY));
    let (alice, bob, group_id, channel_id) = two_members("JoinPastUnreadable").await;
    let own = bob.send_channel_message_id(&channel_id, "bob before").await;
    alice.fetch_channel_messages(&channel_id).await;
    alice.send_channel_message(&channel_id, "pre").await;
    let good = tree_row(&bob, &group_id).await.expect("bob's tree row");
    set_tree_row(&bob, &group_id, &DAMAGED).await;
    let bob_cursor = cursor(&channel_id, bob.user_id()).await;

    ship_the_new_build([&alice, &bob]).await;
    arm_ds_fault(DsFault::DropWelcome);
    alice.sweep().await;
    assert_eq!(ds_head_generation(&group_id).await, 1, "the migration landed");
    let head = ds_head_epoch(&group_id).await;

    pollis_core::commands::mls::external_join_group(&bob.state, &group_id, bob.user_id())
        .await
        .expect("an external join stands down");
    // An edit asks for a repair join when no group is held.
    let _ = bob
        .invoke_try(
            "edit_message",
            serde_json::json!({
                "conversationId": channel_id,
                "messageId": own,
                "userId": bob.user_id(),
                "newContent": "edited while unreadable",
            }),
        )
        .await;

    assert_eq!(local_generation_of(&bob, &group_id).await, 0, "bob stays on generation 0");
    assert_eq!(ds_head_epoch(&group_id).await, head, "no join commit on generation 1");
    assert_eq!(tree_row(&bob, &group_id).await.as_deref(), Some(&DAMAGED[..]), "rows kept");
    assert_eq!(cursor(&channel_id, bob.user_id()).await, bob_cursor, "the cursor did not move");

    set_tree_row(&bob, &group_id, &good).await;
    bob.sweep().await;
    let msgs = bob.fetch_channel_messages(&channel_id).await;
    assert!(contents(&msgs).contains(&"pre"), "{msgs:#?}");
    assert!(placeholders(&msgs).is_empty(), "{msgs:#?}");
    assert_eq!(local_generation_of(&bob, &group_id).await, 1, "then bob reaches generation 1");
}

/// Bob's Welcome into generation 1 is applied (stored, not adopted) and that generation's
/// tree cannot be read. No hop takes him there, by adoption or by external join; generation
/// 0 is kept and nothing sealed on generation 1 is passed. Once it reads, he adopts it and
/// reads what was sealed there.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_generation_hop_never_passes_an_unreadable_successor() {
    wipe().await;
    set_current_suite(Some(SUITE_LEGACY));
    let (alice, bob, group_id, channel_id) = two_members("HopPastUnreadable").await;
    ship_the_new_build([&alice, &bob]).await;
    alice.sweep().await;
    assert_eq!(ds_head_generation(&group_id).await, 1, "the migration landed");
    pollis_core::commands::mls::drain_welcomes_without_follow_up(&bob.state, bob.user_id())
        .await
        .expect("drain");
    assert_eq!(local_generation_of(&bob, &group_id).await, 0, "stored, not adopted");
    let good = tree_row_at(&bob, &group_id, 1).await.expect("bob's generation-1 tree");
    set_tree_row_at(&bob, &group_id, 1, &DAMAGED).await;

    alice.send_channel_message(&channel_id, "on generation 1").await;
    let sealed = newest_seq(&channel_id).await;
    let head = ds_head_epoch(&group_id).await;
    bob.sweep().await;
    let msgs = bob.fetch_channel_messages(&channel_id).await;

    assert_eq!(local_generation_of(&bob, &group_id).await, 0, "no hop");
    assert!(tree_row_at(&bob, &group_id, 0).await.is_some(), "generation 0 kept");
    assert_eq!(tree_row_at(&bob, &group_id, 1).await.as_deref(), Some(&DAMAGED[..]), "rows kept");
    assert_eq!(ds_head_epoch(&group_id).await, head, "no external join on generation 1");
    assert!(!contents(&msgs).contains(&"on generation 1"), "{msgs:#?}");
    assert!(placeholders(&msgs).is_empty(), "{msgs:#?}");
    assert!(cursor(&channel_id, bob.user_id()).await.is_none_or(|c| c < sealed), "cursor not past it");

    set_tree_row_at(&bob, &group_id, 1, &good).await;
    bob.sweep().await;
    let msgs = bob.fetch_channel_messages(&channel_id).await;
    assert_eq!(local_generation_of(&bob, &group_id).await, 1, "adopted once it reads");
    assert!(contents(&msgs).contains(&"on generation 1"), "{msgs:#?}");
    assert!(placeholders(&msgs).is_empty(), "{msgs:#?}");
}
