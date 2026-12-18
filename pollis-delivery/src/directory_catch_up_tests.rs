//! #2181 folds catch-up's reads into three round trips. Its answers must be
//! byte for byte what the reads it replaced gave, for every shape: a group
//! with a channel that has no watermark row and one whose `last_seq` is
//! NULL, more conversations than one envelope read binds, a DM, a
//! non-member, an unknown id. `legacy` below is the code as it was before,
//! its SQL verbatim.

use super::*;
use std::sync::Arc;

mod legacy {
    use super::super::*;

    pub(super) async fn resolve_conversation(
        conn: &Connection,
        id: &str,
    ) -> anyhow::Result<Option<(String, ConversationKind)>> {
        let mut rows = conn
            .query(
                "SELECT (SELECT group_id FROM channels WHERE id = ?1), \
                        EXISTS (SELECT 1 FROM dm_channel WHERE id = ?1), \
                        EXISTS (SELECT 1 FROM groups WHERE id = ?1)",
                libsql::params![id.to_string()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        if let Some(group_id) = row.get::<Option<String>>(0)? {
            return Ok(Some((group_id, ConversationKind::Channel)));
        }
        if row.get::<i64>(1)? != 0 {
            return Ok(Some((id.to_string(), ConversationKind::Dm)));
        }
        if row.get::<i64>(2)? != 0 {
            return Ok(Some((id.to_string(), ConversationKind::Group)));
        }
        Ok(None)
    }

    async fn is_member(conn: &Connection, conversation_id: &str, user_id: &str) -> anyhow::Result<bool> {
        let mut rows = conn
            .query(
                "SELECT 1 WHERE \
                    EXISTS (SELECT 1 FROM dm_channel_member \
                            WHERE dm_channel_id = ?1 AND user_id = ?2) \
                 OR EXISTS (SELECT 1 FROM group_member \
                            WHERE group_id = ?1 AND user_id = ?2) \
                 OR EXISTS (SELECT 1 FROM channels c \
                            JOIN group_member gm ON gm.group_id = c.group_id \
                            WHERE c.id = ?1 AND gm.user_id = ?2) \
                 LIMIT 1",
                libsql::params![conversation_id.to_string(), user_id.to_string()],
            )
            .await?;
        Ok(rows.next().await?.is_some())
    }

    async fn fetch_watermarks(
        conn: &Connection,
        conversation_ids: &[String],
        user_id: &str,
        device_id: &str,
    ) -> anyhow::Result<HashMap<String, i64>> {
        let sql = format!(
            "SELECT conversation_id, COALESCE(last_seq, 0) FROM conversation_watermark \
             WHERE user_id = ?1 AND device_id = ?2 AND conversation_id IN ({})",
            crate::util::placeholders(conversation_ids.len(), 3)
        );
        let mut params: Vec<libsql::Value> = Vec::with_capacity(conversation_ids.len() + 2);
        params.push(user_id.to_string().into());
        params.push(device_id.to_string().into());
        for cid in conversation_ids {
            params.push(cid.clone().into());
        }
        let mut rows = conn.query(&sql, params).await?;
        let mut out = HashMap::new();
        while let Some(row) = rows.next().await? {
            out.insert(row.get(0)?, row.get(1)?);
        }
        Ok(out)
    }

    async fn fetch_envelopes(
        conn: &Connection,
        conversation_ids: &[String],
        user_id: &str,
        device_id: &str,
    ) -> anyhow::Result<Vec<EnvelopeWire>> {
        let mut out = Vec::new();
        for chunk in conversation_ids.chunks(BIND_CHUNK / 2) {
            let watermarks = fetch_watermarks(conn, chunk, user_id, device_id).await?;
            let mut clauses = Vec::with_capacity(chunk.len());
            let mut params: Vec<libsql::Value> = Vec::with_capacity(chunk.len() * 2);
            for (i, cid) in chunk.iter().enumerate() {
                clauses.push(format!(
                    "(conversation_id = ?{} AND seq > ?{})",
                    i * 2 + 1,
                    i * 2 + 2
                ));
                params.push(cid.clone().into());
                params.push(watermarks.get(cid).copied().unwrap_or(0).into());
            }
            let sql = format!(
                "SELECT conversation_id, id, sender_id, ciphertext, reply_to_id, \
                        target_message_id, sent_at, type, seq, rowid \
                 FROM message_envelope \
                 WHERE {} \
                 ORDER BY conversation_id ASC, seq ASC",
                clauses.join(" OR ")
            );
            let mut rows = conn.query(&sql, params).await?;
            while let Some(row) = rows.next().await? {
                out.push(EnvelopeWire {
                    conversation_id: row.get(0)?,
                    id: row.get(1)?,
                    sender_id: row.get(2)?,
                    ciphertext: row.get(3)?,
                    reply_to_id: row.get(4)?,
                    target_message_id: row.get(5)?,
                    sent_at: row.get(6)?,
                    kind: row.get(7)?,
                    seq: row.get::<Option<i64>>(8).ok().flatten(),
                    arrival: row.get::<Option<i64>>(9).ok().flatten(),
                });
            }
        }
        Ok(out)
    }

    pub(super) async fn catch_up_answer(
        state: &AppState,
        who: &str,
        device_id: &str,
        parsed: &CatchUpBody,
    ) -> anyhow::Result<CatchUpResponse> {
        let who = who.to_string();
        let device_id = device_id.to_string();
        let conn = state.db.conn().await?;
        let Some((mls_group_id, kind)) = resolve_conversation(&conn, &parsed.conversation_id).await?
        else {
            return Ok(CatchUpResponse {
                authorized: false,
                mls_group_id: parsed.conversation_id.clone(),
                kind: ConversationKind::Group,
                conversation_ids: Vec::new(),
                envelopes: Vec::new(),
                dm: None,
                roster: Vec::new(),
                head: None,
                membership_version: None,
                // Fields #2160 added: what a body that asks none of them gets.
                pending: None,
                group_info_head: None,
                blocked: None,
                advanced: Some(0),
                ingest: None,
                group_id: None,
            });
        };
        if !is_member(&conn, &mls_group_id, &who).await? {
            return Ok(CatchUpResponse {
                authorized: false,
                mls_group_id,
                kind,
                conversation_ids: Vec::new(),
                envelopes: Vec::new(),
                dm: None,
                roster: Vec::new(),
                head: None,
                membership_version: None,
                // Fields #2160 added: what a body that asks none of them gets.
                pending: None,
                group_info_head: None,
                blocked: None,
                advanced: Some(0),
                ingest: None,
                group_id: None,
            });
        }
        let conversation_ids = match kind {
            ConversationKind::Dm => vec![mls_group_id.clone()],
            _ => crate::util::query_strings(
                &conn,
                "SELECT id FROM channels WHERE group_id = ?1",
                libsql::params![mls_group_id.clone()],
            )
            .await?,
        };
        let (head, envelopes) = if parsed.want_envelopes {
            let log = state.log_db.conn().await?;
            let (generation, epoch) = crate::commit::head(&log, &mls_group_id).await?;
            let head = LogHead { generation, epoch };
            let envelopes = fetch_envelopes(&conn, &conversation_ids, &who, &device_id).await?;
            (Some(head), envelopes)
        } else {
            (None, Vec::new())
        };
        let dm = if parsed.want_dm && kind == ConversationKind::Dm {
            dm_channel(&conn, &mls_group_id).await?
        } else {
            None
        };
        let roster = if parsed.want_roster {
            desired_roster(&conn, &mls_group_id).await?
        } else {
            Vec::new()
        };
        let membership_version = if parsed.want_membership_version {
            Some(membership_version(&conn, &mls_group_id).await?)
        } else {
            None
        };
        Ok(CatchUpResponse {
            authorized: true,
            mls_group_id,
            kind,
            conversation_ids,
            envelopes,
            dm,
            roster,
            head,
            membership_version,
            pending: None,
            group_info_head: None,
            blocked: None,
            advanced: Some(0),
            ingest: None,
            group_id: crate::secret_channels::owning_group(&conn, &parsed.conversation_id).await?,
        })
    }
}

async fn state() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::Db::connect_local(dir.path().join("c.db").to_str().unwrap())
        .await
        .unwrap();
    let conn = db.conn().await.unwrap();
    crate::db::apply_schema::single_db(&conn).await.unwrap();
    let mut sql = String::from(
        "INSERT INTO conversation (id, kind) VALUES ('g', 'group');
         INSERT INTO groups (id, name, owner_id) VALUES ('g', 'G', 'alice');
         INSERT INTO group_member (group_id, user_id, role) VALUES ('g', 'alice', 'admin');
         INSERT INTO group_member (group_id, user_id, role) VALUES ('g', 'bob', 'member');
         INSERT INTO group_invite (id, group_id, inviter_id, invitee_id) VALUES ('i1', 'g', 'alice', 'carol');
         INSERT INTO conversation_membership_version (conversation_id, version) VALUES ('g', 3);
         INSERT INTO conversation (id, kind) VALUES ('d', 'dm');
         INSERT INTO dm_channel (id, created_by) VALUES ('d', 'alice');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, accepted_at) VALUES ('d', 'alice', 'alice', '2026-01-01');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('d', 'bob', 'alice');
         INSERT INTO conversation (id, kind) VALUES ('big', 'group');
         INSERT INTO groups (id, name, owner_id) VALUES ('big', 'Big', 'alice');
         INSERT INTO group_member (group_id, user_id, role) VALUES ('big', 'alice', 'admin');",
    );
    // Channels named out of sorted order, so the list's order is the table's.
    for ch in ["c3", "c1", "c2"] {
        sql.push_str(&format!(
            "INSERT INTO conversation (id, kind) VALUES ('{ch}', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('{ch}', 'g', '{ch}');"
        ));
    }
    for i in 0..(BIND_CHUNK / 2 + 13) {
        sql.push_str(&format!(
            "INSERT INTO conversation (id, kind) VALUES ('big{i:03}', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('big{i:03}', 'big', 'b{i}');"
        ));
    }
    conn.execute_batch(&sql).await.unwrap();
    for (conv, n) in [("c1", 3), ("c2", 2), ("c3", 2), ("d", 2)] {
        for k in 0..n {
            send(&conn, &format!("{conv}-m{k}"), conv).await;
        }
    }
    for i in 0..(BIND_CHUNK / 2 + 13) {
        send(&conn, &format!("big{i:03}-m"), &format!("big{i:03}")).await;
    }
    // a1's cursors: c1 at 1 (one read, two to come), c2 a row with NULL
    // last_seq, c3 no row at all; d at 1; every other `big` channel read.
    // The cursor column in its one format (#908); catch-up reads `last_seq`.
    let at = crate::messages::seeded_watermark_cursor();
    let mut marks = format!(
        "INSERT INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq) VALUES ('c1', 'alice', 'a1', '{at}', 1);
         INSERT INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq) VALUES ('c2', 'alice', 'a1', '{at}', NULL);
         INSERT INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq) VALUES ('d', 'alice', 'a1', '{at}', 1);",
    );
    for i in (0..(BIND_CHUNK / 2 + 13)).step_by(2) {
        marks.push_str(&format!(
            "INSERT INTO conversation_watermark (conversation_id, user_id, device_id, last_fetched_at, last_seq) VALUES ('big{i:03}', 'alice', 'a1', '{at}', 1);"
        ));
    }
    conn.execute_batch(&marks).await.unwrap();
    drop(conn);
    (dir, AppState::new(Arc::new(db), false))
}

