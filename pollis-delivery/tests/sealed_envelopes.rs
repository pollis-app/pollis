//! #2478: no stored envelope names its author, whatever its kind.
//!
//! Sends, redactions and receipts were already sealed (#331, #607); edits and
//! admin-delete tombstones stored the acting account's id. Now the schema
//! (migration 000065) and the one insert path (`insert_envelope`) both keep
//! `message_envelope.sender_id` at the sentinel, so these prove the invalid
//! state cannot be stored: by raw SQL, by every write path, and for rows
//! written before the migration.

use pollis_delivery::messages::{
    apply_delete_message, apply_edit_message, apply_send_message, DeleteMessageBody,
    EditMessageBody, SendMessageBody, SEALED_SENDER_SENTINEL,
};
use pollis_delivery::writes::WriteOutcome;

mod common;

/// `base64(SHA-256("fixture-capability"))`, and its preimage (#1135).
const CAPABILITY_HASH: &str = "MB8lyVjsEQamFuSzLTRZBVKGFQQ8nXoBjHFF7kvNuAo=";
const CAPABILITY_TOKEN: &str = "fixture-capability";

const DM: &str = "dm-sealed";

async fn exec(c: &libsql::Connection, sql: &str) {
    c.execute_batch(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A DM between alice and bob, on the full production schema.
async fn fresh() -> common::TempDb {
    let db = common::TempDb::open("sealed.db").await;
    let c = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&c).await.expect("schema");
    exec(
        &c,
        &format!(
            "INSERT INTO users (id, email, username) VALUES ('alice', 'a@x', 'alice'), ('bob', 'b@x', 'bob');
             INSERT INTO conversation (id, kind) VALUES ('{DM}', 'dm');
             INSERT INTO dm_channel (id, created_by, created_at) VALUES ('{DM}', 'alice', '2026-01-01');
             INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at)
                 VALUES ('{DM}', 'alice', 'alice', '2026-01-01', '2026-01-01'),
                        ('{DM}', 'bob', 'alice', '2026-01-01', '2026-01-01');"
        ),
    )
    .await;
    db
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// `(sender_id, sealed)` of every stored envelope, by id.
async fn stored(c: &libsql::Connection) -> Vec<(String, String, i64)> {
    let mut rows = c
        .query("SELECT id, sender_id, sealed FROM message_envelope ORDER BY id", ())
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        out.push((row.get(0).unwrap(), row.get(1).unwrap(), row.get(2).unwrap()));
    }
    out
}

fn assert_all_sealed(rows: &[(String, String, i64)]) {
    assert!(!rows.is_empty(), "the fixture stored nothing to check");
    for (id, sender, sealed) in rows {
        assert_eq!(
            (sender.as_str(), *sealed),
            (SEALED_SENDER_SENTINEL, 1),
            "envelope {id} names an author"
        );
    }
}

fn send(id: &str, sender: &str, sealed: i64) -> SendMessageBody {
    SendMessageBody {
        id: id.into(),
        conversation_id: DM.into(),
        sender_id: Some(sender.into()),
        ciphertext: "mls:00".into(),
        reply_to_id: None,
        sent_at: now(),
        sealed,
        push_to: None,
        push_mentions: None,
        generation: None,
        epoch: None,
        delete_token_hash: Some(CAPABILITY_HASH.into()),
    }
}

/// The schema itself: a row of any kind written with a real author keeps none,
/// and no later write can put one back.
#[tokio::test]
async fn the_schema_keeps_no_author_on_any_envelope_kind() {
    let db = fresh().await;
    let c = db.conn().await.unwrap();
    for (id, kind) in [("raw-message", "message"), ("raw-edit", "edit"), ("raw-delete", "delete")] {
        c.execute(
            "INSERT INTO message_envelope \
                 (id, conversation_id, sender_id, ciphertext, sent_at, sealed, type, target_message_id) \
             VALUES (?1, ?2, 'alice', 'mls:00', ?3, 0, ?4, 'raw-message')",
            libsql::params![id, DM, now(), kind],
        )
        .await
        .unwrap_or_else(|e| panic!("{kind}: {e}"));
    }
    assert_all_sealed(&stored(&c).await);

    for sql in [
        "UPDATE message_envelope SET sender_id = 'alice' WHERE id = 'raw-edit'",
        "UPDATE message_envelope SET sealed = 0 WHERE id = 'raw-edit'",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "the schema let `{sql}` through");
    }
    assert_all_sealed(&stored(&c).await);
}

