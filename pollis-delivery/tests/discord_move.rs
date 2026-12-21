//! Moving a group from Discord (#1180): the DS half. The relay's writer, one server per group
//! both ways, records only to the newest key, edits and deletes, Undo, the ingest key ring's
//! rules, Discord-gated invite links and the claim's admin role.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use http_body_util::BodyExt as _;
use pollis_api::discord_claim::{claim_nonce, test_key, DiscordProof};
use pollis_api::ingest::*;
use pollis_delivery::ingest::{mint_ticket, MoveConfig};
use pollis_delivery::{build_router_with_state, AppState};
use sha2::Digest as _;
use tower::ServiceExt as _;

mod common;

const KEY: [u8; 32] = [5u8; 32];
const G1: &str = "grp-1";
const G2: &str = "grp-2";
const ADMIN: &str = "admin-1";
const MEMBER: &str = "member-1";
const JOINER: &str = "joiner-1";
const GUILD: &str = "900000000000000001";
const WRITER: &str = "pmw_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const WRITER2: &str = "pmw_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn sha_hex(s: &str) -> String {
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
}

struct World {
    db: common::TempDb,
    app: axum::Router,
}

async fn world() -> World {
    let db = common::TempDb::open("db.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");
    conn.execute_batch(
        "INSERT INTO users (id, email, username) VALUES \
           ('admin-1','a@x','admin'),('member-1','m@x','member'),('joiner-1','j@x','joiner');\
         INSERT INTO conversation (id, kind) VALUES ('grp-1','group'),('grp-2','group'),('ch-1','channel'),('ch-9','channel');\
         INSERT INTO groups (id, name, owner_id) VALUES ('grp-1','One','admin-1'),('grp-2','Two','admin-1');\
         INSERT INTO group_member (group_id, user_id, role) VALUES \
           ('grp-1','admin-1','admin'),('grp-1','member-1','member'),('grp-2','admin-1','admin');\
         INSERT INTO channels (id, group_id, name) VALUES ('ch-1','grp-1','general'),('ch-9','grp-2','general');",
    )
    .await
    .expect("seed");
    for g in [G1, G2] {
        conn.execute(
            "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES (?1, 0, 0, 'admin-1', X'00')",
            libsql::params![g],
        )
        .await
        .unwrap();
    }
    let state = AppState::new(db.arc(), false).with_discord_move(MoveConfig { ticket_key: Some(KEY), prod_claims: true });
    World { app: build_router_with_state(state), db }
}

async fn post(w: &World, path: &str, bearer: Option<&str>, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let mut req = Request::builder().method("POST").uri(path).header("content-type", "application/json");
    if let Some(b) = bearer {
        req = req.header("authorization", format!("Bearer {b}"));
    }
    let resp = w.app.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
}

fn keystate(op: &str, version: i64, epoch: i64, pubfill: u8, actor: &str) -> serde_json::Value {
    serde_json::json!({
        "group_id": G1,
        "wrapped_keyring": b64(&[version as u8; INGEST_RING_ENTRY_LEN + 16]),
        "nonce": b64(&[2u8; 12]),
        "key_version": version,
        "generation": 0,
        "epoch": epoch,
        "public_key": b64(&[pubfill; INGEST_PUBLIC_KEY_LEN]),
        "signing_public": b64(&[pubfill; 32]),
        "device_id": "dev",
        "actor_id": actor,
        "op": op,
    })
}

/// A group with a key, a registered writer, a bound server and a move that is copying.
async fn copying(w: &World) {
    let (s, b) = post(w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ticket = mint_ticket(&KEY, G1, ADMIN, chrono::Utc::now().timestamp_millis() + 60_000);
    let (s, b) = post(w, "/v1/relay/writer", None, serde_json::json!({"group_id": G1, "ticket": ticket, "writer_hash": sha_hex(WRITER)})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["reset"], 0, "the Undo counter the relay signs into records");
    let (s, b) = post(w, "/v1/relay/bind", Some(WRITER), serde_json::json!({"group_id": G1, "guild_id": GUILD, "server_name": "Gardeners"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = post(w, "/v1/relay/progress", Some(WRITER), serde_json::json!({"group_id": G1, "state": "copying", "channels_total": 1})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

/// SHA-256 (hex) of the test public key filled with `pubfill`.
fn ksha(pubfill: u8) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest([pubfill; INGEST_PUBLIC_KEY_LEN]))
}

fn record(id: &str, kind: &str, target: Option<&str>, key_id: i64) -> serde_json::Value {
    serde_json::json!({
        "id": id, "conversation_id": "ch-1", "kind": kind, "target_id": target, "key_id": key_id,
        "ciphertext": b64(id.as_bytes()), "quiet": true, "sent_at_ms": 1_600_000_000_000i64,
        "sig": "c2ln", "sig_kid": "test-1",
    })
}

async fn records(w: &World, user: &str) -> IngestFetchResponse {
    let (s, b) = post(w, "/v1/read/ingest", None, serde_json::json!({"group_id": G1, "after_seq": 0, "user_id": user})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    serde_json::from_value(b).unwrap()
}

#[tokio::test]
async fn only_an_admin_writes_the_ingest_key_and_a_rotation_changes_it() {
    let w = world().await;
    let (s, _) = post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, MEMBER)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "a member does not start a move");
    let (_, b) = post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(b["updated"], true);
    // A member does not rotate: what the relay seals to is the admins' to choose.
    let (s, _) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 8, MEMBER)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A rotation that keeps the old public key would leave the relay sealing to it.
    let (_, b) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 7, ADMIN)).await;
    assert_eq!(b["updated"], false);
    let (_, b) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 8, ADMIN)).await;
    assert_eq!(b["updated"], true);
    // The version is the DS's newest + 1, nothing else.
    let (_, b) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", 4, 0, 9, ADMIN)).await;
    assert_eq!(b["updated"], false);
    let mut bad = keystate("rotate", 3, 0, 9, ADMIN);
    bad["public_key"] = b64(&[1u8; 32]).into();
    let (s, _) = post(&w, "/v1/ingest/keystate", None, bad).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let mut unsigned = keystate("rotate", 3, 0, 9, ADMIN);
    unsigned.as_object_mut().unwrap().remove("signing_public");
    let (s, _) = post(&w, "/v1/ingest/keystate", None, unsigned).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a new key registers its signing half");
    let (_, b) = post(&w, "/v1/read/ingest-keystate", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    let entries = b["keystate"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["wraps"][0]["wrapped"], b64(&[1u8; INGEST_RING_ENTRY_LEN + 16]), "entry 1 as minted");
    assert_eq!(entries[1]["wraps"][0]["wrapped"], b64(&[2u8; INGEST_RING_ENTRY_LEN + 16]));
}

fn rewrap(actor: &str, key_id: i64, epoch: i64, fill: u8) -> serde_json::Value {
    let mut b = keystate("rewrap", key_id, epoch, 0, actor);
    b["entries"] = serde_json::json!([{"key_id": key_id, "wrapped": b64(&[fill; INGEST_RING_ENTRY_LEN + 16]), "nonce": b64(&[4u8; 12])}]);
    b
}

