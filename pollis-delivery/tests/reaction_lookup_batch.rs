//! #2232 — `/v1/messages/lookup`'s `reactions_for` reads a whole page in a
//! few statements, with the same per-row gate as before.
//!
//! The per-id read it replaced ([`serial_reference`], kept here verbatim as
//! the oracle) cost about three serial reads per id: a 200-id page was ~600
//! Turso round trips, ~13 s on a phone scrolling a 900-message DM. The
//! batched read must return exactly what the per-id read did, for every
//! viewer, over a conversation long enough to span several chunks.
//!
//! The timing comparison is `#[ignore]` (needs `sqld`, see `support/sqld.rs`):
//!
//! ```text
//! cargo test -p pollis-delivery --test reaction_lookup_batch -- --ignored --nocapture
//! ```

use std::collections::HashMap;
use std::time::Instant;

use libsql::Connection;
use pollis_delivery::directory::{
    visible_reactions, visible_reactions_sql, MessageReactions, ReactionWire,
};

mod common;

/// Messages in the DM: more than 900, and not a multiple of the chunk size.
const MESSAGES: usize = 960;

/// alice and bob share DM `d`; alice is in group `g1` (channel `c1`); mallory
/// is in group `g2`; eve is in nothing.
const MEMBERSHIP: &str = "\
    INSERT INTO users (id, email, username) VALUES ('alice','alice@x','alice');\
    INSERT INTO users (id, email, username) VALUES ('bob','bob@x','bob');\
    INSERT INTO users (id, email, username) VALUES ('mallory','mallory@x','mallory');\
    INSERT INTO users (id, email, username) VALUES ('eve','eve@x','eve');\
    INSERT INTO conversation (id, kind) VALUES ('d','dm');\
    INSERT INTO dm_channel (id, created_by) VALUES ('d','alice');\
    INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) \
        VALUES ('d','alice','alice',datetime('now'));\
    INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) \
        VALUES ('d','bob','alice',datetime('now'));\
    INSERT INTO conversation (id, kind) VALUES ('g1','group');\
    INSERT INTO groups (id, name, owner_id) VALUES ('g1','g1','alice');\
    INSERT INTO group_member (group_id, user_id) VALUES ('g1','alice');\
    INSERT INTO conversation (id, kind) VALUES ('c1','channel');\
    INSERT INTO channels (id, group_id, name) VALUES ('c1','g1','general');\
    INSERT INTO conversation (id, kind) VALUES ('g2','group');\
    INSERT INTO groups (id, name, owner_id) VALUES ('g2','g2','mallory');\
    INSERT INTO group_member (group_id, user_id) VALUES ('g2','mallory');";

fn message_id(i: usize) -> String {
    format!("m{i:04}")
}

/// A long DM with every arm of the gate: rows declared against the DM, legacy
/// (undeclared) rows, rows declared against another conversation, rows whose
/// envelope GC has collected, several emojis and reactors per message, and
/// equal `created_at` stamps.
async fn seed(conn: &Connection, messages: usize) {
    conn.execute_batch(MEMBERSHIP).await.unwrap();
    let mut sql = String::new();
    let mut row = 0usize;
    let mut react = |sql: &mut String, i: usize, who: &str, emoji: &str, conv: Option<&str>, at: usize| {
        row += 1;
        let conv = conv.map_or("NULL".to_string(), |c| format!("'{c}'"));
        sql.push_str(&format!(
            "INSERT INTO message_reaction (id, message_id, user_id, emoji, created_at, conversation_id) \
             VALUES ('r{row}', '{}', '{who}', '{emoji}', datetime('2026-01-01', '+{at} seconds'), {conv});",
            message_id(i)
        ));
    };
    for i in 0..messages {
        // Every tenth envelope has been collected.
        if i % 10 != 9 {
            sql.push_str(&format!(
                "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at) \
                 VALUES ('{}', 'd', 'alice', 'x', '2026-01-01T00:00:00.000000000+00:00');",
                message_id(i)
            ));
        }
        let t = i * 10;
        if i % 3 == 0 {
            react(&mut sql, i, "bob", "👍", Some("d"), t);
            react(&mut sql, i, "alice", "👍", Some("d"), t); // same stamp as bob's
            react(&mut sql, i, "bob", "❤️", None, t + 1);
        }
        if i % 5 == 0 {
            react(&mut sql, i, "alice", "😂", None, t + 2);
        }
        if i % 7 == 0 {
            react(&mut sql, i, "mallory", "💀", Some("g2"), t + 3);
        }
        if i % 11 == 0 {
            react(&mut sql, i, "alice", "🔥", Some("c1"), t + 4);
        }
        if i % 13 == 0 {
            react(&mut sql, i, "bob", "😮", Some("d"), t + 5);
        }
    }
    conn.execute_batch(&sql).await.unwrap();
}

