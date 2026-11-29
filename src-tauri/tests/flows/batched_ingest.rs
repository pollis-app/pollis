//! Batched catch-up ingest (#2174): one transaction per chunk of an epoch's run, and a failure
//! path that never drops a message.
//!
//! Each fault here ends a chunk's transaction the way SQLite does by itself on a full disk or an
//! I/O error (the whole transaction rolls back), or fails its `COMMIT`. Every test also runs under
//! `harness::assert_no_unexpected_loss`, so a placeholder anywhere fails it.

use std::time::Duration;

use crate::harness::{
    ds_head_epoch, ds_request_mark, ds_requests_since, local_generation_of, republish_key_packages, set_current_suite, wipe, writable_remote,
    TestClient, SUITE_LEGACY,
};
use pollis_core::commands::messages::test_hooks::{
    self, clear_ingest_faults, end_ingest_transaction, end_ingest_transaction_at,
    ingest_faults_left, set_ingest_chunk, Crash, RunSite, TxnEnd,
};
use serde_json::json;
use serial_test::serial;

/// Disarms every ingest fault when the test ends, however it ends.
struct Faults;

impl Drop for Faults {
    fn drop(&mut self) {
        clear_ingest_faults();
        test_hooks::disarm_crash();
        set_current_suite(None);
    }
}

fn contents(msgs: &[serde_json::Value]) -> Vec<String> {
    msgs.iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect()
}

fn placeholders(msgs: &[serde_json::Value]) -> usize {
    msgs.iter()
        .filter(|m| m["undecryptable"].as_bool() == Some(true))
        .count()
}

fn assert_once(who: &str, msgs: &[serde_json::Value], want: &[String]) {
    let got = contents(msgs);
    for w in want {
        let n = got.iter().filter(|g| *g == w).count();
        assert_eq!(n, 1, "{who}: {w:?} present {n} times (has {got:?})");
    }
    assert_eq!(placeholders(msgs), 0, "{who} shows a loss: {msgs:#?}");
}

/// Ids of local message rows with real content, in `conversation_id`.
async fn local_ids(c: &TestClient, conversation_id: &str) -> Vec<String> {
    let guard = c.state.local_db.lock().await;
    let conn = guard.as_ref().expect("signed in").conn();
    let mut st = conn
        .prepare("SELECT id FROM message WHERE conversation_id = ?1 AND undecryptable IS NULL")
        .expect("prepare");
    st.query_map([conversation_id], |r| r.get(0))
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
}

/// The cursor `reader` reported for `conversation_id`, if any.
async fn reported_cursor(reader: &TestClient, conversation_id: &str) -> Option<i64> {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT MAX(last_seq) FROM conversation_watermark \
             WHERE conversation_id = ?1 AND user_id = ?2",
            libsql::params![conversation_id.to_string(), reader.user_id().to_string()],
        )
        .await
        .expect("watermark query");
    match rows.next().await {
        Ok(Some(r)) => r.get::<Option<i64>>(0).unwrap_or(None),
        _ => None,
    }
}

/// No message envelope at or below `reader`'s reported cursor is missing locally: each is a
/// stored row, or a control frame (a receipt) this device recorded as opened.
async fn assert_cursor_passes_only_stored_rows(reader: &TestClient, conversation_id: &str) {
    reader.state.settle_background().await;
    let Some(cursor) = reported_cursor(reader, conversation_id).await else {
        return;
    };
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT id, sender_id FROM message_envelope \
             WHERE conversation_id = ?1 AND type = 'message' AND seq <= ?2 ORDER BY seq",
            libsql::params![conversation_id.to_string(), cursor],
        )
        .await
        .expect("envelope query");
    let mut passed: Vec<(String, String)> = Vec::new();
    while let Ok(Some(r)) = rows.next().await {
        passed.push((r.get::<String>(0).expect("id"), r.get::<String>(1).expect("sender")));
    }
    let mut held = local_ids(reader, conversation_id).await;
    {
        let guard = reader.state.local_db.lock().await;
        let conn = guard.as_ref().expect("signed in").conn();
        let mut st = conn.prepare("SELECT id FROM known_envelope").expect("prepare");
        held.extend(st.query_map([], |r| r.get::<_, String>(0)).expect("query").map(|r| r.expect("row")));
    }
    let missing: Vec<&String> = passed
        .iter()
        .filter(|(id, sender)| sender != reader.user_id() && !held.contains(id))
        .map(|(id, _)| id)
        .collect();
    assert!(
        missing.is_empty(),
        "the cursor (seq {cursor}) passed message(s) this device never stored: {missing:?}"
    );
}