#[tokio::test]
async fn any_member_adds_wraps_and_none_is_ever_replaced() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    let conn = w.db.conn().await.unwrap();
    conn.execute(
        "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES (?1, 0, 1, 'admin-1', X'00')",
        libsql::params![G1],
    )
    .await
    .unwrap();
    // A member adds a garbage wrap at epoch 1, then another member's good one lands beside it.
    let (s, b) = post(&w, "/v1/ingest/keystate", None, rewrap(MEMBER, 1, 1, 0xEE)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["updated"], true);
    let (_, b) = post(&w, "/v1/ingest/keystate", None, rewrap(ADMIN, 1, 1, 0x55)).await;
    assert_eq!(b["updated"], true, "beside the garbage, not instead of it");
    // The same wrap again adds nothing; an entry nobody registered takes none; a non-member none.
    let (_, b) = post(&w, "/v1/ingest/keystate", None, rewrap(MEMBER, 1, 1, 0xEE)).await;
    assert_eq!(b["updated"], false);
    let (_, b) = post(&w, "/v1/ingest/keystate", None, rewrap(MEMBER, 9, 1, 0x11)).await;
    assert_eq!(b["updated"], false);
    let (s, _) = post(&w, "/v1/ingest/keystate", None, rewrap(JOINER, 1, 1, 0x22)).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (_, b) = post(&w, "/v1/read/ingest-keystate", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    let wraps: Vec<String> = b["keystate"]["entries"][0]["wraps"].as_array().unwrap().iter().map(|w| w["wrapped"].as_str().unwrap().to_string()).collect();
    assert_eq!(wraps.len(), 3, "the minted wrap and both at epoch 1");
    for fill in [7u8 - 6, 0xEE, 0x55] {
        assert!(wraps.contains(&b64(&[fill; INGEST_RING_ENTRY_LEN + 16])), "{fill}");
    }
}

#[tokio::test]
async fn wraps_are_bounded_per_entry_and_per_member() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    let conn = w.db.conn().await.unwrap();
    for e in 1..=(WRAPS_PER_ENTRY + 5) {
        conn.execute(
            "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES (?1, 0, ?2, 'admin-1', X'00')",
            libsql::params![G1, e],
        )
        .await
        .unwrap();
    }
    // Epochs 1..=64 as earlier requests left them (seeded), then five more through the endpoint.
    for e in 1..=WRAPS_PER_ENTRY {
        conn.execute(
            "INSERT INTO ingest_wrap (group_id, key_id, generation, epoch, wrap_sha256, wrapped, nonce, posted_by, created_at_ms) \
             VALUES (?1, 1, 0, ?2, ?3, ?4, ?5, 'admin-1', 0)",
            libsql::params![G1, e, format!("{e:064}"), vec![(e % 250) as u8; INGEST_RING_ENTRY_LEN + 16], vec![4u8; 12]],
        )
        .await
        .unwrap();
    }
    for e in (WRAPS_PER_ENTRY + 1)..=(WRAPS_PER_ENTRY + 5) {
        let (s, b) = post(&w, "/v1/ingest/keystate", None, rewrap(ADMIN, 1, e, (e % 250) as u8)).await;
        assert_eq!(s, StatusCode::OK, "{e}: {b}");
    }
    let (_, b) = post(&w, "/v1/read/ingest-keystate", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    let wraps = b["keystate"]["entries"][0]["wraps"].as_array().unwrap();
    assert_eq!(wraps.len() as i64, WRAPS_PER_ENTRY, "the newest epochs only");
    assert_eq!(wraps[0]["epoch"], WRAPS_PER_ENTRY + 5, "newest first");
    // A member's hourly budget counts requests, not entries; a request carries at most 64.
    let mut big = rewrap(MEMBER, 1, WRAPS_PER_ENTRY + 5, 0x90);
    big["entries"] = serde_json::Value::Array((1..=65).map(|k| serde_json::json!({"key_id": k, "wrapped": b64(&[1u8; INGEST_RING_ENTRY_LEN + 16]), "nonce": b64(&[4u8; 12])})).collect());
    let (s, _) = post(&w, "/v1/ingest/keystate", None, big).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "more than 64 entries in one request");
    for i in 0..WRAP_POSTS_PER_MEMBER_PER_HOUR {
        let (s, b) = post(&w, "/v1/ingest/keystate", None, rewrap(MEMBER, 1, WRAPS_PER_ENTRY + 5, (i % 200) as u8)).await;
        assert_eq!(s, StatusCode::OK, "request {i}: {b}");
    }
    let (s, _) = post(&w, "/v1/ingest/keystate", None, rewrap(MEMBER, 1, WRAPS_PER_ENTRY + 5, 0xF0)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "over the member's hourly budget");
}

#[tokio::test]
async fn the_ring_is_read_a_page_at_a_time_from_the_callers_epoch() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 1, ADMIN)).await;
    let conn = w.db.conn().await.unwrap();
    // A ring past one page: entries 2..=300 written as rotations would (seeded, for speed).
    for k in 2..=300i64 {
        conn.execute(
            "INSERT INTO ingest_entry (group_id, key_id, public_key, signing_public, head_generation, head_epoch, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, 0, 0, 0)",
            libsql::params![G1, k, vec![(k % 250) as u8; INGEST_PUBLIC_KEY_LEN], vec![(k % 250) as u8; 32]],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO ingest_wrap (group_id, key_id, generation, epoch, wrap_sha256, wrapped, nonce, posted_by, created_at_ms) \
             VALUES (?1, ?2, 0, 0, ?3, ?4, ?5, 'admin-1', 0)",
            libsql::params![G1, k, format!("{k:064}"), vec![1u8; INGEST_RING_ENTRY_LEN + 16], vec![4u8; 12]],
        )
        .await
        .unwrap();
    }
    conn.execute("UPDATE ingest_keystate SET key_version = 300 WHERE group_id = ?1", libsql::params![G1]).await.unwrap();
    let read = |body: serde_json::Value| async { post(&w, "/v1/read/ingest-keystate", None, body).await.1 };
    let b = read(serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    let ids: Vec<i64> = b["keystate"]["entries"].as_array().unwrap().iter().map(|e| e["key_id"].as_i64().unwrap()).collect();
    assert_eq!(ids.len() as i64, INGEST_ENTRIES_PER_PAGE + 1, "a page, and the newest");
    assert_eq!(*ids.last().unwrap(), 300);
    assert_eq!(b["keystate"]["next_after"], INGEST_ENTRIES_PER_PAGE);
    let b = read(serde_json::json!({"group_id": G1, "user_id": MEMBER, "after_key_id": INGEST_ENTRIES_PER_PAGE})).await;
    let ids: Vec<i64> = b["keystate"]["entries"].as_array().unwrap().iter().map(|e| e["key_id"].as_i64().unwrap()).collect();
    assert_eq!(ids, ((INGEST_ENTRIES_PER_PAGE + 1)..=300).collect::<Vec<_>>());
    assert!(b["keystate"]["next_after"].is_null());
    // A device that holds everything reads only the newest.
    let b = read(serde_json::json!({"group_id": G1, "user_id": MEMBER, "after_key_id": 300})).await;
    assert_eq!(b["keystate"]["entries"].as_array().unwrap().len(), 1);
    // Wraps before the caller's oldest epoch are left out, and counted.
    let b = read(serde_json::json!({"group_id": G1, "user_id": MEMBER, "after_key_id": 299, "from": [0, 1]})).await;
    let newest = &b["keystate"]["entries"][0];
    assert_eq!(newest["wraps"].as_array().unwrap().len(), 0);
    assert_eq!(newest["wraps_before"], 1);
}

#[tokio::test]
async fn rotations_are_budgeted_per_hour_whatever_brought_them() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 1, ADMIN)).await;
    // The mint and five rotations: the hour's budget.
    for v in 2..=ROTATIONS_PER_HOUR {
        let (_, b) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", v, 0, v as u8, ADMIN)).await;
        assert_eq!(b["updated"], true, "rotation {v}");
    }
    let v = ROTATIONS_PER_HOUR + 1;
    let (s, _) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", v, 0, v as u8, ADMIN)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A removal (the head moves) waits for the budget too: the device keeps it owed and folds
    // the removals into one rotation.
    let conn = w.db.conn().await.unwrap();
    conn.execute(
        "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) VALUES (?1, 0, 1, 'admin-1', X'00')",
        libsql::params![G1],
    )
    .await
    .unwrap();
    let (s, _) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", v, 0, v as u8, ADMIN)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // An hour on, it goes through.
    conn.execute("UPDATE ingest_entry SET created_at_ms = 0 WHERE group_id = ?1", libsql::params![G1]).await.unwrap();
    let (s, b) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", v, 0, v as u8, ADMIN)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["updated"], true);
}

