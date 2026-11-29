//! The launch sweep catches conversations up concurrently (#2161). Each test pins one property
//! the serial sweep had for free: the command returns only once every conversation is caught
//! up, the per-sweep budgets stay exact, every drifted tree is still reconciled, a Welcome for a
//! group a sweep is replaying waits for that replay, and two groups re-joined at once never
//! deadlock.

use std::time::Duration;

use pollis_core::commands::mls::rendezvous::{self, Point, Release};
use pollis_lib::commands::auth::UserProfile;
use serial_test::serial;

use crate::harness::{
    ds_head_epoch, ds_head_generation, ds_request_mark, ds_requests_since, parked_at,
    republish_key_packages, set_current_suite, set_last_self_update, welcome_blobs, wipe,
    writable_remote, TestClient, SUITE_LEGACY,
};

/// The sweep's concurrency cap.
const CAP: usize = pollis_core::commands::mls::SWEEP_CONCURRENCY;

fn contents(msgs: &[serde_json::Value]) -> Vec<&str> {
    msgs.iter().filter_map(|m| m["content"].as_str()).collect()
}

fn placeholders(msgs: &[serde_json::Value]) -> usize {
    msgs.iter()
        .filter(|m| m["undecryptable"].as_bool() == Some(true))
        .count()
}

/// `member` joins `admin`'s group; returns its general channel.
async fn join(admin: &TestClient, group_id: &str, member: &TestClient, profile: &UserProfile) -> String {
    let channel = admin.general_channel_id(group_id).await;
    admin.invite(group_id, &profile.username).await;
    let invite = member.first_pending_invite().await.expect("pending invite");
    member.accept_invite(invite["id"].as_str().expect("invite id")).await;
    member.poll().await;
    admin.process_commits_for(&channel).await;
    channel
}

async fn device_of(client: &TestClient) -> (String, String) {
    let device = client.state.device_id.lock().await.clone().expect("device id");
    (client.user_id().to_string(), device)
}

async fn tree_has(client: &TestClient, conversation_id: &str, who: &(String, String)) -> bool {
    pollis_lib::commands::mls::local_tree_members(&client.state, conversation_id)
        .await
        .contains(who)
}

/// Messages from `prefix` stored on `client` for `conversation_id`, read from the local DB
/// without catching up.
pub(crate) async fn stored(client: &TestClient, conversation_id: &str, prefix: &str) -> i64 {
    let guard = client.state.local_db.lock().await;
    let conn = guard.as_ref().expect("local db open").conn();
    conn.query_row(
        "SELECT COUNT(*) FROM message WHERE conversation_id = ?1 AND content LIKE ?2",
        rusqlite::params![conversation_id, format!("{prefix}%")],
        |r| r.get(0),
    )
    .expect("count")
}

fn spawn_sweep(client: &TestClient) -> tokio::task::JoinHandle<pollis_core::error::Result<()>> {
    client.activate();
    let state = client.state.clone();
    let user = client.user_id().to_string();
    tokio::spawn(async move { pollis_core::commands::mls::catch_up_all_mls_groups(&state, &user).await })
}

