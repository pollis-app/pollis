//! #2184 — the hourly envelope-GC sweep over the REMOTE hrana path, against a
//! real `sqld`, counting Turso round trips.
//!
//! The sweep used to visit every conversation holding envelopes with three
//! statements each (a DM probe, the cleanup DELETE, a COUNT), so its run time
//! was conversations x RTT even when nothing was deletable. It now finds the
//! conversations that have something to collect in one statement and runs the
//! canonical DELETE only for those. This guards that shape: a regression back
//! to per-conversation work fails the round-trip bound here.
//!
//! `#[ignore]`: needs a `sqld` binary (see `support/sqld.rs`). With an emulated
//! round-trip time, as in the issue's benchmark:
//!
//! ```text
//! PERF_RTT_MS=15 cargo test -p pollis-delivery --test gc_sweep_remote -- --ignored --nocapture --test-threads=1
//! ```

use std::time::Instant;

use pollis_delivery::messages::{sweep_envelope_gc, DEFAULT_WATERMARK_STALE_MODIFIER};

mod common;
use common::sqld::RemoteDb;

const PER: usize = 5;

fn rtt_ms() -> u64 {
    std::env::var("PERF_RTT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

async fn scalar(conn: &libsql::Connection, sql: &str) -> i64 {
    let mut rows = conn.query(sql, ()).await.expect("query");
    rows.next()
        .await
        .expect("step")
        .expect("row")
        .get(0)
        .expect("col")
}

/// `convs` conversations, half channels (each in its own group) and half DMs,
/// each with two members of one certified device and `PER` envelopes. `u0` has
/// read everything; `u1` is at 0 except in every `deletable_every`-th one, so
/// only those have anything to collect.
async fn seed(conn: &libsql::Connection, convs: usize, deletable_every: usize) {
    let mut sql = String::new();
    for u in 0..2 {
        sql.push_str(&format!(
            "INSERT INTO users (id, email, username) VALUES ('u{u}','u{u}@x.test','user{u}');\
             INSERT INTO user_device (device_id, user_id, mls_signature_pub) VALUES ('d{u}','u{u}',x'01');"
        ));
    }
    conn.execute_batch(&sql).await.expect("users");
    for start in (0..convs).step_by(100) {
        let mut sql = String::new();
        for i in start..(start + 100).min(convs) {
            let cid = if i % 2 == 0 {
                sql.push_str(&format!(
                    "INSERT INTO conversation (id, kind) VALUES ('g{i}','group');\
                     INSERT INTO groups (id, name, owner_id) VALUES ('g{i}','G','u0');\
                     INSERT INTO conversation (id, kind) VALUES ('c{i}','channel');\
                     INSERT INTO channels (id, group_id, name) VALUES ('c{i}','g{i}','x');\
                     INSERT INTO group_member (group_id, user_id) VALUES ('g{i}','u0');\
                     INSERT INTO group_member (group_id, user_id) VALUES ('g{i}','u1');"
                ));
                format!("c{i}")
            } else {
                sql.push_str(&format!(
                    "INSERT INTO conversation (id, kind) VALUES ('dm{i}','dm');\
                     INSERT INTO dm_channel (id, created_by) VALUES ('dm{i}','u0');\
                     INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('dm{i}','u0','u0');\
                     INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('dm{i}','u1','u0');"
                ));
                format!("dm{i}")
            };
            for s in 1..=PER {
                // No seq: the schema's trigger assigns 1..PER (migration 000058).
                sql.push_str(&format!(
                    "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at, delete_token_hash) \
                     VALUES ('{cid}_{s}','{cid}','u0','ct','2026-11-01T00:00:00.000Z','h');"
                ));
            }
            let u1 = if i % deletable_every == 0 { PER } else { 0 };
            sql.push_str(&format!(
                "INSERT INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
                 VALUES ('{cid}','u0','d0','x',{PER},datetime('now'));\
                 INSERT INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
                 VALUES ('{cid}','u1','d1','x',{u1},datetime('now'));"
            ));
        }
        conn.execute_batch(&sql).await.expect("seed");
    }
}

/// The sweep costs a fixed number of round trips plus one per conversation
/// that has something to collect, not per conversation holding envelopes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a local sqld; see support/sqld.rs"]
async fn the_sweep_round_trips_scale_with_collectable_conversations_only() {
    let rtt = rtt_ms();
    let mut too_many = Vec::new();
    for convs in [200usize, 1000] {
        let remote = RemoteDb::single_db().await;
        let conn = remote.db.conn().await.expect("conn");
        seed(&conn, convs, 10).await;
        let before = scalar(&conn, "SELECT COUNT(*) FROM message_envelope").await;
        let due = convs.div_ceil(10);

        remote.proxy.set_rtt_ms(rtt);
        remote.proxy.reset();
        let started = Instant::now();
        let report = sweep_envelope_gc(&conn, DEFAULT_WATERMARK_STALE_MODIFIER)
            .await
            .expect("sweep");
        let ms = started.elapsed().as_millis();
        let round_trips = remote.proxy.round_trips();
        remote.proxy.set_rtt_ms(0);

        let after = scalar(&conn, "SELECT COUNT(*) FROM message_envelope").await;
        let m = &report.metrics;
        println!(
            "PERF gc convs={convs:>5} rtt={rtt}ms: {ms}ms ({round_trips} RT), envelopes {before}->{after}, \
             snapshot total={} convs={} largest={}",
            m.total_envelopes, m.conversations_with_envelopes, m.largest_conversation_envelopes
        );

        assert_eq!(before, (convs * PER) as i64);
        assert_eq!(
            after,
            ((convs - due) * PER) as i64,
            "exactly the caught-up conversations are collected"
        );
        assert_eq!(
            report.visited, convs,
            "every conversation holding envelopes is considered"
        );
        assert_eq!(m.total_envelopes, after);
        assert_eq!(m.conversations_with_envelopes, (convs - due) as i64);
        assert_eq!(m.largest_conversation_envelopes, PER as i64);
        if round_trips > due + 10 {
            too_many.push(format!(
                "{round_trips} round trips for {due} collectable of {convs} conversations"
            ));
        }
    }
    assert!(
        too_many.is_empty(),
        "the sweep is doing per-conversation work again (#2184): {too_many:?}"
    );
}