#[tokio::test]
async fn the_keystate_and_its_entry_are_written_together_or_not_at_all() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    let conn = w.db.conn().await.unwrap();
    conn.execute_batch(
        "CREATE TRIGGER refuse_entry BEFORE INSERT ON ingest_entry WHEN NEW.key_id = 2 \
         BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .await
    .unwrap();
    let (s, _) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 8, ADMIN)).await;
    assert!(s.is_server_error(), "{s}");
    let (_, b) = post(&w, "/v1/read/ingest-keystate", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert_eq!(b["keystate"]["key_version"], 1, "the keystate did not move without its entry");
    assert_eq!(b["keystate"]["public_key"], b64(&[7u8; INGEST_PUBLIC_KEY_LEN]));
}

#[tokio::test]
async fn the_relay_reads_the_halves_registered_for_each_entry_and_the_undo_counter() {
    let w = world().await;
    copying(&w).await;
    post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 8, ADMIN)).await;
    for (id, fill) in [(1, 7u8), (2, 8)] {
        let (s, b) = post(&w, "/v1/relay/key", Some(WRITER), serde_json::json!({"group_id": G1, "key_id": id})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["key"]["public_key"], b64(&[fill; INGEST_PUBLIC_KEY_LEN]));
        assert_eq!(b["key"]["signing_public"], b64(&[fill; 32]));
    }
    let (_, b) = post(&w, "/v1/relay/key", Some(WRITER), serde_json::json!({"group_id": G1, "key_id": 3})).await;
    assert!(b["key"].is_null(), "an entry nobody registered");
    let (s, _) = post(&w, "/v1/relay/key", Some(WRITER2), serde_json::json!({"group_id": G1, "key_id": 1})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (_, b) = post(&w, "/v1/relay/key", Some(WRITER), serde_json::json!({"group_id": G1, "key_id": 1})).await;
    assert_eq!(b["newest_key_id"], 2, "the relay moves only to the newest");
}

#[tokio::test]
async fn a_rotation_changes_both_halves_and_the_ds_records_its_own_head() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    // A new public key under the old signing key is no rotation.
    let mut same_signer = keystate("rotate", 2, 0, 8, ADMIN);
    same_signer["signing_public"] = b64(&[7u8; 32]).into();
    let (_, b) = post(&w, "/v1/ingest/keystate", None, same_signer).await;
    assert_eq!(b["updated"], false);
    let (_, b) = post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 8, ADMIN)).await;
    assert_eq!(b["updated"], true);
    // Members read the newest entry's registration, with the head the DS recorded from its own
    // log, whatever the writer put inside the ring.
    let (s, b) = post(&w, "/v1/read/ingest-keystate", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let reg = &b["keystate"]["entries"][1];
    assert_eq!(reg["key_id"], 2);
    assert_eq!(reg["public_key"], b64(&[8u8; INGEST_PUBLIC_KEY_LEN]));
    assert_eq!(reg["signing_public"], b64(&[8u8; 32]));
    assert!(reg["head_generation"].is_i64() && reg["head_epoch"].is_i64(), "{reg}");
}

#[tokio::test]
async fn the_writer_needs_an_admins_ticket_and_its_own_secret() {
    let w = world().await;
    let (_, _) = post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    let now = chrono::Utc::now().timestamp_millis();
    for (ticket, why) in [
        (mint_ticket(&KEY, G1, MEMBER, now + 60_000), "a member's ticket"),
        (mint_ticket(&[6u8; 32], G1, ADMIN, now + 60_000), "a ticket under another key"),
        (mint_ticket(&KEY, G2, ADMIN, now + 60_000), "another group's ticket"),
        (mint_ticket(&KEY, G1, ADMIN, now - 1), "an expired ticket"),
    ] {
        let (s, _) = post(&w, "/v1/relay/writer", None, serde_json::json!({"group_id": G1, "ticket": ticket, "writer_hash": sha_hex(WRITER)})).await;
        assert!(s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN, "{why}: {s}");
    }
    copying(&w).await;
    let (s, _) = post(&w, "/v1/relay/progress", Some(WRITER2), serde_json::json!({"group_id": G1})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "another secret is not the writer");
    let (s, _) = post(&w, "/v1/relay/progress", Some(WRITER), serde_json::json!({"group_id": G1})).await;
    assert_eq!(s, StatusCode::OK);
    // The relay learns keys from members' devices only: the DS has no key to hand it.
    let (s, _) = post(&w, "/v1/relay/key", Some(WRITER), serde_json::json!({"group_id": G1})).await;
    assert_ne!(s, StatusCode::OK);
    // Once a server is bound no ticket replaces the writer.
    let ticket = mint_ticket(&KEY, G1, ADMIN, now + 60_000);
    let (s, b) = post(&w, "/v1/relay/writer", None, serde_json::json!({"group_id": G1, "ticket": ticket, "writer_hash": sha_hex(WRITER2)})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(b["code"], "in_progress");
}

#[tokio::test]
async fn a_server_moves_into_one_group_only() {
    let w = world().await;
    copying(&w).await;
    // Group two tries to bind the same server.
    let conn = w.db.conn().await.unwrap();
    conn.execute(
        "INSERT INTO ingest_keystate (group_id, wrapped_keyring, nonce, key_version, generation, epoch, public_key, updated_by_device_id) \
         VALUES ('grp-2', X'00', zeroblob(12), 1, 0, 0, zeroblob(1216), 'd')",
        (),
    )
    .await
    .unwrap();
    let ticket = mint_ticket(&KEY, G2, ADMIN, chrono::Utc::now().timestamp_millis() + 60_000);
    let (s, _) = post(&w, "/v1/relay/writer", None, serde_json::json!({"group_id": G2, "ticket": ticket, "writer_hash": sha_hex(WRITER2)})).await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = post(&w, "/v1/relay/bind", Some(WRITER2), serde_json::json!({"group_id": G2, "guild_id": GUILD, "server_name": "x"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(b["code"], "server_taken");
    // And the database itself refuses it, whatever the code above does.
    let raw = conn
        .execute("UPDATE discord_move SET guild_id = ?1, state = 'review' WHERE group_id = 'grp-2'", libsql::params![GUILD])
        .await;
    assert!(raw.is_err(), "guild_id is UNIQUE");
    // Group one cannot take a second server either.
    let (s, b) = post(&w, "/v1/relay/bind", Some(WRITER), serde_json::json!({"group_id": G1, "guild_id": "900000000000000002", "server_name": "y"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(b["code"], "in_progress");
}

#[tokio::test]
async fn records_are_sealed_to_the_newest_key_and_edits_and_deletes_replace_what_they_name() {
    let w = world().await;
    copying(&w).await;
    // The right key id sealed to another key is refused: the DS compares the key itself.
    let (s, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(9), "records": [record("m1", "message", None, 1)]})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(b["code"], "stale_key");
    let (s, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [record("m1", "message", None, 1), record("m2", "message", None, 1)]})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["stored"], 2);
    // A retried post stores nothing twice.
    let (_, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [record("m1", "message", None, 1)]})).await;
    assert_eq!(b["stored"], 0);
    // Rotation: the old key is refused from now on.
    post(&w, "/v1/ingest/keystate", None, keystate("rotate", 2, 0, 8, ADMIN)).await;
    let (s, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [record("m3", "message", None, 1)]})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(b["code"], "stale_key");
    // Two edits of m1: only the newest is kept. A delete of m2 removes it and leaves a tombstone.
    let (s, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(8), "records": [
        record("e1", "edit", Some("m1"), 2), record("e2", "edit", Some("m1"), 2), record("d2", "delete", Some("m2"), 2),
    ]})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got = records(&w, MEMBER).await;
    let ids: Vec<&str> = got.records.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["m1", "e2", "d2"]);
    // An edit after the delete is dropped.
    post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(8), "records": [record("e3", "edit", Some("m2"), 2)]})).await;
    assert!(records(&w, MEMBER).await.records.iter().all(|r| r.id != "e3"));
    // A late copy of a deleted message (a backfill page read before the delete landed) stays
    // deleted.
    let (_, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(8), "records": [record("m2", "message", None, 2)]})).await;
    assert_eq!(b["stored"], 0, "{b}");
    assert!(records(&w, MEMBER).await.records.iter().all(|r| r.id != "m2"));
    // A record without the relay's signature is refused.
    let mut unsigned = record("m8", "message", None, 2);
    unsigned["sig"] = "".into();
    let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(8), "records": [unsigned]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A record for another group's channel is refused.
    let mut foreign = record("m9", "message", None, 2);
    foreign["conversation_id"] = "ch-9".into();
    let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(8), "records": [foreign]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A non-member reads nothing.
    let (s, _) = post(&w, "/v1/read/ingest", None, serde_json::json!({"group_id": G1, "after_seq": 0, "user_id": JOINER})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn undo_removes_every_record_frees_the_server_and_moves_the_reset_counter() {
    let w = world().await;
    copying(&w).await;
    post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [record("m1", "message", None, 1)]})).await;
    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": MEMBER})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "admins only");
    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::OK);
    let got = records(&w, MEMBER).await;
    assert!(got.records.is_empty());
    assert_eq!(got.reset, 1);
    let (_, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert!(b["status"].is_null());
    // The writer is gone with the move.
    let (s, _) = post(&w, "/v1/relay/progress", Some(WRITER), serde_json::json!({"group_id": G1})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn finish_revokes_the_writer_and_keeps_the_history() {
    let w = world().await;
    copying(&w).await;
    post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [record("m1", "message", None, 1)]})).await;
    let (s, _) = post(&w, "/v1/relay/finish", Some(WRITER), serde_json::json!({"group_id": G1, "lock_channels": true})).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [record("m2", "message", None, 1)]})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "no writer after Finish");
    assert_eq!(records(&w, MEMBER).await.records.len(), 1);
    let (_, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert_eq!(b["status"]["state"], "finished");
    assert_eq!(b["status"]["lock_channels"], true);
    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::CONFLICT, "a finished move cannot be undone");
    // The database itself refuses a finished move that can still write.
    let conn = w.db.conn().await.unwrap();
    assert!(conn
        .execute("UPDATE discord_move SET writer_hash = ?1 WHERE group_id = 'grp-1'", libsql::params![sha_hex(WRITER)])
        .await
        .is_err());
}