/// Up to the cap of conversations are caught up at once, and the command returns only after
/// the last of them: `isSyncing` and the first outbox flush wait on it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_sweep_returns_only_after_every_conversation_is_caught_up() {
    wipe().await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let mut alice = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let mut carol = TestClient::new().await;
    let carol_p = carol.sign_up("carol@test.local").await;

    // Ten conversations, more than the cap: eight groups and two DMs.
    let mut conversations = Vec::new();
    for g in 0..8 {
        let group_id = alice.create_group(&format!("G{g}")).await;
        conversations.push(join(&alice, &group_id, &bob, &bob_p).await);
    }
    for (peer, peer_p) in [(&alice, &alice_p), (&carol, &carol_p)] {
        let dm = peer.create_dm(&[peer_p.id.as_str(), bob_p.id.as_str()]).await;
        bob.accept_dm_request(&dm).await;
        conversations.push(dm);
    }
    // Bob holds every group before the sweep, so its own Welcome drain parks nothing.
    bob.poll().await;
    for (n, conversation) in conversations.iter().enumerate() {
        let sender = if n == 9 { &carol } else { &alice };
        for i in 0..2 {
            sender.send_channel_message(conversation, &format!("backlog {i}")).await;
        }
    }

    // Nothing in the background may hit the parking point first.
    for client in [&alice, &bob, &carol] {
        client.state.settle_background().await;
    }
    let mut started = rendezvous::arm(Point::ReplayStarted);
    let mut sweep = spawn_sweep(&bob);
    let mut parked: Vec<Release> = Vec::new();
    for n in 0..CAP {
        parked.push(parked_at(&mut started, &format!("only {n} catch-ups ran at once")).await);
    }
    let ninth = tokio::time::timeout(Duration::from_secs(1), started.recv()).await;
    assert!(ninth.is_err(), "more than {CAP} catch-ups ran at once");
    rendezvous::disarm(Point::ReplayStarted);

    // All but one finish (the two over the cap run in their place). The parked one has stored
    // its current epoch's messages already (it parks after that), so every backlog lands, and
    // still the command waits for the rest of that replay.
    let last = parked.pop().expect("a parked catch-up");
    for release in parked {
        let _ = release.send(());
    }
    let mut done = 0;
    for _ in 0..300 {
        done = 0;
        for c in &conversations {
            if stored(&bob, c, "backlog").await == 2 {
                done += 1;
            }
        }
        if done == conversations.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(done, conversations.len(), "the other catch-ups must finish");
    assert!(
        tokio::time::timeout(Duration::from_secs(2), &mut sweep).await.is_err(),
        "the sweep returned before every conversation's catch-up finished"
    );

    let _ = last.send(());
    sweep.await.expect("sweep task").expect("sweep");
    drop((alice, bob, carol));
}

/// The migration and self-update budgets are exact with the catch-ups run concurrently.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_concurrent_sweep_spends_its_budgets_exactly() {
    wipe().await;
    set_current_suite(Some(SUITE_LEGACY));
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let mut legacy = Vec::new();
    for g in 0..3 {
        legacy.push(alice.create_group(&format!("Legacy {g}")).await);
    }
    set_current_suite(None);
    republish_key_packages(&alice).await;
    let mut current = Vec::new();
    for g in 0..4 {
        let group_id = alice.create_group(&format!("Current {g}")).await;
        set_last_self_update(&alice, &group_id, None).await;
        current.push(group_id);
    }
    let mut heads = Vec::new();
    for gid in &current {
        heads.push(ds_head_epoch(gid).await);
    }

    async fn migrated(legacy: &[String]) -> usize {
        let mut n = 0;
        for gid in legacy {
            if ds_head_generation(gid).await == 1 {
                n += 1;
            }
        }
        n
    }
    async fn rotated(current: &[String], heads: &[i64]) -> usize {
        let mut n = 0;
        for (gid, before) in current.iter().zip(heads) {
            if ds_head_epoch(gid).await > *before {
                n += 1;
            }
        }
        n
    }

    alice.sweep().await;
    assert_eq!(migrated(&legacy).await, 2, "two migrations per sweep");
    assert_eq!(rotated(&current, &heads).await, 3, "three rotations per sweep");

    alice.sweep().await;
    assert_eq!(migrated(&legacy).await, 3, "the third migration on the next sweep");
    assert_eq!(rotated(&current, &heads).await, 4, "the fourth rotation on the next sweep");
    for (gid, before) in current.iter().zip(&heads) {
        assert_eq!(ds_head_epoch(gid).await, before + 1, "one rotation in {gid}");
    }
    drop(alice);
}

/// Every drifted tree is still reconciled when the catch-ups run concurrently, and only those.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_concurrent_sweep_reconciles_every_drifted_tree() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;
    let mut carol = TestClient::new().await;
    let carol_p = carol.sign_up("carol@test.local").await;

    let mut groups = Vec::new();
    for g in 0..4 {
        let group_id = alice.create_group(&format!("Drift {g}")).await;
        join(&alice, &group_id, &bob, &bob_p).await;
        join(&alice, &group_id, &carol, &carol_p).await;
        groups.push(group_id);
    }
    let bob_device = device_of(&bob).await;
    for gid in &groups {
        assert!(tree_has(&alice, gid, &bob_device).await, "precondition: bob is in {gid}");
    }

    // A dropped remove in two of them: bob's roster row goes, his leaf stays.
    for gid in [&groups[1], &groups[3]] {
        let remote = writable_remote().await;
        let conn = remote.conn().await.expect("remote conn");
        let affected = conn
            .execute(
                "DELETE FROM group_member WHERE group_id = ?1 AND user_id = ?2",
                libsql::params![gid.clone(), bob_p.id.clone()],
            )
            .await
            .expect("delete bob's row");
        assert_eq!(affected, 1);
    }

    alice.sweep().await;
    for (n, gid) in groups.iter().enumerate() {
        let drifted = n == 1 || n == 3;
        assert_eq!(
            tree_has(&alice, gid, &bob_device).await,
            !drifted,
            "{gid}: the sweep must evict bob exactly where his roster row went"
        );
    }
    drop((alice, bob, carol));
}

