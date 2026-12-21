//! Group tags (#294), end to end through the real command pipeline and the in-process DS: an
//! admin makes and changes them, anyone in the group reads them, `@tag` in a channel wakes the
//! tag's members who can see it (through a mute, as `@username` does), a tag only admins may
//! mention names nobody from a member, and a secret channel's `@tag` stays inside it.

use crate::harness::{await_wake_up, sent_push_audience, wipe, TestClient};
use serde_json::json;
use serial_test::serial;

async fn join(owner: &TestClient, who: &TestClient, group_id: &str) {
    owner.invite(group_id, &who.profile.as_ref().expect("signed up").username).await;
    let invite = who.first_pending_invite().await.expect("a pending invite");
    who.accept_invite(invite["id"].as_str().expect("invite id")).await;
    who.poll().await;
}

async fn tags(who: &TestClient, group_id: &str) -> Vec<serde_json::Value> {
    who.invoke_json("list_group_tags", json!({ "groupId": group_id }))
        .await
        .as_array()
        .expect("tag list")
        .clone()
}

fn members_of(list: &[serde_json::Value], name: &str) -> Vec<String> {
    let mut ids: Vec<String> = list
        .iter()
        .find(|t| t["name"] == name)
        .map(|t| t["member_ids"].as_array().expect("member ids").iter().map(|v| v.as_str().unwrap().to_string()).collect())
        .unwrap_or_default();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// The members a send named, through a mute (`push_mentions`), sorted.
fn named(message_id: &str) -> Vec<String> {
    sorted(sent_push_audience(message_id).expect("the send reached the DS").push_mentions.unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_admin_manages_tags_and_a_tag_mention_wakes_its_members() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    let mut dave = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let carol_id = carol.sign_up("carol@test.local").await.id;
    let dave_id = dave.sign_up("dave@test.local").await.id;
    let group_id = alice.create_group("Tag Test").await;
    for who in [&bob, &carol, &dave] {
        join(&alice, who, &group_id).await;
    }
    alice.poll().await;
    let channel = alice.general_channel_id(&group_id).await;

    // Only an admin makes a tag; the name is normalized.
    let refused = bob
        .invoke_try("create_group_tag", json!({ "groupId": group_id, "name": "mods", "mentionable": true, "memberIds": [] }))
        .await;
    assert!(refused.is_err_and(|e| e.contains("group_admin_only")), "a member cannot make a tag");
    let tag = alice
        .invoke_json(
            "create_group_tag",
            json!({ "groupId": group_id, "name": "Raid Team", "mentionable": true, "memberIds": [bob_id, carol_id] }),
        )
        .await;
    assert_eq!(tag["name"], "raid-team");
    let tag_id = tag["id"].as_str().expect("tag id").to_string();
    let taken = alice
        .invoke_try("create_group_tag", json!({ "groupId": group_id, "name": "raid team", "mentionable": true, "memberIds": [] }))
        .await;
    assert!(taken.is_err_and(|e| e.contains("tag_name_taken")));

    // Every member reads the tags and who is in them.
    assert_eq!(members_of(&tags(&dave, &group_id).await, "raid-team"), sorted(vec![bob_id.clone(), carol_id.clone()]));

    // Bob mutes the channel; a tag mention still reaches him, and pings both.
    bob.invoke_json("set_channel_muted", json!({ "userId": bob_id, "channelId": channel, "muted": true })).await;
    let ping = dave.send_channel_message_id(&channel, "@raid-team tonight at 9").await;
    assert_eq!(named(&ping), sorted(vec![bob_id.clone(), carol_id.clone()]));
    assert!(await_wake_up(&format!("inbox-{bob_id}"), |p| p["type"] == "user_mention").await.is_some());
    assert!(await_wake_up(&format!("inbox-{carol_id}"), |p| p["type"] == "user_mention").await.is_some());
    // A sender in the tag is never named themself.
    let own = bob.send_channel_message_id(&channel, "@raid-team I'm in").await;
    assert_eq!(named(&own), vec![carol_id.clone()]);

    // Only admins may mention it now: from Dave it names nobody, from Alice both.
    alice.invoke_json("update_group_tag", json!({ "groupId": group_id, "tagId": tag_id, "mentionable": false })).await;
    let quiet = dave.send_channel_message_id(&channel, "@raid-team anyone?").await;
    assert!(named(&quiet).is_empty(), "a member cannot mention an admins-only tag");
    let loud = alice.send_channel_message_id(&channel, "@raid-team briefing").await;
    assert_eq!(named(&loud), sorted(vec![bob_id.clone(), carol_id.clone()]));

    // A rename: the new name resolves, the old one is plain text.
    alice.invoke_json("update_group_tag", json!({ "groupId": group_id, "tagId": tag_id, "name": "raiders", "mentionable": true })).await;
    assert!(named(&dave.send_channel_message_id(&channel, "@raid-team old name").await).is_empty());
    assert_eq!(named(&dave.send_channel_message_id(&channel, "@raiders new name").await).len(), 2);

    // Members out, then a leave: the tag follows the group's membership.
    alice
        .invoke_json("set_group_tag_members", json!({ "groupId": group_id, "tagId": tag_id, "add": [dave_id], "remove": [bob_id] }))
        .await;
    assert_eq!(members_of(&tags(&alice, &group_id).await, "raiders"), sorted(vec![carol_id.clone(), dave_id.clone()]));
    carol.invoke_json("leave_group", json!({ "groupId": group_id, "userId": carol_id })).await;
    assert_eq!(members_of(&tags(&alice, &group_id).await, "raiders"), vec![dave_id.clone()]);

    alice.invoke_json("delete_group_tag", json!({ "groupId": group_id, "tagId": tag_id })).await;
    assert!(tags(&alice, &group_id).await.is_empty());
    assert!(named(&bob.send_channel_message_id(&channel, "@raiders gone").await).is_empty());
}

/// A secret channel's `@tag` reaches only the tag's members who are in the channel.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_tag_mention_in_a_secret_channel_stays_inside_it() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let carol_id = carol.sign_up("carol@test.local").await.id;
    let group_id = alice.create_group("Secret Tags").await;
    join(&alice, &bob, &group_id).await;
    join(&alice, &carol, &group_id).await;
    alice.poll().await;
    alice
        .invoke_json(
            "create_group_tag",
            json!({ "groupId": group_id, "name": "crew", "mentionable": true, "memberIds": [bob_id, carol_id] }),
        )
        .await;
    let secret = alice
        .invoke_json(
            "create_channel",
            json!({
                "groupId": group_id,
                "name": "planning",
                "description": null,
                "channelType": "text",
                "creatorId": alice.user_id(),
                "visibility": "secret",
                "memberIds": [bob_id],
            }),
        )
        .await;
    let secret_id = secret["id"].as_str().expect("channel id").to_string();
    bob.poll().await;
    let ping = alice.send_channel_message_id(&secret_id, "@crew the plan").await;
    assert_eq!(named(&ping), vec![bob_id.clone()], "carol, outside the channel, is never named");
}