async fn send(conn: &Connection, id: &str, conversation_id: &str) {
    let body = pollis_api::messages::SendMessageBody {
        id: id.to_string(),
        conversation_id: conversation_id.to_string(),
        sender_id: Some("sealed".into()),
        ciphertext: "mls:00".into(),
        reply_to_id: None,
        sent_at: "2026-09-01T00:00:00+00:00".into(),
        sealed: 1,
        generation: None,
        epoch: None,
        push_to: None,
        push_mentions: None,
        delete_token_hash: Some(crate::messages::FIXTURE_CAPABILITY_HASH.into()),
    };
    let out = crate::messages::apply_send_message(conn, None, &body).await.unwrap();
    assert!(matches!(out, crate::writes::WriteOutcome::Ok), "{out:?}");
}

fn body(conversation_id: &str, flags: [bool; 4]) -> CatchUpBody {
    let [want_envelopes, want_dm, want_roster, want_membership_version] = flags;
    serde_json::from_value(serde_json::json!({
        "conversation_id": conversation_id,
        "want_envelopes": want_envelopes,
        "want_dm": want_dm,
        "want_roster": want_roster,
        "want_membership_version": want_membership_version,
    }))
    .unwrap()
}

#[tokio::test]
async fn the_folded_catch_up_answers_exactly_as_before() {
    let (_dir, state) = state().await;
    let flag_sets = [
        [true, true, true, true],
        [true, false, false, false],
        [false, false, false, true],
        [false, false, false, false],
    ];
    let mut compared = 0;
    for conversation in ["c1", "c2", "c3", "g", "d", "big", "big007", "no-such-id"] {
        for who in ["alice", "bob", "carol", "mallory"] {
            for device in ["a1", "a2"] {
                for flags in flag_sets {
                    let parsed = body(conversation, flags);
                    let new = catch_up_answer(&state, who, device, &parsed).await.unwrap();
                    let old = legacy::catch_up_answer(&state, who, device, &parsed).await.unwrap();
                    assert_eq!(
                        serde_json::to_string(&new).unwrap(),
                        serde_json::to_string(&old).unwrap(),
                        "{conversation} as {who}/{device} with {flags:?}"
                    );
                    compared += 1;
                }
            }
        }
    }
    assert_eq!(compared, 8 * 4 * 2 * 4);
}

