//! Zero message loss (#1524): through faults, kills and a long multi-device run.
//!
//! Every test also runs under `harness::assert_no_unexpected_loss`.

use std::collections::{BTreeMap, BTreeSet};

use crate::harness::{arm_ds_fault, clear_ds_fault, enroll_second_device, wipe, DsFault, TestClient};
use pollis_core::commands::messages::test_hooks::{self, Crash};
use rand::{rngs::StdRng, Rng, SeedableRng};
use serde_json::json;
use serial_test::serial;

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
    wipe().await;
    let mut alice = TestClient::new().await;
    alice.sign_up("zl-alice@test.local").await;
    let mut bob = TestClient::new().await;
    bob.sign_up("zl-bob@test.local").await;
    let group = alice.create_group("Zero loss").await;
    let channel = alice.general_channel_id(&group).await;
    join(&alice, &group, &channel, &bob).await;
    for c in [&alice, &bob] {
        c.ingest_channel(&channel).await;
    }
    (alice, bob, group, channel)
}

async fn new_id(c: &TestClient) -> String {
    c.invoke_json("new_message_id", json!({}))
        .await
        .as_str()
        .expect("id")
        .to_string()
}

async fn send_with_id(
    c: &TestClient,
    conversation: &str,
    id: &str,
    content: &str,
) -> Result<serde_json::Value, String> {
    c.invoke_try(
        "send_message",
        json!({
            "conversationId": conversation,
            "senderId": c.user_id(),
            "content": content,
            "replyToId": null,
            "threadId": null,
            "senderUsername": null,
            "messageId": id,
        }),
    )
    .await
}

/// Drain until nothing is unsent; panics if a message stays unsent.
async fn drain(c: &TestClient) {
    for _ in 0..4 {
        let report = c.flush_outbox().await;
        let empty = |k: &str| report[k].as_array().is_none_or(|f| f.is_empty());
        if empty("failed") && empty("edits_failed") {
            return;
        }
    }
    panic!("the outbox never emptied");
}

async fn assert_reads_all(c: &TestClient, who: &str, channel: &str, want: &[&str]) {
    let msgs = c.fetch_channel_messages(channel).await;
    let got = contents(&msgs);
    for w in want {
        let n = got.iter().filter(|g| g == w).count();
        assert_eq!(n, 1, "{who}: {w:?} present {n} times (has {got:?})");
    }
    assert_eq!(placeholders(&msgs), 0, "{who} shows a loss: {msgs:#?}");
}

/// The check has teeth: an unasked-for loss fails the test.
#[tokio::test(flavor = "multi_thread")]
#[serial]
#[should_panic(expected = "zero-loss invariant")]
async fn an_unexpected_loss_fails_the_test() {
    let (alice, bob, _group, channel) = pair().await;
    test_hooks::corrupt_next_send();
    alice.send_channel_message(&channel, "mangled in flight").await;
    bob.ingest_channel(&channel).await;
    drop((alice, bob));
}

/// Retries in place shortened for a test (#2055), the OS answering "online"; reset on drop.
struct QuickRetries;

impl QuickRetries {
    fn on() -> Self {
        test_hooks::set_retry_delays(Some(vec![std::time::Duration::from_millis(150); 3]));
        test_hooks::set_known_offline(Some(false));
        QuickRetries
    }
}

impl Drop for QuickRetries {
    fn drop(&mut self) {
        test_hooks::set_retry_delays(None);
        test_hooks::set_known_offline(None);
    }
}

/// The answer is lost; the in-place retry (#2055) replays it under the same id, held exactly
/// once, and the row never reads `failed`.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_send_that_lands_then_times_out_reaches_everyone_once() {
    let (alice, bob, _group, channel) = pair().await;
    let _quick = QuickRetries::on();
    let id = new_id(&alice).await;
    arm_ds_fault(DsFault::SendLandsThenTimesOut);
    send_with_id(&alice, &channel, &id, "landed, answer lost")
        .await
        .expect("the timeout is retried in place and the replay answers");
    assert!(!crate::harness::ds_fault_armed(), "the fault fired");
    assert!(!test_hooks::states_written(&id).iter().any(|s| s == "failed"));

    assert_reads_all(&bob, "bob", &channel, &["landed, answer lost"]).await;

    drain(&alice).await;
    assert_reads_all(&alice, "alice", &channel, &["landed, answer lost"]).await;
    assert_reads_all(&bob, "bob", &channel, &["landed, answer lost"]).await;
}