/// The read path before #2232, verbatim: `message_lookup`'s per-id loop over
/// `visible_reactions` and `envelope_conversation`.
async fn serial_reference(
    conn: &Connection,
    message_ids: &[String],
    user_id: &str,
) -> Vec<MessageReactions> {
    let mut reactions = Vec::new();
    let mut membership = HashMap::new();
    for message_id in message_ids {
        let grouped = old_visible_reactions(conn, message_id, user_id, &mut membership).await;
        if !grouped.is_empty() {
            reactions.push(MessageReactions {
                message_id: message_id.clone(),
                reactions: grouped,
            });
        }
    }
    reactions
}

async fn old_envelope_conversation(conn: &Connection, message_id: &str, user_id: &str) -> Option<String> {
    let mut rows = conn
        .query(
            "SELECT conversation_id FROM message_envelope WHERE id = ?1 AND type = 'message'",
            libsql::params![message_id.to_string()],
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap()?;
    let cid: String = row.get(0).unwrap();
    drop(rows);
    if pollis_delivery::writes::is_member(conn, &cid, user_id).await.unwrap() {
        Some(cid)
    } else {
        None
    }
}

async fn old_visible_reactions(
    conn: &Connection,
    message_id: &str,
    user_id: &str,
    membership: &mut HashMap<String, bool>,
) -> Vec<ReactionWire> {
    let envelope = old_envelope_conversation(conn, message_id, user_id).await;
    let mut rows = conn
        .query(
            "SELECT emoji, user_id, conversation_id FROM message_reaction \
             WHERE message_id = ?1 ORDER BY created_at ASC",
            libsql::params![message_id.to_string()],
        )
        .await
        .unwrap();
    let mut fetched: Vec<(String, String, Option<String>)> = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        fetched.push((row.get(0).unwrap(), row.get(1).unwrap(), row.get(2).unwrap()));
    }
    drop(rows);

    let mut out: Vec<ReactionWire> = Vec::new();
    for (emoji, reactor, conversation) in fetched {
        let visible = match conversation {
            None => envelope.is_some(),
            Some(c) if envelope.as_deref() == Some(c.as_str()) => true,
            Some(c) => match membership.get(&c) {
                Some(known) => *known,
                None => {
                    let member = pollis_delivery::writes::is_member(conn, &c, user_id).await.unwrap();
                    membership.insert(c, member);
                    member
                }
            },
        };
        if !visible {
            continue;
        }
        match out.iter_mut().find(|r| r.emoji == emoji) {
            Some(existing) => existing.user_ids.push(reactor),
            None => out.push(ReactionWire {
                emoji,
                user_ids: vec![reactor],
            }),
        }
    }
    out
}

/// A message id with its `(emoji, reactors)` groups.
type Flat = (String, Vec<(String, Vec<String>)>);

fn flatten(v: &[MessageReactions]) -> Vec<Flat> {
    v.iter()
        .map(|m| {
            (
                m.message_id.clone(),
                m.reactions
                    .iter()
                    .map(|r| (r.emoji.clone(), r.user_ids.clone()))
                    .collect(),
            )
        })
        .collect()
}

/// Every message id, plus ids that never existed and a repeat, in a
/// shuffled-looking order so request order is not storage order.
fn request_ids(messages: usize) -> Vec<String> {
    let mut ids: Vec<String> = (0..messages).rev().map(message_id).collect();
    ids.insert(17, "never-existed".to_string());
    ids.insert(450, message_id(3)); // a repeat, in another chunk than the first
    ids.push("also-never-existed".to_string());
    ids
}