fn proof(group: &str, user: &str, guild: &str, manage: bool) -> DiscordProof {
    let r = [4u8; 32];
    let n = claim_nonce(group, user, &r);
    DiscordProof {
        attestation: test_key::attest_with("1001", &n, chrono::Utc::now().timestamp_millis(), Some((guild, manage))),
        r: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r),
    }
}

/// #2555: [`proof`] listing the moved private channels the holder could view on Discord.
fn proof_with_channels(group: &str, user: &str, guild: &str, channels: &[&str]) -> DiscordProof {
    let r = [4u8; 32];
    let n = claim_nonce(group, user, &r);
    DiscordProof {
        attestation: test_key::attest_with_channels("1001", &n, chrono::Utc::now().timestamp_millis(), Some((guild, false)), channels),
        r: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r),
    }
}

/// A secret channel of `group` with `admin-1` in it; `moved` marks it made by the move.
async fn secret_channel(w: &World, id: &str, group: &str, moved: bool) {
    let conn = w.db.conn().await.unwrap();
    conn.execute("INSERT INTO conversation (id, kind) VALUES (?1, 'channel')", libsql::params![id]).await.unwrap();
    conn.execute(
        "INSERT INTO channels (id, group_id, name, visibility) VALUES (?1, ?2, ?1, 'secret')",
        libsql::params![id, group],
    )
    .await
    .unwrap();
    conn.execute(
        "INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES (?1, 'admin-1', 'admin-1')",
        libsql::params![id],
    )
    .await
    .unwrap();
    if moved {
        conn.execute(
            "INSERT INTO discord_move_secret_channel (channel_id, group_id) VALUES (?1, ?2)",
            libsql::params![id, group],
        )
        .await
        .unwrap();
    }
}

async fn secret_members(w: &World, channel: &str) -> Vec<String> {
    let conn = w.db.conn().await.unwrap();
    pollis_delivery::util::query_strings(
        &conn,
        "SELECT user_id FROM secret_channel_member WHERE channel_id = ?1 ORDER BY user_id",
        libsql::params![channel],
    )
    .await
    .unwrap()
}

/// #2555: a claim's signed list adds its holder to the group's secret channels it names, and
/// nothing else: never a public channel, another group's channel or an unknown id.
#[tokio::test]
async fn a_claim_admits_to_the_groups_secret_channels_its_holder_could_view_and_nothing_else() {
    let w = world().await;
    copying(&w).await;
    secret_channel(&w, "sec-1", G1, true).await;
    secret_channel(&w, "sec-2", G1, true).await;
    secret_channel(&w, "sec-other", G2, true).await;
    // A secret channel the move did not make: a mapping naming it must not open it.
    secret_channel(&w, "sec-own", G1, false).await;
    let listed = ["sec-1", "ch-1", "sec-other", "nope", "sec-own"];
    let (s, b) = post(&w, "/v1/ingest/claim-role", None, serde_json::json!({
        "group_id": G1, "proof": proof_with_channels(G1, MEMBER, GUILD, &listed), "actor_id": MEMBER,
    }))
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(secret_members(&w, "sec-1").await, ["admin-1", "member-1"]);
    assert_eq!(secret_members(&w, "sec-2").await, ["admin-1"], "not listed: not added");
    assert_eq!(secret_members(&w, "sec-other").await, ["admin-1"], "another group's channel");
    assert_eq!(secret_members(&w, "sec-own").await, ["admin-1"], "a secret channel the move did not make");
    // Someone who left is never put back by a later claim.
    let (s, _) = post(&w, "/v1/channels/secret/leave", None, serde_json::json!({ "channel_id": "sec-1", "user_id": MEMBER })).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = post(&w, "/v1/ingest/claim-role", None, serde_json::json!({
        "group_id": G1, "proof": proof_with_channels(G1, MEMBER, GUILD, &["sec-1"]), "actor_id": MEMBER,
    }))
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(secret_members(&w, "sec-1").await, ["admin-1"], "a leave stands");
    // A claim through a gated invite: the joiner is in the group first, then in the channel.
    let token = gated_link(&w).await;
    let (s, b) = post(&w, "/v1/invite-links/redeem", None, serde_json::json!({
        "token": token, "user_id": JOINER, "attempt_id": "a1", "now": "x",
        "discord_proof": proof_with_channels(G1, JOINER, GUILD, &["sec-2"]),
    }))
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(secret_members(&w, "sec-2").await, ["admin-1", "joiner-1"]);
    // A proof for another server adds nobody anywhere.
    let (s, _) = post(&w, "/v1/ingest/claim-role", None, serde_json::json!({
        "group_id": G1, "proof": proof_with_channels(G1, MEMBER, "900000000000000002", &["sec-2"]), "actor_id": MEMBER,
    }))
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(secret_members(&w, "sec-2").await, ["admin-1", "joiner-1"]);
}