/// The shapes the comparison above must have exercised, pinned so a
/// fixture change cannot quietly drop one.
#[tokio::test]
async fn the_fixture_covers_every_watermark_shape() {
    let (_dir, state) = state().await;
    let all = [true, true, true, true];
    let group = catch_up_answer(&state, "alice", "a1", &body("c1", all)).await.unwrap();
    assert!(group.authorized);
    assert_eq!(group.conversation_ids, ["c3", "c1", "c2"], "the table's order");
    let ids: Vec<&str> = group.envelopes.iter().map(|e| e.id.as_str()).collect();
    // c1 past its watermark; c2's NULL last_seq and c3's missing row both read as 0.
    assert_eq!(ids, ["c1-m1", "c1-m2", "c2-m0", "c2-m1", "c3-m0", "c3-m1"]);
    assert_eq!(group.membership_version, Some(3));

    let big = catch_up_answer(&state, "alice", "a1", &body("big", all)).await.unwrap();
    assert!(big.conversation_ids.len() > BIND_CHUNK / 2, "spans two envelope reads");
    assert_eq!(big.envelopes.len(), (BIND_CHUNK / 2 + 13) / 2);

    let fresh_device = catch_up_answer(&state, "alice", "a2", &body("d", all)).await.unwrap();
    assert_eq!(fresh_device.envelopes.len(), 2, "no watermark row at all: everything");

    let outsider = catch_up_answer(&state, "mallory", "m1", &body("c1", all)).await.unwrap();
    assert!(!outsider.authorized);
    assert!(outsider.conversation_ids.is_empty() && outsider.envelopes.is_empty());
    assert!(outsider.head.is_none() && outsider.membership_version.is_none());
    assert_eq!(outsider.mls_group_id, "g");

    let unknown = catch_up_answer(&state, "alice", "a1", &body("no-such-id", all)).await.unwrap();
    assert!(!unknown.authorized);
    assert_eq!(unknown.mls_group_id, "no-such-id");
    assert_eq!(unknown.kind, ConversationKind::Group);
}

