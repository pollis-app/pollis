//! The account-seed handover is hybrid post-quantum (#2314): typed-code
//! enrollment wraps X25519 + ML-KEM-768, a DS that strips or swaps the
//! ML-KEM key is caught by the approver, and older apps on either side still
//! enroll (they get the X25519-only format).

use pollis_core::commands::auth::UserProfile;
use pollis_core::commands::seed_handover::test_surface as sh;
use rand::RngCore as _;
use serde_json::json;
use serial_test::serial;

use crate::harness::{enroll_second_device, wipe, writable_remote, TestClient, DEV_OTP, TEST_PIN};

/// A second device signed in by OTP and holding an open enrollment request.
async fn requesting_device(email: &str) -> (TestClient, String, String) {
    let mut device = TestClient::new().await;
    device
        .invoke_try("request_otp", json!({ "email": email }))
        .await
        .unwrap_or_else(|e| panic!("request_otp: {e}"));
    let profile: UserProfile = serde_json::from_value(
        device.invoke_json("verify_otp", json!({ "email": email, "code": DEV_OTP })).await,
    )
    .expect("UserProfile");
    assert!(profile.enrollment_required);
    device.profile = Some(profile.clone());
    let handle = device.invoke_json("start_device_enrollment", json!({ "userId": profile.id })).await;
    (
        device,
        handle["request_id"].as_str().expect("request_id").to_string(),
        handle["verification_code"].as_str().expect("verification_code").to_string(),
    )
}

async fn approve(primary: &TestClient, request_id: &str, code: &str) -> Result<serde_json::Value, String> {
    primary
        .invoke_try("approve_device_enrollment", json!({ "requestId": request_id, "verificationCode": code }))
        .await
}

/// `(status, wrapped_account_key, new_device_ephemeral_pub, new_device_kem_pub)` of a request row.
async fn request_row(request_id: &str) -> (String, Option<Vec<u8>>, Vec<u8>, Option<Vec<u8>>) {
    let conn = writable_remote().await.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT status, wrapped_account_key, new_device_ephemeral_pub, new_device_kem_pub \
             FROM device_enrollment_request WHERE id = ?1",
            libsql::params![request_id.to_string()],
        )
        .await
        .expect("query request");
    let row = rows.next().await.expect("row").expect("request exists");
    (row.get(0).unwrap(), row.get(1).unwrap(), row.get(2).unwrap(), row.get(3).unwrap())
}

async fn set_kem_pub(request_id: &str, kem: Option<Vec<u8>>) {
    let conn = writable_remote().await.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE device_enrollment_request SET new_device_kem_pub = ?1 WHERE id = ?2",
        libsql::params![kem, request_id.to_string()],
    )
    .await
    .expect("set kem pub");
}

async fn account_seed(client: &TestClient) -> Vec<u8> {
    let guard = client.state.unlock.lock().await;
    guard.as_ref().expect("unlocked").account_id_key.to_vec()
}

