//! Secret channels (#2555), over the real router with real signatures and auth on.
//!
//! The fixture: group `grp` with alice (admin), bob (member), carol (member) and dave (admin).
//! alice creates a public channel `pub` and a secret channel `sec` with bob. carol is a group
//! member who is not in `sec`; dave is a group ADMIN who is not in it. Neither may list, read,
//! publish to, join the room of, external-join or react in `sec`; dave sees it only as the
//! channel's `admin_visibility` allows.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use http_body_util::BodyExt as _;
use ml_dsa::{Keypair, MlDsa44, Signer, SigningKey};
use pollis_delivery::auth::canonical_message;
use pollis_delivery::broker::BrokerConfig;
use pollis_delivery::db::Db;
use pollis_delivery::{build_router_with_state, AppState};
use rand_core::{OsRng, RngCore as _};
use serde_json::{json, Value};
use tower::ServiceExt as _;

mod common;

const GROUP: &str = "grp";
const PUBLIC: &str = "pub-chan";
const SECRET: &str = "sec-chan";

struct Account {
    user_id: String,
    device_id: String,
    key: SigningKey<MlDsa44>,
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

async fn fresh_db() -> common::TempDb {
    let db = common::TempDb::open("delivery.db").await;
    pollis_delivery::db::apply_schema::single_db(&db.conn().await.unwrap())
        .await
        .expect("schema");
    db
}

async fn exec(db: &Db, sql: &str, params: impl libsql::params::IntoParams) {
    db.conn().await.unwrap().execute(sql, params).await.unwrap();
}

async fn count(db: &Db, sql: &str, params: impl libsql::params::IntoParams) -> i64 {
    let conn = db.conn().await.unwrap();
    let mut rows = conn.query(sql, params).await.unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}

async fn seed_account(db: &Db, user_id: &str) -> Account {
    exec(
        db,
        "INSERT OR IGNORE INTO users (id, email, username) VALUES (?1, ?1 || '@x', ?1)",
        libsql::params![user_id],
    )
    .await;
    seed_device(db, user_id, &format!("{user_id}-dev"), 1).await
}

/// Another device of `user_id`; `caps` 1 for a build that can show secret channels, 0 for an
/// older one (#2555).
async fn seed_device(db: &Db, user_id: &str, device_id: &str, caps: i64) -> Account {
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    let key = SigningKey::<MlDsa44>::from_seed(&seed.into());
    exec(
        db,
        "INSERT INTO user_device (device_id, user_id, mls_signature_pub_pq, mls_signature_pub, caps) \
         VALUES (?1, ?2, ?3, X'01', ?4)",
        libsql::params![device_id, user_id, key.verifying_key().encode().to_vec(), caps],
    )
    .await;
    Account { user_id: user_id.to_string(), device_id: device_id.to_string(), key }
}

async fn join_group(db: &Db, user: &str, role: &str) {
    exec(db, "INSERT OR IGNORE INTO conversation (id, kind) VALUES (?1, 'group')", libsql::params![GROUP]).await;
    exec(
        db,
        "INSERT OR IGNORE INTO groups (id, name, owner_id) VALUES (?1, 'Group', ?2)",
        libsql::params![GROUP, user],
    )
    .await;
    exec(
        db,
        "INSERT INTO group_member (group_id, user_id, role) VALUES (?1, ?2, ?3)",
        libsql::params![GROUP, user, role],
    )
    .await;
}

fn signed(path: &str, who: &Account, body: &Value) -> Request<Body> {
    let bytes = serde_json::to_vec(body).unwrap();
    let ts = pollis_delivery::util::now_unix() as i64;
    let sig = b64(&who.key.sign(&canonical_message("POST", path, ts, &bytes)).encode());
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("X-Pollis-User", who.user_id.clone())
        .header("X-Pollis-Device", who.device_id.clone())
        .header("X-Pollis-Timestamp", ts.to_string())
        .header("X-Pollis-Signature", sig)
        .body(Body::from(bytes))
        .unwrap()
}

fn router(db: &common::TempDb) -> axum::Router {
    // LiveKit configured so the token endpoint answers on authorization, not on "unconfigured".
    let broker = BrokerConfig {
        livekit_api_key: Some("APIkey".into()),
        livekit_api_secret: Some("secret-secret-secret-secret".into()),
        livekit_url: Some("ws://livekit.invalid".into()),
        ..BrokerConfig::default()
    };
    build_router_with_state(AppState::new(Arc::clone(db), true).with_broker_config(broker))
}

async fn post(db: &common::TempDb, who: &Account, path: &str, body: Value) -> (StatusCode, Value) {
    let resp = router(db).oneshot(signed(path, who, &body)).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

struct Fixture {
    db: common::TempDb,
    alice: Account,
    bob: Account,
    carol: Account,
    dave: Account,
}

async fn fixture() -> Fixture {
    let db = fresh_db().await;
    let alice = seed_account(&db, "alice").await;
    let bob = seed_account(&db, "bob").await;
    let carol = seed_account(&db, "carol").await;
    let dave = seed_account(&db, "dave").await;
    join_group(&db, "alice", "admin").await;
    join_group(&db, "bob", "member").await;
    join_group(&db, "carol", "member").await;
    join_group(&db, "dave", "admin").await;
    let f = Fixture { db, alice, bob, carol, dave };
    let (status, _) = create_channel(&f, &f.alice, PUBLIC, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = create_channel(&f, &f.alice, SECRET, Some("secret"), &["bob"]).await;
    assert_eq!(status, StatusCode::OK, "any group member may create a secret channel");
    f
}

async fn create_channel(
    f: &Fixture,
    who: &Account,
    id: &str,
    visibility: Option<&str>,
    members: &[&str],
) -> (StatusCode, Value) {
    post(
        &f.db,
        who,
        "/v1/channels/create",
        json!({
            "id": id,
            "group_id": GROUP,
            "name": format!("name-{id}"),
            "channel_type": "text",
            "visibility": visibility,
            "member_ids": members,
        }),
    )
    .await
}

fn channel_ids(group: &Value) -> Vec<String> {
    group["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect()
}

async fn bootstrap(f: &Fixture, who: &Account, secret: bool) -> Value {
    let (status, body) =
        post(&f.db, who, "/v1/directory/bootstrap", json!({ "secret_channels": secret })).await;
    assert_eq!(status, StatusCode::OK);
    body["groups"][0].clone()
}

async fn group_read(f: &Fixture, who: &Account, id: &str) -> Value {
    let (status, body) = post(
        &f.db,
        who,
        "/v1/directory/group",
        json!({ "group_id": id, "secret_channels": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn catch_up(f: &Fixture, who: &Account, id: &str) -> Value {
    let (status, body) = post(
        &f.db,
        who,
        "/v1/conversations/catch-up",
        json!({ "conversation_id": id, "want_envelopes": true, "want_roster": true, "device_id": who.device_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn send(f: &Fixture, who: &Account, conversation: &str, id: &str) -> StatusCode {
    post(
        &f.db,
        who,
        "/v1/messages/send",
        json!({
            "id": id,
            "conversation_id": conversation,
            "sender_id": "sealed",
            "sealed": 1,
            "ciphertext": b64(b"opaque"),
            "sent_at": now(),
            "delete_token_hash": "aa",
        }),
    )
    .await
    .0
}

#[tokio::test(flavor = "multi_thread")]
async fn only_members_list_a_secret_channel() {
    let f = fixture().await;
    for member in [&f.alice, &f.bob] {
        let g = bootstrap(&f, member, true).await;
        assert!(channel_ids(&g).contains(&SECRET.to_string()), "{} is in it", member.user_id);
        assert_eq!(g["channels"].as_array().unwrap().iter().find(|c| c["id"] == SECRET).unwrap()["visibility"], "secret");
    }
    for outsider in [&f.carol, &f.dave] {
        let g = bootstrap(&f, outsider, true).await;
        assert_eq!(channel_ids(&g), vec![PUBLIC.to_string()], "{} must not see it", outsider.user_id);
        let read = group_read(&f, outsider, GROUP).await;
        assert_eq!(channel_ids(&read), vec![PUBLIC.to_string()]);
    }
    // A client that never asked for secret channels never meets one, even its own.
    let g = bootstrap(&f, &f.alice, false).await;
    assert_eq!(channel_ids(&g), vec![PUBLIC.to_string()]);
    // The id list the sweep walks.
    let (_, convs) = post(&f.db, &f.bob, "/v1/directory/conversations", json!({})).await;
    assert_eq!(convs["secret_channel_ids"], json!([SECRET]));
    let (_, convs) = post(&f.db, &f.dave, "/v1/directory/conversations", json!({})).await;
    assert_eq!(convs["secret_channel_ids"], json!([]));
}

/// Being in one secret channel says nothing about another: every gate names the channel.
#[tokio::test(flavor = "multi_thread")]
async fn membership_of_one_secret_channel_admits_to_no_other() {
    let f = fixture().await;
    // Carol makes her own secret channel; she is still not in alice's.
    let (status, _) = create_channel(&f, &f.carol, "carol-only", Some("secret"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let g = bootstrap(&f, &f.carol, true).await;
    assert_eq!(channel_ids(&g), vec![PUBLIC.to_string(), "carol-only".to_string()]);
    let read = group_read(&f, &f.carol, GROUP).await;
    assert_eq!(channel_ids(&read), vec![PUBLIC.to_string(), "carol-only".to_string()]);
    let (_, convs) = post(&f.db, &f.carol, "/v1/directory/conversations", json!({})).await;
    assert_eq!(convs["secret_channel_ids"], json!(["carol-only"]));
    let (_, convs) = post(&f.db, &f.bob, "/v1/directory/conversations", json!({})).await;
    assert_eq!(convs["secret_channel_ids"], json!([SECRET]));
    assert_eq!(catch_up(&f, &f.carol, SECRET).await["authorized"], false);
    assert_eq!(send(&f, &f.carol, SECRET, "x-carol").await, StatusCode::FORBIDDEN);
    // dave is in one too, and still sees the other only as policy allows.
    let (status, _) = create_channel(&f, &f.dave, "dave-only", Some("secret"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let mut hidden: Vec<String> = bootstrap(&f, &f.dave, true).await["hidden_secret_channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap().to_string())
        .collect();
    hidden.sort();
    assert_eq!(hidden, vec!["carol-only".to_string(), SECRET.to_string()]);
    // A secret channel's slug names nothing: a public channel of the same name keeps its own.
    let (status, body) = post(
        &f.db,
        &f.bob,
        "/v1/channels/create",
        json!({ "id": "pub-2", "group_id": GROUP, "name": format!("name-{SECRET}"), "channel_type": "text" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["slug"], format!("name-{SECRET}"), "no `-2` tells anyone the name is taken");
}

/// The imported history of a secret channel is served to its members only, and to nobody once
/// it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn imported_records_follow_the_channel() {
    let f = fixture().await;
    let (status, _) = create_channel(&f, &f.carol, "carol-only", Some("secret"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    for (id, conv, seq, channel_key) in [("r1", PUBLIC, 1, 0), ("r2", SECRET, 2, 1)] {
        exec(
            &f.db,
            "INSERT INTO ingest_record (id, group_id, conversation_id, seq, kind, key_id, ciphertext, quiet, sent_at_ms, channel_key) \
             VALUES (?1, ?2, ?3, ?4, 'message', 1, X'00', 1, 0, ?5)",
            libsql::params![id, GROUP, conv, seq, channel_key],
        )
        .await;
    }
    let bob_old = seed_device(&f.db, "bob", "bob-old", 0).await;
    let records = |who: &Account| {
        let body = json!({ "group_id": GROUP, "after_seq": 0 });
        let path = "/v1/read/ingest";
        let req = signed(path, who, &body);
        let db = &f.db;
        async move {
            let resp = router(db).oneshot(req).await.unwrap();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            v["records"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        }
    };
    assert_eq!(records(&f.bob).await, ["r1", "r2"]);
    assert_eq!(records(&bob_old).await, ["r1"], "an older build of a member is served none it cannot open");
    assert_eq!(records(&f.carol).await, ["r1"], "in a secret channel, but not this one");
    assert_eq!(records(&f.dave).await, ["r1"]);
    // Once the channel is gone its records are served to nobody, members of the group or not.
    let (status, _) = post(&f.db, &f.dave, "/v1/channels/delete", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(records(&f.carol).await, ["r1"]);
    assert_eq!(records(&f.bob).await, ["r1"]);
}

/// #2555: a device whose build cannot show a secret channel is never handed its keys, its room
/// or its wakes; a person with no such device cannot be added until they update.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_build_never_gets_a_secret_channel() {
    let f = fixture().await;
    // bob also runs an older build on a second device.
    let bob_old = seed_device(&f.db, "bob", "bob-old", 0).await;
    let cu = catch_up(&f, &bob_old, SECRET).await;
    assert_eq!(cu["authorized"], false, "no envelopes for the older device");
    let (_, state) = post(
        &f.db,
        &bob_old,
        "/v1/mls/conversation-state",
        json!({ "queries": [{ "conversation_id": SECRET, "want_group_info_blob": true }], "device_id": bob_old.device_id }),
    )
    .await;
    assert_eq!(state["states"][0]["authorized"], false, "no GroupInfo to join by");
    let (status, _) = post(&f.db, &bob_old, "/v1/livekit/token", json!({ "room": SECRET, "kind": "realtime" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no room");
    let (status, _) = post(
        &f.db,
        &bob_old,
        "/v1/commits",
        json!({ "conversation_id": SECRET, "based_on_epoch": 0, "sender_id": "bob", "commit": b64(b"c"), "welcomes": [] }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no commit from it");
    // Its own group is untouched.
    assert_eq!(catch_up(&f, &bob_old, PUBLIC).await["authorized"], true);
    // The reconcile's device lists leave it out, so it is never Welcomed.
    for kp in ["kp-new", "kp-old"] {
        let device = if kp == "kp-new" { "bob-dev" } else { "bob-old" };
        exec(
            &f.db,
            "INSERT INTO mls_key_package (ref_hash, user_id, key_package, device_id) VALUES (?1, 'bob', X'01', ?2)",
            libsql::params![kp, device],
        )
        .await;
    }
    let (_, pairs) = post(
        &f.db,
        &f.alice,
        "/v1/read/key-packages",
        json!({ "pairs_for_user_ids": ["bob"], "pairs_for_conversation": SECRET }),
    )
    .await;
    assert_eq!(pairs["pairs"], json!([{ "user_id": "bob", "device_id": "bob-dev" }]));
    let (_, pairs) = post(&f.db, &f.alice, "/v1/read/key-packages", json!({ "pairs_for_user_ids": ["bob"], "pairs_for_conversation": PUBLIC })).await;
    assert_eq!(pairs["pairs"].as_array().unwrap().len(), 2, "a public channel takes every device");
    let (_, registered) =
        post(&f.db, &f.alice, "/v1/read/registered-devices", json!({ "user_ids": ["bob"], "conversation_id": SECRET })).await;
    assert_eq!(registered["pairs"], json!([{ "user_id": "bob", "device_id": "bob-dev" }]));
    // Push wakes only the device that can show it.
    exec(&f.db, "INSERT INTO push_token (token, user_id, platform, updated_at, device_id) VALUES ('t-new', 'bob', 'ios', datetime('now'), 'bob-dev')", ()).await;
    exec(&f.db, "INSERT INTO push_token (token, user_id, platform, updated_at, device_id) VALUES ('t-old', 'bob', 'ios', datetime('now'), 'bob-old')", ()).await;
    let conn = f.db.conn().await.unwrap();
    let mut woken = pollis_delivery::push::push_targets_in(&conn, SECRET, &["bob".to_string()]).await.unwrap();
    assert_eq!(woken, vec![("t-new".to_string(), "bob".to_string())]);
    woken = pollis_delivery::push::push_targets_in(&conn, PUBLIC, &["bob".to_string()]).await.unwrap();
    assert_eq!(woken.len(), 2, "a public channel wakes every device");
    // Someone on an older build alone cannot be added, and the refusal names them.
    let erin = seed_device(&f.db, "erin", "erin-old", 0).await;
    let _ = erin;
    exec(&f.db, "INSERT INTO users (id, email, username) VALUES ('erin', 'erin@x', 'erin')", ()).await;
    join_group(&f.db, "erin", "member").await;
    // Not an oracle: someone not in the channel learns nothing of anyone's devices.
    let (status, _) =
        post(&f.db, &f.carol, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["erin"] })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post(
        &f.db,
        &f.bob,
        "/v1/channels/secret/add",
        json!({ "channel_id": SECRET, "user_ids": ["someone-outside-the-group"] }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) =
        post(&f.db, &f.bob, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["erin"] })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "needs_update");
    assert_eq!(body["user_ids"], json!(["erin"]));
    let (status, body) = create_channel(&f, &f.bob, "sec-erin", Some("secret"), &["erin"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["user_ids"], json!(["erin"]));
    // Once one of erin's devices updates, she can be added.
    exec(&f.db, "UPDATE user_device SET caps = 1 WHERE device_id = 'erin-old'", ()).await;
    let (status, _) =
        post(&f.db, &f.bob, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["erin"] })).await;
    assert_eq!(status, StatusCode::OK);
}

/// #2555: an admin who cannot see a secret channel arranges the list it does see, and the
/// hidden channel keeps its place among them.
#[tokio::test(flavor = "multi_thread")]
async fn moving_visible_channels_never_misplaces_a_hidden_one() {
    let f = fixture().await;
    let (status, _) = create_channel(&f, &f.alice, "pub-2", None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    // alice sees [pub, sec, pub-2]; dave sees [pub, pub-2].
    assert_eq!(channel_ids(&bootstrap(&f, &f.alice, true).await), [PUBLIC, SECRET, "pub-2"]);
    assert_eq!(channel_ids(&bootstrap(&f, &f.dave, true).await), [PUBLIC, "pub-2"]);
    // dave puts #pub after #pub-2, the end of what he sees.
    let (status, _) = post(
        &f.db,
        &f.dave,
        "/v1/channels/move",
        json!({ "channel_id": PUBLIC, "group_id": GROUP, "category_id": null, "position": 1 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(channel_ids(&bootstrap(&f, &f.dave, true).await), ["pub-2", PUBLIC], "as dave asked");
    assert_eq!(
        channel_ids(&bootstrap(&f, &f.alice, true).await),
        [SECRET, "pub-2", PUBLIC],
        "pub lands after pub-2, not before it; the hidden channel keeps its neighbour"
    );
    // And back to the top of what he sees: before pub-2, the hidden one untouched.
    let (status, _) = post(
        &f.db,
        &f.dave,
        "/v1/channels/move",
        json!({ "channel_id": PUBLIC, "group_id": GROUP, "category_id": null, "position": 0 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(channel_ids(&bootstrap(&f, &f.alice, true).await), [SECRET, PUBLIC, "pub-2"]);
    // He cannot move the hidden one.
    let (status, _) = post(
        &f.db,
        &f.dave,
        "/v1/channels/move",
        json!({ "channel_id": SECRET, "group_id": GROUP, "category_id": null, "position": 0 }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_policy_count_shows_only_that_it_exists() {
    let f = fixture().await;
    let g = bootstrap(&f, &f.dave, true).await;
    assert_eq!(g["hidden_secret_channels"], json!([{ "id": SECRET, "name": null, "member_count": null }]));
    let read = group_read(&f, &f.dave, GROUP).await;
    assert_eq!(read["hidden_secret_channels"], g["hidden_secret_channels"]);
    // A plain member learns nothing, nor does an admin of it who is in it.
    assert_eq!(bootstrap(&f, &f.carol, true).await["hidden_secret_channels"], json!([]));
    assert_eq!(bootstrap(&f, &f.alice, true).await["hidden_secret_channels"], json!([]));
    // The admin cannot read the member list.
    let (_, members) =
        post(&f.db, &f.dave, "/v1/read/secret-channel-members", json!({ "channel_id": SECRET })).await;
    assert_eq!(members, json!({ "authorized": false, "members": [] }));
}

#[tokio::test(flavor = "multi_thread")]
async fn admin_policy_none_and_details_filter_as_stated() {
    let f = fixture().await;
    exec(&f.db, "UPDATE channels SET admin_visibility = 'details' WHERE id = ?1", libsql::params![SECRET]).await;
    assert_eq!(
        bootstrap(&f, &f.dave, true).await["hidden_secret_channels"],
        json!([{ "id": SECRET, "name": format!("name-{SECRET}"), "member_count": 2 }])
    );
    exec(&f.db, "UPDATE channels SET admin_visibility = 'none' WHERE id = ?1", libsql::params![SECRET]).await;
    assert_eq!(bootstrap(&f, &f.dave, true).await["hidden_secret_channels"], json!([]));
    // Under `none` the admin cannot delete what it may not know of.
    let (status, _) = post(&f.db, &f.dave, "/v1/channels/delete", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // No policy ever admits a read.
    for policy in ["none", "count", "details"] {
        exec(&f.db, "UPDATE channels SET admin_visibility = ?2 WHERE id = ?1", libsql::params![SECRET, policy]).await;
        assert_eq!(catch_up(&f, &f.dave, SECRET).await["authorized"], false, "{policy}");
        assert_eq!(send(&f, &f.dave, SECRET, &format!("m-{policy}")).await, StatusCode::FORBIDDEN, "{policy}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_channel_is_its_own_mls_group_with_its_own_roster() {
    let f = fixture().await;
    let cu = catch_up(&f, &f.bob, SECRET).await;
    assert_eq!(cu["authorized"], true);
    assert_eq!(cu["mls_group_id"], SECRET);
    assert_eq!(cu["conversation_ids"], json!([SECRET]));
    assert_eq!(cu["roster"], json!(["alice", "bob"]));
    // The group's own catch-up never carries it.
    let cu = catch_up(&f, &f.carol, GROUP).await;
    assert_eq!(cu["conversation_ids"], json!([PUBLIC]));
    let cu = catch_up(&f, &f.carol, PUBLIC).await;
    assert_eq!(cu["mls_group_id"], GROUP);
    assert_eq!(cu["conversation_ids"], json!([PUBLIC]));
}

#[tokio::test(flavor = "multi_thread")]
async fn non_members_cannot_fetch_publish_or_react() {
    let f = fixture().await;
    assert_eq!(send(&f, &f.bob, SECRET, "m-1").await, StatusCode::OK);
    for outsider in [&f.carol, &f.dave] {
        let cu = catch_up(&f, outsider, SECRET).await;
        assert_eq!(cu["authorized"], false, "{}", outsider.user_id);
        assert_eq!(cu["envelopes"], json!([]));
        // Nor through the group's catch-up.
        let cu = catch_up(&f, outsider, GROUP).await;
        assert!(cu["envelopes"].as_array().unwrap().iter().all(|e| e["conversation_id"] != SECRET));
        assert_eq!(send(&f, outsider, SECRET, &format!("x-{}", outsider.user_id)).await, StatusCode::FORBIDDEN);
        let (status, _) = post(
            &f.db,
            outsider,
            "/v1/reactions/add",
            json!({ "message_id": "m-1", "emoji": "👍", "conversation_id": SECRET }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{} reacting", outsider.user_id);
        let (status, _) = post(
            &f.db,
            outsider,
            "/v1/watermarks/advance",
            json!({ "conversation_id": SECRET, "device_id": outsider.device_id, "last_seq": 1, "last_fetched_at": now() }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{} advancing a watermark", outsider.user_id);
        let (_, lookup) = post(
            &f.db,
            outsider,
            "/v1/messages/lookup",
            json!({ "message_id": "m-1", "reactions_for": ["m-1"] }),
        )
        .await;
        assert_eq!(lookup["conversation_id"], Value::Null);
        // An admin's moderation delete reaches only what it can read.
        let (status, _) = post(
            &f.db,
            outsider,
            "/v1/messages/delete",
            json!({ "message_id": "m-1", "conversation_id": SECRET }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{} deleting a message", outsider.user_id);
    }
    // A member reads it.
    let cu = catch_up(&f, &f.alice, SECRET).await;
    assert_eq!(cu["envelopes"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn non_members_cannot_join_the_room_or_the_mls_group() {
    let f = fixture().await;
    for outsider in [&f.carol, &f.dave] {
        for kind in ["realtime", "voice"] {
            let (status, _) = post(&f.db, outsider, "/v1/livekit/token", json!({ "room": SECRET, "kind": kind })).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{} {kind} token", outsider.user_id);
        }
        // No GroupInfo to build an external commit on.
        let (status, state) = post(
            &f.db,
            outsider,
            "/v1/mls/conversation-state",
            json!({ "queries": [{ "conversation_id": SECRET, "want_group_info_blob": true }], "device_id": outsider.device_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state["states"][0]["authorized"], false);
        assert_eq!(state["states"][0]["is_member"], false);
        assert_eq!(state["states"][0]["group_info"], Value::Null);
        // An external commit (or any commit) is refused.
        let (status, _) = post(
            &f.db,
            outsider,
            "/v1/commits",
            json!({
                "conversation_id": SECRET,
                "based_on_epoch": 0,
                "sender_id": outsider.user_id,
                "commit": b64(b"external-commit"),
                "group_info": b64(b"gi"),
                "welcomes": [],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{} committing", outsider.user_id);
        let (status, _) = post(
            &f.db,
            outsider,
            "/v1/group-info",
            json!({ "conversation_id": SECRET, "generation": 0, "epoch": 0, "group_info": b64(b"gi"), "updated_by_device_id": outsider.device_id }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    for member in [&f.alice, &f.bob] {
        let (status, _) = post(&f.db, member, "/v1/livekit/token", json!({ "room": SECRET, "kind": "voice" })).await;
        assert_eq!(status, StatusCode::OK, "{} may join its call", member.user_id);
    }
    // A Welcome for a non-member is refused whole (the desired roster is the channel's).
    assert!(!pollis_delivery::writes::in_desired_roster(&f.db.conn().await.unwrap(), SECRET, "carol").await.unwrap());
    assert!(!pollis_delivery::writes::in_desired_roster(&f.db.conn().await.unwrap(), SECRET, "dave").await.unwrap());
    assert!(pollis_delivery::writes::in_desired_roster(&f.db.conn().await.unwrap(), SECRET, "bob").await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn push_reaches_channel_members_only() {
    let f = fixture().await;
    let conn = f.db.conn().await.unwrap();
    let audience = pollis_delivery::push::PushAudience::from_send(Some(Vec::new()), None).unwrap();
    let recipients = pollis_delivery::push::push_recipients(&conn, SECRET, "alice", &audience).await.unwrap();
    assert_eq!(recipients, vec!["bob".to_string()]);
    // Even naming outsiders does not widen it.
    let audience =
        pollis_delivery::push::PushAudience::from_send(Some(vec!["carol".into(), "dave".into()]), None).unwrap();
    assert!(pollis_delivery::push::push_recipients(&conn, SECRET, "alice", &audience).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn members_add_anyone_in_the_group_and_nobody_else() {
    let f = fixture().await;
    // An outsider cannot add itself, or anyone.
    let (status, _) =
        post(&f.db, &f.dave, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["dave"] })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A member cannot add someone outside the group.
    seed_account(&f.db, "eve").await;
    let (status, _) =
        post(&f.db, &f.bob, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["eve"] })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Any member may add any group member.
    let (status, _) =
        post(&f.db, &f.bob, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["carol"] })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catch_up(&f, &f.carol, SECRET).await["authorized"], true);
    let (_, members) =
        post(&f.db, &f.carol, "/v1/read/secret-channel-members", json!({ "channel_id": SECRET })).await;
    let ids: Vec<&str> = members["members"].as_array().unwrap().iter().map(|m| m["user_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["alice", "bob", "carol"]);
    // Adding to a public channel is not a thing.
    let (status, _) =
        post(&f.db, &f.alice, "/v1/channels/secret/add", json!({ "channel_id": PUBLIC, "user_ids": ["carol"] })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A secret channel cannot be created with an outsider either.
    let (status, _) = create_channel(&f, &f.bob, "sec-2", Some("secret"), &["eve"]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = 'sec-2'", ()).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_members_rename_and_the_admin_deletes_under_count() {
    let f = fixture().await;
    let rename = |name: &'static str| json!({ "channel_id": SECRET, "name": name });
    assert_eq!(post(&f.db, &f.dave, "/v1/channels/update", rename("x")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&f.db, &f.carol, "/v1/channels/update", rename("x")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&f.db, &f.bob, "/v1/channels/update", rename("plans")).await.0, StatusCode::OK);
    // A plain member cannot delete it; the admin can, history and all.
    assert_eq!(send(&f, &f.bob, SECRET, "m-1").await, StatusCode::OK);
    assert_eq!(post(&f.db, &f.bob, "/v1/channels/delete", json!({ "channel_id": SECRET })).await.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&f.db, &f.dave, "/v1/channels/delete", json!({ "channel_id": SECRET })).await.0, StatusCode::OK);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = ?1", libsql::params![SECRET]).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_member WHERE channel_id = ?1", libsql::params![SECRET]).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM message_envelope WHERE conversation_id = ?1", libsql::params![SECRET]).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_member_leaving_deletes_the_channel() {
    let f = fixture().await;
    assert_eq!(send(&f, &f.bob, SECRET, "m-1").await, StatusCode::OK);
    // Leaving needs membership.
    let (status, _) = post(&f.db, &f.carol, "/v1/channels/secret/leave", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post(&f.db, &f.alice, "/v1/channels/secret/leave", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(catch_up(&f, &f.alice, SECRET).await["authorized"], false, "a leaver reads nothing more");
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = ?1", libsql::params![SECRET]).await, 1);
    assert_eq!(
        count(&f.db, "SELECT version FROM conversation_membership_version WHERE conversation_id = ?1", libsql::params![SECRET]).await,
        1,
        "senders re-check the tree before they next seal (#1874)"
    );
    let (status, _) = post(&f.db, &f.bob, "/v1/channels/secret/leave", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = ?1", libsql::params![SECRET]).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM message_envelope WHERE conversation_id = ?1", libsql::params![SECRET]).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM conversation_watermark WHERE conversation_id = ?1", libsql::params![SECRET]).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn removal_from_the_group_removes_from_every_secret_channel() {
    let f = fixture().await;
    let (status, _) = create_channel(&f, &f.bob, "sec-bob", Some("secret"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) =
        post(&f.db, &f.alice, "/v1/members/remove", json!({ "group_id": GROUP, "user_id": "bob" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_member WHERE user_id = 'bob'", ()).await, 0);
    // `sec` keeps alice; `sec-bob` had only bob, so it is gone.
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = ?1", libsql::params![SECRET]).await, 1);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = 'sec-bob'", ()).await, 0);
    let cu = catch_up(&f, &f.alice, SECRET).await;
    assert_eq!(cu["roster"], json!(["alice"]), "the next reconcile removes bob's leaves");
    assert!(
        count(&f.db, "SELECT version FROM conversation_membership_version WHERE conversation_id = ?1", libsql::params![SECRET]).await >= 1
    );
    // Leaving the group does the same.
    let (status, _) =
        post(&f.db, &f.alice, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["carol"] })).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&f.db, &f.carol, "/v1/groups/leave", json!({ "group_id": GROUP })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_member WHERE user_id = 'carol'", ()).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_account_leaves_and_reaps_secret_channels() {
    let f = fixture().await;
    let (status, _) = create_channel(&f, &f.bob, "sec-bob", Some("secret"), &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&f.db, &f.bob, "/v1/account/delete", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_member WHERE user_id = 'bob'", ()).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = 'sec-bob'", ()).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = ?1", libsql::params![SECRET]).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_schema_holds_the_invariants() {
    let f = fixture().await;
    let conn = f.db.conn().await.unwrap();
    // Visibility is fixed at creation, both ways.
    assert!(conn.execute("UPDATE channels SET visibility = 'public' WHERE id = ?1", libsql::params![SECRET]).await.is_err());
    assert!(conn.execute("UPDATE channels SET visibility = 'secret' WHERE id = ?1", libsql::params![PUBLIC]).await.is_err());
    // A member row only for a group member, only in a secret channel.
    assert!(conn
        .execute("INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES (?1, 'nobody', 'alice')", libsql::params![SECRET])
        .await
        .is_err());
    assert!(conn
        .execute("INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES (?1, 'carol', 'alice')", libsql::params![PUBLIC])
        .await
        .is_err());
    // A group_member row deleted by any path takes the secret memberships with it.
    conn.execute("DELETE FROM group_member WHERE group_id = ?1 AND user_id = 'bob'", libsql::params![GROUP]).await.unwrap();
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_member WHERE user_id = 'bob'", ()).await, 0);
    // An unknown visibility is refused at the door.
    let (status, _) = create_channel(&f, &f.alice, "weird", Some("hidden"), &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, false)
}

// ── #2581: secret channels that follow a role ─────────────────────────────────────────────────

const MODS: &str = "role-mods";

async fn make_role(f: &Fixture, id: &str, name: &str, members: &[&str]) {
    let (status, body) = post(
        &f.db,
        &f.alice,
        "/v1/roles/create",
        json!({ "id": id, "group_id": GROUP, "name": name, "mentionable": true, "member_ids": members }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn role_members(f: &Fixture, role: &str, add: &[&str], remove: &[&str]) {
    let (status, body) = post(
        &f.db,
        &f.alice,
        "/v1/roles/members",
        json!({ "group_id": GROUP, "role_id": role, "add": add, "remove": remove }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn set_roles(f: &Fixture, who: &Account, channel: &str, roles: &[&str]) -> StatusCode {
    post(&f.db, who, "/v1/channels/secret/roles", json!({ "channel_id": channel, "role_ids": roles })).await.0
}

/// `(user_id, direct)` of a channel's roster, by user id.
async fn roster(f: &Fixture, channel: &str) -> Vec<(String, bool)> {
    let conn = f.db.conn().await.unwrap();
    let mut rows = conn
        .query(
            "SELECT user_id, direct FROM secret_channel_member WHERE channel_id = ?1 ORDER BY user_id",
            libsql::params![channel],
        )
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        out.push((row.get::<String>(0).unwrap(), row.get::<i64>(1).unwrap() != 0));
    }
    out
}

fn r(entries: &[(&str, bool)]) -> Vec<(String, bool)> {
    entries.iter().map(|(u, d)| (u.to_string(), *d)).collect()
}

async fn version(f: &Fixture, channel: &str) -> i64 {
    count(
        &f.db,
        "SELECT COALESCE((SELECT version FROM conversation_membership_version WHERE conversation_id = ?1), 0)",
        libsql::params![channel],
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_brings_its_people_in_and_takes_them_out() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["carol"]).await;
    let v0 = version(&f, SECRET).await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS]).await, StatusCode::OK);
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true), ("carol", false)]));
    assert_eq!(catch_up(&f, &f.carol, SECRET).await["authorized"], true, "carol reads it now");
    assert!(version(&f, SECRET).await > v0, "senders re-check the tree before they next seal");
    assert_eq!(
        count(
            &f.db,
            "SELECT COUNT(*) FROM conversation_watermark WHERE conversation_id = ?1 AND user_id = 'carol' \
             AND last_fetched_at LIKE '____-__-__T__:__:__._________+00:00'",
            libsql::params![SECRET],
        )
        .await,
        1,
        "her device's cursor is seeded at the head, in the seed's own format: history from the join"
    );
    assert!(channel_ids(&group_read(&f, &f.carol, GROUP).await).contains(&SECRET.to_string()));

    // Given the role later: in. Losing it: out.
    let v1 = version(&f, SECRET).await;
    role_members(&f, MODS, &["dave"], &[]).await;
    assert!(roster(&f, SECRET).await.contains(&("dave".to_string(), false)));
    role_members(&f, MODS, &[], &["carol"]).await;
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "carol"));
    assert_eq!(catch_up(&f, &f.carol, SECRET).await["authorized"], false, "out with the role");
    assert!(!channel_ids(&group_read(&f, &f.carol, GROUP).await).contains(&SECRET.to_string()));
    assert!(version(&f, SECRET).await >= v1 + 2, "both moves bump the version");
    let cu = catch_up(&f, &f.alice, SECRET).await;
    assert_eq!(cu["roster"], json!(["alice", "bob", "dave"]), "the next reconcile removes carol's leaves");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_direct_member_stays_when_the_role_goes() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["bob", "carol"]).await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS]).await, StatusCode::OK);
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true), ("carol", false)]));
    // Bob was added directly: taking him out of the role keeps him.
    role_members(&f, MODS, &[], &["bob"]).await;
    assert!(roster(&f, SECRET).await.contains(&("bob".to_string(), true)));
    // Carol, in through the role, is added directly too: now she stays when the role goes.
    let (status, _) =
        post(&f.db, &f.bob, "/v1/channels/secret/add", json!({ "channel_id": SECRET, "user_ids": ["carol"] })).await;
    assert_eq!(status, StatusCode::OK);
    assert!(roster(&f, SECRET).await.contains(&("carol".to_string(), true)));
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[]).await, StatusCode::OK);
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true), ("carol", true)]));
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_with_two_of_its_roles_stays_until_both_go() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["carol"]).await;
    make_role(&f, "role-raid", "raid", &["carol"]).await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS, "role-raid"]).await, StatusCode::OK);
    role_members(&f, MODS, &[], &["carol"]).await;
    assert!(roster(&f, SECRET).await.contains(&("carol".to_string(), false)), "raid still keeps her");
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS]).await, StatusCode::OK);
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "carol"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_role_follows_the_groups_admins() {
    let f = fixture().await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &["admin"]).await, StatusCode::OK);
    // dave is an admin who was not in it.
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true), ("dave", false)]));
    let promote = |who: &str, role: &str| json!({ "group_id": GROUP, "user_id": who, "role": role });
    assert_eq!(post(&f.db, &f.alice, "/v1/members/role", promote("carol", "admin")).await.0, StatusCode::OK);
    assert!(roster(&f, SECRET).await.contains(&("carol".to_string(), false)));
    assert_eq!(post(&f.db, &f.alice, "/v1/members/role", promote("carol", "member")).await.0, StatusCode::OK);
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "carol"));
    // A direct member who is demoted stays.
    assert_eq!(post(&f.db, &f.dave, "/v1/members/role", promote("alice", "member")).await.0, StatusCode::OK);
    assert!(roster(&f, SECRET).await.contains(&("alice".to_string(), true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_admin_in_the_channel_gives_it_to_roles() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["dave"]).await;
    // dave is an admin outside the channel: giving it to a role he holds would let him in.
    assert_eq!(set_roles(&f, &f.dave, SECRET, &[MODS]).await, StatusCode::FORBIDDEN);
    // bob is in it but no admin.
    assert_eq!(set_roles(&f, &f.bob, SECRET, &[MODS]).await, StatusCode::FORBIDDEN);
    // A role that is not the group's, a public channel, a repeat.
    assert_eq!(set_roles(&f, &f.alice, SECRET, &["no-such-role"]).await, StatusCode::FORBIDDEN);
    assert_eq!(set_roles(&f, &f.alice, PUBLIC, &[MODS]).await, StatusCode::FORBIDDEN);
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS, MODS]).await, StatusCode::BAD_REQUEST);
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "dave"));
    // Creating one with roles is an admin's, too.
    let create = |id: &str, roles: &[&str]| {
        json!({ "id": id, "group_id": GROUP, "name": id, "channel_type": "text", "visibility": "secret", "role_ids": roles })
    };
    assert_eq!(post(&f.db, &f.bob, "/v1/channels/create", create("sec-b", &[MODS])).await.0, StatusCode::FORBIDDEN);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = 'sec-b'", ()).await, 0);
    let public = json!({ "id": "pub-r", "group_id": GROUP, "name": "pub-r", "channel_type": "text", "role_ids": [MODS] });
    assert_eq!(post(&f.db, &f.alice, "/v1/channels/create", public).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&f.db, &f.alice, "/v1/channels/create", create("sec-a", &[MODS])).await.0, StatusCode::OK);
    assert_eq!(roster(&f, "sec-a").await, r(&[("alice", true), ("dave", false)]), "its role's people start in it");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_holder_cannot_leave_but_a_role_change_lets_them() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["bob", "carol"]).await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS]).await, StatusCode::OK);
    let (status, body) = post(&f.db, &f.carol, "/v1/channels/secret/leave", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], pollis_api::groups::SECRET_CHANNEL_THROUGH_ROLE);
    // Direct AND through the role: still the role's to decide.
    let (status, _) = post(&f.db, &f.bob, "/v1/channels/secret/leave", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(roster(&f, SECRET).await.contains(&("bob".to_string(), true)));
    // The chokepoint itself refuses, whatever the handler does.
    let conn = f.db.conn().await.unwrap();
    let body = pollis_api::groups::LeaveSecretChannelBody { channel_id: SECRET.into(), user_id: Some("carol".into()) };
    let (outcome, _) = pollis_delivery::secret_channels::apply_leave(&conn, None, &body).await.unwrap();
    assert!(matches!(outcome, pollis_delivery::writes::WriteOutcome::Forbidden));
    assert!(roster(&f, SECRET).await.contains(&("carol".to_string(), false)));
    // Out of the role, bob (direct) may leave.
    role_members(&f, MODS, &[], &["bob"]).await;
    let (status, _) = post(&f.db, &f.bob, "/v1/channels/secret/leave", json!({ "channel_id": SECRET })).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_member_list_says_who_is_there_through_a_role() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["bob", "carol"]).await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS, "admin"]).await, StatusCode::OK);
    let (_, members) = post(&f.db, &f.carol, "/v1/read/secret-channel-members", json!({ "channel_id": SECRET })).await;
    let mut linked: Vec<String> = serde_json::from_value(members["role_ids"].clone()).unwrap();
    linked.sort();
    assert_eq!(linked, ["admin", MODS]);
    let by_id = |id: &str| members["members"].as_array().unwrap().iter().find(|m| m["user_id"] == id).unwrap().clone();
    assert_eq!(by_id("alice")["direct"], true);
    assert_eq!(by_id("alice")["role_ids"], json!(["admin"]));
    assert_eq!(by_id("bob")["direct"], true);
    assert_eq!(by_id("bob")["role_ids"], json!([MODS]));
    assert_eq!(by_id("carol")["direct"], false);
    assert_eq!(by_id("carol")["role_ids"], json!([MODS]));
    assert_eq!(by_id("dave")["direct"], false);
    assert_eq!(by_id("dave")["role_ids"], json!(["admin"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_role_takes_its_people_out_and_an_emptied_channel_goes() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["carol"]).await;
    // A channel alice makes for mods, then leaves (she holds none of its roles): carol alone.
    let body = json!({ "id": "sec-m", "group_id": GROUP, "name": "sec-m", "channel_type": "text", "visibility": "secret", "role_ids": [MODS] });
    assert_eq!(post(&f.db, &f.alice, "/v1/channels/create", body).await.0, StatusCode::OK);
    assert_eq!(post(&f.db, &f.alice, "/v1/channels/secret/leave", json!({ "channel_id": "sec-m" })).await.0, StatusCode::OK);
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS]).await, StatusCode::OK);
    assert_eq!(send(&f, &f.carol, "sec-m", "m-1").await, StatusCode::OK);
    let (status, _) = post(&f.db, &f.alice, "/v1/roles/delete", json!({ "group_id": GROUP, "role_id": MODS })).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "carol"));
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_role", ()).await, 0);
    // The last member out deletes it, history and all, as a leave would.
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = 'sec-m'", ()).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM message_envelope WHERE conversation_id = 'sec-m'", ()).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM channels WHERE id = ?1", libsql::params![SECRET]).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_the_group_or_the_account_as_a_role_holder() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &["carol", "dave"]).await;
    assert_eq!(set_roles(&f, &f.alice, SECRET, &[MODS]).await, StatusCode::OK);
    assert_eq!(post(&f.db, &f.carol, "/v1/groups/leave", json!({ "group_id": GROUP })).await.0, StatusCode::OK);
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "carol"));
    assert_eq!(post(&f.db, &f.dave, "/v1/account/delete", json!({})).await.0, StatusCode::OK);
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "dave"));
    // The admin who gave it the role deletes their account: the audit field collapses.
    assert_eq!(post(&f.db, &f.alice, "/v1/account/delete", json!({})).await.0, StatusCode::OK);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_role WHERE added_by = 'alice'", ()).await, 0);
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_member WHERE added_by = 'alice'", ()).await, 0);
    // Back into the group later: the role is gone with the leave, so nothing brings carol back.
    exec(&f.db, "INSERT INTO group_member (group_id, user_id, role) VALUES (?1, 'carol', 'member')", libsql::params![GROUP]).await;
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "carol"));
}

/// Each invariant, tried against the database itself with the DS out of the way.
#[tokio::test(flavor = "multi_thread")]
async fn the_schema_keeps_the_roster_in_step_with_the_roles() {
    let f = fixture().await;
    make_role(&f, MODS, "mods", &[]).await;
    let conn = f.db.conn().await.unwrap();
    let ins_role = |channel: &'static str, role: &'static str| {
        format!("INSERT INTO secret_channel_role (channel_id, role_id, added_by) VALUES ('{channel}', '{role}', 'alice')")
    };
    // Only a secret channel, only Admin or the group's own role.
    assert!(conn.execute(&ins_role(PUBLIC, "admin"), ()).await.is_err());
    assert!(conn.execute(&ins_role(SECRET, "no-such-role"), ()).await.is_err());
    exec(&f.db, "INSERT INTO conversation (id, kind) VALUES ('other', 'group')", ()).await;
    exec(&f.db, "INSERT INTO groups (id, name, owner_id) VALUES ('other', 'Other', 'alice')", ()).await;
    exec(&f.db, "INSERT INTO group_tag (id, group_id, name, created_by) VALUES ('other-role', 'other', 'x', 'alice')", ()).await;
    assert!(conn.execute(&ins_role(SECRET, "other-role"), ()).await.is_err(), "another group's role");
    conn.execute(&ins_role(SECRET, MODS), ()).await.unwrap();
    // Never re-pointed.
    assert!(conn.execute("UPDATE secret_channel_role SET role_id = 'admin'", ()).await.is_err());
    // A through-a-role row only for a holder; a direct row never turns into one.
    assert!(conn
        .execute("INSERT INTO secret_channel_member (channel_id, user_id, added_by, direct) VALUES (?1, 'carol', 'x', 0)", libsql::params![SECRET])
        .await
        .is_err());
    assert!(conn
        .execute("UPDATE secret_channel_member SET direct = 0 WHERE channel_id = ?1 AND user_id = 'bob'", libsql::params![SECRET])
        .await
        .is_err());
    // Any write to the role's people moves the roster: in on a raw insert, out on a raw delete.
    conn.execute("INSERT INTO group_tag_member (tag_id, user_id, added_by) VALUES (?1, 'carol', 'alice')", libsql::params![MODS])
        .await
        .unwrap();
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true), ("carol", false)]));
    conn.execute("DELETE FROM group_tag_member WHERE tag_id = ?1 AND user_id = 'carol'", libsql::params![MODS]).await.unwrap();
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true)]));
    // Nor may a role's people be kept out by an upsert that would overwrite a direct row.
    conn.execute("INSERT INTO group_tag_member (tag_id, user_id, added_by) VALUES (?1, 'bob', 'alice')", libsql::params![MODS])
        .await
        .unwrap();
    conn.execute("DELETE FROM group_tag_member WHERE tag_id = ?1 AND user_id = 'bob'", libsql::params![MODS]).await.unwrap();
    assert_eq!(roster(&f, SECRET).await, r(&[("alice", true), ("bob", true)]), "a direct member is never taken out by a role");
    // Admin, on a raw role change and on joining as an admin.
    conn.execute(&ins_role(SECRET, "admin"), ()).await.unwrap();
    assert!(roster(&f, SECRET).await.contains(&("dave".to_string(), false)));
    conn.execute("UPDATE group_member SET role = 'member' WHERE user_id = 'dave'", ()).await.unwrap();
    assert!(!roster(&f, SECRET).await.iter().any(|(u, _)| u == "dave"));
    seed_account(&f.db, "erin").await;
    conn.execute("INSERT INTO group_member (group_id, user_id, role) VALUES (?1, 'erin', 'admin')", libsql::params![GROUP])
        .await
        .unwrap();
    assert!(roster(&f, SECRET).await.contains(&("erin".to_string(), false)));
    // A deleted role, or channel, takes its rows with it.
    conn.execute("DELETE FROM group_tag WHERE id = ?1", libsql::params![MODS]).await.unwrap();
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_role WHERE role_id = ?1", libsql::params![MODS]).await, 0);
    conn.execute("DELETE FROM channels WHERE id = ?1", libsql::params![SECRET]).await.unwrap();
    assert_eq!(count(&f.db, "SELECT COUNT(*) FROM secret_channel_role", ()).await, 0);
}