// ---- #2160: the pending flags, the GroupInfo head, the DM block gate and the owed cursors ----

fn body_2160(conversation_id: &str, pending: bool, want_blocked: bool, advance: Vec<WatermarkAdvance>) -> CatchUpBody {
    let mut b = body(conversation_id, [true, true, false, true]);
    b.pending_in_suite = pending.then_some(1);
    b.want_blocked = want_blocked;
    b.advance = advance;
    b
}

async fn exec(state: &AppState, sql: &str) {
    state.db.conn().await.unwrap().execute_batch(sql).await.unwrap();
}

/// `welcome_pending` is exactly whether the drain would find a Welcome for this device: every
/// row shape the drain's selection distinguishes (addressed to this device, to another device
/// of the same user, a legacy row addressed to no device, a delivered row, another user's).
#[tokio::test]
async fn welcome_pending_is_exactly_what_the_drain_would_fetch() {
    let (_dir, state) = state().await;
    let shapes: [(&str, &str); 6] = [
        ("none", ""),
        ("this device", "INSERT INTO mls_welcome (id, conversation_id, recipient_id, welcome_data, recipient_device_id) VALUES ('w1', 'g', 'alice', x'01', 'a1');"),
        ("another device", "INSERT INTO mls_welcome (id, conversation_id, recipient_id, welcome_data, recipient_device_id) VALUES ('w2', 'g', 'alice', x'01', 'a2');"),
        ("legacy, no device", "INSERT INTO mls_welcome (id, conversation_id, recipient_id, welcome_data) VALUES ('w3', 'd', 'alice', x'01');"),
        ("delivered", "INSERT INTO mls_welcome (id, conversation_id, recipient_id, welcome_data, recipient_device_id, delivered) VALUES ('w4', 'g', 'alice', x'01', 'a1', 1);"),
        ("another user", "INSERT INTO mls_welcome (id, conversation_id, recipient_id, welcome_data, recipient_device_id) VALUES ('w5', 'g', 'bob', x'01', 'b1');"),
    ];
    for (label, sql) in shapes {
        exec(&state, "DELETE FROM mls_welcome").await;
        if !sql.is_empty() {
            exec(&state, sql).await;
        }
        for (who, device) in [("alice", "a1"), ("alice", "a2"), ("bob", "b1")] {
            // From any conversation the caller is in: the flag is device-wide.
            for conversation in ["c1", "d"] {
                let answer = catch_up_answer(&state, who, device, &body_2160(conversation, true, false, vec![]))
                    .await
                    .unwrap();
                if !answer.authorized {
                    continue;
                }
                let log = state.log_db.conn().await.unwrap();
                let drain = crate::reads::pending_welcomes(&log, who, device).await.unwrap();
                assert_eq!(
                    answer.pending.map(|p| p.welcome_pending),
                    Some(!drain.is_empty()),
                    "{label}: {who}/{device} via {conversation}"
                );
            }
        }
    }
}

