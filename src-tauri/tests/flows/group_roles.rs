//! Group roles (#294), end to end through the real command pipeline and the in-process DS: an
//! admin makes and changes them, anyone in the group reads them, `@role` in a channel wakes the
//! role's members who can see it (through a mute, as `@username` does), a role only admins may
//! mention names nobody from a member, a secret channel's `@role` stays inside it, and the
//! built-in Admin role is the group's admins, `@admin` included.

use crate::harness::{await_wake_up, sent_push_audience, wipe, TestClient};
use serde_json::json;
use serial_test::serial;

async fn join(owner: &TestClient, who: &TestClient, group_id: &str) {
    owner.invite(group_id, &who.profile.as_ref().expect("signed up").username).await;
    let invite = who.first_pending_invite().await.expect("a pending invite");
    who.accept_invite(invite["id"].as_str().expect("invite id")).await;
    who.poll().await;
}

async fn roles(who: &TestClient, group_id: &str) -> Vec<serde_json::Value> {
    who.invoke_json("list_group_roles", json!({ "groupId": group_id }))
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
async fn an_admin_manages_roles_and_a_role_mention_wakes_its_members() {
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

    // Only an admin makes a role; the name is normalized.
    let refused = bob
        .invoke_try("create_group_role", json!({ "groupId": group_id, "name": "mods", "mentionable": true, "memberIds": [] }))
        .await;
    assert!(refused.is_err_and(|e| e.contains("group_admin_only")), "a member cannot make a tag");
    let tag = alice
        .invoke_json(
            "create_group_role",
            json!({ "groupId": group_id, "name": "Raid Team", "mentionable": true, "memberIds": [bob_id, carol_id] }),
        )
        .await;
    assert_eq!(tag["name"], "raid-team");
    let role_id = tag["id"].as_str().expect("tag id").to_string();
    // `admin` (and `admins`) is the built-in Admin role's.
    for reserved in ["Admin", "admins"] {
        let refused = alice
            .invoke_try("create_group_role", json!({ "groupId": group_id, "name": reserved, "mentionable": true, "memberIds": [] }))
            .await;
        assert!(refused.is_err_and(|e| e.contains("role_name_reserved")), "{reserved}");
    }
    let taken = alice
        .invoke_try("create_group_role", json!({ "groupId": group_id, "name": "raid team", "mentionable": true, "memberIds": [] }))
        .await;
    assert!(taken.is_err_and(|e| e.contains("role_name_taken")));

    // Every member reads the roles and who is in them.
    assert_eq!(members_of(&roles(&dave, &group_id).await, "raid-team"), sorted(vec![bob_id.clone(), carol_id.clone()]));

    // Bob mutes the channel; a role mention still reaches him, and pings both.
    bob.invoke_json("set_channel_muted", json!({ "userId": bob_id, "channelId": channel, "muted": true })).await;
    let ping = dave.send_channel_message_id(&channel, "@raid-team tonight at 9").await;
    assert_eq!(named(&ping), sorted(vec![bob_id.clone(), carol_id.clone()]));
    assert!(await_wake_up(&format!("inbox-{bob_id}"), |p| p["type"] == "user_mention").await.is_some());
    assert!(await_wake_up(&format!("inbox-{carol_id}"), |p| p["type"] == "user_mention").await.is_some());
    // A sender in the role is never named themself.
    let own = bob.send_channel_message_id(&channel, "@raid-team I'm in").await;
    assert_eq!(named(&own), vec![carol_id.clone()]);

    // Only admins may mention it now: from Dave it names nobody, from Alice both.
    alice.invoke_json("update_group_role", json!({ "groupId": group_id, "roleId": role_id, "mentionable": false })).await;
    let quiet = dave.send_channel_message_id(&channel, "@raid-team anyone?").await;
    assert!(named(&quiet).is_empty(), "a member cannot mention an admins-only tag");
    let loud = alice.send_channel_message_id(&channel, "@raid-team briefing").await;
    assert_eq!(named(&loud), sorted(vec![bob_id.clone(), carol_id.clone()]));

    // A rename: the new name resolves, the old one is plain text.
    alice.invoke_json("update_group_role", json!({ "groupId": group_id, "roleId": role_id, "name": "raiders", "mentionable": true })).await;
    assert!(named(&dave.send_channel_message_id(&channel, "@raid-team old name").await).is_empty());
    assert_eq!(named(&dave.send_channel_message_id(&channel, "@raiders new name").await).len(), 2);

    // Members out, then a leave: the role follows the group's membership.
    alice
        .invoke_json("set_group_role_members", json!({ "groupId": group_id, "roleId": role_id, "add": [dave_id], "remove": [bob_id] }))
        .await;
    assert_eq!(members_of(&roles(&alice, &group_id).await, "raiders"), sorted(vec![carol_id.clone(), dave_id.clone()]));
    carol.invoke_json("leave_group", json!({ "groupId": group_id, "userId": carol_id })).await;
    assert_eq!(members_of(&roles(&alice, &group_id).await, "raiders"), vec![dave_id.clone()]);

    alice.invoke_json("delete_group_role", json!({ "groupId": group_id, "roleId": role_id })).await;
    let left = roles(&alice, &group_id).await;
    assert_eq!(left.len(), 1, "only the built-in Admin role is left");
    assert_eq!(left[0]["id"], "admin");
    assert!(named(&bob.send_channel_message_id(&channel, "@raiders gone").await).is_empty());
}

/// A secret channel's `@role` reaches only the role's members who are in the channel.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_role_mention_in_a_secret_channel_stays_inside_it() {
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
            "create_group_role",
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

/// The built-in Admin role: listed first, its members the group's admins, `@admin` only from an
/// admin until an admin opens it to everyone; adding and removing people is the Members page's
/// set-member-role write (both stay in step), and it keeps its name and is never deleted.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn the_admin_role_is_the_groups_admins_and_at_admin_reaches_them() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    let alice_id = alice.sign_up("alice@test.local").await.id;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let carol_id = carol.sign_up("carol@test.local").await.id;
    let group_id = alice.create_group("Admins").await;
    join(&alice, &bob, &group_id).await;
    join(&alice, &carol, &group_id).await;
    alice.poll().await;
    let channel = alice.general_channel_id(&group_id).await;

    let list = roles(&carol, &group_id).await;
    assert_eq!((list[0]["id"].as_str(), list[0]["name"].as_str(), list[0]["builtin"].as_bool()), (Some("admin"), Some("admin"), Some(true)));
    assert_eq!(list[0]["mentionable"], false, "only admins may mention @admin by default");
    assert_eq!(members_of(&list, "admin"), vec![alice_id.clone()]);

    // Bob joins the Admin role: he is an admin, as the Members page shows it.
    alice
        .invoke_json("set_group_role_members", json!({ "groupId": group_id, "roleId": "admin", "add": [bob_id], "remove": [] }))
        .await;
    assert_eq!(members_of(&roles(&carol, &group_id).await, "admin"), sorted(vec![alice_id.clone(), bob_id.clone()]));
    let members = alice.invoke_json("get_group_members", json!({ "groupId": group_id, "requesterId": alice_id })).await;
    let bob_role = members.as_array().unwrap().iter().find(|m| m["user_id"] == bob_id.as_str()).unwrap()["role"].clone();
    assert_eq!(bob_role, "admin");
    // A member cannot put anyone in it.
    let refused = carol
        .invoke_try("set_group_role_members", json!({ "groupId": group_id, "roleId": "admin", "add": [carol_id], "remove": [] }))
        .await;
    assert!(refused.is_err(), "only admins change the Admin role");

    // @admin: from an admin it reaches the other admins; from a member, nobody, until it is open.
    assert_eq!(named(&alice.send_channel_message_id(&channel, "@admin a word").await), vec![bob_id.clone()]);
    assert!(named(&carol.send_channel_message_id(&channel, "@admin help").await).is_empty());
    alice.invoke_json("update_group_role", json!({ "groupId": group_id, "roleId": "admin", "mentionable": true })).await;
    assert_eq!(roles(&carol, &group_id).await[0]["mentionable"], true);
    assert_eq!(named(&carol.send_channel_message_id(&channel, "@admin help").await), sorted(vec![alice_id.clone(), bob_id.clone()]));

    // It keeps its name and is never deleted.
    let rename = alice.invoke_try("update_group_role", json!({ "groupId": group_id, "roleId": "admin", "name": "bosses" })).await;
    assert!(rename.is_err_and(|e| e.contains("role_built_in")));
    let delete = alice.invoke_try("delete_group_role", json!({ "groupId": group_id, "roleId": "admin" })).await;
    assert!(delete.is_err_and(|e| e.contains("role_built_in")));

    // The Members page's toggle and the Admin role are one thing.
    alice
        .invoke_json("set_member_role", json!({ "groupId": group_id, "userId": bob_id, "role": "member", "requesterId": alice_id }))
        .await;
    assert_eq!(members_of(&roles(&carol, &group_id).await, "admin"), vec![alice_id.clone()]);
    alice
        .invoke_json("set_group_role_members", json!({ "groupId": group_id, "roleId": "admin", "add": [carol_id], "remove": [] }))
        .await;
    alice
        .invoke_json("set_group_role_members", json!({ "groupId": group_id, "roleId": "admin", "add": [], "remove": [carol_id] }))
        .await;
    assert_eq!(members_of(&roles(&carol, &group_id).await, "admin"), vec![alice_id.clone()]);

    // #2580: a group always has an admin. The only one can't step down, by either write, and the
    // apps get `last_admin` to word it.
    let alone = alice
        .invoke_try("set_member_role", json!({ "groupId": group_id, "userId": alice_id, "role": "member", "requesterId": alice_id }))
        .await;
    assert!(alone.is_err_and(|e| e.contains("last_admin")));
    let alone = alice
        .invoke_try("set_group_role_members", json!({ "groupId": group_id, "roleId": "admin", "add": [], "remove": [alice_id] }))
        .await;
    assert!(alone.is_err_and(|e| e.contains("last_admin")));
    // Two admins demoting each other leave one.
    alice
        .invoke_json("set_group_role_members", json!({ "groupId": group_id, "roleId": "admin", "add": [bob_id], "remove": [] }))
        .await;
    bob.invoke_json("set_member_role", json!({ "groupId": group_id, "userId": alice_id, "role": "member", "requesterId": bob_id }))
        .await;
    let back = alice
        .invoke_try("set_member_role", json!({ "groupId": group_id, "userId": bob_id, "role": "member", "requesterId": alice_id }))
        .await;
    assert!(back.is_err(), "a demoted admin can't demote anyone");
    let last = bob
        .invoke_try("set_member_role", json!({ "groupId": group_id, "userId": bob_id, "role": "member", "requesterId": bob_id }))
        .await;
    assert!(last.is_err_and(|e| e.contains("last_admin")));
    assert_eq!(members_of(&roles(&carol, &group_id).await, "admin"), vec![bob_id.clone()]);
}