/// A re-add Welcome that arrives while the sweep is replaying that group waits for the replay,
/// so the replay never applies the old group's commits to the Welcome's group.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_re_add_welcome_during_a_concurrent_sweep_waits_for_its_replay() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;

    let held = alice.create_group("Held").await;
    let held_channel = join(&alice, &held, &bob, &bob_p).await;
    let sibling = alice.create_group("Sibling").await;
    let sibling_channel = join(&alice, &sibling, &bob, &bob_p).await;
    alice.send_channel_message(&held_channel, "read in time").await;
    assert!(contents(&bob.fetch_channel_messages(&held_channel).await).contains(&"read in time"));
    alice.send_channel_message(&sibling_channel, "sibling backlog").await;

    alice.state.settle_background().await;
    bob.state.settle_background().await;
    // Both of bob's catch-ups start and park holding their groups.
    let mut started = rendezvous::arm(Point::ReplayStarted);
    let sweep = spawn_sweep(&bob);
    let first = parked_at(&mut started, "the first catch-up never started").await;
    let second = parked_at(&mut started, "the two catch-ups did not run at once").await;
    rendezvous::disarm(Point::ReplayStarted);

    // Meanwhile bob is removed and re-added, and the Welcome lands.
    alice.remove_member(&held, &bob_p.id).await;
    alice.process_commits_for(&held_channel).await;
    alice.send_channel_message(&held_channel, "while bob is out").await;
    let welcomes = welcome_blobs(&held).await;
    alice.invite(&held, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    alice.process_commits_for(&held_channel).await;
    assert_ne!(welcome_blobs(&held).await, welcomes, "precondition: the re-add Welcome is stored");
    alice.send_channel_message(&held_channel, "bob is back").await;

    // A drain (a wake-up's) reaches it while the sweep still replays the group.
    let mut contended = rendezvous::arm(Point::MlsLockContended);
    let mut behind_pass = rendezvous::arm(Point::CatchUpWaiting);
    let mut drain = {
        bob.activate();
        let state = bob.state.clone();
        let user = bob_p.id.clone();
        tokio::spawn(async move { pollis_core::commands::mls::poll_mls_welcomes(&state, user).await })
    };
    let waiting = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            r = contended.recv() => Some(r.expect("rendezvous closed")),
            r = behind_pass.recv() => Some(r.expect("rendezvous closed")),
            done = &mut drain => {
                done.expect("drain task").expect("poll_mls_welcomes");
                None
            }
        }
    })
    .await
    .expect("the drain neither waited behind the sweep nor finished");
    rendezvous::disarm(Point::MlsLockContended);
    rendezvous::disarm(Point::CatchUpWaiting);
    let drained = waiting.is_none();
    assert!(!drained, "the drain applied the Welcome under a replay of its group");
    if let Some(waiting) = waiting {
        let _ = waiting.send(());
    }
    let _ = first.send(());
    let _ = second.send(());
    sweep.await.expect("sweep task").expect("sweep");
    drain.await.expect("drain task").expect("poll_mls_welcomes");

    let msgs = bob.fetch_channel_messages(&held_channel).await;
    let got = contents(&msgs);
    assert!(got.contains(&"read in time"), "{msgs:#?}");
    assert!(got.contains(&"bob is back"), "sealed at bob's Welcome epoch, so it opens: {msgs:#?}");
    assert!(!got.contains(&"while bob is out"), "{msgs:#?}");
    assert_eq!(placeholders(&msgs), 0, "nothing was lost: {msgs:#?}");
    assert!(contents(&bob.fetch_channel_messages(&sibling_channel).await).contains(&"sibling backlog"));
    drop((alice, bob));
}

