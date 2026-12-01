//! #2292: message retention is per device. It lives in each device's own local database: setting
//! it on one device never changes another device of the same account, survives a relaunch on the
//! device that set it, and never reaches the DS (the synced preferences blob never carries it).

use crate::harness::{enroll_second_device, wipe, TestClient};
use serde_json::json;
use serial_test::serial;

async fn retention(client: &TestClient) -> i64 {
    client
        .invoke_json("get_message_retention", json!({}))
        .await
        .as_i64()
        .expect("retention days")
}

async fn set_retention(client: &TestClient, days: i64) {
    client.invoke_json("set_message_retention", json!({ "days": days })).await;
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn retention_stays_on_the_device_that_set_it() {
    wipe().await;
    let mut ann = TestClient::new().await;
    ann.sign_up("ann@test.local").await;
    let ann2 = enroll_second_device(&ann, "ann@test.local").await;
    assert_eq!(retention(&ann).await, 0, "Forever by default");
    assert_eq!(retention(&ann2).await, 0);

    set_retention(&ann2, 30).await;
    assert_eq!(retention(&ann2).await, 30);
    assert_eq!(retention(&ann).await, 0, "the phone's choice reached the other device");

    set_retention(&ann, 365).await;
    assert_eq!(retention(&ann).await, 365);
    assert_eq!(retention(&ann2).await, 30, "the desktop's choice reached the phone");

    // Both reopen their databases (and re-read the account's synced preferences): each keeps its own.
    ann.activate();
    ann.relaunch().await;
    ann2.activate();
    ann2.relaunch().await;
    assert_eq!(retention(&ann).await, 365);
    assert_eq!(retention(&ann2).await, 30);

    // The account's synced preferences, as the DS holds them, never carry it.
    let prefs = ann2
        .invoke_json("get_preferences", json!({ "userId": ann2.user_id() }))
        .await;
    assert!(
        !prefs.to_string().contains("retention"),
        "retention reached the synced preferences: {prefs}"
    );
}
