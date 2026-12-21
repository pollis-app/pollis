//! Secret channels (#2555) over the real dispatch path: each one is its own MLS group whose
//! roster is its member list. Adding a member Welcomes their devices into it from that epoch;
//! leaving, or being removed from the group, rekeys it so the leaver's keys read nothing after.

use crate::harness::{steal_leaf, wipe, TestClient};
use serde_json::json;
use serial_test::serial;

fn in_tree(tree: &[(String, String)], user: &str) -> bool {
    tree.iter().any(|(u, _)| u == user)
}

/// Bring `who` into `group_id` through the invite flow.
async fn join(owner: &TestClient, who: &TestClient, group_id: &str) {
    owner.invite(group_id, &who.profile.as_ref().expect("signed up").username).await;
    let invite = who.first_pending_invite().await.expect("a pending invite");
    who.accept_invite(invite["id"].as_str().expect("invite id")).await;
    who.poll().await;
}

async fn create_secret(owner: &TestClient, group_id: &str, name: &str, members: &[&str]) -> String {
    let ch = owner
        .invoke_json(
            "create_channel",
            json!({
                "groupId": group_id,
                "name": name,
                "description": null,
                "channelType": "text",
                "creatorId": owner.user_id(),
                "visibility": "secret",
                "memberIds": members,
            }),
        )
        .await;
    assert_eq!(ch["visibility"], "secret");
    ch["id"].as_str().expect("channel id").to_string()
}

async fn add_members(who: &TestClient, channel_id: &str, members: &[&str]) {
    who.invoke_json(
        "add_secret_channel_members",
        json!({ "channelId": channel_id, "userIds": members, "requesterId": who.user_id() }),
    )
    .await;
}

async fn leave(who: &TestClient, channel_id: &str) {
    who.invoke_json(
        "leave_secret_channel",
        json!({ "channelId": channel_id, "userId": who.user_id() }),
    )
    .await;
}

fn contents(messages: &[serde_json::Value]) -> Vec<String> {
    messages
        .iter()
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .collect()
}

async fn lists(who: &TestClient, group_id: &str, channel_id: &str) -> bool {
    who.list_group_channels(group_id).await.iter().any(|c| c["id"] == channel_id)
}

/// Create with a member, add one, leave; history from the join; the leaver's keys go stale.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn create_add_and_leave_a_secret_channel() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let carol_id = carol.sign_up("carol@test.local").await.id;
    let group_id = alice.create_group("Secret Test").await;
    join(&alice, &bob, &group_id).await;
    join(&alice, &carol, &group_id).await;

    let secret = create_secret(&alice, &group_id, "plans", &[bob_id.as_str()]).await;
    bob.poll().await;
    assert!(lists(&alice, &group_id, &secret).await);
    assert!(lists(&bob, &group_id, &secret).await);
    assert!(!lists(&carol, &group_id, &secret).await, "a non-member never sees it");

    // Its own MLS group: the channel's members, not the group's.
    let tree = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(in_tree(&tree, &bob_id), "bob was Welcomed at create: {tree:?}");
    assert!(!in_tree(&tree, &carol_id), "carol is not in its tree");

    alice.send_channel_message(&secret, "before-carol").await;
    assert_eq!(contents(&bob.fetch_channel_messages(&secret).await), ["before-carol"]);
    assert!(carol.try_send_message(&secret, "let me in").await.is_err(), "a non-member cannot post");
    assert!(!contents(&carol.fetch_channel_messages(&secret).await).contains(&"before-carol".to_string()));

    // Any member may add anyone in the group; they read from the join on.
    add_members(&bob, &secret, &[carol_id.as_str()]).await;
    carol.poll().await;
    assert!(lists(&carol, &group_id, &secret).await);
    alice.send_channel_message(&secret, "with-carol").await;
    let seen = contents(&carol.fetch_channel_messages(&secret).await);
    assert!(seen.contains(&"with-carol".to_string()), "{seen:?}");
    assert!(
        !seen.contains(&"before-carol".to_string()),
        "history starts at the join, as on joining a group"
    );

    // Carol leaves: once the remove lands (the next sender stages it), her keys read nothing.
    bob.process_commits_for(&secret).await;
    let _ = carol.fetch_channel_messages(&secret).await;
    let stolen = steal_leaf(&carol).await;
    alice.send_channel_message(&secret, "carol-could-read").await;
    assert!(stolen.can_read(&secret, &secret, "carol-could-read").await, "control: the stolen leaf reads at its epoch");
    leave(&carol, &secret).await;
    assert!(!lists(&carol, &group_id, &secret).await);
    alice.send_channel_message(&secret, "after-carol").await;
    let tree = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(!in_tree(&tree, &carol_id), "the leave was committed before the seal: {tree:?}");
    assert!(
        !stolen.can_read(&secret, &secret, "after-carol").await,
        "a removed member's keys must not open anything sent after the removal"
    );
    bob.process_commits_for(&secret).await;
    assert!(contents(&bob.fetch_channel_messages(&secret).await).contains(&"after-carol".to_string()));

    // The last member out deletes it.
    leave(&bob, &secret).await;
    assert!(lists(&alice, &group_id, &secret).await);
    leave(&alice, &secret).await;
    assert!(!lists(&alice, &group_id, &secret).await);
    assert!(crate::harness::envelope_ciphertexts(&secret).await.is_empty(), "its history went with it");

    drop(stolen);
    drop(alice);
    drop(bob);
    drop(carol);
}

