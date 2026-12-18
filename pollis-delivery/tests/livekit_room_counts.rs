//! `POST /v1/livekit/room-counts`: one signed call counts many voice rooms; rooms the
//! signer may not read, empty rooms and `view` receivers all count 0.

use pollis_delivery::pseudonym_key::PseudonymKey;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use http_body_util::BodyExt as _;
use ml_dsa::{Keypair, MlDsa44, Signer, SigningKey, VerifyingKey};
use pollis_delivery::auth::canonical_message;
use pollis_delivery::broker::BrokerConfig;
use pollis_delivery::db::Db;
use pollis_delivery::participant_id::{participant_pseudonym, ParticipantKind};
use pollis_delivery::room_id::room_pseudonym;
use pollis_delivery::{build_router_with_state, AppState};
use rand_core::{OsRng, RngCore as _};
use tower::ServiceExt as _;

mod common;

const PATH: &str = "/v1/livekit/room-counts";
const API_SECRET: &str = "secret-secret-secret-secret";

fn gen_signing_key() -> SigningKey<MlDsa44> {
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    SigningKey::<MlDsa44>::from_seed(&seed.into())
}

fn pq_pub(vk: &VerifyingKey<MlDsa44>) -> Vec<u8> {
    vk.encode().to_vec()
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

struct Actor {
    user_id: String,
    device_id: String,
    key: SigningKey<MlDsa44>,
}

async fn seed_user(db: &Db, user_id: &str) {
    db.conn()
        .await
        .unwrap()
        .execute(
            "INSERT OR IGNORE INTO users (id, email, username) VALUES (?1, ?1 || '@x', ?1 || '-name')",
            libsql::params![user_id],
        )
        .await
        .unwrap();
}

async fn seed_actor(db: &Db, user_id: &str) -> Actor {
    let key = gen_signing_key();
    seed_user(db, user_id).await;
    let device_id = format!("dev-{user_id}");
    db.conn()
        .await
        .unwrap()
        .execute(
            "INSERT INTO user_device (device_id, user_id, mls_signature_pub_pq) VALUES (?1, ?2, ?3)",
            libsql::params![device_id.clone(), user_id, pq_pub(&key.verifying_key())],
        )
        .await
        .unwrap();
    Actor {
        user_id: user_id.to_string(),
        device_id,
        key,
    }
}

async fn seed_group(db: &Db, group: &str, members: &[&str]) {
    let conn = db.conn().await.unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO conversation (id, kind) VALUES (?1, 'group')",
        libsql::params![group],
    )
    .await
    .unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO groups (id, name, owner_id) VALUES (?1, ?1 || ' name', ?2)",
        libsql::params![group, members[0]],
    )
    .await
    .unwrap();
    for m in members {
        seed_user(db, m).await;
        conn.execute(
            "INSERT OR IGNORE INTO group_member (group_id, user_id) VALUES (?1, ?2)",
            libsql::params![group, *m],
        )
        .await
        .unwrap();
    }
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn signed_counts(actor: &Actor, rooms: &[&str]) -> Request<Body> {
    let body = serde_json::to_vec(&serde_json::json!({ "rooms": rooms })).unwrap();
    let ts = now_ts();
    let msg = canonical_message("POST", PATH, ts, &body);
    let sig = b64(&actor.key.sign(&msg).encode());
    Request::builder()
        .method("POST")
        .uri(PATH)
        .header("content-type", "application/json")
        .header("X-Pollis-User", actor.user_id.as_str())
        .header("X-Pollis-Device", actor.device_id.as_str())
        .header("X-Pollis-Timestamp", ts.to_string())
        .header("X-Pollis-Signature", sig)
        .body(Body::from(body))
        .unwrap()
}