/// Times out before the DS stores anything; the in-place retry (#2055) delivers it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_send_that_times_out_unlanded_is_delivered_by_the_retry() {
    let (alice, bob, _group, channel) = pair().await;
    let _quick = QuickRetries::on();
    let id = new_id(&alice).await;
    arm_ds_fault(DsFault::SendTimesOutUnlanded);
    send_with_id(&alice, &channel, &id, "never landed")
        .await
        .expect("the timeout is retried in place");
    assert!(!crate::harness::ds_fault_armed(), "the fault fired");
    assert!(!test_hooks::states_written(&id).iter().any(|s| s == "failed"));

    assert!(bob.self_update(&_group).await);
    drain(&alice).await;
    assert_reads_all(&bob, "bob", &channel, &["never landed"]).await;
    assert_reads_all(&alice, "alice", &channel, &["never landed"]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_edit_that_lands_then_times_out_converges() {
    let (alice, bob, _group, channel) = pair().await;
    let id = alice.send_channel_message_id(&channel, "draft").await;
    bob.ingest_channel(&channel).await;
    arm_ds_fault(DsFault::SendLandsThenTimesOut);
    let first = alice
        .invoke_try(
            "edit_message",
            json!({
                "conversationId": channel,
                "messageId": id,
                "userId": alice.user_id(),
                "newContent": "final",
            }),
        )
        .await;
    assert!(first.is_err(), "the editor sees a timeout");
    alice.edit_message(&channel, &id, "final").await;
    assert_reads_all(&bob, "bob", &channel, &["final"]).await;
    assert_reads_all(&alice, "alice", &channel, &["final"]).await;
}

/// The commit fetch times out mid catch-up; the rest arrives next pass.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_catch_up_that_times_out_midway_loses_nothing() {
    let (alice, bob, group, channel) = pair().await;
    let mut want: Vec<String> = Vec::new();
    for round in 0..3 {
        for i in 0..3 {
            let t = format!("epoch {round} msg {i}");
            alice.send_channel_message(&channel, &t).await;
            want.push(t);
        }
        assert!(alice.self_update(&group).await);
    }
    arm_ds_fault(DsFault::CatchUpTimesOutMidway);
    bob.ingest_channel(&channel).await;
    assert!(!crate::harness::ds_fault_armed(), "the fault fired on bob's catch-up");
    bob.ingest_channel(&channel).await;
    let want: Vec<&str> = want.iter().map(String::as_str).collect();
    assert_reads_all(&bob, "bob", &channel, &want).await;
}

/// A lost cursor report replays opened envelopes; none may show as a loss.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_lost_cursor_report_redelivers_without_a_loss() {
    wipe().await;
    // Only a DS that predates carried cursors (#2160) is still sent a separate report; the
    // carried case is `round_trips::a_catch_up_answer_lost_after_it_landed_loses_nothing`.
    let _old = crate::harness::DsPredates2160::on();
    let mut alice = TestClient::new().await;
    let alice_p = alice.sign_up("zl-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("zl-bob@test.local").await;
    let dm = alice.create_dm(&[alice_p.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    for c in [&alice, &bob] {
        c.fetch_dm_messages(&dm).await;
    }
    let first = alice.send_channel_message_id(&dm, "one").await;
    bob.send_channel_message(&dm, "two").await;
    alice.edit_message(&dm, &first, "one, edited").await;

    for c in [&bob, &alice, &bob, &alice] {
        arm_ds_fault(DsFault::WatermarkTimesOut);
        c.fetch_dm_messages(&dm).await;
    }
    clear_ds_fault();
    for c in [&alice, &bob] {
        let msgs = c.fetch_dm_messages(&dm).await;
        let got = contents(&msgs);
        assert!(got.contains(&"one, edited".into()) && got.contains(&"two".into()), "{got:?}");
        assert_eq!(placeholders(&msgs), 0, "{msgs:#?}");
    }
}

/// Dies after opening (key spent) and before the row write; the refetch must open.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_receiver_killed_between_decrypt_and_insert_still_reads_the_message() {
    let (alice, bob, _group, channel) = pair().await;
    alice.send_channel_message(&channel, "before the kill").await;
    alice.send_channel_message(&channel, "also before").await;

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

    alice.send_channel_message(&channel, "after the restart").await;
    assert_reads_all(
        &bob,
        "bob",
        &channel,
        &["before the kill", "also before", "after the restart"],
    )
    .await;
}

/// Dies after sealing and before the post; the drain must deliver it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_sender_killed_between_seal_and_post_still_delivers() {
    let (alice, bob, _group, channel) = pair().await;
    alice.send_channel_message(&channel, "first").await;
    let id = new_id(&alice).await;
    test_hooks::crash_next_send(Crash::AfterSeal);
    let err = send_with_id(&alice, &channel, &id, "sealed, then the kill")
        .await
        .expect_err("the simulated kill ends the send");
    assert!(err.contains("simulated process death"), "{err}");

    let uid = alice.user_id().to_string();
    alice.invoke_json("lock", json!({})).await;
    alice
        .invoke_json("unlock", json!({ "userId": uid, "pin": crate::harness::TEST_PIN }))
        .await;
    drain(&alice).await;
    alice.send_channel_message(&channel, "last").await;

    for (c, who) in [(&bob, "bob"), (&alice, "alice")] {
        assert_reads_all(c, who, &channel, &["first", "sealed, then the kill", "last"]).await;
    }
}