async fn join(admin: &TestClient, group: &str, channel: &str, member: &TestClient) {
    let username = member.profile.as_ref().expect("signed in").username.clone();
    admin.invite(group, &username).await;
    let invite = member.first_pending_invite().await.expect("pending invite")["id"]
        .as_str()
        .expect("invite id")
        .to_string();
    member.accept_invite(&invite).await;
    member.poll().await;
    admin.process_commits_for(channel).await;
}

async fn pair() -> (TestClient, TestClient, String, String) {
    pair_on(None).await
}

/// [`pair`], with the group born on `suite` (`None`: the current one).
async fn pair_on(suite: Option<u16>) -> (TestClient, TestClient, String, String) {
    wipe().await;
    set_current_suite(suite);
    let mut alice = TestClient::new().await;
    alice.sign_up("bi-alice@test.local").await;
    let mut bob = TestClient::new().await;
    bob.sign_up("bi-bob@test.local").await;
    let group = alice.create_group("Batched ingest").await;
    let channel = alice.general_channel_id(&group).await;
    join(&alice, &group, &channel, &bob).await;
    for c in [&alice, &bob] {
        c.ingest_channel(&channel).await;
    }
    (alice, bob, group, channel)
}

async fn send_n(c: &TestClient, conversation: &str, tag: &str, n: usize) -> Vec<String> {
    let mut sent = Vec::with_capacity(n);
    for i in 0..n {
        let text = format!("{tag} {i}");
        c.send_channel_message(conversation, &text).await;
        sent.push(text);
    }
    sent
}

async fn epoch_of(c: &TestClient, conversation: &str) -> (u64, bool) {
    pollis_lib::commands::mls::local_epoch_and_pending(&c.state, conversation)
        .await
        .expect("a local group")
}