/// A stand-in LiveKit whose `ListParticipants` answers from a fixed table keyed by the
/// pseudonymous room name: `(wire_room -> identities)`; unknown rooms are 404.
async fn fake_livekit(table: Vec<(String, Vec<String>)>) -> String {
    let table = Arc::new(table);
    let app = Router::new().route(
        "/twirp/livekit.RoomService/ListParticipants",
        post(move |Json(body): Json<serde_json::Value>| {
            let table = Arc::clone(&table);
            async move {
                let room = body["room"].as_str().unwrap_or_default().to_string();
                match table.iter().find(|(r, _)| *r == room) {
                    Some((_, ids)) => {
                        let participants: Vec<serde_json::Value> = ids
                            .iter()
                            .map(|i| serde_json::json!({ "identity": i }))
                            .collect();
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({ "participants": participants })),
                        )
                    }
                    None => (
                        StatusCode::NOT_FOUND,
                        Json(serde_json::json!({ "msg": "room not found" })),
                    ),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("ws://{addr}")
}

fn livekit_broker(url: &str) -> BrokerConfig {
    BrokerConfig {
        livekit_api_key: Some("APIkey".into()),
        livekit_api_secret: Some(API_SECRET.into()),
        livekit_url: Some(url.to_string()),
        ..BrokerConfig::default()
    }
}

async fn counts_of(router: Router, req: Request<Body>) -> (StatusCode, serde_json::Value) {
    let resp = router.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn one_call_counts_every_room_and_hides_what_the_signer_may_not_read() {
    let db = fresh_db().await;
    let alice = seed_actor(&db, "alice").await;
    seed_group(&db, "g-1", &["alice", "bob", "carol"]).await;
    seed_group(&db, "g-2", &["alice", "bob"]).await;
    seed_group(&db, "g-3", &["bob", "carol"]).await;

    let voice = |room: &str, user: &str| {
        participant_pseudonym(
            &PseudonymKey::legacy(API_SECRET),
            room,
            user,
            &format!("dev-{user}"),
            ParticipantKind::Voice,
        )
    };
    let view = |room: &str, user: &str| {
        participant_pseudonym(
            &PseudonymKey::legacy(API_SECRET),
            room,
            user,
            &format!("dev-{user}"),
            ParticipantKind::View,
        )
    };
    let table = vec![
        // g-1: two voice participants, one screenshare receiver, one forgery.
        (
            room_pseudonym(&PseudonymKey::legacy(API_SECRET), "g-1"),
            vec![
                voice("g-1", "bob"),
                voice("g-1", "carol"),
                view("g-1", "alice"),
                "not-ours".into(),
            ],
        ),
        // g-2: nobody (LiveKit has no such room → 404).
        // g-3: busy, but alice is not a member.
        (
            room_pseudonym(&PseudonymKey::legacy(API_SECRET), "g-3"),
            vec![voice("g-3", "bob"), voice("g-3", "carol")],
        ),
    ];
    let url = fake_livekit(table).await;
    let state = AppState::new(db.arc(), true).with_broker_config(livekit_broker(&url));
    let router = build_router_with_state(state);

    let (status, body) =
        counts_of(router, signed_counts(&alice, &["g-1", "g-2", "g-3", "g-1"])).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["counts"],
        serde_json::json!([
            { "room": "g-1", "count": 2 },
            { "room": "g-2", "count": 0 },
            { "room": "g-3", "count": 0 },
        ]),
        "voice-only count for a member's room, 0 for an empty room, 0 for a room the signer is not in, duplicates collapsed"
    );
    drop(db);
}

/// #2311 overlap: after `POLLIS_PSEUDONYM_KEY` is set, a member who has not reconnected
/// still sits in the legacy-named room. The badge counts both names of the room, each
/// resolved under its own key; once the overlap ends only the new name counts.
#[tokio::test]
async fn counts_span_both_room_names_during_a_key_overlap() {
    const NEW_KEY: &str = "a-ds-only-pseudonym-key-of-32-bytes!";
    let db = fresh_db().await;
    let alice = seed_actor(&db, "alice").await;
    seed_group(&db, "g-1", &["alice", "bob", "carol"]).await;

    let legacy = PseudonymKey::legacy(API_SECRET);
    let new = PseudonymKey::derive(NEW_KEY);
    let voice = |key: &PseudonymKey, user: &str| {
        participant_pseudonym(key, "g-1", user, &format!("dev-{user}"), ParticipantKind::Voice)
    };
    let table = vec![
        // bob reconnected after the switch: new name, new identity.
        (room_pseudonym(&new, "g-1"), vec![voice(&new, "bob")]),
        // carol did not: legacy name, legacy identity. A new-key identity planted in
        // the legacy room must not count (it does not resolve under that room's key).
        (
            room_pseudonym(&legacy, "g-1"),
            vec![voice(&legacy, "carol"), voice(&new, "dave")],
        ),
    ];
    let url = fake_livekit(table).await;

    for (until, expected) in [(None, 2), (Some(1), 1)] {
        let broker = BrokerConfig {
            pseudonym_key: Some(NEW_KEY.into()),
            pseudonym_overlap_until: until,
            ..livekit_broker(&url)
        };
        let state = AppState::new(db.arc(), true).with_broker_config(broker);
        let router = build_router_with_state(state);
        let (status, body) = counts_of(router, signed_counts(&alice, &["g-1"])).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["counts"],
            serde_json::json!([{ "room": "g-1", "count": expected }]),
            "overlap until {until:?}"
        );
    }
    drop(db);
}

#[tokio::test]
async fn an_oversized_batch_is_refused() {
    let db = fresh_db().await;
    let alice = seed_actor(&db, "alice").await;
    let url = fake_livekit(Vec::new()).await;
    let state = AppState::new(db.arc(), true).with_broker_config(livekit_broker(&url));
    let router = build_router_with_state(state);
    let rooms: Vec<String> = (0..65).map(|i| format!("g-{i}")).collect();
    let refs: Vec<&str> = rooms.iter().map(String::as_str).collect();
    let (status, _) = counts_of(router, signed_counts(&alice, &refs)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    drop(db);
}

/// A stand-in LiveKit that also answers `ListRooms` (filtered by `names`, as LiveKit
/// does) and counts the `ListParticipants` calls it is asked.
async fn fake_livekit_with_rooms(
    table: Vec<(String, Vec<String>)>,
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let table = Arc::new(table);
    let listed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rooms_table = Arc::clone(&table);
    let parts_table = Arc::clone(&table);
    let parts_listed = Arc::clone(&listed);
    let app = Router::new()
        .route(
            "/twirp/livekit.RoomService/ListRooms",
            post(move |Json(body): Json<serde_json::Value>| {
                let table = Arc::clone(&rooms_table);
                async move {
                    let names: Vec<String> = body["names"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    let rooms: Vec<serde_json::Value> = table
                        .iter()
                        .filter(|(r, _)| names.contains(r))
                        .map(|(r, ids)| serde_json::json!({ "name": r, "num_participants": ids.len() }))
                        .collect();
                    Json(serde_json::json!({ "rooms": rooms }))
                }
            }),
        )
        .route(
            "/twirp/livekit.RoomService/ListParticipants",
            post(move |Json(body): Json<serde_json::Value>| {
                let table = Arc::clone(&parts_table);
                let listed = Arc::clone(&parts_listed);
                async move {
                    listed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let room = body["room"].as_str().unwrap_or_default().to_string();
                    match table.iter().find(|(r, _)| *r == room) {
                        Some((_, ids)) => {
                            let participants: Vec<serde_json::Value> =
                                ids.iter().map(|i| serde_json::json!({ "identity": i })).collect();
                            (StatusCode::OK, Json(serde_json::json!({ "participants": participants })))
                        }
                        None => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "msg": "room not found" }))),
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("ws://{addr}"), listed)
}

/// #2557: every channel can host a call, so the sidebar asks about every channel. One
/// `ListRooms` finds the rooms that exist and only those are listed, so a group of quiet
/// channels costs one LiveKit call, not one per channel.
#[tokio::test]
async fn only_rooms_that_exist_are_listed() {
    let db = fresh_db().await;
    let alice = seed_actor(&db, "alice").await;
    let rooms: Vec<String> = (0..40).map(|i| format!("ch-{i}")).collect();
    for room in &rooms {
        seed_group(&db, room, &["alice", "bob"]).await;
    }
    let key = PseudonymKey::legacy(API_SECRET);
    let bob = participant_pseudonym(&key, "ch-7", "bob", "dev-bob", ParticipantKind::Voice);
    let (url, listed) = fake_livekit_with_rooms(vec![(room_pseudonym(&key, "ch-7"), vec![bob])]).await;
    let state = AppState::new(db.arc(), true).with_broker_config(livekit_broker(&url));
    let router = build_router_with_state(state);

    let refs: Vec<&str> = rooms.iter().map(String::as_str).collect();
    let (status, body) = counts_of(router, signed_counts(&alice, &refs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let counts = body["counts"].as_array().unwrap();
    assert_eq!(counts.len(), 40);
    for c in counts {
        let expected = if c["room"] == "ch-7" { 1 } else { 0 };
        assert_eq!(c["count"], expected, "{c}");
    }
    assert_eq!(listed.load(std::sync::atomic::Ordering::SeqCst), 1, "only the one live room was listed");
    drop(db);
}

/// #2557: who is in a channel's call, for the push fan-out: voice participants only,
/// each user once however many devices they joined with; a `view` receiver is not in it.
#[tokio::test]
async fn call_members_are_the_voice_participants() {
    let db = fresh_db().await;
    seed_group(&db, "ch-1", &["alice", "bob", "carol"]).await;
    let key = PseudonymKey::legacy(API_SECRET);
    let table = vec![(
        room_pseudonym(&key, "ch-1"),
        vec![
            participant_pseudonym(&key, "ch-1", "bob", "dev-bob", ParticipantKind::Voice),
            participant_pseudonym(&key, "ch-1", "bob", "dev-bob-2", ParticipantKind::Voice),
            participant_pseudonym(&key, "ch-1", "carol", "dev-carol", ParticipantKind::View),
            "not-ours".into(),
        ],
    )];
    let (url, _) = fake_livekit_with_rooms(table).await;
    let state = AppState::new(db.arc(), true).with_broker_config(livekit_broker(&url));

    assert_eq!(pollis_delivery::broker::call_members(&state, "ch-1").await, vec!["bob".to_string()]);
    assert!(pollis_delivery::broker::call_members(&state, "ch-2").await.is_empty(), "no call, nobody");
    let conn = db.conn().await.unwrap();
    assert_eq!(
        pollis_delivery::broker::call_members_for_push(&state, &conn, "ch-1").await,
        vec!["bob".to_string()]
    );
    drop(db);
}

fn signed_post(actor: &Actor, path: &str, json: serde_json::Value) -> Request<Body> {
    let body = serde_json::to_vec(&json).unwrap();
    let ts = now_ts();
    let msg = canonical_message("POST", path, ts, &body);
    let sig = b64(&actor.key.sign(&msg).encode());
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("X-Pollis-User", actor.user_id.as_str())
        .header("X-Pollis-Device", actor.device_id.as_str())
        .header("X-Pollis-Timestamp", ts.to_string())
        .header("X-Pollis-Signature", sig)
        .body(Body::from(body))
        .unwrap()
}

/// #2557: one channel kind. Any channel's call, a former voice channel's or an ordinary
/// one's, can be joined by the group's members, and only by them.
#[tokio::test]
async fn any_channels_call_is_open_to_its_group_members_only() {
    let db = fresh_db().await;
    let alice = seed_actor(&db, "alice").await;
    let mallory = seed_actor(&db, "mallory").await;
    seed_group(&db, "g-1", &["alice", "bob"]).await;
    let conn = db.conn().await.unwrap();
    for (id, kind) in [("ch-text", "text"), ("ch-voice", "voice")] {
        conn.execute(
            "INSERT INTO conversation (id, kind) VALUES (?1, 'channel')",
            libsql::params![id],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO channels (id, group_id, name, channel_type) VALUES (?1, 'g-1', ?1, ?2)",
            libsql::params![id, kind],
        )
        .await
        .unwrap();
    }
    let url = fake_livekit(Vec::new()).await;
    let state = AppState::new(db.arc(), true).with_broker_config(livekit_broker(&url));
    let router = build_router_with_state(state);

    for room in ["ch-text", "ch-voice"] {
        let ask = |actor: &Actor| {
            signed_post(actor, "/v1/livekit/token", serde_json::json!({ "room": room, "kind": "voice" }))
        };
        let (status, body) = counts_of(router.clone(), ask(&alice)).await;
        assert_eq!(status, StatusCode::OK, "a member joins {room}'s call: {body}");
        assert!(body["token"].as_str().is_some_and(|t| !t.is_empty()), "{body}");
        let (status, _) = counts_of(router.clone(), ask(&mallory)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an outsider is refused {room}'s call");
    }
    drop(db);
}
