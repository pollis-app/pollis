//! Signing out releases this device's push token (#2259), so the signed-out account's pushes
//! stop reaching the phone. End to end through the real `logout` command and the in-process DS.

use crate::harness::{arm_ds_fault, ds_fault_armed, writable_remote, DsFault, TestClient};
use serde_json::json;
use serial_test::serial;

const TOKEN: &str = "ExponentPushToken[release-2259]";

async fn register(client: &TestClient, secret: Option<&str>) -> pollis_core::error::Result<()> {
    client.activate();
    pollis_core::commands::push::register_push_token(
        client.user_id().to_string(),
        TOKEN.to_string(),
        "ios".to_string(),
        Vec::new(),
        secret.map(str::to_string),
        &client.state,
    )
    .await
}

/// The tokens a send to `user_id` would wake: the DS fan-out's own read.
async fn push_targets(user_id: &str) -> Vec<String> {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    pollis_delivery::push::push_targets(&conn, &[user_id.to_string()])
        .await
        .expect("push targets")
        .into_iter()
        .map(|(token, _)| token)
        .collect()
}

async fn sign_out(client: &TestClient) {
    client.activate();
    pollis_lib::test_harness::invoke::<()>(&client.webview, "logout", json!({ "deleteData": false }))
        .await
        .expect("sign-out completes");
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn signing_out_leaves_no_push_target_on_the_phone() {
    crate::harness::wipe().await;
    let secret = pollis_core::commands::push::new_push_install_secret();

    let mut phone = TestClient::new().await;
    let a = phone.sign_up("a-2259@test.local").await;
    register(&phone, Some(&secret)).await.expect("A registers");
    assert_eq!(push_targets(&a.id).await, vec![TOKEN.to_string()]);

    sign_out(&phone).await;
    assert!(
        push_targets(&a.id).await.is_empty(),
        "after sign-out a send to A wakes nothing on this phone"
    );

    // B signs in on the same phone and registers the same token, even without the secret:
    // nobody holds it any more.
    let b = phone.sign_up("b-2259@test.local").await;
    register(&phone, None).await.expect("B registers the released token");
    assert_eq!(push_targets(&b.id).await, vec![TOKEN.to_string()]);
    assert!(push_targets(&a.id).await.is_empty(), "A still gets nothing here");

    // And B's own sign-out releases it in turn.
    sign_out(&phone).await;
    assert!(push_targets(&b.id).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_release_that_fails_still_signs_out_and_the_secret_still_moves_the_token() {
    crate::harness::wipe().await;
    let secret = pollis_core::commands::push::new_push_install_secret();

    let mut phone = TestClient::new().await;
    let a = phone.sign_up("a2-2259@test.local").await;
    register(&phone, Some(&secret)).await.expect("A registers");

    // Offline at sign-out: the release never reaches the DS.
    arm_ds_fault(DsFault::PushReleaseUnavailable);
    sign_out(&phone).await;
    assert!(!ds_fault_armed(), "the release was attempted");
    assert!(
        phone.state.device_id.lock().await.is_none(),
        "the session ended although the release failed"
    );
    assert_eq!(push_targets(&a.id).await, vec![TOKEN.to_string()], "the row is still A's");

    // The #2219 fallback: the next account on this install moves the token with the secret.
    let b = phone.sign_up("b2-2259@test.local").await;
    register(&phone, Some(&secret)).await.expect("B registers with the install secret");
    assert_eq!(push_targets(&b.id).await, vec![TOKEN.to_string()]);
    assert!(push_targets(&a.id).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn wiping_local_data_releases_the_token_first() {
    crate::harness::wipe().await;
    let mut phone = TestClient::new().await;
    let a = phone.sign_up("a3-2259@test.local").await;
    register(&phone, None).await.expect("A registers");

    // `wipe_local_data` would delete the harness's data dir (the in-process DS's database with
    // it), so this runs its first step, the release, the way `wipe_local_data` calls it.
    phone.activate();
    pollis_core::commands::auth::release_active_push_token(&phone.state).await;
    assert!(push_targets(&a.id).await.is_empty());
}