/// Removal from the group removes from every secret channel, and the channel rekeys.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn removal_from_the_group_rekeys_its_secret_channels() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let carol_id = carol.sign_up("carol@test.local").await.id;
    let group_id = alice.create_group("Cascade Test").await;
    join(&alice, &bob, &group_id).await;
    join(&alice, &carol, &group_id).await;
    // Carol is not in it, and as an admin learns only that it exists.
    alice.set_member_role(&group_id, &carol_id, "admin").await;

    let secret = create_secret(&bob, &group_id, "bob-and-alice", &[]).await;
    add_members(&bob, &secret, &[alice.user_id()]).await;
    alice.poll().await;
    alice.send_channel_message(&secret, "hello").await;
    let _ = bob.fetch_channel_messages(&secret).await;

    let groups = carol.invoke_json("list_user_groups_with_channels", json!({ "userId": carol.user_id() })).await;
    let g = groups.as_array().unwrap().iter().find(|g| g["id"] == group_id).unwrap().clone();
    assert_eq!(g["hidden_secret_channels"], json!([{ "id": secret, "name": null, "member_count": null }]));
    assert!(!g["channels"].as_array().unwrap().iter().any(|c| c["id"] == secret));

    let stolen = steal_leaf(&bob).await;
    alice.remove_member(&group_id, &bob_id).await;
    assert!(!bob.list_group_ids().await.contains(&group_id));
    alice.send_channel_message(&secret, "after-bob").await;
    let tree = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(!in_tree(&tree, &bob_id), "the cascade is committed before the next seal: {tree:?}");
    assert!(!stolen.can_read(&secret, &secret, "after-bob").await);

    // The admin who is not in it deletes it (policy `count`), without ever reading it.
    assert!(!contents(&carol.fetch_channel_messages(&secret).await).contains(&"hello".to_string()));
    carol
        .invoke_json("delete_channel", json!({ "channelId": secret, "requesterId": carol.user_id() }))
        .await;
    assert!(!lists(&alice, &group_id, &secret).await);

    drop(stolen);
    drop(alice);
    drop(bob);
    drop(carol);
}

async fn device_of(client: &TestClient) -> String {
    client.state.device_id.lock().await.clone().expect("a device id")
}

async fn set_caps(device_id: &str, caps: i64) {
    crate::harness::writable_remote()
        .await
        .conn()
        .await
        .unwrap()
        .execute("UPDATE user_device SET caps = ?2 WHERE device_id = ?1", libsql::params![device_id, caps])
        .await
        .unwrap();
}

/// #2555: a device on a build that cannot show secret channels is kept out of one (no Welcome,
/// no leaf); once it updates, the next reconcile adds it and it reads from then on.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn an_older_device_joins_a_secret_channel_once_it_updates() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let group_id = alice.create_group("Caps Test").await;
    join(&alice, &bob, &group_id).await;
    let bob2 = crate::harness::enroll_second_device(&bob, "bob@test.local").await;
    let bob2_device = device_of(&bob2).await;
    // bob's second device runs an older build.
    set_caps(&bob2_device, 0).await;
    let secret = create_secret(&alice, &group_id, "plans", &[bob_id.as_str()]).await;
    bob.poll().await;
    bob2.poll().await;
    let leaves = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(leaves.iter().any(|(u, d)| u == &bob_id && d != &bob2_device), "bob's current device is in: {leaves:?}");
    assert!(!leaves.iter().any(|(_, d)| d == &bob2_device), "the older device is not: {leaves:?}");
    alice.send_channel_message(&secret, "before-update").await;
    assert!(!contents(&bob2.fetch_channel_messages(&secret).await).contains(&"before-update".to_string()));

    // It updates: its devices' capability is what decides, so the next pass adds it.
    set_caps(&bob2_device, 1).await;
    alice.sweep().await;
    bob2.poll().await;
    let leaves = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(leaves.iter().any(|(_, d)| d == &bob2_device), "added once it updated: {leaves:?}");
    alice.send_channel_message(&secret, "after-update").await;
    assert!(contents(&bob2.fetch_channel_messages(&secret).await).contains(&"after-update".to_string()));

    drop(alice);
    drop(bob);
    drop(bob2);
}