async fn read_one(c: &TestClient, channel: &str, id: &str) -> serde_json::Value {
    c.fetch_channel_messages(channel)
        .await
        .into_iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing"))
}

async fn try_edit(c: &TestClient, channel: &str, id: &str, text: &str) -> Result<serde_json::Value, String> {
    c.invoke_try(
        "edit_message",
        json!({
            "conversationId": channel,
            "messageId": id,
            "userId": c.user_id(),
            "newContent": text,
        }),
    )
    .await
}

/// Dies with the edit stored and unposted (#1555); the drain delivers it.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_editor_killed_between_storing_and_posting_converges() {
    let (alice, bob, _group, channel) = pair().await;
    let id = alice.send_channel_message_id(&channel, "draft").await;
    bob.ingest_channel(&channel).await;

    test_hooks::crash_next_send(Crash::EditAfterEnqueue);
    let err = try_edit(&alice, &channel, &id, "final").await.expect_err("the kill ends the edit");
    assert!(err.contains("simulated process death"), "{err}");

    assert_reads_all(&bob, "bob", &channel, &["draft"]).await;
    let mine = read_one(&alice, &channel, &id).await;
    assert_eq!(mine["content"], "final");
    assert_eq!(mine["edit_state"], "pending");

    alice.relaunch().await;
    drain(&alice).await;
    for (c, who) in [(&bob, "bob"), (&alice, "alice")] {
        assert_reads_all(c, who, &channel, &["final"]).await;
        let m = read_one(c, &channel, &id).await;
        assert!(m["edit_state"].is_null(), "{who}: {m}");
        assert!(m["edited_at"].is_string(), "{who}: {m}");
    }
}

/// Dies after the DS took the edit (#1555); the retry lands the same envelope.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_editor_killed_after_the_post_converges_without_a_fork() {
    let (alice, bob, _group, channel) = pair().await;
    let id = alice.send_channel_message_id(&channel, "draft").await;
    bob.ingest_channel(&channel).await;

    test_hooks::crash_next_send(Crash::EditAfterPost);
    try_edit(&alice, &channel, &id, "final").await.expect_err("the kill ends the edit");
    assert_reads_all(&bob, "bob", &channel, &["final"]).await;
    assert_eq!(read_one(&alice, &channel, &id).await["edit_state"], "pending");

    alice.relaunch().await;
    drain(&alice).await;
    for (c, who) in [(&bob, "bob"), (&alice, "alice")] {
        assert_reads_all(c, who, &channel, &["final"]).await;
        assert!(read_one(c, &channel, &id).await["edit_state"].is_null(), "{who}");
    }
}

/// An unreachable edit stays queued and the drain delivers it (#1555).
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_edit_that_times_out_unlanded_is_delivered_by_the_drain() {
    let (alice, bob, group, channel) = pair().await;
    let id = alice.send_channel_message_id(&channel, "draft").await;
    bob.ingest_channel(&channel).await;
    arm_ds_fault(DsFault::SendTimesOutUnlanded);
    try_edit(&alice, &channel, &id, "final").await.expect_err("the editor sees a timeout");
    assert_eq!(read_one(&alice, &channel, &id).await["edit_state"], "failed");
    assert_reads_all(&bob, "bob", &channel, &["draft"]).await;

    assert!(bob.self_update(&group).await);
    drain(&alice).await;
    assert_reads_all(&bob, "bob", &channel, &["final"]).await;
    assert_reads_all(&alice, "alice", &channel, &["final"]).await;
}