/// Every DS write path: an ordinary sealed send, an unsealed send (no current
/// client sends one), an edit (an older client's body names its author), and
/// an admin-delete tombstone.
#[tokio::test]
async fn every_write_path_stores_the_sentinel() {
    let db = fresh().await;
    let c = db.conn().await.unwrap();

    let ok = |o: WriteOutcome, what: &str| {
        assert!(matches!(o, WriteOutcome::Ok), "{what}: {o:?}");
    };
    ok(
        apply_send_message(&c, Some("alice"), &send("m-sealed", SEALED_SENDER_SENTINEL, 1))
            .await
            .unwrap(),
        "sealed send",
    );
    ok(
        apply_send_message(&c, Some("bob"), &send("m-unsealed", "bob", 0)).await.unwrap(),
        "unsealed send",
    );
    // The shape every shipped client posts: the actor named, held to the signer.
    ok(
        apply_edit_message(
            &c,
            Some("alice"),
            &EditMessageBody {
                envelope_id: "e-1".into(),
                conversation_id: DM.into(),
                target_message_id: "m-sealed".into(),
                sender_id: Some("alice".into()),
                ciphertext: "mls:01".into(),
                sent_at: now(),
                generation: None,
                epoch: None,
                delete_token: Some(CAPABILITY_TOKEN.into()),
            },
        )
        .await
        .unwrap(),
        "edit",
    );
    // The admin branch (`msg_sender_id` is not the actor) writes a tombstone;
    // no-auth skips the role check this test is not about.
    ok(
        apply_delete_message(
            &c,
            None,
            &DeleteMessageBody {
                message_id: "m-unsealed".into(),
                conversation_id: DM.into(),
                msg_sender_id: Some("bob".into()),
                actor_id: Some("alice".into()),
                delete_token: None,
            },
        )
        .await
        .unwrap(),
        "admin delete",
    );

    let rows = stored(&c).await;
    let kinds: Vec<String> = {
        let mut r = c.query("SELECT type FROM message_envelope ORDER BY type", ()).await.unwrap();
        let mut out = Vec::new();
        while let Some(row) = r.next().await.unwrap() {
            out.push(row.get::<String>(0).unwrap());
        }
        out
    };
    assert_eq!(kinds, ["delete", "edit", "message"], "every kind is covered: {rows:?}");
    assert_all_sealed(&rows);
}

/// Rows written before migration 000065 are scrubbed by it.
#[tokio::test]
async fn the_migration_scrubs_rows_written_before_it() {
    let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
    let c = db.connect().unwrap();
    exec(&c, "PRAGMA foreign_keys=OFF;").await;
    exec(&c, pollis_schema::BASELINE_SQL).await;
    let mut ours = None;
    for (v, _, sql) in pollis_schema::POST_BASELINE_MIGRATIONS {
        if *v == 65 {
            ours = Some(*sql);
            continue;
        }
        exec(&c, sql).await;
    }
    for (id, kind, sender, sealed) in [
        ("old-edit", "edit", "alice", 0),
        ("old-tombstone", "delete", "bob", 0),
        ("old-unsealed", "message", "alice", 0),
        ("old-sealed", "message", "sealed", 1),
    ] {
        c.execute(
            "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at, sealed, type) \
             VALUES (?1, 'c', ?2, 'mls:00', '2026-01-01T00:00:00+00:00', ?3, ?4)",
            libsql::params![id, sender, sealed, kind],
        )
        .await
        .unwrap();
    }
    exec(&c, ours.expect("000065 is registered")).await;
    assert_all_sealed(&stored(&c).await);
}