/// Two groups re-join at once, each through a Welcome that replays the group it replaces,
/// while the sweep and two membership wakes catch both up concurrently: no lock cycle.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn two_groups_re_joined_during_a_concurrent_sweep_never_deadlock() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;

    let mut groups = Vec::new();
    for name in ["One", "Two", "Three"] {
        let group_id = alice.create_group(name).await;
        let channel = join(&alice, &group_id, &bob, &bob_p).await;
        alice.send_channel_message(&channel, "before").await;
        assert!(contents(&bob.fetch_channel_messages(&channel).await).contains(&"before"));
        groups.push((group_id, channel));
    }
    // Bob is removed from the first two and re-added while away; his device holds both.
    for (group_id, channel) in &groups[..2] {
        alice.remove_member(group_id, &bob_p.id).await;
        alice.process_commits_for(channel).await;
        alice.send_channel_message(channel, "while bob is out").await;
        alice.invite(group_id, &bob_p.username).await;
        let invite = bob.first_pending_invite().await.expect("pending invite");
        bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
        alice.process_commits_for(channel).await;
        alice.send_channel_message(channel, "bob is back").await;
    }
    alice.send_channel_message(&groups[2].1, "untouched").await;

    bob.activate();
    let user = bob_p.id.clone();
    let run = {
        let state = bob.state.clone();
        let (one, two) = (groups[0].0.clone(), groups[1].0.clone());
        async move {
            let wake = |group: String| {
                let (state, user) = (state.clone(), user.clone());
                async move {
                    pollis_core::commands::mls::apply_membership_wake(&state, &group, &user, false).await;
                }
            };
            let sweep = pollis_core::commands::mls::catch_up_all_mls_groups(&state, &user);
            let (swept, _, _) = tokio::join!(sweep, wake(one), wake(two));
            swept
        }
    };
    tokio::time::timeout(Duration::from_secs(120), run)
        .await
        .expect("the sweep and the wakes deadlocked")
        .expect("sweep");

    for (group_id, channel) in &groups[..2] {
        let msgs = bob.fetch_channel_messages(channel).await;
        let got = contents(&msgs);
        assert!(got.contains(&"bob is back"), "{group_id}: {msgs:#?}");
        assert!(!got.contains(&"while bob is out"), "{group_id}: {msgs:#?}");
        assert_eq!(placeholders(&msgs), 0, "{group_id}: nothing was lost: {msgs:#?}");
    }
    assert!(contents(&bob.fetch_channel_messages(&groups[2].1).await).contains(&"untouched"));
    drop((alice, bob));
}

/// Delete every KeyPackage `client` has published, so an add skips its device.
async fn drop_all_packages(client: &TestClient) {
    let (user, device) = device_of(client).await;
    writable_remote()
        .await
        .conn()
        .await
        .expect("remote conn")
        .execute(
            "DELETE FROM mls_key_package WHERE user_id = ?1 AND device_id = ?2",
            libsql::params![user, device],
        )
        .await
        .expect("drop the packages");
}