/// The one log statement answers the head exactly as `commit::head` does, and the GroupInfo
/// position exactly as the conversation-state read does, for an empty log, one lineage and a
/// migrated one.
#[tokio::test]
async fn the_log_read_answers_the_head_and_group_info_by_their_own_definitions() {
    let (_dir, state) = state().await;
    let logs = [
        "",
        "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES ('g', 0, 0, 'alice', x'01');
         INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES ('g', 0, 1, 'alice', x'02');
         INSERT INTO mls_group_info (conversation_id, generation, epoch, group_info, updated_by_device_id) VALUES ('g', 0, 2, x'03', 'a1');",
        "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES ('g', 1, 0, 'alice', x'04');
         UPDATE mls_group_info SET generation = 1, epoch = 1 WHERE conversation_id = 'g';",
    ];
    for (i, sql) in logs.iter().enumerate() {
        if !sql.is_empty() {
            exec(&state, sql).await;
        }
        let answer = catch_up_answer(&state, "alice", "a1", &body_2160("c1", true, false, vec![])).await.unwrap();
        let log = state.log_db.conn().await.unwrap();
        let (generation, epoch) = crate::commit::head(&log, "g").await.unwrap();
        assert_eq!(answer.head, Some(LogHead { generation, epoch }), "log shape {i}");
        let mut rows = log
            .query("SELECT generation, epoch FROM mls_group_info WHERE conversation_id = 'g'", ())
            .await
            .unwrap();
        let expected = rows
            .next()
            .await
            .unwrap()
            .map(|row| GroupInfoHead { generation: row.get(0).unwrap(), epoch: row.get(1).unwrap() });
        assert_eq!(answer.group_info_head, expected, "log shape {i}");
        // Asked without the pending flag, neither is answered, and the head is unchanged.
        let plain = catch_up_answer(&state, "alice", "a1", &body_2160("c1", false, false, vec![])).await.unwrap();
        assert_eq!(plain.head, answer.head);
        assert!(plain.pending.is_none() && plain.group_info_head.is_none());
    }
}

