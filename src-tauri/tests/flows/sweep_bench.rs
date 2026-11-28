//! The desktop launch sweep under a round trip (#2161). Benches, not checks: `#[ignore]`d, run with
//! `cargo test -p pollis --features test-harness --test flows sweep_bench -- --ignored --nocapture`.
//!
//! Every DS request gets a fixed delay ([`DsLatency`]); each row prints the sweep's wall time,
//! its request count and its serial depth (time with a request in flight over the delay). The
//! backlog bench also probes `local_db` every few milliseconds while the sweep runs and prints
//! the longest wait, the stall a UI command would see.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::harness::{ds_request_mark, ds_requests_since, wipe, DsLatency, TestClient};
use serial_test::serial;

const DELAY_MS: u64 = 100;

/// Bob, in `groups` groups alice made and `dms` DMs with other people, with `backlog` unread
/// messages in each; plus everyone else, kept alive.
async fn world(groups: usize, dms: usize, backlog: usize) -> (TestClient, Vec<TestClient>, Vec<String>) {
    wipe().await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bench-bob@test.local").await;
    let mut alice = TestClient::new().await;
    alice.sign_up("bench-alice@test.local").await;
    let mut conversations = Vec::new();
    for g in 0..groups {
        let group_id = alice.create_group(&format!("Bench {g}")).await;
        let channel = alice.general_channel_id(&group_id).await;
        alice.invite(&group_id, &bob_p.username).await;
        let invite = bob.first_pending_invite().await.expect("bob has an invite");
        bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
        bob.poll().await;
        alice.process_commits_for(&channel).await;
        conversations.push(channel);
    }
    let mut peers = Vec::new();
    for d in 0..dms {
        let mut peer = TestClient::new().await;
        let peer_p = peer.sign_up(&format!("bench-peer{d}@test.local")).await;
        let dm = peer.create_dm(&[peer_p.id.as_str(), bob_p.id.as_str()]).await;
        bob.accept_dm_request(&dm).await;
        peer.fetch_dm_messages(&dm).await;
        conversations.push(dm);
        peers.push(peer);
    }
    for i in 0..backlog {
        for (n, conversation) in conversations.iter().enumerate() {
            let sender = if n < groups { &alice } else { &peers[n - groups] };
            sender.send_channel_message(conversation, &format!("backlog {i}")).await;
        }
    }
    alice.state.settle_background().await;
    for peer in &peers {
        peer.state.settle_background().await;
    }
    bob.state.settle_background().await;
    peers.push(alice);
    (bob, peers, conversations)
}

async fn device_of(client: &TestClient) -> String {
    client.state.device_id.lock().await.clone().expect("device id")
}

/// Run bob's sweep under the delay and print one row. Returns the longest `local_db` wait.
async fn measured_sweep(bob: &TestClient, label: &str) -> Duration {
    let device = device_of(bob).await;
    let latency = DsLatency::set(DELAY_MS);
    let mark = ds_request_mark();
    let stop = Arc::new(AtomicBool::new(false));
    let probe = {
        let state = bob.state.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut longest = Duration::ZERO;
            while !stop.load(Ordering::SeqCst) {
                let asked = Instant::now();
                drop(state.local_db.lock().await);
                longest = longest.max(asked.elapsed());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            longest
        })
    };
    let started = Instant::now();
    bob.sweep().await;
    let wall = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    let longest_wait = probe.await.expect("probe");
    let in_flight = latency.in_flight(&device, started);
    drop(latency);
    let calls = ds_requests_since(mark, &device).len();
    println!(
        "PERF| {label:<44} | wall {:>6} ms | calls {calls:>4} | serial-depth {:>5.1} | longest local_db wait {:>4} ms",
        wall.as_millis(),
        in_flight.as_secs_f64() * 1000.0 / DELAY_MS as f64,
        longest_wait.as_millis(),
    );
    bob.state.settle_background().await;
    longest_wait
}

async fn stored(bob: &TestClient, conversation_id: &str) -> i64 {
    let guard = bob.state.local_db.lock().await;
    let conn = guard.as_ref().expect("local db open").conn();
    conn.query_row(
        "SELECT COUNT(*) FROM message WHERE conversation_id = ?1 AND content LIKE 'backlog %'",
        rusqlite::params![conversation_id],
        |r| r.get(0),
    )
    .expect("count")
}

/// The issue's account: 4 groups and 2 DMs, one unread message each, cold then steady.
#[tokio::test(flavor = "multi_thread")]
#[serial]
#[ignore = "bench"]
async fn sweep_bench_six_conversations() {
    let (bob, others, conversations) = world(4, 2, 1).await;
    measured_sweep(&bob, "cold sweep (4g+2dm)").await;
    measured_sweep(&bob, "steady sweep (4g+2dm)").await;
    for c in &conversations {
        assert_eq!(stored(&bob, c).await, 1, "{c}");
    }
    drop((bob, others));
}

/// A heavier account: 20 groups and 4 DMs with 20 unread messages each (480 envelopes).
#[tokio::test(flavor = "multi_thread")]
#[serial]
#[ignore = "bench"]
async fn sweep_bench_backlog() {
    let (bob, others, conversations) = world(20, 4, 20).await;
    measured_sweep(&bob, "cold sweep, backlog (20g+4dm, 480 env)").await;
    measured_sweep(&bob, "steady sweep (20g+4dm)").await;
    for c in &conversations {
        assert_eq!(stored(&bob, c).await, 20, "{c}");
    }
    drop((bob, others));
}