/// #2555: a secret channel's imported records are stored only sealed to its own registered key,
/// never to the group's ring, which every group member holds.
#[tokio::test]
async fn a_secret_channels_records_are_stored_only_sealed_to_its_own_key() {
    let w = world().await;
    let (s, b) = post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ticket = mint_ticket(&KEY, G1, ADMIN, chrono::Utc::now().timestamp_millis() + 60_000);
    let (s, _) = post(&w, "/v1/relay/writer", None, serde_json::json!({"group_id": G1, "ticket": ticket, "writer_hash": sha_hex(WRITER)})).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = post(&w, "/v1/relay/bind", Some(WRITER), serde_json::json!({"group_id": G1, "guild_id": GUILD, "server_name": "Gardeners"})).await;
    assert_eq!(s, StatusCode::OK);
    secret_channel(&w, "sec-1", G1, true).await;
    secret_channel(&w, "sec-own", G1, false).await;
    let register = |channel: &str, fill: u8| {
        serde_json::json!({"group_id": G1, "channel_id": channel, "key_id": 2, "public_key": b64(&[fill; INGEST_PUBLIC_KEY_LEN]), "actor_id": ADMIN})
    };
    let (s, b) = post(&w, "/v1/ingest/channel-key", None, register("sec-1", 4)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, _) = post(&w, "/v1/ingest/channel-key", None, register("sec-1", 5)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "registered once, never replaced");
    let (s, _) = post(&w, "/v1/ingest/channel-key", None, register("sec-own", 5)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "only a channel the move made");
    let (s, _) = post(&w, "/v1/relay/progress", Some(WRITER), serde_json::json!({"group_id": G1, "state": "copying", "channels_total": 2})).await;
    assert_eq!(s, StatusCode::OK);
    let in_channel = |id: &str, channel: &str, key_id: i64, sha: Option<String>| {
        let mut r = record(id, "message", None, key_id);
        r["conversation_id"] = serde_json::json!(channel);
        if let Some(sha) = sha {
            r["key_sha256"] = serde_json::json!(sha);
        }
        r
    };
    for bad in [
        in_channel("m1", "sec-1", 1, None),
        in_channel("m1", "sec-1", 2, Some(ksha(5))),
        in_channel("m1", "sec-1", 1, Some(ksha(4))),
        in_channel("m1", "sec-own", 1, None),
    ] {
        let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [bad]})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
    let (s, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [
        in_channel("m1", "sec-1", 2, Some(ksha(4))),
        record("m2", "message", None, 1),
    ]})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let read = records(&w, ADMIN).await;
    let by_id = |id: &str| read.records.iter().find(|r| r.id == id).unwrap().channel_key;
    assert!(by_id("m1"), "sealed to the channel's key");
    assert!(!by_id("m2"), "the group's key for a public channel");
}

async fn gated_link(w: &World) -> String {
    let token = "sel123.secretsecretsecret";
    let (sel, secret) = token.split_once('.').unwrap();
    let (s, b) = post(w, "/v1/invite-links/create", None, serde_json::json!({
        "id": "link-1", "group_id": G1, "created_by": ADMIN, "selector": sel,
        "secret_hash": sha_hex(secret), "discord_gated": true,
    })).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    token.to_string()
}

#[tokio::test]
async fn a_gated_link_admits_only_with_a_claim_for_the_moving_server() {
    let w = world().await;
    copying(&w).await;
    let token = gated_link(&w).await;
    let (_, b) = post(&w, "/v1/invite-links/preview", None, serde_json::json!({"token": token, "user_id": JOINER, "attempt_id": "a0"})).await;
    assert_eq!(b["discord"]["group_id"], G1);
    assert_eq!(b["discord"]["guild_id"], GUILD);
    let redeem = |attempt: &str, p: Option<DiscordProof>| {
        serde_json::json!({"token": token, "user_id": JOINER, "attempt_id": attempt, "now": "x", "discord_proof": p})
    };
    let (s, _) = post(&w, "/v1/invite-links/redeem", None, redeem("a1", None)).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "no claim, no entry");
    let (s, _) = post(&w, "/v1/invite-links/redeem", None, redeem("a2", Some(proof(G1, JOINER, "900000000000000002", false)))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "a claim for another server");
    let (s, _) = post(&w, "/v1/invite-links/redeem", None, redeem("a3", Some(proof(G1, MEMBER, GUILD, false)))).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "someone else's claim");
    let (s, b) = post(&w, "/v1/invite-links/redeem", None, redeem("a4", Some(proof(G1, JOINER, GUILD, true)))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["admin"], true, "a server manager joins as an admin");
    let conn = w.db.conn().await.unwrap();
    let mut rows = conn.query("SELECT role FROM group_member WHERE group_id = 'grp-1' AND user_id = 'joiner-1'", ()).await.unwrap();
    assert_eq!(rows.next().await.unwrap().unwrap().get::<String>(0).unwrap(), "admin");
}

#[tokio::test]
async fn a_members_claim_for_a_server_they_manage_makes_them_an_admin() {
    let w = world().await;
    copying(&w).await;
    let (s, b) = post(&w, "/v1/ingest/claim-role", None, serde_json::json!({"group_id": G1, "proof": proof(G1, MEMBER, GUILD, false), "actor_id": MEMBER})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["admin"], false);
    let (s, _) = post(&w, "/v1/ingest/claim-role", None, serde_json::json!({"group_id": G1, "proof": proof(G1, ADMIN, GUILD, true), "actor_id": MEMBER})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "a proof bound to someone else");
    let (_, b) = post(&w, "/v1/ingest/claim-role", None, serde_json::json!({"group_id": G1, "proof": proof(G1, MEMBER, GUILD, true), "actor_id": MEMBER})).await;
    assert_eq!(b["admin"], true);
}

#[tokio::test]
async fn any_member_reads_the_status_and_only_admins_get_a_ticket() {
    let w = world().await;
    copying(&w).await;
    let (s, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["status"]["state"], "copying");
    assert_eq!(b["status"]["server_name"], "Gardeners");
    let (s, _) = post(&w, "/v1/ingest/ticket", None, serde_json::json!({"group_id": G1, "actor_id": MEMBER})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, b) = post(&w, "/v1/ingest/ticket", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(b["ticket"].as_str().unwrap().starts_with("grp-1.admin-1."));
    // A key ticket (to report a rotation) is an admin's too, and is never a move ticket.
    let (s, _) = post(&w, "/v1/ingest/ticket", None, serde_json::json!({"group_id": G1, "actor_id": MEMBER, "purpose": "key"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, b) = post(&w, "/v1/ingest/ticket", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN, "purpose": "key"})).await;
    assert_eq!(s, StatusCode::OK);
    let key_ticket = b["ticket"].as_str().unwrap().to_string();
    assert!(key_ticket.contains(".key."));
    assert_eq!(pollis_delivery::ingest::check_ticket(&KEY, &key_ticket, G1, chrono::Utc::now().timestamp_millis()), None);
    let (s, _) = post(&w, "/v1/relay/writer", None, serde_json::json!({"group_id": G1, "ticket": key_ticket, "writer_hash": sha_hex(WRITER2)})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

fn wrangler_vars(env: &str) -> serde_json::Map<String, serde_json::Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("wrangler.{env}.jsonc"));
    let raw = std::fs::read_to_string(path).expect("read wrangler config");
    let json: String = raw.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
    let cfg: serde_json::Value = serde_json::from_str(&json).expect("parse wrangler config");
    cfg["vars"].as_object().cloned().unwrap_or_default()
}

/// Prod never accepts the dev claim keys: it never sets the flag, and unset means prod keys only.
#[test]
fn only_the_dev_ds_accepts_dev_claim_keys() {
    assert!(!wrangler_vars("prod").contains_key("POLLIS_DS_DISCORD_CLAIMS"), "wrangler.prod.jsonc must not set it");
    assert_eq!(wrangler_vars("dev").get("POLLIS_DS_DISCORD_CLAIMS").and_then(|v| v.as_str()), Some("dev"));
    std::env::remove_var("POLLIS_DS_DISCORD_CLAIMS");
    assert!(MoveConfig::from_env().prod_claims, "unset is prod keys only");
}

// --- #2545 -------------------------------------------------------------------------------

async fn group_name(w: &World, group: &str) -> String {
    let conn = w.db.conn().await.unwrap();
    let mut rows = conn.query("SELECT name FROM groups WHERE id = ?1", libsql::params![group]).await.unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}

async fn register(w: &World, writer: &str, name_from_server: bool) -> StatusCode {
    let ticket = mint_ticket(&KEY, G1, ADMIN, chrono::Utc::now().timestamp_millis() + 60_000);
    let (s, _) = post(
        w,
        "/v1/relay/writer",
        None,
        serde_json::json!({"group_id": G1, "ticket": ticket, "writer_hash": sha_hex(writer), "name_from_server": name_from_server}),
    )
    .await;
    s
}

async fn bind(w: &World, writer: &str, name: &str) -> StatusCode {
    let (s, _) = post(w, "/v1/relay/bind", Some(writer), serde_json::json!({"group_id": G1, "guild_id": GUILD, "server_name": name})).await;
    s
}

#[tokio::test]
async fn a_group_made_for_a_move_takes_the_servers_name_once_with_the_slug_suffix() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    // "Two" is taken (grp-2): the server "two" takes "two 2" (slug two-2).
    assert_eq!(register(&w, WRITER, true).await, StatusCode::OK);
    assert_eq!(bind(&w, WRITER, "Two").await, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "Two 2");
    // Once: undo, begin and bind another server, and the name stays.
    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(register(&w, WRITER, false).await, StatusCode::OK);
    assert_eq!(bind(&w, WRITER, "Elsewhere").await, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "Two 2");
}