/// The pool rides on the pending answer, counted by the drain's own two reads.
#[tokio::test]
async fn the_pool_is_counted_as_the_drain_counts_it() {
    let (_dir, state) = state().await;
    exec(
        &state,
        "INSERT INTO users (id, email, username) VALUES ('alice', 'a@x', 'alice');
         INSERT INTO mls_key_package (ref_hash, user_id, key_package, device_id, ciphersuite) VALUES ('k1', 'alice', x'01', 'a1', 1);
         INSERT INTO mls_key_package (ref_hash, user_id, key_package, device_id, ciphersuite) VALUES ('k2', 'alice', x'01', 'a1', 1);
         INSERT INTO mls_key_package (ref_hash, user_id, key_package, device_id, ciphersuite, claimed) VALUES ('k3', 'alice', x'01', 'a1', 1, 1);",
    )
    .await;
    for (device, want_last_resort) in [("a1", false), ("a2", false)] {
        let answer = catch_up_answer(&state, "alice", device, &body_2160("c1", true, false, vec![])).await.unwrap();
        let main = state.db.conn().await.unwrap();
        let n = crate::account_reads::unclaimed_key_package_count(&main, "alice", device, 1).await.unwrap();
        let lr = crate::account_reads::has_last_resort_key_package(&main, "alice", device, 1).await.unwrap();
        let pending = answer.pending.expect("asked");
        assert_eq!(pending.unclaimed_key_packages, Some(n), "{device}");
        assert_eq!(pending.has_last_resort_key_package, Some(lr), "{device}");
        assert_eq!(lr, want_last_resort);
    }
}

/// The DM gate answers by the one block predicate, in both directions, and only for a DM that
/// asked for it.
#[tokio::test]
async fn the_dm_block_gate_is_the_block_predicate() {
    let (_dir, state) = state().await;
    let ask = || body_2160("d", false, true, vec![]);
    for (label, sql, blocked) in [
        ("no block", "", false),
        ("alice blocked bob", "INSERT INTO user_block (blocker_id, blocked_id) VALUES ('alice', 'bob');", true),
        ("bob blocked alice", "DELETE FROM user_block; INSERT INTO user_block (blocker_id, blocked_id) VALUES ('bob', 'alice');", true),
        ("unrelated", "DELETE FROM user_block; INSERT INTO user_block (blocker_id, blocked_id) VALUES ('bob', 'carol');", false),
    ] {
        if !sql.is_empty() {
            exec(&state, sql).await;
        }
        for who in ["alice", "bob"] {
            let answer = catch_up_answer(&state, who, "x1", &ask()).await.unwrap();
            let conn = state.db.conn().await.unwrap();
            let other = if who == "alice" { "bob" } else { "alice" };
            let by_predicate = !blocked_among(&conn, who, &[other.to_string()]).await.unwrap().is_empty();
            assert_eq!(answer.blocked, Some(by_predicate), "{label} as {who}");
            assert_eq!(by_predicate, blocked, "{label} as {who}");
        }
    }
    // Not asked, or not a DM: no answer.
    let unasked = catch_up_answer(&state, "alice", "a1", &body_2160("d", false, false, vec![])).await.unwrap();
    assert_eq!(unasked.blocked, None);
    let group = catch_up_answer(&state, "alice", "a1", &body_2160("c1", false, true, vec![])).await.unwrap();
    assert_eq!(group.blocked, None);
}