/// A transaction that ends under the run partway through a chunk (inside an envelope, or
/// between two) loses nothing: the chunk is rolled back whole and stored one envelope at a time.
async fn a_transaction_ended_mid_chunk(at: TxnEnd) {
    let _faults = Faults;
    let (alice, bob, _group, channel) = pair().await;
    // Three chunks of three, so the fault lands mid-way through the second.
    set_ingest_chunk(Some(3));
    let sent = send_n(&alice, &channel, "mid-chunk", 8).await;
    end_ingest_transaction(bob.user_id(), RunSite::Replay, at, 4, 1);
    bob.ingest_channel(&channel).await;
    assert_eq!(ingest_faults_left(), 0, "the fault never fired, so this proves nothing");
    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &sent);
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_transaction_rolled_back_inside_an_envelope_is_rerun_and_every_message_lands_once() {
    a_transaction_ended_mid_chunk(TxnEnd::BeforeRelease).await;
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_transaction_rolled_back_between_envelopes_is_rerun_and_every_message_lands_once() {
    a_transaction_ended_mid_chunk(TxnEnd::AfterEnvelope).await;
}

/// A DM chunk whose `COMMIT` fails is stored one envelope at a time; every message lands once
/// and owes exactly one delivered receipt.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_failed_commit_is_rerun_one_envelope_at_a_time_in_a_dm() {
    let _faults = Faults;
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("bi-alice@test.local").await;
    let bob_profile = bob.sign_up("bi-bob@test.local").await;
    let dm = alice.create_dm(&[&bob_profile.id]).await;
    bob.accept_dm_request(&dm).await;
    alice.send_channel_message(&dm, "settle").await;
    bob.fetch_dm_messages(&dm).await;

    let mut ids = Vec::new();
    let mut sent = Vec::new();
    for i in 0..5 {
        let text = format!("dm commit failure {i}");
        ids.push(alice.send_channel_message_id(&dm, &text).await);
        sent.push(text);
    }
    end_ingest_transaction(bob.user_id(), RunSite::Replay, TxnEnd::AtCommit, 0, 1);
    let msgs = bob.fetch_dm_messages(&dm).await;
    assert_eq!(ingest_faults_left(), 0, "the fault never fired, so this proves nothing");
    assert_once("bob", &msgs, &sent);
    assert_cursor_passes_only_stored_rows(&bob, &dm).await;

    bob.state.settle_background().await;
    alice.fetch_dm_messages(&dm).await;
    let receipts = alice.receipts(&dm).await;
    for id in &ids {
        let n = receipts
            .iter()
            .filter(|(m, reader, kind)| m == id && reader == bob.user_id() && kind == "delivered")
            .count();
        assert_eq!(n, 1, "message {id} has {n} delivered receipt(s) from bob: {receipts:?}");
    }
}

/// An epoch whose envelopes cannot be stored at all holds the replay there: the next commit is
/// not applied over them, the cursor stays below them, and the next pass delivers them.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_epoch_that_cannot_be_stored_holds_before_the_next_commit() {
    let _faults = Faults;
    let (alice, bob, group, channel) = pair().await;
    let (start, _) = epoch_of(&bob, &group).await;
    let at_n = send_n(&alice, &channel, "at epoch n", 3).await;
    assert!(alice.self_update(&group).await, "alice's rotation must land");
    let after = send_n(&alice, &channel, "after the commit", 2).await;
    let cursor_before = reported_cursor(&bob, &channel).await;

    // Every commit of bob's fails: the chunk, then each envelope on its own.
    end_ingest_transaction(bob.user_id(), RunSite::Replay, TxnEnd::AtCommit, 0, 1_000);
    bob.ingest_channel(&channel).await;
    bob.state.settle_background().await;
    assert_eq!(
        epoch_of(&bob, &group).await,
        (start, false),
        "bob merged the next commit over an epoch whose envelopes were not stored"
    );
    let stored = local_ids(&bob, &channel).await;
    let shown = contents(&bob_rows(&bob, &channel).await);
    for text in at_n.iter().chain(&after) {
        assert!(!shown.contains(text), "{text:?} shows although its chunk never committed");
    }
    assert_eq!(
        reported_cursor(&bob, &channel).await,
        cursor_before,
        "the cursor moved over an epoch that was held ({} rows stored)",
        stored.len()
    );

    clear_ingest_faults();
    let msgs = bob.fetch_channel_messages(&channel).await;
    let all: Vec<String> = at_n.iter().chain(&after).cloned().collect();
    assert_once("bob", &msgs, &all);
    assert!(epoch_of(&bob, &group).await.0 > start, "bob never moved past the held epoch");
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

