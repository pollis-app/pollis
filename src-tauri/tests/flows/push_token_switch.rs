//! A phone that changes accounts without signing out keeps getting pushes (#2219), end to end
//! through the real command and the in-process DS.
//!
//! The Expo push token and the install secret live outside the app's own data (the iOS
//! keychain, beside Expo's installation id), so a wipe or reinstall keeps both while the next
//! account enrols a new device id. The wiped phone is a fresh client (new keystore, new local
//! data) given the same token and secret: `wipe_local_data` itself would delete the harness's
//! data dir, the in-process DS's database included.

use crate::harness::{writable_remote, TestClient};
use serial_test::serial;

const TOKEN: &str = "ExponentPushToken[switch-2219]";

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

/// Who the DS fans a push for this token out to.
async fn push_target() -> Option<String> {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("conn");
    let mut rows = conn
        .query(
            "SELECT user_id FROM push_token WHERE token = ?1",
            libsql::params![TOKEN.to_string()],
        )
        .await
        .expect("push_token read");
    rows.next().await.expect("row").map(|r| r.get::<String>(0).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_wiped_phone_signed_into_another_account_moves_its_push_token() {
    crate::harness::wipe().await;
    let secret = pollis_core::commands::push::new_push_install_secret();

    let mut before_wipe = TestClient::new().await;
    let a = before_wipe.sign_up("a-2219@test.local").await;
    register(&before_wipe, Some(&secret)).await.expect("A registers");
    assert_eq!(push_target().await.as_deref(), Some(a.id.as_str()));
    let a_device = before_wipe.state.device_id.lock().await.clone();

    // Wiped without signing out: the app's data is gone, the token and secret are not.
    let mut phone = TestClient::new().await;
    let b = phone.sign_up("b-2219@test.local").await;
    assert_ne!(
        *phone.state.device_id.lock().await,
        a_device,
        "B enrols its own device id, so #1090's device rule alone could never match"
    );

    // What every build before #2219 did: the token alone, refused.
    let refused = register(&phone, None).await;
    assert!(
        refused.as_ref().is_err_and(|e| e.to_string().contains("403")),
        "without the secret the token stays A's: {refused:?}"
    );
    assert_eq!(push_target().await.as_deref(), Some(a.id.as_str()));

    register(&phone, Some(&secret)).await.expect("B registers with the install secret");
    assert_eq!(push_target().await.as_deref(), Some(b.id.as_str()), "B is the push target");

    // Another phone that learned the token, with its own secret, takes nothing.
    let mut other = TestClient::new().await;
    other.sign_up("m-2219@test.local").await;
    let theft = register(&other, Some(&pollis_core::commands::push::new_push_install_secret())).await;
    assert!(theft.is_err(), "a token without its install's secret is refused");
    assert_eq!(push_target().await.as_deref(), Some(b.id.as_str()), "B keeps its pushes");
}
