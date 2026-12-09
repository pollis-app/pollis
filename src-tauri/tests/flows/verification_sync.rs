//! Safety-number verification across one user's own devices (#2482), end to end through the real
//! command pipeline and the in-process DS: a contact verified on one device is verified on the
//! others, an un-verify wins, a key change un-verifies everywhere, a device linked later picks up
//! what the account decided, and the DS never holds anything that names the contact.

use crate::harness::{enroll_another_device, enroll_second_device, wipe, world, TestClient};
use serde_json::{json, Value};
use serial_test::serial;

async fn settle(devices: &[&TestClient]) {
    for d in devices {
        d.state.settle_background().await;
    }
}

async fn set_verified(c: &TestClient, peer: &str, verified: bool) {
    c.activate();
    c.invoke_json(
        "set_contact_verified",
        json!({ "peerUserId": peer, "verified": verified }),
    )
    .await;
}

async fn refresh(c: &TestClient) -> Vec<String> {
    c.activate();
    c.invoke_json("refresh_verifications", json!({ "userId": c.user_id() }))
        .await
        .as_array()
        .expect("changed peer ids")
        .iter()
        .map(|v| v.as_str().expect("peer id").to_string())
        .collect()
}

/// What the safety-number screen shows for `peer`: `verified`, `unverified` or `changed`.
async fn status(c: &TestClient, peer: &str) -> String {
    c.activate();
    let info: Value = c
        .invoke_json(
            "get_safety_number",
            json!({ "myUserId": c.user_id(), "peerUserId": peer }),
        )
        .await;
    info["status"].as_str().expect("status").to_string()
}

/// What every shield is drawn from.
async fn listed_verified(c: &TestClient, peer: &str) -> bool {
    c.activate();
    c.invoke_json("list_peer_verifications", json!({}))
        .await
        .as_array()
        .expect("array")
        .iter()
        .find(|e| e["peer_user_id"] == peer)
        .map(|e| e["verified"].as_bool().expect("verified"))
        .unwrap_or(false)
}

/// Alice on a desk and a phone, and a DM with bob that both of her devices have read.
async fn desk_phone_and_bob() -> (TestClient, TestClient, TestClient, String, String) {
    wipe().await;
    let mut desk = TestClient::new().await;
    let alice = desk.sign_up("alice@test.local").await;
    let phone = enroll_second_device(&desk, "alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_p = bob.sign_up("bob@test.local").await;

    let dm = desk.create_dm(&[alice.id.as_str(), bob_p.id.as_str()]).await;
    bob.accept_dm_request(&dm).await;
    bob.send_channel_message(&dm, "hi alice").await;
    desk.fetch_dm_messages(&dm).await;
    phone.fetch_dm_messages(&dm).await;
    (desk, phone, bob, bob_p.id, dm)
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_contact_verified_on_one_device_is_verified_on_the_other() {
    let (desk, phone, _bob, bob_id, _dm) = desk_phone_and_bob().await;
    assert_eq!(status(&phone, &bob_id).await, "unverified");

    set_verified(&desk, &bob_id, true).await;
    settle(&[&desk, &phone]).await;

    assert_eq!(refresh(&phone).await, vec![bob_id.clone()]);
    assert_eq!(status(&phone, &bob_id).await, "verified");
    assert!(listed_verified(&phone, &bob_id).await, "the phone's shields follow");
    assert!(refresh(&phone).await.is_empty(), "a second converge changes nothing");

    // Un-verifying on the phone wins over the desk's earlier verification.
    set_verified(&phone, &bob_id, false).await;
    settle(&[&desk, &phone]).await;
    assert_eq!(refresh(&desk).await, vec![bob_id.clone()]);
    assert_eq!(status(&desk, &bob_id).await, "unverified");
    assert!(!listed_verified(&desk, &bob_id).await);

    // The DS holds ciphertext only: neither bob's id nor his key fingerprint is in it.
    let conn = world().await.remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT blob FROM verification_sync WHERE user_id = ?1",
            libsql::params![desk.user_id().to_string()],
        )
        .await
        .expect("query");
    let blob: Vec<u8> = rows
        .next()
        .await
        .expect("row")
        .expect("alice pushed a blob")
        .get(0)
        .expect("blob");
    assert!(!blob.windows(bob_id.len()).any(|w| w == bob_id.as_bytes()));
    assert!(!String::from_utf8_lossy(&blob).contains("verified"));
}

/// Un-verifying while another device verifies concurrently: whichever came later wins, and an
/// exact tie goes to "not verified". Here both devices decide without seeing the other first.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_later_decision_wins_even_when_both_devices_pushed_blind() {
    let (desk, phone, _bob, bob_id, _dm) = desk_phone_and_bob().await;
    set_verified(&desk, &bob_id, true).await;
    settle(&[&desk]).await;
    // The phone has not pulled; it un-verifies on its own (it never showed verified).
    set_verified(&phone, &bob_id, false).await;
    settle(&[&desk, &phone]).await;
    refresh(&desk).await;
    refresh(&phone).await;
    assert_eq!(status(&desk, &bob_id).await, "unverified");
    assert_eq!(status(&phone, &bob_id).await, "unverified");
}

