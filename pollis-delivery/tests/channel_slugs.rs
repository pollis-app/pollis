//! Channel slugs (#2523): every channel the DS creates or renames gets a slug
//! derived from its name and unique within its group; the boot backfill gives
//! older rows one in `created_at` order; and the database itself refuses a
//! duplicate, a malformed or a cleared slug.

use libsql::Connection;
use pollis_api::groups::{CreateChannelBody, CreateGroupBody, UpdateChannelBody};
use pollis_delivery::channel_slug::backfill_channel_slugs;
use pollis_delivery::directory::groups_with_channels;
use pollis_delivery::groups::{apply_create_channel, apply_create_group, apply_update_channel};
use pollis_delivery::writes::WriteOutcome;

const SEED: &[&str] = &[
    "INSERT INTO users (id, email, username, account_id_pub) VALUES ('alice', 'a@x.com', 'alice', X'01')",
    "INSERT INTO conversation (id, kind) VALUES ('g1', 'group')",
    "INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'One', 'alice')",
    "INSERT INTO conversation (id, kind) VALUES ('g2', 'group')",
    "INSERT INTO groups (id, name, owner_id) VALUES ('g2', 'Two', 'alice')",
    "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'alice', 'admin')",
    "INSERT INTO group_member (group_id, user_id, role) VALUES ('g2', 'alice', 'admin')",
];

