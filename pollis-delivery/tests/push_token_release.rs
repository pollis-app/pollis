//! #2259: sign-out releases the caller's own push token, a revoked or logged-out device's
//! tokens go with it, and a send never wakes a token bound to a revoked device.

use pollis_api::account::{LogoutDeviceBody, RevokeDeviceBody};
use pollis_api::devices::{PushTokenBody, ReleasePushTokenBody};
use pollis_delivery::account::{apply_logout_device, apply_revoke_device};
use pollis_delivery::devices::{apply_register_push_token, apply_release_push_token};
use pollis_delivery::push::push_targets;
use pollis_delivery::writes::WriteOutcome;

mod common;

const ALICE: &str = "alice-1";
const MALLORY: &str = "mallory-1";
const TOKEN: &str = "ExponentPushToken[release-2259]";
const OTHER: &str = "ExponentPushToken[other-2259]";

async fn fresh() -> common::TempDb {
    let db = common::TempDb::open("db.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");
    conn.execute_batch(
        "INSERT INTO users (id, email, username) VALUES ('alice-1','a@x','alice');\
         INSERT INTO users (id, email, username) VALUES ('mallory-1','m@x','mallory');",
    )
    .await
    .expect("seed");
    db
}

async fn add_device(conn: &libsql::Connection, user: &str, device: &str) {
    conn.execute(
        "INSERT INTO user_device (user_id, device_id, mls_signature_pub) VALUES (?1, ?2, x'01')",
        libsql::params![user.to_string(), device.to_string()],
    )
    .await
    .unwrap();
}

async fn register(conn: &libsql::Connection, user: &str, device: Option<&str>, token: &str) {
    let body = PushTokenBody {
        token: token.to_string(),
        platform: "ios".to_string(),
        updated_at: "2026-01-01T00:00:00.000000000+00:00".to_string(),
        user_id: None,
        caps: Vec::new(),
        install_secret: None,
    };
    let out = apply_register_push_token(conn, Some(user), device, &body).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok), "register {token} for {user}");
}

fn release(token: &str) -> ReleasePushTokenBody {
    ReleasePushTokenBody { token: token.to_string(), user_id: None }
}

async fn owner_of(conn: &libsql::Connection, token: &str) -> Option<String> {
    let mut rows = conn
        .query(
            "SELECT user_id FROM push_token WHERE token = ?1",
            libsql::params![token.to_string()],
        )
        .await
        .unwrap();
    rows.next().await.unwrap().map(|row| row.get(0).unwrap())
}

async fn targets(conn: &libsql::Connection, user: &str) -> Vec<String> {
    let mut tokens: Vec<String> = push_targets(conn, &[user.to_string()])
        .await
        .unwrap()
        .into_iter()
        .map(|(token, _)| token)
        .collect();
    tokens.sort();
    tokens
}

#[tokio::test]
async fn the_holder_releases_its_own_token() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    register(&conn, ALICE, Some("alice-phone"), TOKEN).await;

    let out = apply_release_push_token(&conn, Some(ALICE), &release(TOKEN)).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(owner_of(&conn, TOKEN).await, None);
    assert!(targets(&conn, ALICE).await.is_empty(), "no push target remains for the account");

    // Idempotent: releasing again is not an error.
    let again = apply_release_push_token(&conn, Some(ALICE), &release(TOKEN)).await.unwrap();
    assert!(matches!(again, WriteOutcome::Ok));
}

#[tokio::test]
async fn another_account_cannot_release_a_token_it_does_not_hold() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    register(&conn, ALICE, Some("alice-phone"), TOKEN).await;

    // Same answer as a real release, so it learns nothing, and the row stays.
    let out = apply_release_push_token(&conn, Some(MALLORY), &release(TOKEN)).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(ALICE));

    // Naming the holder in the body while signed in as someone else is refused.
    let named = ReleasePushTokenBody { token: TOKEN.to_string(), user_id: Some(ALICE.to_string()) };
    let out = apply_release_push_token(&conn, Some(MALLORY), &named).await.unwrap();
    assert!(matches!(out, WriteOutcome::Forbidden));
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(ALICE));
}

#[tokio::test]
async fn a_release_leaves_the_accounts_other_tokens() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    register(&conn, ALICE, Some("alice-phone"), TOKEN).await;
    register(&conn, ALICE, Some("alice-tablet"), OTHER).await;

    apply_release_push_token(&conn, Some(ALICE), &release(TOKEN)).await.unwrap();
    assert_eq!(targets(&conn, ALICE).await, vec![OTHER.to_string()]);
}

#[tokio::test]
async fn revoking_a_device_deletes_its_push_tokens() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    add_device(&conn, ALICE, "alice-phone").await;
    add_device(&conn, ALICE, "alice-tablet").await;
    register(&conn, ALICE, Some("alice-phone"), TOKEN).await;
    register(&conn, ALICE, Some("alice-tablet"), OTHER).await;

    let body = RevokeDeviceBody { device_id: "alice-phone".to_string(), user_id: None };
    let out = apply_revoke_device(&conn, Some(ALICE), &body).await.unwrap();
    assert!(matches!(out, WriteOutcome::Ok));
    assert_eq!(owner_of(&conn, TOKEN).await, None, "the revoked device's token is gone");
    assert_eq!(owner_of(&conn, OTHER).await.as_deref(), Some(ALICE), "the other device keeps its");
}

#[tokio::test]
async fn logging_a_device_out_deletes_its_push_tokens() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    add_device(&conn, ALICE, "alice-phone").await;
    register(&conn, ALICE, Some("alice-phone"), TOKEN).await;

    let body = LogoutDeviceBody { device_id: "alice-phone".to_string(), user_id: None };
    apply_logout_device(&conn, Some(ALICE), &body).await.unwrap();
    assert_eq!(owner_of(&conn, TOKEN).await, None);
}

#[tokio::test]
async fn revoking_another_accounts_device_id_touches_no_token() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    add_device(&conn, ALICE, "shared-id").await;
    register(&conn, ALICE, Some("shared-id"), TOKEN).await;

    let body = RevokeDeviceBody { device_id: "shared-id".to_string(), user_id: None };
    apply_revoke_device(&conn, Some(MALLORY), &body).await.unwrap();
    assert_eq!(owner_of(&conn, TOKEN).await.as_deref(), Some(ALICE));
}

#[tokio::test]
async fn a_send_skips_a_token_bound_to_a_revoked_device() {
    let db = fresh().await;
    let conn = db.conn().await.unwrap();
    add_device(&conn, ALICE, "alice-phone").await;
    register(&conn, ALICE, Some("alice-phone"), TOKEN).await;
    // A legacy row with no device binding (pre-#1090) still counts.
    register(&conn, ALICE, None, OTHER).await;
    assert_eq!(targets(&conn, ALICE).await, vec![OTHER.to_string(), TOKEN.to_string()]);

    // Revoked some other way than `/v1/devices/revoke`, so the row is still there.
    conn.execute(
        "UPDATE user_device SET revoked_at = datetime('now') WHERE device_id = 'alice-phone'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(targets(&conn, ALICE).await, vec![OTHER.to_string()]);
}