/// A real full disk (`SQLITE_FULL`, whether SQLite rolls the statement or the whole transaction
/// back) costs nothing: the epoch holds, nothing shows as lost, and once there is room the next
/// pass stores every message once.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_full_disk_holds_the_epoch_and_loses_nothing() {
    let _faults = Faults;
    let (alice, bob, group, channel) = pair().await;
    let (start, _) = epoch_of(&bob, &group).await;
    // Long enough that the epoch cannot fit in the space left inside existing pages.
    let filler = "x".repeat(1500);
    let at_n = send_n(&alice, &channel, &format!("disk full {filler}"), 30).await;
    assert!(alice.self_update(&group).await, "alice's rotation must land");
    let after = send_n(&alice, &channel, "room again", 2).await;
    let cursor_before = reported_cursor(&bob, &channel).await;

    {
        let guard = bob.state.local_db.lock().await;
        let conn = guard.as_ref().expect("signed in").conn();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum;")
            .expect("compact");
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0)).expect("pages");
        let _: i64 = conn
            .query_row(&format!("PRAGMA max_page_count = {pages}"), [], |r| r.get(0))
            .expect("cap the file");
        // Use up every free page under the cap: the disk is now full.
        conn.execute_batch("CREATE TABLE IF NOT EXISTS batched_ingest_fill (b BLOB)")
            .expect("fill table");
        let mut filled = 0;
        while conn
            .execute("INSERT INTO batched_ingest_fill VALUES (randomblob(4000))", [])
            .is_ok()
        {
            filled += 1;
        }
        assert!(conn.is_autocommit());
        let _ = filled;
    }
    bob.ingest_channel(&channel).await;
    bob.state.settle_background().await;
    let shown = contents(&bob_rows(&bob, &channel).await);
    let stored_now = at_n.iter().filter(|t| shown.contains(t)).count();
    assert!(stored_now < at_n.len(), "the cap never bit, so this proves nothing");
    assert_eq!(
        epoch_of(&bob, &group).await,
        (start, false),
        "bob merged the next commit over envelopes the full disk would not store"
    );
    assert_eq!(placeholders(&bob_rows(&bob, &channel).await), 0, "the full disk produced a loss");
    if stored_now == 0 {
        assert_eq!(reported_cursor(&bob, &channel).await, cursor_before, "the cursor moved");
    }
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;

    {
        let guard = bob.state.local_db.lock().await;
        let conn = guard.as_ref().expect("signed in").conn();
        let _: i64 = conn
            .query_row("PRAGMA max_page_count = 1073741823", [], |r| r.get(0))
            .expect("lift the cap");
        conn.execute_batch("DROP TABLE batched_ingest_fill").expect("free the space");
    }
    let all: Vec<String> = at_n.iter().chain(&after).cloned().collect();
    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &all);
    assert!(epoch_of(&bob, &group).await.0 > start, "bob never moved past the full-disk epoch");
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

/// Local rows as the UI would show them, without running a catch-up.
async fn bob_rows(c: &TestClient, conversation_id: &str) -> Vec<serde_json::Value> {
    let guard = c.state.local_db.lock().await;
    let conn = guard.as_ref().expect("signed in").conn();
    let mut st = conn
        .prepare("SELECT content, undecryptable FROM message WHERE conversation_id = ?1")
        .expect("prepare");
    st.query_map([conversation_id], |r| {
        Ok(json!({
            "content": r.get::<_, Option<String>>(0)?,
            "undecryptable": r.get::<_, Option<String>>(1)?.is_some(),
        }))
    })
    .expect("query")
    .map(|r| r.expect("row"))
    .collect()
}

/// A chunk failure at epoch N while the commit to N+1 is waiting: the re-run stores epoch N's
/// envelopes inside the same hook call, before the merge destroys their keys.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_chunk_failure_at_an_epoch_is_stored_before_the_next_commit_merges() {
    let _faults = Faults;
    let (alice, bob, group, channel) = pair().await;
    let (start, _) = epoch_of(&bob, &group).await;
    let at_n = send_n(&alice, &channel, "closing epoch", 4).await;
    assert!(alice.self_update(&group).await, "alice's rotation must land");
    let after = send_n(&alice, &channel, "next epoch", 2).await;

    end_ingest_transaction(bob.user_id(), RunSite::Replay, TxnEnd::AtCommit, 0, 1);
    bob.ingest_channel(&channel).await;
    assert_eq!(ingest_faults_left(), 0, "the fault never fired, so this proves nothing");
    assert!(epoch_of(&bob, &group).await.0 > start, "bob did not move on once stored");
    // One pass: the epoch's keys are gone after the merge, so these could only have been
    // stored before it.
    let shown = bob_rows(&bob, &channel).await;
    let all: Vec<String> = at_n.iter().chain(&after).cloned().collect();
    assert_once("bob", &shown, &all);
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