async fn finish(device: &TestClient, request_id: &str) {
    let status = device.invoke_json("poll_enrollment_status", json!({ "requestId": request_id })).await;
    assert_eq!(status["status"], "approved", "{status}");
    let user_id = device.user_id().to_string();
    device
        .invoke_try("set_pin", json!({ "newPin": TEST_PIN, "oldPin": null }))
        .await
        .unwrap_or_else(|e| panic!("set_pin: {e}"));
    device
        .invoke_try("finalize_device_enrollment", json!({ "userId": user_id }))
        .await
        .unwrap_or_else(|e| panic!("finalize_device_enrollment: {e}"));
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn typed_code_enrollment_hands_the_seed_over_post_quantum() {
    wipe().await;
    let mut primary = TestClient::new().await;
    primary.sign_up("pq-owner@test.local").await;
    let second = enroll_second_device(&primary, "pq-owner@test.local").await;

    let conn = writable_remote().await.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT id FROM device_enrollment_request WHERE user_id = ?1 AND status = 'approved'",
            libsql::params![second.user_id().to_string()],
        )
        .await
        .unwrap();
    let request_id: String = rows.next().await.unwrap().expect("an approved request").get(0).unwrap();
    drop(rows);
    assert!(request_id.contains("-PQ1-"), "the request id advertises the post-quantum key: {request_id}");
    let (_, wrapped, _, kem) = request_row(&request_id).await;
    assert_eq!(kem.map(|k| k.len()), Some(1184), "the ML-KEM-768 key is stored for the approver");
    let wrapped = wrapped.expect("wrapped");
    assert_eq!(wrapped.len(), sh::WRAPPED_V2_LEN, "the hybrid format, not X25519 alone");
    assert_eq!(wrapped[0], 2);
    assert_eq!(account_seed(&second).await, account_seed(&primary).await, "the same seed arrived");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_stripped_or_swapped_post_quantum_key_is_refused_and_nothing_is_wrapped() {
    wipe().await;
    let mut primary = TestClient::new().await;
    primary.sign_up("pq-strip@test.local").await;
    let (device, request_id, code) = requesting_device("pq-strip@test.local").await;
    let (_, _, _, honest) = request_row(&request_id).await;

    // Stripped: a classical-only request under an id that advertised more.
    set_kem_pub(&request_id, None).await;
    let err = approve(&primary, &request_id, &code).await.unwrap_err();
    assert!(err.contains("altered in transit"), "{err}");
    let (status, wrapped, _, _) = request_row(&request_id).await;
    assert_eq!((status.as_str(), wrapped.is_none()), ("pending", true), "nothing may be wrapped");

    // Swapped: a well-formed ML-KEM key that is not the one advertised.
    let mut other = vec![0u8; 1184];
    rand::thread_rng().fill_bytes(&mut other);
    set_kem_pub(&request_id, Some(other)).await;
    let err = approve(&primary, &request_id, &code).await.unwrap_err();
    assert!(err.contains("altered in transit"), "{err}");
    assert!(request_row(&request_id).await.1.is_none(), "nothing may be wrapped");

    // Restored, the same request enrolls.
    set_kem_pub(&request_id, honest).await;
    approve(&primary, &request_id, &code).await.unwrap_or_else(|e| panic!("approve: {e}"));
    finish(&device, &request_id).await;
}

/// An app from before #2314 files a request with a plain ULID and no ML-KEM
/// key; a current approver must still enroll it, with the format it can open.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_older_requester_still_enrolls_with_a_current_approver() {
    wipe().await;
    let mut primary = TestClient::new().await;
    primary.sign_up("pq-old-req@test.local").await;

    let mut secret = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut secret);
    let public = sh::x25519_public(&secret);
    let request_id = ulid::Ulid::new().to_string();
    let now = chrono::Utc::now();
    let created_at = now.to_rfc3339();
    let expires_at = (now + chrono::Duration::minutes(10)).to_rfc3339();
    let code = sh::verification_code(&public, &request_id, primary.user_id(), &created_at);
    let conn = writable_remote().await.conn().await.expect("remote conn");
    conn.execute(
        "INSERT INTO device_enrollment_request \
         (id, user_id, new_device_id, new_device_ephemeral_pub, verification_code, status, created_at, expires_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7)",
        libsql::params![
            request_id.clone(),
            primary.user_id().to_string(),
            ulid::Ulid::new().to_string(),
            public.to_vec(),
            code.clone(),
            created_at,
            expires_at
        ],
    )
    .await
    .expect("file an old-format request");

    approve(&primary, &request_id, &code).await.unwrap_or_else(|e| panic!("approve: {e}"));
    let wrapped = request_row(&request_id).await.1.expect("wrapped");
    assert_eq!(wrapped.len(), sh::WRAPPED_V1_LEN, "an older requester gets the format it can open");
    let seed = sh::unwrap(&wrapped, &secret, &request_id).expect("the old requester opens it");
    assert_eq!(seed, account_seed(&primary).await);
}

/// A current requester approved by an app from before #2314, which wraps to
/// X25519 alone, still enrolls.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_current_requester_still_enrolls_with_an_older_approver() {
    wipe().await;
    let mut primary = TestClient::new().await;
    primary.sign_up("pq-old-app@test.local").await;
    let (device, request_id, _) = requesting_device("pq-old-app@test.local").await;
    let (_, _, x25519_pub, _) = request_row(&request_id).await;

    // What an older approver posts: the v1 wrap of the real seed.
    let wrapped = sh::wrap_v1(&x25519_pub, &account_seed(&primary).await).expect("v1 wrap");
    let conn = writable_remote().await.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE device_enrollment_request SET wrapped_account_key = ?1, status = 'approved' WHERE id = ?2",
        libsql::params![wrapped, request_id.clone()],
    )
    .await
    .expect("approve as an older app");
    finish(&device, &request_id).await;
    assert_eq!(account_seed(&device).await, account_seed(&primary).await);
}