async fn conn() -> Connection {
    let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
    let c = db.connect().unwrap();
    // Production parity: Turso runs with foreign keys off.
    c.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&c).await.unwrap();
    for sql in SEED {
        c.execute(sql, ()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    c
}

async fn create(c: &Connection, group: &str, id: &str, name: &str) {
    let body = CreateChannelBody {
        id: id.into(),
        group_id: group.into(),
        name: name.into(),
        description: None,
        channel_type: "text".into(),
        creator_id: None,
        category_id: None,
        visibility: None,
        member_ids: Vec::new(),
        discord_move: false,
        role_ids: Vec::new(),
    };
    let out = apply_create_channel(c, Some("alice"), &body).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
}

async fn rename(c: &Connection, id: &str, name: &str) {
    let body = UpdateChannelBody {
        channel_id: id.into(),
        requester_id: None,
        name: Some(name.into()),
        description: None,
    };
    let out = apply_update_channel(c, Some("alice"), &body).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
}

async fn slug(c: &Connection, id: &str) -> Option<String> {
    let mut rows = c
        .query("SELECT slug FROM channels WHERE id = ?1", libsql::params![id])
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}

/// Claim `id` as a channel, as every channel insert must first (#880).
async fn claim(c: &Connection, id: &str) {
    c.execute(
        "INSERT OR IGNORE INTO conversation (id, kind) VALUES (?1, 'channel')",
        libsql::params![id],
    )
    .await
    .unwrap();
}

/// A channel as a DS that predates slugs inserts it.
async fn legacy(c: &Connection, group: &str, id: &str, name: &str, at: &str) {
    claim(c, id).await;
    c.execute(
        "INSERT INTO channels (id, group_id, name, created_at) VALUES (?1, ?2, ?3, ?4)",
        libsql::params![id, group, name, at],
    )
    .await
    .unwrap();
}

/// A raw insert carrying `slug`, past every DS check.
async fn raw(c: &Connection, group: &str, id: &str, slug: &str) -> libsql::Result<u64> {
    claim(c, id).await;
    c.execute(
        "INSERT INTO channels (id, group_id, name, slug) VALUES (?1, ?2, ?1, ?3)",
        libsql::params![id, group, slug],
    )
    .await
}

#[tokio::test]
async fn create_derives_and_suffixes_collisions() {
    let c = conn().await;
    create(&c, "g1", "a", "General").await;
    create(&c, "g1", "b", "general!").await;
    create(&c, "g1", "c", "  GENERAL ").await;
    create(&c, "g1", "d", "🎉🎉").await;
    create(&c, "g1", "e", "Crème Brûlée").await;
    // Another group has its own namespace.
    create(&c, "g2", "f", "General").await;
    assert_eq!(slug(&c, "a").await.as_deref(), Some("general"));
    assert_eq!(slug(&c, "b").await.as_deref(), Some("general-2"));
    assert_eq!(slug(&c, "c").await.as_deref(), Some("general-3"));
    assert_eq!(slug(&c, "d").await.as_deref(), Some("channel"));
    assert_eq!(slug(&c, "e").await.as_deref(), Some("creme-brulee"));
    assert_eq!(slug(&c, "f").await.as_deref(), Some("general"));
}

#[tokio::test]
async fn rename_regenerates_and_stays_unique() {
    let c = conn().await;
    create(&c, "g1", "a", "general").await;
    create(&c, "g1", "b", "random").await;
    rename(&c, "b", "Off Topic").await;
    assert_eq!(slug(&c, "b").await.as_deref(), Some("off-topic"));
    // Renaming onto a taken slug suffixes.
    rename(&c, "b", "General").await;
    assert_eq!(slug(&c, "b").await.as_deref(), Some("general-2"));
    // A rename whose name still derives to the channel's own slug keeps it.
    rename(&c, "b", "GENERAL").await;
    assert_eq!(slug(&c, "b").await.as_deref(), Some("general-2"));
    rename(&c, "a", "General!").await;
    assert_eq!(slug(&c, "a").await.as_deref(), Some("general"));
    // The freed slug is reusable.
    rename(&c, "a", "lobby").await;
    create(&c, "g1", "n", "general").await;
    assert_eq!(slug(&c, "n").await.as_deref(), Some("general"));
}

#[tokio::test]
async fn description_only_update_keeps_the_slug() {
    let c = conn().await;
    create(&c, "g1", "a", "general").await;
    let body = UpdateChannelBody {
        channel_id: "a".into(),
        requester_id: None,
        name: None,
        description: Some("hello".into()),
    };
    apply_update_channel(&c, Some("alice"), &body).await.unwrap();
    assert_eq!(slug(&c, "a").await.as_deref(), Some("general"));
}

#[tokio::test]
async fn new_group_defaults_get_slugs() {
    let c = conn().await;
    let body = CreateGroupBody {
        id: "g3".into(),
        name: "Three".into(),
        description: None,
        owner_id: None,
        default_text_channel_id: Some("t".into()),
        default_voice_channel_id: Some("v".into()),
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    let out = apply_create_group(&c, Some("alice"), &body).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
    assert_eq!(slug(&c, "t").await.as_deref(), Some("general"));
    assert_eq!(slug(&c, "v").await.as_deref(), Some("voice-chat"));
}

#[tokio::test]
async fn backfill_settles_collisions_in_created_at_order() {
    let c = conn().await;
    // Inserted out of creation order, so only `created_at` can explain the result.
    legacy(&c, "g1", "late", "General", "2026-03-01 00:00:00").await;
    legacy(&c, "g1", "early", "general", "2026-01-01 00:00:00").await;
    legacy(&c, "g1", "mid", "GENERAL!", "2026-02-01 00:00:00").await;
    legacy(&c, "g1", "emoji", "🎉", "2026-02-01 00:00:00").await;
    legacy(&c, "g2", "other", "General", "2026-04-01 00:00:00").await;
    // A slug the group already holds is not handed out again.
    create(&c, "g2", "held", "random").await;
    legacy(&c, "g2", "random-old", "Random", "2025-01-01 00:00:00").await;

    assert_eq!(backfill_channel_slugs(&c).await.unwrap(), 6);
    assert_eq!(slug(&c, "early").await.as_deref(), Some("general"));
    assert_eq!(slug(&c, "mid").await.as_deref(), Some("general-2"));
    assert_eq!(slug(&c, "late").await.as_deref(), Some("general-3"));
    assert_eq!(slug(&c, "emoji").await.as_deref(), Some("channel"));
    assert_eq!(slug(&c, "other").await.as_deref(), Some("general"));
    assert_eq!(slug(&c, "held").await.as_deref(), Some("random"));
    assert_eq!(slug(&c, "random-old").await.as_deref(), Some("random-2"));

    // Idempotent.
    assert_eq!(backfill_channel_slugs(&c).await.unwrap(), 0);
    assert_eq!(slug(&c, "late").await.as_deref(), Some("general-3"));
}

#[tokio::test]
async fn reads_carry_the_slug() {
    let c = conn().await;
    create(&c, "g1", "a", "Hello World").await;
    legacy(&c, "g1", "b", "legacy", "2026-01-01 00:00:00").await;
    let groups = groups_with_channels(&c, "alice", true).await.unwrap();
    let g1 = groups.iter().find(|g| g.group.id == "g1").unwrap();
    let by_id = |id: &str| g1.channels.iter().find(|ch| ch.id == id).unwrap().slug.clone();
    assert_eq!(by_id("a").as_deref(), Some("hello-world"));
    // Not backfilled yet: reported as absent, never invented.
    assert_eq!(by_id("b"), None);
}

#[tokio::test]
async fn database_refuses_a_duplicate_slug_in_a_group() {
    let c = conn().await;
    create(&c, "g1", "a", "general").await;
    let dup = raw(&c, "g1", "x", "general").await;
    assert!(dup.is_err(), "duplicate slug in a group was stored");
    create(&c, "g1", "b", "random").await;
    let dup = c
        .execute("UPDATE channels SET slug = 'general' WHERE id = 'b'", ())
        .await;
    assert!(dup.is_err(), "a rename onto a taken slug was stored");
    // The same slug in another group is fine.
    raw(&c, "g2", "y", "general").await.unwrap();
}

#[tokio::test]
async fn database_refuses_a_malformed_slug() {
    let c = conn().await;
    let long = "a".repeat(101);
    for bad in ["", "General", "-a", "a-", "a--b", "a b", "café", "a_b", long.as_str()] {
        let r = raw(&c, "g1", "m", bad).await;
        assert!(r.is_err(), "malformed slug {bad:?} was stored");
    }
    let max = "a".repeat(100);
    for good in ["a", "general-2", "0", max.as_str()] {
        raw(&c, "g1", &format!("ok-{good}"), good)
            .await
            .unwrap_or_else(|e| panic!("{good:?}: {e}"));
    }
}

#[tokio::test]
async fn database_refuses_clearing_a_slug() {
    let c = conn().await;
    create(&c, "g1", "a", "general").await;
    let r = c.execute("UPDATE channels SET slug = NULL WHERE id = 'a'", ()).await;
    assert!(r.is_err(), "a slug was cleared");
    assert_eq!(slug(&c, "a").await.as_deref(), Some("general"));
}

/// Every slug the derivation can produce is one the CHECK accepts.
#[tokio::test]
async fn derived_slugs_satisfy_the_database_rule() {
    let c = conn().await;
    let long = "Ünïcödé ".repeat(40);
    for (i, name) in ["General", "🎉", "中文 chat", long.as_str(), "--a--"].iter().enumerate() {
        let s = pollis_api::channel_slug::derive_channel_slug(name);
        raw(&c, "g1", &format!("d{i}"), &s)
            .await
            .unwrap_or_else(|e| panic!("{name:?} -> {s:?}: {e}"));
    }
}