/// A simulated kill mid-chunk (a panic between the decrypt and the row) rolls the chunk back and
/// leaves the shared connection in autocommit, so the next write is durable on its own.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_kill_mid_chunk_leaves_the_connection_in_autocommit() {
    let _faults = Faults;
    let (alice, bob, _group, channel) = pair().await;
    let sent = send_n(&alice, &channel, "before the kill", 3).await;

    test_hooks::crash_next_send(Crash::AfterDecrypt);
    bob.activate();
    let state = bob.state.clone();
    let uid = bob.user_id().to_string();
    let ch = channel.clone();
    let died = tokio::spawn(async move {
        pollis_core::commands::messages::ingest_channel_envelopes_inner(&state, &uid, &ch).await
    })
    .await;
    assert!(matches!(&died, Err(e) if e.is_panic()), "the simulated kill unwound the ingest: {died:?}");

    {
        let guard = bob.state.local_db.lock().await;
        let conn = guard.as_ref().expect("signed in").conn();
        assert!(conn.is_autocommit(), "the kill left the connection inside the chunk's transaction");
        conn.execute(
            "INSERT OR REPLACE INTO ui_state (key, value) VALUES ('batched_ingest_probe', '1')",
            [],
        )
        .expect("write after the kill");
        assert!(conn.is_autocommit());
    }
    // A relaunch reopens the file: only committed writes survive it.
    bob.relaunch().await;
    {
        let guard = bob.state.local_db.lock().await;
        let conn = guard.as_ref().expect("signed in").conn();
        let v: String = conn
            .query_row("SELECT value FROM ui_state WHERE key = 'batched_ingest_probe'", [], |r| r.get(0))
            .expect("the write after the kill was not durable");
        assert_eq!(v, "1");
    }

    alice.send_channel_message(&channel, "after the restart").await;
    let mut all = sent.clone();
    all.push("after the restart".to_string());
    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &all);
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

/// Park `committer`'s rotation with its commit staged, let `sender` post `text` at the closing
/// epoch, arm `faults` failed commits on the committer's runs at `sites` (the pre-merge sweep
/// among them), then release it.
async fn rotate_with_a_failing_sweep(
    committer: &TestClient,
    sender: &TestClient,
    group: &str,
    channel: &str,
    text: &str,
    sites: &[RunSite],
    faults: usize,
) -> Result<bool, String> {
    use pollis_lib::commands::mls::rendezvous::{self, Point};
    let mut staged = rendezvous::arm(Point::SelfUpdateBeforeSubmit);
    let rotate = {
        let state = committer.state.clone();
        let (g, user) = (group.to_string(), committer.user_id().to_string());
        tokio::spawn(async move {
            pollis_lib::commands::mls::self_update_group(&state, &g, &user).await
        })
    };
    let release = tokio::time::timeout(Duration::from_secs(30), staged.recv())
        .await
        .expect("the committer never staged its rotation")
        .expect("rendezvous closed");
    rendezvous::disarm(Point::SelfUpdateBeforeSubmit);
    sender.send_channel_message(channel, text).await;
    end_ingest_transaction_at(committer.user_id(), sites, TxnEnd::AtCommit, 0, faults);
    let _ = release.send(());
    rotate.await.expect("rotation task").map_err(|e| e.to_string())
}

const SWEEP: &[RunSite] = &[RunSite::PreMergeSweep];