// ── #2581: secret channels that follow a role ─────────────────────────────────────────────────

async fn make_role(admin: &TestClient, group_id: &str, name: &str, members: &[&str]) -> String {
    let role = admin
        .invoke_json(
            "create_group_role",
            json!({ "groupId": group_id, "name": name, "mentionable": true, "memberIds": members }),
        )
        .await;
    role["id"].as_str().expect("role id").to_string()
}

async fn role_members(admin: &TestClient, group_id: &str, role_id: &str, add: &[&str], remove: &[&str]) {
    admin
        .invoke_json(
            "set_group_role_members",
            json!({ "groupId": group_id, "roleId": role_id, "add": add, "remove": remove }),
        )
        .await;
}

async fn create_for_roles(owner: &TestClient, group_id: &str, name: &str, roles: &[&str]) -> String {
    let ch = owner
        .invoke_json(
            "create_channel",
            json!({
                "groupId": group_id,
                "name": name,
                "description": null,
                "creatorId": owner.user_id(),
                "visibility": "secret",
                "memberIds": [],
                "roleIds": roles,
            }),
        )
        .await;
    ch["id"].as_str().expect("channel id").to_string()
}

async fn set_roles(admin: &TestClient, channel_id: &str, roles: &[&str]) {
    admin
        .invoke_json(
            "set_secret_channel_roles",
            json!({ "channelId": channel_id, "roleIds": roles, "requesterId": admin.user_id() }),
        )
        .await;
}

/// What the app does on the group room's `membership_changed` wake (#2581): join the secret
/// channels the DS now lists this account in.
async fn group_wake(who: &TestClient, group_id: &str) {
    who.activate();
    pollis_lib::commands::groups::join_new_secret_channels(group_id.to_string(), who.user_id().to_string(), &who.state)
        .await;
}

async fn roster(who: &TestClient, channel_id: &str) -> serde_json::Value {
    who.invoke_json(
        "list_secret_channel_members",
        json!({ "channelId": channel_id, "requesterId": who.user_id() }),
    )
    .await
}