/// The batched read returns exactly what the per-id read did — same ids, same
/// order, same emoji groups and reactors — for each viewer, over a DM long
/// enough to span many chunks. And the gate still holds: eve sees nothing,
/// mallory only her own row in her own group.
#[tokio::test]
async fn a_long_dm_reads_the_same_reactions_batched_as_per_id() {
    let db = common::TempDb::open("reactions.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");
    seed(&conn, MESSAGES).await;
    let ids = request_ids(MESSAGES);

    for who in ["alice", "bob", "mallory", "eve"] {
        let want = serial_reference(&conn, &ids, who).await;
        let got = visible_reactions(&conn, &ids, who).await.unwrap();
        assert_eq!(flatten(&got), flatten(&want), "{who}");
    }

    let eve = visible_reactions(&conn, &ids, "eve").await.unwrap();
    assert!(eve.is_empty(), "a non-member sees no reaction: {eve:?}");
    let mallory = visible_reactions(&conn, &ids, "mallory").await.unwrap();
    assert!(!mallory.is_empty());
    for m in &mallory {
        for r in &m.reactions {
            assert_eq!(
                (r.emoji.as_str(), r.user_ids.as_slice()),
                ("💀", ["mallory".to_string()].as_slice()),
                "mallory sees only her own row declared against her own group"
            );
        }
    }
    let alice = visible_reactions(&conn, &ids, "alice").await.unwrap();
    assert!(
        !alice.iter().any(|m| m.reactions.iter().any(|r| r.emoji == "💀")),
        "a row declared elsewhere does not cross into the DM"
    );
    assert_eq!(
        alice.iter().filter(|m| m.message_id == message_id(3)).count(),
        2,
        "a repeated id answers once per request, as before"
    );
    // m0009 is collected: only its declared rows remain; its legacy rows do not.
    let collected = alice.iter().find(|m| m.message_id == message_id(9)).unwrap();
    assert_eq!(
        collected.reactions.iter().map(|r| r.emoji.as_str()).collect::<Vec<_>>(),
        ["👍"],
        "{collected:?}"
    );
}

/// An empty request reads nothing.
#[tokio::test]
async fn no_ids_is_no_read() {
    let db = common::TempDb::open("reactions.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");
    assert!(visible_reactions(&conn, &[], "alice").await.unwrap().is_empty());
}

/// A full chunk seeks the reaction index per id and the envelope by its key:
/// no table scan, and no sort (the index already orders each message's rows).
#[tokio::test]
async fn the_batched_read_seeks_by_index() {
    let db = common::TempDb::open("plan.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");
    let ids: Vec<String> = (0..pollis_delivery::util::BIND_CHUNK).map(|i| format!("'m{i}'")).collect();
    let sql = visible_reactions_sql(&ids.join(",")).replace(":user_id", "'alice'");
    let mut rows = conn
        .query(&format!("EXPLAIN QUERY PLAN {sql}"), ())
        .await
        .expect("explain");
    let mut plan = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        plan.push(row.get::<String>(3).unwrap());
    }
    let plan = plan.join(" | ");
    assert!(plan.contains("SEARCH r USING INDEX idx_reaction_message"), "{plan}");
    assert!(plan.contains("SEARCH e USING INDEX sqlite_autoindex_message_envelope"), "{plan}");
    assert!(!plan.contains("SCAN r") && !plan.contains("SCAN e"), "{plan}");
    assert!(!plan.contains("TEMP B-TREE"), "{plan}");
}

/// Over the remote (Turso) path: Turso round trips and wall time for a
/// 900-message DM read as the client sends it, 200 ids per request, per-id
/// (before) and batched (after). Each round trip to Turso costs the DS about
/// one network RTT, which is what made the per-id read take seconds.
#[tokio::test]
#[ignore = "needs a sqld binary; see support/sqld.rs"]
async fn a_900_message_dm_costs_a_few_round_trips_not_hundreds() {
    const N: usize = 900;
    const CLIENT_BATCH: usize = 200;
    let remote = common::sqld::RemoteDb::single_db().await;
    let conn = remote.db.conn().await.unwrap();
    seed(&conn, N).await;
    let ids: Vec<String> = (0..N).rev().map(message_id).collect();

    remote.proxy.reset();
    let started = Instant::now();
    let mut before = Vec::new();
    for chunk in ids.chunks(CLIENT_BATCH) {
        before.extend(serial_reference(&conn, chunk, "alice").await);
    }
    let before_ms = started.elapsed().as_millis();
    let before_trips = remote.proxy.round_trips();

    remote.proxy.reset();
    let started = Instant::now();
    let mut after = Vec::new();
    for chunk in ids.chunks(CLIENT_BATCH) {
        after.extend(visible_reactions(&conn, chunk, "alice").await.unwrap());
    }
    let after_ms = started.elapsed().as_millis();
    let after_trips = remote.proxy.round_trips();

    eprintln!(
        "#2232 {N} ids in {} requests: per-id {before_trips} round trips {before_ms} ms; \
         batched {after_trips} round trips {after_ms} ms",
        N.div_ceil(CLIENT_BATCH)
    );
    assert_eq!(flatten(&after), flatten(&before));
    let chunks: usize = ids
        .chunks(CLIENT_BATCH)
        .map(|c| c.len().div_ceil(pollis_delivery::util::BIND_CHUNK))
        .sum();
    assert_eq!(after_trips, chunks, "one statement per bind chunk");
    assert!(before_trips >= 2 * N, "{before_trips}");
}