/// The committer's pre-merge sweep (#1041) under a failed `COMMIT`: a one-off failure is
/// re-run in place and the rotation lands; a lasting one fails the sweep, the won commit stays
/// staged, and the next catch-up stores the epoch's envelopes before adopting it. The group then
/// carries on through a rotation, a reconcile and a suite migration with nothing lost.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_failed_commit_in_the_pre_merge_sweep_keeps_the_won_commit_staged() {
    let _faults = Faults;
    let (alice, bob, group, channel) = pair_on(Some(SUITE_LEGACY)).await;
    let mut want: Vec<String> = Vec::new();

    // A one-off failure: the sweep re-runs it and the rotation merges.
    let (before, _) = epoch_of(&bob, &group).await;
    let landed = rotate_with_a_failing_sweep(&bob, &alice, &group, &channel, "swept once", SWEEP, 1)
        .await;
    assert_eq!(landed, Ok(true), "a one-off failure must not fail the rotation");
    assert_eq!(ingest_faults_left(), 0, "the sweep never stored anything, so this proves nothing");
    assert!(epoch_of(&bob, &group).await.0 > before);
    want.push("swept once".to_string());
    assert_once("bob", &bob_rows(&bob, &channel).await, &want);

    // A lasting failure: the sweep fails and the commit stays staged.
    let (before, _) = epoch_of(&bob, &group).await;
    let landed =
        rotate_with_a_failing_sweep(
        &bob,
        &alice,
        &group,
        &channel,
        "swept after the hold",
        SWEEP,
        1_000,
    )
    .await;
    assert!(landed.is_err(), "the rotation merged without its sweep: {landed:?}");
    assert_eq!(
        epoch_of(&bob, &group).await,
        (before, true),
        "the won commit must stay staged when its sweep could not store"
    );
    clear_ingest_faults();
    want.push("swept after the hold".to_string());
    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &want);
    assert_eq!(epoch_of(&bob, &group).await.1, false, "the staged commit was never adopted");
    assert!(epoch_of(&bob, &group).await.0 > before);

    // A rotation, a reconcile and a migration still work, each with a one-off sweep failure.
    assert!(bob.self_update(&group).await, "a later rotation must land");
    end_ingest_transaction(bob.user_id(), RunSite::PreMergeSweep, TxnEnd::AtCommit, 0, 1);
    pollis_lib::commands::mls::reconcile_group_mls_impl(&bob.state, &group, bob.user_id())
        .await
        .expect("reconcile");
    clear_ingest_faults();
    alice.send_channel_message(&channel, "after the reconcile").await;
    want.push("after the reconcile".to_string());

    set_current_suite(None);
    for c in [&alice, &bob] {
        republish_key_packages(c).await;
    }
    end_ingest_transaction(alice.user_id(), RunSite::PreMergeSweep, TxnEnd::AtCommit, 0, 1);
    alice.sweep().await;
    clear_ingest_faults();
    assert_eq!(local_generation_of(&alice, &group).await, 1, "alice must have migrated");
    alice.send_channel_message(&channel, "after the migration").await;
    want.push("after the migration".to_string());
    bob.poll().await;
    bob.sweep().await;
    bob.send_channel_message(&channel, "bob on the new suite").await;

    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &want);
    let mut alice_want = want.clone();
    alice_want.push("bob on the new suite".to_string());
    assert_once("alice", &alice.fetch_channel_messages(&channel).await, &alice_want);
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

