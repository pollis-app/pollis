//! Offline reading (#2469): with the Delivery Service out of reach, the conversation list and the
//! message pages come from what the device already holds, `ds_status` says so, and the next read
//! that reaches the DS catches up.

use crate::harness::{wipe, DsCut, TestClient};
use serde_json::json;
use serial_test::serial;

fn texts(page: &[serde_json::Value]) -> Vec<String> {
    page.iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect()
}

async fn offline(client: &TestClient) -> bool {
    client.invoke_json("ds_status", json!({})).await["offline"]
        .as_bool()
        .expect("ds_status.offline")
}

async fn channel_ids(client: &TestClient) -> Vec<String> {
    let groups = client
        .invoke_json("list_user_groups_with_channels", json!({ "userId": client.user_id() }))
        .await;
    groups
        .as_array()
        .expect("groups")
        .iter()
        .flat_map(|g| g["channels"].as_array().expect("channels").clone())
        .map(|c| c["id"].as_str().expect("channel id").to_string())
        .collect()
}

/// Cut one device off: both list reads and both page reads answer from its store, marked
/// offline; the other member's message sent meanwhile arrives with the first read after.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn with_the_ds_cut_the_lists_and_history_come_from_the_local_store() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let alice_profile = alice.sign_up("offline-alice@test.local").await;
    let mut bob = TestClient::new().await;
    let bob_profile = bob.sign_up("offline-bob@test.local").await;

    let group_id = alice.create_group("Offline").await;
    let channel_id = alice.general_channel_id(&group_id).await;
    alice.invite(&group_id, &bob_profile.username).await;
    let invite = bob.first_pending_invite().await.expect("bob has an invite");
    bob.accept_invite(invite["id"].as_str().expect("invite id")).await;
    bob.poll().await;
    alice.process_commits_for(&channel_id).await;
    let dm_id = alice.create_dm(&[alice_profile.id.as_str(), bob_profile.id.as_str()]).await;
    bob.accept_dm_request(&dm_id).await;

    alice.try_send_message(&channel_id, "said before the cut").await.expect("send");
    alice.try_send_message(&dm_id, "a DM before the cut").await.expect("send dm");
    let page = texts(&bob.fetch_channel_messages(&channel_id).await);
    assert!(page.contains(&"said before the cut".to_string()), "{page:?}");
    let page = texts(&bob.fetch_dm_messages(&dm_id).await);
    assert!(page.contains(&"a DM before the cut".to_string()), "{page:?}");
    // Listing online saves the copy the offline list is served from.
    let groups_online = channel_ids(&bob).await;
    assert!(groups_online.contains(&channel_id));
    assert_eq!(bob.list_dms().await.len(), 1);
    assert!(!offline(&bob).await);

    {
        let _cut = DsCut::device(&bob).await;

        // The conversation list: the same tree and DMs, from the saved listing.
        assert_eq!(channel_ids(&bob).await, groups_online);
        assert!(offline(&bob).await, "a list served from the store says so");
        let dms = bob.list_dms().await;
        assert_eq!(dms.len(), 1);
        assert_eq!(dms[0]["id"], dm_id.as_str());
        assert_eq!(bob.list_group_ids().await, vec![group_id.clone()]);

        // The history: both page reads answer with what is stored, not an error.
        alice.try_send_message(&channel_id, "said during the cut").await.expect("alice is not cut");
        let page = texts(&bob.fetch_channel_messages(&channel_id).await);
        assert!(page.contains(&"said before the cut".to_string()), "{page:?}");
        assert!(!page.contains(&"said during the cut".to_string()), "nothing new can arrive: {page:?}");
        let page = texts(&bob.fetch_dm_messages(&dm_id).await);
        assert!(page.contains(&"a DM before the cut".to_string()), "{page:?}");
        assert!(offline(&bob).await);

        // The apps' own ingest still fails (they read the page locally) and keeps the state.
        bob.invoke_try(
            "ingest_channel_envelopes",
            json!({ "userId": bob.user_id(), "channelId": channel_id }),
        )
        .await
        .expect_err("the DS is out of reach");
        assert!(offline(&bob).await);
    }

    // The DS is back: the next read catches up and clears the offline state.
    let page = texts(&bob.fetch_channel_messages(&channel_id).await);
    assert!(page.contains(&"said during the cut".to_string()), "{page:?}");
    assert!(!offline(&bob).await);
    assert_eq!(channel_ids(&bob).await, groups_online);

    drop((alice, bob));
}

/// A device that never listed its conversations has no copy to serve: the list read fails as it
/// always did, rather than answering with an empty list that would read as "no conversations".
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn with_nothing_saved_an_unreachable_ds_is_still_an_error() {
    wipe().await;
    let mut carol = TestClient::new().await;
    carol.sign_up("offline-carol@test.local").await;
    let cut = DsCut::device(&carol).await;
    carol
        .invoke_try("list_user_groups_with_channels", json!({ "userId": carol.user_id() }))
        .await
        .expect_err("no saved listing to fall back to");
    assert!(offline(&carol).await);
    drop(cut);
    drop(carol);
}