fn advance(conversation_id: &str, last_seq: i64) -> WatermarkAdvance {
    WatermarkAdvance {
        conversation_id: conversation_id.to_string(),
        device_id: "a1".to_string(),
        last_seq,
        last_fetched_at: crate::messages::seeded_watermark_cursor(),
    }
}

async fn last_seq(state: &AppState, conversation_id: &str, user: &str, device: &str) -> Option<i64> {
    let conn = state.db.conn().await.unwrap();
    let mut rows = conn
        .query(
            "SELECT last_seq FROM conversation_watermark WHERE conversation_id = ?1 AND user_id = ?2 AND device_id = ?3",
            libsql::params![conversation_id, user, device],
        )
        .await
        .unwrap();
    rows.next().await.unwrap().and_then(|r| r.get::<Option<i64>>(0).unwrap())
}

/// A carried cursor is applied before the envelopes are read, and exactly as the watermark
/// endpoint applies one: monotone, refused for a non-member, keyed on the caller's device.
#[tokio::test]
async fn carried_cursors_apply_first_and_exactly_as_the_endpoint_does() {
    let (_dir, state) = state().await;
    // c1 holds seqs 1..=3; the cursor at 1 leaves two to fetch. Carrying 3 leaves none.
    let answer = catch_up_answer(&state, "alice", "a1", &body_2160("c1", false, false, vec![advance("c1", 3)])).await.unwrap();
    assert_eq!(answer.advanced, Some(1));
    assert!(
        !answer.envelopes.iter().any(|e| e.conversation_id == "c1"),
        "the cursor moved before the read: {:?}",
        answer.envelopes.iter().map(|e| &e.id).collect::<Vec<_>>()
    );
    assert_eq!(last_seq(&state, "c1", "alice", "a1").await, Some(3));

    // Never backwards.
    let answer = catch_up_answer(&state, "alice", "a1", &body_2160("c1", false, false, vec![advance("c1", 1)])).await.unwrap();
    assert_eq!(answer.advanced, Some(1));
    assert_eq!(last_seq(&state, "c1", "alice", "a1").await, Some(3));

    // A conversation the caller is not in: refused as the endpoint refuses it, still processed,
    // and it never blocks the cursors after it. (Auth off here, so membership is not checked by
    // the endpoint either; the authenticated case is the flows suite's.)
    let twin = crate::messages::apply_advance_watermark(
        &state.db.conn().await.unwrap(),
        None,
        &crate::messages::WatermarkBody {
            conversation_id: "c2".into(),
            user_id: Some("alice".into()),
            device_id: "a9".into(),
            last_seq: Some(-1),
            last_fetched_at: crate::messages::seeded_watermark_cursor(),
        },
    )
    .await
    .unwrap();
    assert!(!matches!(twin, crate::writes::WriteOutcome::Ok), "a negative cursor is refused");
    let answer = catch_up_answer(
        &state,
        "alice",
        "a1",
        &body_2160("g", false, false, vec![advance("c2", -1), advance("c3", 2)]),
    )
    .await
    .unwrap();
    assert_eq!(answer.advanced, Some(2));
    assert_eq!(last_seq(&state, "c2", "alice", "a1").await, None, "refused: NULL row untouched");
    assert_eq!(last_seq(&state, "c3", "alice", "a1").await, Some(2));
    // Keyed on the caller's device only.
    assert_eq!(last_seq(&state, "c3", "alice", "a2").await, None);

    // No list: `Some(0)`, so a client can tell this DS from one that predates the field.
    let answer = catch_up_answer(&state, "alice", "a1", &body_2160("c1", false, false, vec![])).await.unwrap();
    assert_eq!(answer.advanced, Some(0));
    // Even for an id the caller cannot read.
    let answer = catch_up_answer(&state, "mallory", "m1", &body_2160("c1", false, false, vec![])).await.unwrap();
    assert!(!answer.authorized);
    assert_eq!(answer.advanced, Some(0));

    // At most MAX_ADVANCES are processed.
    let many: Vec<WatermarkAdvance> = (0..MAX_ADVANCES + 5).map(|_| advance("c1", 3)).collect();
    let answer = catch_up_answer(&state, "alice", "a1", &body_2160("c1", false, false, many)).await.unwrap();
    assert_eq!(answer.advanced, Some(MAX_ADVANCES as u32));
}