#[tokio::test]
async fn a_cancelled_move_keeps_the_rename_owed_until_a_server_is_bound() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(register(&w, WRITER, true).await, StatusCode::OK);
    // Cancelled while linking (Undo), then begun again without the flag ("Open Discord again"
    // is a plain begin): the rename is still owed.
    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "One");
    assert_eq!(register(&w, WRITER2, false).await, StatusCode::OK);
    assert_eq!(register(&w, WRITER, false).await, StatusCode::OK);
    assert_eq!(bind(&w, WRITER, "Gardeners <Club>").await, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "Gardeners Club");
}

#[tokio::test]
async fn a_plain_begin_never_renames() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(register(&w, WRITER, false).await, StatusCode::OK);
    assert_eq!(bind(&w, WRITER, "Gardeners").await, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "One");
}

#[tokio::test]
async fn the_link_outcome_is_in_the_status_while_linking_and_a_new_begin_clears_it() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(register(&w, WRITER, false).await, StatusCode::OK);
    let (s, _) = post(&w, "/v1/relay/link-error", Some(WRITER), serde_json::json!({"group_id": G1, "error": "not_allowed"})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert_eq!(b["status"]["link_error"], "not_allowed");
    // Only the move's writer reports it, and only a known code.
    let (s, _) = post(&w, "/v1/relay/link-error", Some(WRITER2), serde_json::json!({"group_id": G1, "error": "failed"})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = post(&w, "/v1/relay/link-error", Some(WRITER), serde_json::json!({"group_id": G1, "error": "whatever"})).await;
    assert!(s.is_client_error(), "{s}");
    // A new begin clears it; so does binding.
    assert_eq!(register(&w, WRITER, false).await, StatusCode::OK);
    let (_, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert!(b["status"]["link_error"].is_null(), "{b}");
    post(&w, "/v1/relay/link-error", Some(WRITER), serde_json::json!({"group_id": G1, "error": "busy"})).await;
    assert_eq!(bind(&w, WRITER, "Gardeners").await, StatusCode::OK);
    let (_, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert!(b["status"]["link_error"].is_null(), "{b}");
    // Once bound, a late report changes nothing.
    post(&w, "/v1/relay/link-error", Some(WRITER), serde_json::json!({"group_id": G1, "error": "failed"})).await;
    let (_, b) = post(&w, "/v1/read/discord-move", None, serde_json::json!({"group_id": G1, "user_id": MEMBER})).await;
    assert!(b["status"]["link_error"].is_null(), "{b}");
}

#[tokio::test]
async fn the_files_a_refetch_edit_brought_stay_with_the_message_when_a_later_edit_replaces_it() {
    let w = world().await;
    copying(&w).await;
    let object = format!("v2-{}", "a".repeat(64));
    w.db.conn()
        .await
        .unwrap()
        .execute(
            "INSERT INTO attachment_object (content_hash, r2_key) VALUES (?1, ?2)",
            libsql::params![object.clone(), format!("media/{object}.enc")],
        )
        .await
        .unwrap();
    let post_records = |records: serde_json::Value| post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": records}));
    let (s, b) = post_records(serde_json::json!([record("m1", "message", None, 1)])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // The re-fetch's edit brings the file in.
    let mut refetch = record("e1", "edit", Some("m1"), 1);
    refetch["attachments"] = serde_json::json!([object]);
    let (s, b) = post_records(serde_json::json!([refetch])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // A later Discord edit replaces that edit; the file stays referenced, by the message.
    let (s, b) = post_records(serde_json::json!([record("e2", "edit", Some("m1"), 1)])).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(refs_of(&w, &object).await, vec!["m1".to_string()]);
    // Deleting the message lets the file go with it.
    let (s, _) = post_records(serde_json::json!([record("d1", "delete", Some("m1"), 1)])).await;
    assert_eq!(s, StatusCode::OK);
    assert!(refs_of(&w, &object).await.is_empty());
}

async fn refs_of(w: &World, object: &str) -> Vec<String> {
    let conn = w.db.conn().await.unwrap();
    let mut rows = conn.query("SELECT message_id FROM attachment_ref WHERE content_hash = ?1", libsql::params![object]).await.unwrap();
    let mut out = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        out.push(r.get::<String>(0).unwrap());
    }
    out
}

#[tokio::test]
async fn a_name_an_admin_chose_meanwhile_is_kept() {
    let w = world().await;
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(register(&w, WRITER, true).await, StatusCode::OK);
    // The admin renames the group before Discord's step ends.
    w.db.conn().await.unwrap().execute("UPDATE groups SET name = 'Chosen' WHERE id = 'grp-1'", ()).await.unwrap();
    assert_eq!(bind(&w, WRITER, "Gardeners").await, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "Chosen");
    let mut rows = w.db.conn().await.unwrap().query("SELECT 1 FROM discord_move_name_owed", ()).await.unwrap();
    assert!(rows.next().await.unwrap().is_none(), "the debt is dropped");
}

#[tokio::test]
async fn a_channel_deleted_before_its_first_record_does_not_stall_the_move() {
    let w = world().await;
    copying(&w).await;
    let conn = w.db.conn().await.unwrap();
    conn.execute_batch(
        "INSERT INTO conversation (id, kind) VALUES ('ch-gone','channel');\
         INSERT INTO channels (id, group_id, name) VALUES ('ch-gone','grp-1','old');\
         DELETE FROM channels WHERE id = 'ch-gone';",
    )
    .await
    .unwrap();
    let mut gone = record("g1", "message", None, 1);
    gone["conversation_id"] = "ch-gone".into();
    let (s, b) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [gone, record("m1", "message", None, 1)]})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["stored"], 1, "the deleted channel's record is dropped, the rest stored");
    // A channel that never existed is still refused.
    let mut made_up = record("x1", "message", None, 1);
    made_up["conversation_id"] = "ch-made-up".into();
    let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [made_up]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_edit_older_than_the_stored_one_for_its_target_is_dropped() {
    let w = world().await;
    copying(&w).await;
    let at = |mut r: serde_json::Value, ms: i64| {
        r["sent_at_ms"] = ms.into();
        r
    };
    let post_records = |records: serde_json::Value| {
        post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": records}))
    };
    post_records(serde_json::json!([record("m1", "message", None, 1)])).await;
    // A live Discord edit lands first; a re-fetch's edit with an earlier time comes after.
    let (s, _) = post_records(serde_json::json!([at(record("e-live", "edit", Some("m1"), 1), 2_000)])).await;
    assert_eq!(s, StatusCode::OK);
    let (s, b) = post_records(serde_json::json!([at(record("e-refetch", "edit", Some("m1"), 1), 1_001)])).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["stored"], 0, "{b}");
    assert_eq!(b["superseded"], serde_json::json!(["e-refetch"]), "the relay is told, to note the files again");
    let ids: Vec<String> = records(&w, MEMBER).await.records.into_iter().map(|r| r.id).collect();
    assert_eq!(ids, vec!["m1".to_string(), "e-live".to_string()]);
}

#[tokio::test]
async fn a_twin_slug_is_found_whatever_punctuation_its_name_has() {
    let w = world().await;
    w.db.conn().await.unwrap().execute("UPDATE groups SET name = 'Dragon''s  Den!' WHERE id = 'grp-2'", ()).await.unwrap();
    post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
    assert_eq!(register(&w, WRITER, true).await, StatusCode::OK);
    assert_eq!(bind(&w, WRITER, "dragons den").await, StatusCode::OK);
    assert_eq!(group_name(&w, G1).await, "dragons den 2");
}

#[tokio::test]
async fn a_twin_slug_is_found_through_unicode_case_folding() {
    // The Kelvin sign lowercases to `k`, `İ` to `i` and a dot: LIKE folds neither.
    for (other, server, want) in [("\u{212A}ilns", "kilns", "kilns 2"), ("\u{0130}nk Club", "ink club", "ink club 2")] {
        let w = world().await;
        w.db.conn()
            .await
            .unwrap()
            .execute("UPDATE groups SET name = ?1 WHERE id = 'grp-2'", libsql::params![other])
            .await
            .unwrap();
        post(&w, "/v1/ingest/keystate", None, keystate("mint", 1, 0, 7, ADMIN)).await;
        assert_eq!(register(&w, WRITER, true).await, StatusCode::OK);
        assert_eq!(bind(&w, WRITER, server).await, StatusCode::OK);
        assert_eq!(group_name(&w, G1).await, want, "{other}");
    }
}

fn pin_record(id: &str, target: &str, at: i64) -> serde_json::Value {
    let mut r = record(id, "pin", Some(target), 1);
    r["sent_at_ms"] = at.into();
    r
}

async fn post_records(w: &World, recs: Vec<serde_json::Value>) -> serde_json::Value {
    let (s, b) = post(w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": recs})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b
}

/// Whether the catch-up head says `user` owes pins, and the pins they are served.
async fn owed_pins(w: &World, user: &str) -> (bool, Vec<String>) {
    let conn = w.db.conn().await.unwrap();
    let head = pollis_delivery::ingest::ingest_head_for(&conn, G1, Some(user)).await.unwrap();
    let (s, b) = post(w, "/v1/read/ingest-pins", None, serde_json::json!({"group_id": G1, "user_id": user})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got: IngestPinsResponse = serde_json::from_value(b).unwrap();
    assert!(got.pins.iter().all(|p| p.kind == IngestKind::Pin && p.seq == 0 && p.sig.is_some()));
    (head.is_some_and(|h| h.pins), got.pins.into_iter().map(|p| p.id).collect())
}

fn pin_body(message: &str, actor: &str, ingest_pin_id: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "id": format!("pin-{message}-{}", ingest_pin_id.unwrap_or("own")), "conversation_id": "ch-1", "message_id": message,
        "pinned_by": actor, "encrypted_content": b64(b"sealed snapshot"), "nonce": b64(&[3u8; 12]),
        "ingest_pin_id": ingest_pin_id,
    })
}

async fn pinned(w: &World) -> Vec<String> {
    let (s, b) = post(w, "/v1/read/pins", None, serde_json::json!({"conversation_id": "ch-1", "user_id": MEMBER})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let mut ids: Vec<String> = b["pins"].as_array().unwrap().iter().map(|p| p["message_id"].as_str().unwrap().to_string()).collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn discord_pins_are_kept_apart_and_applied_once_by_an_admins_device() {
    let w = world().await;
    copying(&w).await;
    post_records(&w, vec![record("m1", "message", None, 1), pin_record("p1", "m1", 10), record("m2", "message", None, 1)]).await;
    // Never in the record stream an older app reads, nor counted in its head.
    let got = records(&w, MEMBER).await;
    assert_eq!(got.records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["m1", "m2"]);
    assert_eq!(got.head, 2);
    // An admin applies the public channels' pins; a plain member is not asked to.
    assert_eq!(owed_pins(&w, ADMIN).await, (true, vec!["p1".to_string()]));
    assert_eq!(owed_pins(&w, MEMBER).await, (false, vec![]));

    // The first device pins it; a second try (another device, a retry) changes nothing.
    let (s, b) = post(&w, "/v1/pins/pin", None, pin_body("m1", ADMIN, Some("p1"))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(pinned(&w).await, vec!["m1"]);
    assert_eq!(owed_pins(&w, ADMIN).await, (false, vec![]));
    // A member unpins it in Pollis: a later device applying the old pin does not pin it again.
    post(&w, "/v1/pins/unpin", None, serde_json::json!({"conversation_id": "ch-1", "message_id": "m1", "actor_id": MEMBER})).await;
    let (s, _) = post(&w, "/v1/pins/pin", None, pin_body("m1", ADMIN, Some("p1"))).await;
    assert_eq!(s, StatusCode::OK);
    assert!(pinned(&w).await.is_empty());
    // Nor does a pin record naming another message.
    post_records(&w, vec![pin_record("p2", "m2", 20)]).await;
    post(&w, "/v1/pins/pin", None, pin_body("m1", ADMIN, Some("p2"))).await;
    assert!(pinned(&w).await.is_empty());

    // The newest pin of a message stands: an older one is set aside, a newer one replaces it.
    let b = post_records(&w, vec![pin_record("p2-old", "m2", 15)]).await;
    assert_eq!(b["superseded"], serde_json::json!(["p2-old"]));
    post_records(&w, vec![pin_record("p2-unpin", "m2", 30)]).await;
    assert_eq!(owed_pins(&w, ADMIN).await.1, vec!["p2-unpin".to_string()]);
    post(&w, "/v1/pins/pin", None, pin_body("m2", ADMIN, Some("p2"))).await;
    assert!(pinned(&w).await.is_empty(), "a replaced pin applies nothing");
    // A message deleted on Discord loses its pin, applied or not.
    post_records(&w, vec![pin_record("p3", "m2", 40)]).await;
    post(&w, "/v1/pins/pin", None, pin_body("m2", ADMIN, Some("p3"))).await;
    assert_eq!(pinned(&w).await, vec!["m2"]);
    post_records(&w, vec![record("d2", "delete", Some("m2"), 1)]).await;
    assert!(pinned(&w).await.is_empty());
    assert_eq!(owed_pins(&w, ADMIN).await, (false, vec![]));
    let b = post_records(&w, vec![pin_record("p4", "m2", 50)]).await;
    assert_eq!(b["stored"], 0, "a deleted message takes no pin");
    // A pin carries no file.
    let mut with_file = pin_record("p5", "m1", 60);
    with_file["attachments"] = serde_json::json!(["v2-0000000000000000000000000000000000000000000000000000000000000000"]);
    let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [with_file]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A non-member reads no pins.
    let (s, _) = post(&w, "/v1/read/ingest-pins", None, serde_json::json!({"group_id": G1, "user_id": JOINER})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_secret_channels_pins_are_applied_by_its_members_and_undo_takes_the_imported_pins() {
    let w = world().await;
    copying(&w).await;
    // A pin of a plain Pollis message stays through Undo; an imported message's goes.
    post_records(&w, vec![record("m1", "message", None, 1), pin_record("p1", "m1", 10)]).await;
    post(&w, "/v1/pins/pin", None, pin_body("m1", ADMIN, Some("p1"))).await;
    post(&w, "/v1/pins/pin", None, pin_body("own-1", MEMBER, None)).await;
    assert_eq!(pinned(&w).await, vec!["m1", "own-1"]);
    // A secret channel's pins: for its members, not for an admin outside it.
    secret_channel(&w, "sec-1", G1, true).await;
    let conn = w.db.conn().await.unwrap();
    conn.execute("DELETE FROM secret_channel_member WHERE channel_id = 'sec-1'", ()).await.unwrap();
    conn.execute(
        "INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES ('sec-1', 'member-1', 'member-1')",
        (),
    )
    .await
    .unwrap();
    conn.execute(
        "UPDATE discord_move_secret_channel SET ingest_key_id = 3, ingest_key_sha256 = ?1 WHERE channel_id = 'sec-1'",
        libsql::params![ksha(4)],
    )
    .await
    .unwrap();
    let mut secret = pin_record("ps", "ms", 20);
    secret["conversation_id"] = "sec-1".into();
    secret["key_id"] = 3.into();
    secret["key_sha256"] = ksha(4).into();
    post_records(&w, vec![secret]).await;
    assert_eq!(owed_pins(&w, MEMBER).await, (true, vec!["ps".to_string()]));
    assert_eq!(owed_pins(&w, ADMIN).await, (false, vec![]));

    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(pinned(&w).await, vec!["own-1"]);
    let mut rows = conn.query("SELECT COUNT(*) FROM ingest_pin", ()).await.unwrap();
    let left: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(left, 0);
}

fn reactions_record(id: &str, target: &str, at: i64) -> serde_json::Value {
    let mut r = record(id, "reactions", Some(target), 1);
    r["sent_at_ms"] = at.into();
    r
}

/// The catch-up head's reaction seq for `user`, and the reaction snapshots they read past `after`.
async fn reaction_stream(w: &World, user: &str, after: i64) -> (i64, IngestReactionsResponse) {
    let conn = w.db.conn().await.unwrap();
    let head = pollis_delivery::ingest::ingest_head_for(&conn, G1, Some(user)).await.unwrap();
    let (s, b) = post(w, "/v1/read/ingest-reactions", None, serde_json::json!({"group_id": G1, "after_seq": after, "user_id": user})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let got: IngestReactionsResponse = serde_json::from_value(b).unwrap();
    assert!(got.records.iter().all(|r| r.kind == IngestKind::Reactions && r.sig.is_some() && r.target_id.is_some()));
    (head.map(|h| h.reactions).unwrap_or(0), got)
}

fn ids_of(r: &IngestReactionsResponse) -> Vec<&str> {
    r.records.iter().map(|x| x.id.as_str()).collect()
}

#[tokio::test]
async fn discord_reactions_are_a_stream_of_their_own_the_newest_snapshot_per_message() {
    let w = world().await;
    copying(&w).await;
    post_records(&w, vec![record("m1", "message", None, 1), reactions_record("r1", "m1", 10), record("m2", "message", None, 1)]).await;
    // Never in the record stream an older app reads, nor counted in its head.
    let got = records(&w, MEMBER).await;
    assert_eq!(got.records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["m1", "m2"]);
    assert_eq!(got.head, 2);
    // Every member reads them, not only admins.
    let (head, got) = reaction_stream(&w, MEMBER, 0).await;
    assert_eq!((head, ids_of(&got), got.next_seq), (1, vec!["r1"], 1));
    let (_, got) = reaction_stream(&w, MEMBER, 1).await;
    assert!(got.records.is_empty());
    assert_eq!(got.next_seq, 1);

    // A newer snapshot replaces the older one and moves past every cursor; an older one is set aside.
    post_records(&w, vec![reactions_record("r2", "m2", 20)]).await;
    post_records(&w, vec![reactions_record("r1b", "m1", 30)]).await;
    let b = post_records(&w, vec![reactions_record("r1-old", "m1", 15)]).await;
    assert_eq!(b["superseded"], serde_json::json!(["r1-old"]));
    let (head, got) = reaction_stream(&w, MEMBER, 1).await;
    assert_eq!((head, ids_of(&got), got.next_seq), (3, vec!["r2", "r1b"], 3));
    let (_, all) = reaction_stream(&w, MEMBER, 0).await;
    assert_eq!(ids_of(&all), vec!["r2", "r1b"], "one snapshot per message");

    // A message deleted on Discord takes its reactions, and takes no later snapshot.
    post_records(&w, vec![record("d1", "delete", Some("m1"), 1)]).await;
    let (_, all) = reaction_stream(&w, MEMBER, 0).await;
    assert_eq!(ids_of(&all), vec!["r2"]);
    let b = post_records(&w, vec![reactions_record("r1c", "m1", 40)]).await;
    assert_eq!(b["stored"], 0);
    // A snapshot carries no file.
    let mut with_file = reactions_record("r5", "m2", 60);
    with_file["attachments"] = serde_json::json!(["v2-0000000000000000000000000000000000000000000000000000000000000000"]);
    let (s, _) = post(&w, "/v1/relay/records", Some(WRITER), serde_json::json!({"group_id": G1, "key_sha256": ksha(7), "records": [with_file]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // A non-member reads none.
    let (s, _) = post(&w, "/v1/read/ingest-reactions", None, serde_json::json!({"group_id": G1, "after_seq": 0, "user_id": JOINER})).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // Undo takes them all.
    let (s, _) = post(&w, "/v1/ingest/undo", None, serde_json::json!({"group_id": G1, "actor_id": ADMIN})).await;
    assert_eq!(s, StatusCode::OK);
    let conn = w.db.conn().await.unwrap();
    let mut rows = conn.query("SELECT COUNT(*) FROM ingest_reaction", ()).await.unwrap();
    let left: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn a_secret_channels_reactions_reach_its_members_only_and_others_pass_over_them() {
    let w = world().await;
    copying(&w).await;
    secret_channel(&w, "sec-1", G1, true).await;
    let conn = w.db.conn().await.unwrap();
    conn.execute("DELETE FROM secret_channel_member WHERE channel_id = 'sec-1'", ()).await.unwrap();
    conn.execute(
        "INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES ('sec-1', 'member-1', 'member-1')",
        (),
    )
    .await
    .unwrap();
    conn.execute(
        "UPDATE discord_move_secret_channel SET ingest_key_id = 3, ingest_key_sha256 = ?1 WHERE channel_id = 'sec-1'",
        libsql::params![ksha(4)],
    )
    .await
    .unwrap();
    let mut secret = reactions_record("rs", "ms", 20);
    secret["conversation_id"] = "sec-1".into();
    secret["key_id"] = 3.into();
    secret["key_sha256"] = ksha(4).into();
    post_records(&w, vec![record("m1", "message", None, 1), reactions_record("r1", "m1", 10)]).await;
    post_records(&w, vec![secret]).await;
    let (head, got) = reaction_stream(&w, MEMBER, 0).await;
    assert_eq!((head, ids_of(&got)), (2, vec!["r1", "rs"]));
    // The admin outside it is told only of what it may read, and its cursor passes over the rest.
    let (head, got) = reaction_stream(&w, ADMIN, 0).await;
    assert_eq!((head, ids_of(&got), got.next_seq), (1, vec!["r1"], 1));
}