/// A storage fault that outlasts the committer's pre-merge sweep and the next catch-up's replay:
/// the sweep fails with the won commit staged, and the replay holds at the closing epoch. The
/// held pass must leave that commit staged (it landed; it is not dangling), so once the fault
/// clears the replay adopts it: no external join, and every message lands once.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_hold_keeps_the_won_commit_staged_until_the_replay_adopts_it() {
    let _faults = Faults;
    let (alice, bob, group, channel) = pair().await;
    let (before, _) = epoch_of(&bob, &group).await;
    let head_before = ds_head_epoch(&group).await;
    let both = &[RunSite::PreMergeSweep, RunSite::Replay];

    let landed =
        rotate_with_a_failing_sweep(&bob, &alice, &group, &channel, "held across both", both, 1_000)
            .await;
    assert!(landed.is_err(), "the rotation merged without its sweep: {landed:?}");
    assert_eq!(ds_head_epoch(&group).await, head_before + 1, "the DS must have accepted bob's commit");
    assert_eq!(epoch_of(&bob, &group).await, (before, true), "the won commit must stay staged");

    // The fault lasts: this catch-up's replay holds at the closing epoch.
    bob.ingest_channel(&channel).await;
    bob.state.settle_background().await;
    let after_hold = epoch_of(&bob, &group).await;
    assert!(ingest_faults_left() > 0, "the fault ran out, so nothing held");

    alice.process_commits_for(&channel).await;
    alice.send_channel_message(&channel, "after the rotation").await;

    clear_ingest_faults();
    let msgs = bob.fetch_channel_messages(&channel).await;
    bob.state.settle_background().await;
    assert_eq!(
        ds_head_epoch(&group).await,
        head_before + 1,
        "bob re-joined by external commit instead of adopting his own (after the held pass his \
         epoch and staged flag were {after_hold:?})"
    );
    assert_eq!(
        epoch_of(&bob, &group).await,
        (before + 1, false),
        "bob never adopted his own commit (after the held pass: {after_hold:?})"
    );
    let want = ["held across both".to_string(), "after the rotation".to_string()];
    assert_once("bob", &msgs, &want);
    assert_once("alice", &alice.fetch_channel_messages(&channel).await, &want);
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}

/// A hold on a pass that skips its commit fetch (#2160: this device stands at the head, so the
/// replay goes on with an empty batch). The hold still stops the pass, and the cursor it owes,
/// carried by the next request instead of posted, never passes the envelopes it could not store.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_hold_on_a_pass_that_skips_the_commit_fetch_never_carries_the_cursor_past_it() {
    let _faults = Faults;
    let (alice, bob, group, channel) = pair().await;
    let stored = send_n(&alice, &channel, "stored first", 2).await;
    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &stored);
    let (at, _) = epoch_of(&bob, &group).await;

    let held = send_n(&alice, &channel, "held at the head", 3).await;
    end_ingest_transaction(bob.user_id(), RunSite::Replay, TxnEnd::AtCommit, 0, 1_000);
    bob.state.settle_background().await;
    let device = bob.state.device_id.lock().await.clone().expect("device id");
    let mark = ds_request_mark();
    // Two passes: the second one's catch-up read carries what the first one owed.
    bob.ingest_channel(&channel).await;
    bob.ingest_channel(&channel).await;
    bob.state.settle_background().await;
    let paths = ds_requests_since(mark, &device);

    assert!(ingest_faults_left() < 1_000, "nothing tried to store, so nothing held");
    assert!(
        !paths.iter().any(|p| p == "/v1/mls/conversation-state"),
        "the commit fetch was not skipped, so this is not #2160's path: {paths:?}"
    );
    assert!(
        paths.iter().filter(|p| *p == "/v1/conversations/catch-up").count() >= 2,
        "no second catch-up read carried the owed cursor: {paths:?}"
    );
    assert_eq!(epoch_of(&bob, &group).await, (at, false), "a held pass moved the group");
    let shown = contents(&bob_rows(&bob, &channel).await);
    for text in &held {
        assert!(!shown.contains(text), "{text:?} shows although it was never stored");
    }
    assert!(
        reported_cursor(&bob, &channel).await.is_some(),
        "no cursor reached the DS, so the check below proves nothing"
    );
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;

    clear_ingest_faults();
    let all: Vec<String> = stored.iter().chain(&held).cloned().collect();
    assert_once("bob", &bob.fetch_channel_messages(&channel).await, &all);
    assert_cursor_passes_only_stored_rows(&bob, &channel).await;
}