/// An old client's body (none of the #2160 fields) still parses, and the new fields stay off the
/// wire when unset, so an older DS receives exactly what it did before.
#[test]
fn the_new_fields_are_additive_on_the_wire() {
    let old: CatchUpBody = serde_json::from_value(serde_json::json!({
        "conversation_id": "c1", "want_envelopes": true,
    }))
    .unwrap();
    assert!(old.pending_in_suite.is_none() && !old.want_blocked && old.advance.is_empty());
    let sent = serde_json::to_value(&old).unwrap();
    for field in ["pending_in_suite", "advance"] {
        assert!(sent.get(field).is_none(), "{field} on the wire while unset");
    }
    let old_answer: CatchUpResponse = serde_json::from_value(serde_json::json!({
        "authorized": true, "mls_group_id": "g", "kind": "group", "conversation_ids": [],
    }))
    .unwrap();
    assert!(old_answer.pending.is_none() && old_answer.group_info_head.is_none());
    assert!(old_answer.blocked.is_none() && old_answer.advanced.is_none());
}

/// With auth on (#2160 review): a carried cursor is refused exactly as the watermark endpoint
/// refuses its body: for a conversation the signer is not in, and for any device but the
/// signing one. Each refusal is still counted in `advanced` (processed, so the client clears
/// it) and writes no row. Built from JSON, as a client sends it.
#[tokio::test]
async fn with_auth_on_a_carried_cursor_is_refused_for_another_device_or_conversation() {
    let (_dir, open) = state().await;
    let state = AppState::new(Arc::clone(&open.db), true);
    let at = crate::messages::seeded_watermark_cursor();
    let body: CatchUpBody = serde_json::from_value(serde_json::json!({
        "conversation_id": "c1",
        "want_envelopes": true,
        "advance": [
            // Another device of the signer's account: refused, no row for either device.
            { "conversation_id": "c2", "device_id": "b2", "last_seq": 2, "last_fetched_at": at },
            // A conversation the signer is not in: refused.
            { "conversation_id": "big001", "device_id": "b1", "last_seq": 1, "last_fetched_at": at },
            // The signer's own device in its own conversation: applied.
            { "conversation_id": "c3", "device_id": "b1", "last_seq": 2, "last_fetched_at": at },
        ],
    }))
    .unwrap();
    // Signed by bob's device b1 (the verified identity the handler passes in).
    let answer = catch_up_answer(&state, "bob", "b1", &body).await.unwrap();
    assert!(answer.authorized);
    assert_eq!(answer.advanced, Some(3), "every entry processed, refusals included");
    assert_eq!(last_seq(&state, "c2", "bob", "b1").await, None, "another device's cursor never moves the signer's");
    assert_eq!(last_seq(&state, "c2", "bob", "b2").await, None, "nor the other device's, unsigned by it");
    assert_eq!(last_seq(&state, "big001", "bob", "b1").await, None, "not a member: refused");
    assert_eq!(last_seq(&state, "c3", "bob", "b1").await, Some(2), "the signer's own cursor applies");
}
