//! PERF-BENCH (ds-chattiness lane, throwaway): DS call count and serial depth per user flow.
//! Every DS request sleeps DS_DELAY_MS before it is handled, simulating an RTT. Serial depth =
//! (time at least one DS request is in flight) / delay.
//!
//! cargo test -p pollis --no-default-features --features test-harness --test flows perf_chattiness -- --nocapture --test-threads=1

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::harness::{wipe, TestClient, DS_DELAY_MS, DS_TIMELINE};
use serde_json::json;
use serial_test::serial;

fn delay_ms() -> u64 {
    std::env::var("PERF_DS_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(100)
}

struct Report {
    label: String,
    wall: Duration,
    calls: usize,
    depth: f64,
    paths: Vec<(String, usize)>,
}

fn summarize(label: &str, mark: usize, device: &str, wall: Duration, delay: u64) -> Report {
    let tl = DS_TIMELINE.lock().unwrap();
    let mut rows: Vec<_> = tl[mark..]
        .iter()
        .filter(|(d, _, _, _)| d == device || d.is_empty())
        .cloned()
        .collect();
    rows.sort_by_key(|r| r.2);
    // Union of in-flight intervals.
    let mut busy = Duration::ZERO;
    let mut cur: Option<(Instant, Instant)> = None;
    for (_, _, s, e) in &rows {
        match cur {
            Some((cs, ce)) if *s <= ce => cur = Some((cs, ce.max(*e))),
            Some((cs, ce)) => {
                busy += ce - cs;
                cur = Some((*s, *e));
            }
            None => cur = Some((*s, *e)),
        }
    }
    if let Some((cs, ce)) = cur {
        busy += ce - cs;
    }
    let mut paths: Vec<(String, usize)> = Vec::new();
    for (_, p, _, _) in &rows {
        match paths.last_mut() {
            Some((lp, n)) if lp == p => *n += 1,
            _ => paths.push((p.clone(), 1)),
        }
    }
    let depth = if delay > 0 { busy.as_secs_f64() * 1000.0 / delay as f64 } else { 0.0 };
    Report { label: label.to_string(), wall, calls: rows.len(), depth, paths }
}

fn print(r: &Report) {
    let seq: Vec<String> = r
        .paths
        .iter()
        .map(|(p, n)| if *n > 1 { format!("{p}x{n}") } else { p.clone() })
        .collect();
    println!(
        "PERF| {:<44} | wall {:>6} ms | calls {:>3} | serial-depth {:>5.1} | {}",
        r.label,
        r.wall.as_millis(),
        r.calls,
        r.depth,
        seq.join(" > ")
    );
}

async fn device_of(c: &TestClient) -> String {
    c.state.device_id.lock().await.clone().expect("device")
}

macro_rules! measure {
    ($label:expr, $client:expr, $body:expr) => {{
        $client.state.settle_background().await;
        let dev = device_of(&$client).await;
        let mark = DS_TIMELINE.lock().unwrap().len();
        let t = Instant::now();
        let out = $body;
        let wall = t.elapsed();
        $client.state.settle_background().await;
        let r = summarize($label, mark, &dev, wall, DS_DELAY_MS.load(Ordering::SeqCst));
        print(&r);
        out
    }};
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn perf_chattiness_flows() {
    wipe().await;
    DS_DELAY_MS.store(0, Ordering::SeqCst);
    let mut ann = TestClient::new().await;
    let mut bo = TestClient::new().await;
    let mut cy = TestClient::new().await;
    let ann_p = ann.sign_up("ann@perf.local").await;
    let bo_p = bo.sign_up("bo@perf.local").await;
    let cy_p = cy.sign_up("cy@perf.local").await;

    let group = ann.create_group("Perf").await;
    for (c, p) in [(&bo, &bo_p), (&cy, &cy_p)] {
        ann.invite(&group, &p.username).await;
        let inv = c.first_pending_invite().await.expect("invite");
        c.accept_invite(inv["id"].as_str().unwrap()).await;
        c.poll().await;
    }
    let channel = ann.general_channel_id(&group).await;
    // Extra groups/DMs so the launch sweep has something to walk.
    let mut extra_groups = Vec::new();
    for i in 0..3 {
        let g = ann.create_group(&format!("Extra{i}")).await;
        ann.invite(&g, &bo_p.username).await;
        let inv = bo.first_pending_invite().await.expect("invite");
        bo.accept_invite(inv["id"].as_str().unwrap()).await;
        bo.poll().await;
        extra_groups.push(g);
    }
    let dm = ann.create_dm(&[&bo_p.id]).await;
    bo.poll().await;
    bo.accept_dm_request(&dm).await;
    let dm2 = ann.create_dm(&[&cy_p.id]).await;
    cy.poll().await;
    cy.accept_dm_request(&dm2).await;
    // Warm both sides.
    ann.send_channel_message(&channel, "warm").await;
    bo.ingest_channel(&channel).await;
    cy.ingest_channel(&channel).await;
    ann.send_channel_message(&dm, "warm dm").await;
    bo.fetch_dm_messages(&dm).await;
    ann.state.settle_background().await;
    bo.state.settle_background().await;
    cy.state.settle_background().await;

    let delay = delay_ms();
    DS_DELAY_MS.store(delay, Ordering::SeqCst);
    println!("PERF| injected per-request delay {delay} ms");

    // --- send (channel) ---
    measure!("send channel msg (warm)", ann, ann.send_channel_message(&channel, "hello one").await);
    measure!("send channel msg (warm, 2nd)", ann, ann.send_channel_message(&channel, "hello two").await);
    measure!(
        "send channel msg @mention",
        ann,
        ann.send_channel_message(&channel, &format!("hey @{}", bo_p.username)).await
    );
    measure!("send channel msg @all (3 members)", ann, ann.send_channel_message(&channel, "@all standup").await);
    // Two quick sends back to back in one conversation (the outbox line).
    measure!("send channel burst x3 (concurrent)", ann, {
        let (a, b, c) = tokio::join!(
            ann.try_send_message(&channel, "burst a"),
            ann.try_send_message(&channel, "burst b"),
            ann.try_send_message(&channel, "burst c"),
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
    });

    // --- receive (channel) ---
    measure!("receive: ingest_channel_envelopes (news)", bo, bo.ingest_channel(&channel).await);
    measure!("open channel: ingest_channel (no news)", bo, bo.ingest_channel(&channel).await);
    measure!(
        "open channel: read_channel_messages",
        bo,
        bo.invoke_json("read_channel_messages", json!({ "channelId": channel, "limit": 50 })).await
    );

    // --- DM ---
    measure!("send DM (warm)", ann, ann.send_channel_message(&dm, "dm hi").await);
    measure!(
        "receive: ingest_dm_envelopes (news)",
        bo,
        bo.invoke_json("ingest_dm_envelopes", json!({ "userId": bo_p.id, "dmChannelId": dm })).await
    );
    measure!(
        "open DM: ingest_dm_envelopes (no news)",
        bo,
        bo.invoke_json("ingest_dm_envelopes", json!({ "userId": bo_p.id, "dmChannelId": dm })).await
    );

    // --- react ---
    let mid = ann.send_channel_message_id(&channel, "react to me").await;
    bo.ingest_channel(&channel).await;
    measure!(
        "add_reaction",
        bo,
        bo.invoke_json("add_reaction", json!({ "messageId": mid, "userId": bo_p.id, "emoji": "👍" })).await
    );
    measure!(
        "get_reactions_for_messages (1)",
        bo,
        bo.invoke_json("get_reactions_for_messages", json!({ "messageIds": [mid] })).await
    );

    // --- launch-ish reads ---
    measure!(
        "list_user_groups_with_channels",
        ann,
        ann.invoke_json("list_user_groups_with_channels", json!({ "userId": ann_p.id })).await
    );
    measure!("list_dm_channels", ann, ann.list_dms().await);
    measure!("cold sweep: catch_up_all_mls_groups (4g+2dm)", ann, ann.sweep().await);
    measure!("cold sweep again (steady)", ann, ann.sweep().await);
    measure!("flush_outbox (empty)", ann, ann.flush_outbox().await);
    measure!("poll_mls_welcomes (none)", ann, ann.poll().await);
    measure!("lock", ann, ann.invoke_json("lock", json!({})).await);
    measure!(
        "unlock (PIN)",
        ann,
        ann.invoke_json("unlock", json!({ "userId": ann_p.id, "pin": crate::harness::TEST_PIN })).await
    );
    measure!("send channel msg (first after unlock)", ann, ann.send_channel_message(&channel, "back").await);

    DS_DELAY_MS.store(0, Ordering::SeqCst);
    let _ = (extra_groups, dm2);
}