/// A key change seen on one device un-verifies the contact on every device, even one that has
/// not seen the new key yet; re-verifying the new key on the other device verifies it everywhere.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_key_change_on_one_device_unverifies_everywhere() {
    let (desk, phone, _bob, bob_id, dm) = desk_phone_and_bob().await;
    set_verified(&desk, &bob_id, true).await;
    settle(&[&desk, &phone]).await;
    refresh(&phone).await;
    assert!(listed_verified(&phone, &bob_id).await);

    // The server swaps bob's account key; the desk's next ingest re-pins it.
    let conn = world().await.remote.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE users SET account_id_pub = ?1, identity_version = identity_version + 1 WHERE id = ?2",
        libsql::params![vec![9u8; 32], bob_id.clone()],
    )
    .await
    .expect("swap bob's account_id_pub");
    desk.fetch_dm_messages(&dm).await;
    assert_eq!(status(&desk, &bob_id).await, "unverified");
    // The desk's converge carries the change to the account.
    refresh(&desk).await;
    settle(&[&desk, &phone]).await;

    // The phone still pins the old key, and drops the shield anyway.
    assert_eq!(refresh(&phone).await, vec![bob_id.clone()]);
    assert!(!listed_verified(&phone, &bob_id).await);

    // The phone sees the new key, and the user verifies it there: the desk follows.
    phone.fetch_dm_messages(&dm).await;
    set_verified(&phone, &bob_id, true).await;
    settle(&[&desk, &phone]).await;
    assert_eq!(refresh(&desk).await, vec![bob_id.clone()]);
    assert_eq!(status(&desk, &bob_id).await, "verified");
}

/// A device linked after the verification gets it on its first sync, as it first pins the
/// contact; and a contact verified before the sync existed (a pin with no record) is carried too.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_newly_linked_device_picks_up_the_accounts_verifications() {
    let (desk, phone, _bob, bob_id, _dm) = desk_phone_and_bob().await;
    set_verified(&desk, &bob_id, true).await;
    settle(&[&desk, &phone]).await;

    let tablet = enroll_another_device(&desk, "alice@test.local", 3).await;
    // First sync, before the tablet has ever pinned bob: nothing to flip yet.
    refresh(&tablet).await;
    // First sight of bob (the safety-number screen, or the DM's ingest) applies the record.
    assert_eq!(status(&tablet, &bob_id).await, "verified");
    assert!(listed_verified(&tablet, &bob_id).await);
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_verification_from_before_the_sync_is_carried_on_the_first_converge() {
    let (desk, phone, _bob, bob_id, _dm) = desk_phone_and_bob().await;
    // As an older build left it: verified pin, no record.
    {
        let guard = desk.state.local_db.lock().await;
        let conn = guard.as_ref().expect("desk is unlocked").conn();
        conn.execute(
            "UPDATE contact_verification SET verified = 1 WHERE peer_user_id = ?1",
            rusqlite::params![bob_id],
        )
        .expect("verify the pin by hand");
        conn.execute("DELETE FROM verification_record", [])
            .expect("no records yet");
    }
    refresh(&desk).await;
    settle(&[&desk, &phone]).await;
    assert_eq!(refresh(&phone).await, vec![bob_id.clone()]);
    assert_eq!(status(&phone, &bob_id).await, "verified");
}