/// A Welcome for a group the sweep is joining by external commit (its branch is stored, not yet
/// confirmed, so the Welcome replaces no held group and replays nothing) waits for the group's
/// MLS lock: the only thing between it and the join in flight.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_welcome_for_a_group_the_sweep_is_joining_waits_for_its_lock() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let alice_p = alice.sign_up("alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;

    let sibling = alice.create_group("Sibling").await;
    let sibling_channel = join(&alice, &sibling, &bob, &bob_p).await;

    // Bob joins the roster with no KeyPackage, so the add skips his device: he is a member
    // without a leaf, and his next catch-up joins by external commit.
    let target = alice.create_group("Joining").await;
    let target_channel = alice.general_channel_id(&target).await;
    drop_all_packages(&bob).await;
    alice.invite(&target, &bob_p.username).await;
    let invite = bob.first_pending_invite().await.expect("pending invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    alice.process_commits_for(&target_channel).await;
    let bob_device = device_of(&bob).await;
    assert!(!tree_has(&alice, &target, &bob_device).await, "precondition: bob holds no leaf");
    republish_key_packages(&bob).await;
    alice.send_channel_message(&sibling_channel, "sibling backlog").await;
    for client in [&alice, &bob] {
        client.state.settle_background().await;
    }

    // The sweep's catch-up of the target external-joins and parks with its branch stored,
    // holding the group's lock.
    let mut joining = rendezvous::arm(Point::ExternalJoinBeforeSubmit);
    let sweep = spawn_sweep(&bob);
    let join_parked = parked_at(&mut joining, "the sweep never external-joined").await;
    rendezvous::disarm(Point::ExternalJoinBeforeSubmit);

    // Meanwhile alice's reconcile adds bob's device; the Welcome lands.
    let reconciled = pollis_core::commands::mls::reconcile_backstop_one(&alice.state, &target, &alice_p.id)
        .await
        .expect("alice's reconcile");
    assert!(reconciled, "precondition: alice adds bob's device");
    assert!(!welcome_blobs(&target).await.is_empty(), "precondition: the Welcome is stored");

    // A drain picks it up. It replaces nothing held, so it never waits on a replay: only the
    // group's lock stands between it and the branch the sweep is still joining with.
    let mut contended = rendezvous::arm(Point::MlsLockContended);
    let mut behind_pass = rendezvous::arm(Point::CatchUpWaiting);
    let mut drain = {
        bob.activate();
        let state = bob.state.clone();
        let user = bob_p.id.clone();
        tokio::spawn(async move { pollis_core::commands::mls::poll_mls_welcomes(&state, user).await })
    };
    let waiting = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            r = contended.recv() => Ok(r.expect("rendezvous closed")),
            // Without the lock, the drain applies the Welcome and only then waits (its
            // follow-up catch-up queues behind the sweep's pass).
            _ = behind_pass.recv() => Err("the drain went past the group's lock: it applied the Welcome under the join in flight"),
            done = &mut drain => {
                done.expect("drain task").expect("poll_mls_welcomes");
                Err("the drain applied the Welcome under the join in flight")
            }
        }
    })
    .await
    .expect("the drain neither waited for the lock nor finished");
    rendezvous::disarm(Point::MlsLockContended);
    rendezvous::disarm(Point::CatchUpWaiting);
    let waiting = waiting.unwrap_or_else(|why| panic!("{why}"));
    let _ = waiting.send(());
    let _ = join_parked.send(());
    sweep.await.expect("sweep task").expect("sweep");
    drain.await.expect("drain task").expect("poll_mls_welcomes");

    // One group, one lineage, and it reads.
    bob.sweep().await;
    alice.process_commits_for(&target_channel).await;
    alice.send_channel_message(&target_channel, "after the join").await;
    let msgs = bob.fetch_channel_messages(&target_channel).await;
    assert!(contents(&msgs).contains(&"after the join"), "{msgs:#?}");
    assert_eq!(placeholders(&msgs), 0, "{msgs:#?}");
    assert!(tree_has(&alice, &target, &bob_device).await, "bob holds one leaf");
    drop((alice, bob));
}

/// Catch-ups that end together each owe a Welcome poll; only one fetch runs, and the others
/// find it answered (#2161: the sweep's concurrent catch-ups end together).
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn concurrent_owed_welcome_polls_fetch_once() {
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;

    let mut channels = Vec::new();
    for name in ["One", "Two"] {
        let group_id = alice.create_group(name).await;
        join(&alice, &group_id, &bob, &bob_p).await;
        channels.push(group_id);
    }
    // A Welcome waits for bob, so a drain has something to fetch and apply.
    let pending = alice.create_group("Pending").await;
    alice.invite(&pending, &bob_p.username).await;
    for client in [&alice, &bob] {
        client.state.settle_background().await;
    }

    let device = device_of(&bob).await.1;
    let mark = ds_request_mark();
    // Both catch-ups find the poll owed before either drain starts: the overlap the sweep's
    // concurrent catch-ups produce.
    let mut checked = rendezvous::arm(Point::OwedDrainChecked);
    bob.state
        .welcome_poll_owed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    bob.activate();
    let both = {
        let state = bob.state.clone();
        let user = bob_p.id.clone();
        let (one, two) = (channels[0].clone(), channels[1].clone());
        tokio::spawn(async move {
            let a = pollis_core::commands::messages::catch_up_mls_group_interleaved(&state, &one, &user);
            let b = pollis_core::commands::messages::catch_up_mls_group_interleaved(&state, &two, &user);
            let (a, b) = tokio::join!(a, b);
            a.and(b)
        })
    };
    let first = parked_at(&mut checked, "no catch-up found the poll owed").await;
    let second = parked_at(&mut checked, "only one catch-up found the poll owed").await;
    rendezvous::disarm(Point::OwedDrainChecked);
    let _ = first.send(());
    let _ = second.send(());
    both.await.expect("catch-ups").expect("catch-up");

    let fetch = <pollis_api::reads::FetchWelcomesBody as pollis_api::DsRequest>::PATH;
    let fetches = ds_requests_since(mark, &device).iter().filter(|p| p.as_str() == fetch).count();
    assert_eq!(fetches, 1, "one owed poll, one fetch");
    drop((alice, bob));
}