/// A role grant joins the channel from the joiner's own device, which reads what is sent from
/// then on; losing the role removes them (the next sender commits it, so their keys read nothing
/// after); a member added directly stays when the role goes.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_secret_channel_follows_its_role() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    let mut carol = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let carol_id = carol.sign_up("carol@test.local").await.id;
    let group_id = alice.create_group("Role Channel Test").await;
    join(&alice, &bob, &group_id).await;
    join(&alice, &carol, &group_id).await;

    let mods = make_role(&alice, &group_id, "mods", &[]).await;
    let secret = create_for_roles(&alice, &group_id, "mod-room", &[mods.as_str()]).await;
    add_members(&alice, &secret, &[bob_id.as_str()]).await;
    bob.poll().await;
    alice.send_channel_message(&secret, "before-carol").await;
    assert!(!lists(&carol, &group_id, &secret).await, "not in the role: not in the channel");

    // Given the role: listed, and her own device joins the channel's MLS group.
    role_members(&alice, &group_id, &mods, &[carol_id.as_str()], &[]).await;
    assert!(lists(&carol, &group_id, &secret).await);
    group_wake(&carol, &group_id).await;
    let tree = pollis_lib::commands::mls::local_tree_members(&carol.state, &secret).await;
    assert!(in_tree(&tree, &carol_id), "carol external-joined: {tree:?}");
    alice.send_channel_message(&secret, "with-carol").await;
    let seen = contents(&carol.fetch_channel_messages(&secret).await);
    assert!(seen.contains(&"with-carol".to_string()), "{seen:?}");
    assert!(!seen.contains(&"before-carol".to_string()), "history from the join (loss 1)");
    carol.send_channel_message(&secret, "carol-says").await;
    bob.process_commits_for(&secret).await;
    assert!(contents(&bob.fetch_channel_messages(&secret).await).contains(&"carol-says".to_string()));

    // The member list says who is there through the role.
    let list = roster(&alice, &secret).await;
    assert_eq!(list["role_ids"], json!([mods]));
    let entry = |id: &str| list["members"].as_array().unwrap().iter().find(|m| m["user_id"] == id).cloned().unwrap();
    assert_eq!(entry(&carol_id)["direct"], false);
    assert_eq!(entry(&carol_id)["role_ids"], json!([mods]));
    assert_eq!(entry(&bob_id)["direct"], true);

    // She cannot leave while the role keeps her in; she is told why.
    let refused = carol
        .invoke_try("leave_secret_channel", json!({ "channelId": secret, "userId": carol.user_id() }))
        .await;
    assert!(refused.is_err_and(|e| e.contains("secret_channel_through_role")), "a role holder cannot leave");

    // Losing the role: out, and once the next sender commits it her keys read nothing more.
    alice.process_commits_for(&secret).await;
    let _ = alice.fetch_channel_messages(&secret).await;
    let stolen = steal_leaf(&carol).await;
    alice.send_channel_message(&secret, "carol-could-read").await;
    assert!(stolen.can_read(&secret, &secret, "carol-could-read").await, "control: the stolen leaf reads at its epoch");
    role_members(&alice, &group_id, &mods, &[], &[carol_id.as_str()]).await;
    assert!(!lists(&carol, &group_id, &secret).await);
    alice.send_channel_message(&secret, "after-carol").await;
    let tree = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(!in_tree(&tree, &carol_id), "the removal was committed before the seal: {tree:?}");
    assert!(!stolen.can_read(&secret, &secret, "after-carol").await, "removed: nothing after reads");

    // Bob was added directly: the role going (him in it, then out) never removes him.
    role_members(&alice, &group_id, &mods, &[bob_id.as_str()], &[]).await;
    set_roles(&alice, &secret, &[]).await;
    assert!(lists(&bob, &group_id, &secret).await, "a direct member stays");
    alice.send_channel_message(&secret, "still-bob").await;
    bob.process_commits_for(&secret).await;
    assert!(contents(&bob.fetch_channel_messages(&secret).await).contains(&"still-bob".to_string()));

    drop(stolen);
    drop(alice);
    drop(bob);
    drop(carol);
}

/// An app that predates #2581 never runs the join on the group's wake: it is in the roster like
/// a direct member, so the next sender Welcomes it, and it reads from that epoch. The Admin role
/// works the same way, through promotion.
#[tokio::test(flavor = "multi_thread")]
#[serial]
async fn a_role_joiner_that_never_looks_is_added_by_the_next_sender() {
    wipe().await;
    let mut alice = TestClient::new().await;
    let mut bob = TestClient::new().await;
    alice.sign_up("alice@test.local").await;
    let bob_id = bob.sign_up("bob@test.local").await.id;
    let group_id = alice.create_group("Admin Channel Test").await;
    join(&alice, &bob, &group_id).await;

    let secret = create_for_roles(&alice, &group_id, "admins-only", &["admin"]).await;
    assert!(!lists(&bob, &group_id, &secret).await);
    alice.set_member_role(&group_id, &bob_id, "admin").await;
    assert!(lists(&bob, &group_id, &secret).await, "made an admin: in the Admin role's channel");
    // No group wake handled: alice's next send adds bob's device before it seals.
    alice.send_channel_message(&secret, "for-admins").await;
    let tree = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(in_tree(&tree, &bob_id), "the sender added him: {tree:?}");
    bob.poll().await;
    assert!(contents(&bob.fetch_channel_messages(&secret).await).contains(&"for-admins".to_string()));

    // No longer an admin: out. The channel room's `leave` wake is what any member device online
    // acts on, an app before #2581 included (the same handler a leave uses): it commits the
    // removal without waiting for anyone to send.
    alice.set_member_role(&group_id, &bob_id, "member").await;
    assert!(!lists(&bob, &group_id, &secret).await);
    alice.activate();
    pollis_lib::commands::mls::apply_membership_wake(&alice.state, &secret, alice.user_id(), true).await;
    let tree = pollis_lib::commands::mls::local_tree_members(&alice.state, &secret).await;
    assert!(!in_tree(&tree, &bob_id), "the leave wake committed the removal: {tree:?}");
    alice.send_channel_message(&secret, "after-demotion").await;
    assert!(!contents(&bob.fetch_channel_messages(&secret).await).contains(&"after-demotion".to_string()));

    drop(alice);
    drop(bob);
}