struct Sent {
    channel: usize,
    by: usize,
    text: String,
    landed: bool,
}

const EMOJI: [&str; 3] = ["👍", "🎉", "👀"];

/// Long randomized multi-device soak with faults; pass = zero losses everywhere.
/// `POLLIS_ZERO_LOSS_SOAK_OPS` lengthens it (default 240) and
/// `POLLIS_ZERO_LOSS_SOAK_SEED` replays a run; the seed is printed.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn zero_loss_soak_multi_device_multi_channel() {
    let ops: usize = std::env::var("POLLIS_ZERO_LOSS_SOAK_OPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(240);
    let seed: u64 = std::env::var("POLLIS_ZERO_LOSS_SOAK_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| rand::thread_rng().gen());
    eprintln!("[soak] {ops} ops, seed {seed} (POLLIS_ZERO_LOSS_SOAK_SEED={seed} replays it)");
    let mut rng = StdRng::seed_from_u64(seed);

    wipe().await;
    let mut desk = TestClient::new().await;
    desk.sign_up("zl-alice@test.local").await;
    let phone = enroll_second_device(&desk, "zl-alice@test.local").await;
    let mut bob = TestClient::new().await;
    bob.sign_up("zl-bob@test.local").await;

    let group = desk.create_group("Soak").await;
    let general = desk.general_channel_id(&group).await;
    let channels = [
        general.clone(),
        desk.create_channel(&group, "two").await,
        desk.create_channel(&group, "three").await,
    ];
    join(&desk, &group, &general, &bob).await;
    phone.poll().await;
    let devices: [&TestClient; 3] = [&desk, &phone, &bob];
    for d in devices {
        for c in &channels {
            d.ingest_channel(c).await;
        }
    }

    let mut sent: BTreeMap<String, Sent> = BTreeMap::new();
    let mut reactions: BTreeSet<(String, String, &str)> = BTreeSet::new();
    let mut faults = 0usize;
    let mut kills = 0usize;
    for step in 0..ops {
        let d = match rng.gen_range(0..10) {
            0 => 1,
            1..=5 => 0,
            _ => 2,
        };
        let dev = devices[d];
        if rng.gen_bool(0.2) {
            // Count only faults that fired.
            if !crate::harness::ds_fault_armed() {
                let f = DsFault::MESSAGE_PATH[rng.gen_range(0..DsFault::MESSAGE_PATH.len())];
                arm_ds_fault(f);
                faults += 1;
            }
        } else if rng.gen_bool(0.05) {
            const KILLS: [Crash; 3] = [Crash::AfterSeal, Crash::EditAfterEnqueue, Crash::EditAfterPost];
            test_hooks::crash_next_send(KILLS[rng.gen_range(0..KILLS.len())]);
            kills += 1;
        }
        let ch = rng.gen_range(0..channels.len());
        match rng.gen_range(0..100) {
            0..=49 => {
                let id = new_id(dev).await;
                let text = format!("s{step} d{d} c{ch}");
                let landed = send_with_id(dev, &channels[ch], &id, &text).await.is_ok();
                sent.insert(id, Sent { channel: ch, by: d, text, landed });
            }
            50..=61 => {
                let mine: Vec<String> = sent
                    .iter()
                    .filter(|(_, s)| s.by == d && s.landed)
                    .map(|(id, _)| id.clone())
                    .collect();
                if mine.is_empty() {
                    continue;
                }
                let id = mine[rng.gen_range(0..mine.len())].clone();
                let text = format!("s{step} edit of {id}");
                let s = sent.get_mut(&id).expect("sent");
                let args = json!({
                    "conversationId": channels[s.channel],
                    "messageId": id,
                    "userId": dev.user_id(),
                    "newContent": text,
                });
                // A failed edit stays in the edit outbox (#1555).
                let landed = dev.invoke_try("edit_message", args).await.is_ok();
                let mine = dev
                    .fetch_channel_messages(&channels[s.channel])
                    .await
                    .into_iter()
                    .find(|m| m["id"] == id.as_str())
                    .expect("the editor holds its own message");
                assert_eq!(mine["content"].as_str(), Some(text.as_str()), "the editor sees its edit");
                assert_eq!(mine["edit_state"].is_null(), landed, "{mine}");
                s.text = text;
            }
            62..=71 => {
                let landed: Vec<String> = sent
                    .iter()
                    .filter(|(_, s)| s.landed)
                    .map(|(id, _)| id.clone())
                    .collect();
                if landed.is_empty() {
                    continue;
                }
                let id = landed[rng.gen_range(0..landed.len())].clone();
                let emoji = EMOJI[rng.gen_range(0..EMOJI.len())];
                dev.invoke_json(
                    "add_reaction",
                    json!({ "messageId": id, "userId": dev.user_id(), "emoji": emoji }),
                )
                .await;
                reactions.insert((id, dev.user_id().to_string(), emoji));
            }
            72..=75 => {
                let _ = dev.try_self_update(&group).await;
            }
            76..=81 => {
                let report = dev.flush_outbox().await;
                mark_delivered(&mut sent, &report);
            }
            _ => {
                if d == 1 {
                    tokio::join!(
                        dev.ingest_channel(&channels[0]),
                        dev.ingest_channel(&channels[1]),
                        dev.ingest_channel(&channels[2]),
                    );
                } else {
                    dev.ingest_channel(&channels[ch]).await;
                }
            }
        }
    }
    clear_ds_fault();
    test_hooks::disarm_crash();

    for d in devices {
        drain(d).await;
    }
    for s in sent.values_mut() {
        s.landed = true;
    }
    for _ in 0..2 {
        for d in devices {
            for c in &channels {
                d.ingest_channel(c).await;
            }
        }
    }

    let names = ["alice's desktop", "alice's phone", "bob"];
    for (d, dev) in devices.iter().enumerate() {
        for (ci, c) in channels.iter().enumerate() {
            let msgs = dev.fetch_channel_messages(c).await;
            assert_eq!(placeholders(&msgs), 0, "{} shows a loss in channel {ci}", names[d]);
            let by_id: BTreeMap<&str, &serde_json::Value> = msgs
                .iter()
                .filter_map(|m| m["id"].as_str().map(|id| (id, m)))
                .collect();
            for (id, s) in sent.iter().filter(|(_, s)| s.channel == ci) {
                let m = by_id.get(id.as_str()).unwrap_or_else(|| {
                    panic!("{} never received {id} ({:?}) in channel {ci}", names[d], s.text)
                });
                assert_eq!(
                    m["content"].as_str(),
                    Some(s.text.as_str()),
                    "{} holds a stale text for {id}",
                    names[d]
                );
                assert!(m["edit_state"].is_null(), "{} still holds an unsent edit of {id}", names[d]);
            }
            let expected = sent.values().filter(|s| s.channel == ci).count();
            assert_eq!(by_id.len(), expected, "{} holds a message nobody sent", names[d]);
        }
        let mut want: BTreeMap<&str, BTreeMap<&str, BTreeSet<&str>>> = BTreeMap::new();
        for (id, user, emoji) in &reactions {
            want.entry(id.as_str())
                .or_default()
                .entry(*emoji)
                .or_default()
                .insert(user.as_str());
        }
        for (id, per_emoji) in &want {
            let got = dev
                .invoke_json("get_reactions", json!({ "messageId": id }))
                .await;
            for (emoji, users) in per_emoji {
                let r = got
                    .as_array()
                    .and_then(|a| a.iter().find(|r| r["emoji"] == *emoji))
                    .unwrap_or_else(|| panic!("{} lacks {emoji} on {id}: {got}", names[d]));
                let have: BTreeSet<&str> = r["user_ids"]
                    .as_array()
                    .expect("user_ids")
                    .iter()
                    .filter_map(|u| u.as_str())
                    .collect();
                assert_eq!(&have, users, "{} reactions on {id}", names[d]);
            }
        }
    }
    eprintln!(
        "[soak] {} messages, {} reactions, {faults} DS faults, {kills} sender kills armed — \
         zero loss on 3 devices",
        sent.len(),
        reactions.len()
    );
}

fn mark_delivered(sent: &mut BTreeMap<String, Sent>, report: &serde_json::Value) {
    for id in report["delivered"].as_array().into_iter().flatten() {
        if let Some(s) = id.as_str().and_then(|id| sent.get_mut(id)) {
            s.landed = true;
        }
    }
}