//! Group roles (#294): who may make and change them, who may be in one, how long a membership
//! lasts, and how a Discord move's roles fill them (claims, and role changes while live).

use libsql::Connection;
use pollis_api::discord_claim::{Attestation, GuildProof};
use pollis_api::groups::{DeleteGroupBody, LeaveGroupBody, RemoveMemberBody};
use pollis_api::groups::SetMemberRoleBody;
use pollis_api::roles::{
    CreateGroupRoleBody, DeleteGroupRoleBody, GroupRoleMembersBody, RelayMemberRolesBody, UpdateGroupRoleBody,
    ADMIN_ROLE_ID,
};
use pollis_delivery::groups::{apply_delete_group, apply_leave_group, apply_remove_member, apply_set_member_role};
use pollis_delivery::roles::{
    apply_create_role, apply_delete_role, apply_discord_proof, apply_member_roles, apply_set_members,
    apply_update_role, forget_discord_members, list_roles, roles_answer, ADMIN_ROLE_BUILT_IN, ROLE_NAME_INVALID, ROLE_NAME_TAKEN,
};
use pollis_delivery::writes::WriteOutcome;

async fn conn() -> Connection {
    let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
    let c = db.connect().unwrap();
    // Production parity: Turso runs with foreign keys off.
    c.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&c).await.unwrap();
    for sql in [
        "INSERT INTO users (id, email, username, account_id_pub) VALUES ('ann', 'a@x.com', 'ann', X'01')",
        "INSERT INTO users (id, email, username, account_id_pub) VALUES ('bo', 'b@x.com', 'bo', X'01')",
        "INSERT INTO users (id, email, username, account_id_pub) VALUES ('cy', 'c@x.com', 'cy', X'01')",
        "INSERT INTO users (id, email, username, account_id_pub) VALUES ('out', 'o@x.com', 'out', X'01')",
        "INSERT INTO conversation (id, kind) VALUES ('g1', 'group')",
        "INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'One', 'ann')",
        "INSERT INTO conversation (id, kind) VALUES ('g2', 'group')",
        "INSERT INTO groups (id, name, owner_id) VALUES ('g2', 'Two', 'out')",
        "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'ann', 'admin')",
        "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'bo', 'member')",
        "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'cy', 'member')",
        "INSERT INTO group_member (group_id, user_id, role) VALUES ('g2', 'out', 'admin')",
    ] {
        c.execute(sql, ()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    c
}

fn create(id: &str, name: &str, by: &str, members: &[&str]) -> CreateGroupRoleBody {
    CreateGroupRoleBody {
        id: id.into(),
        group_id: "g1".into(),
        name: name.into(),
        mentionable: true,
        discord_role_id: None,
        member_ids: members.iter().map(|s| s.to_string()).collect(),
        requester_id: Some(by.into()),
    }
}

async fn make(c: &Connection, body: CreateGroupRoleBody) -> WriteOutcome {
    let by = body.requester_id.clone().unwrap();
    apply_create_role(c, Some(&by), &body).await.unwrap()
}

async fn members_of(c: &Connection, tag: &str) -> Vec<String> {
    list_roles(c, "g1")
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == tag)
        .map(|t| t.member_ids)
        .unwrap_or_default()
}

fn members(tag: &str, add: &[&str], remove: &[&str], by: &str) -> GroupRoleMembersBody {
    GroupRoleMembersBody {
        group_id: "g1".into(),
        role_id: tag.into(),
        add: add.iter().map(|s| s.to_string()).collect(),
        remove: remove.iter().map(|s| s.to_string()).collect(),
        requester_id: Some(by.into()),
    }
}

#[tokio::test]
async fn only_an_admin_makes_a_tag_and_only_group_members_join_it() {
    let c = conn().await;
    assert!(matches!(make(&c, create("t1", "mods", "bo", &[])).await, WriteOutcome::Forbidden));
    assert!(matches!(make(&c, create("t1", "mods", "ann", &["out"])).await, WriteOutcome::Forbidden));
    assert!(matches!(make(&c, create("t1", "mods", "ann", &["bo"])).await, WriteOutcome::Ok));
    assert_eq!(members_of(&c, "t1").await, vec!["bo".to_string()]);
    // A retry of the same create succeeds; another role by the name, or a bad name, is refused.
    assert!(matches!(make(&c, create("t1", "mods", "ann", &[])).await, WriteOutcome::Ok));
    assert!(matches!(make(&c, create("t2", "mods", "ann", &[])).await, WriteOutcome::Invalid(ROLE_NAME_TAKEN)));
    for bad in ["Mods", "raid team", "all", "-x", "", "admin", "admins"] {
        assert!(matches!(make(&c, create("t3", bad, "ann", &[])).await, WriteOutcome::Invalid(ROLE_NAME_INVALID)), "{bad}");
    }
    // Adding someone from outside the group is refused whole.
    let o = apply_set_members(&c, Some("ann"), &members("t1", &["cy", "out"], &[], "ann")).await.unwrap().0;
    assert!(matches!(o, WriteOutcome::Forbidden));
    assert_eq!(members_of(&c, "t1").await, vec!["bo".to_string()]);
}

/// The invariant at the lowest layer: the schema itself refuses a member from outside the
/// group, a name that breaks the rule, two roles of one name, and a role moving groups.
#[tokio::test]
async fn the_schema_refuses_an_outsider_a_bad_name_a_duplicate_and_a_move() {
    let c = conn().await;
    make(&c, create("t1", "mods", "ann", &[])).await;
    assert!(c
        .execute("INSERT INTO group_tag_member (tag_id, user_id, added_by) VALUES ('t1', 'out', 'ann')", ())
        .await
        .is_err());
    for bad in ["Mods", "a b", "-x", "x-", "all", "everyone", "admin", "admins", "", "a@b", &"a".repeat(33)] {
        assert!(
            c.execute(
                "INSERT INTO group_tag (id, group_id, name, created_by) VALUES ('t9', 'g1', ?1, 'ann')",
                libsql::params![bad.to_string()],
            )
            .await
            .is_err(),
            "{bad}"
        );
    }
    assert!(c
        .execute("INSERT INTO group_tag (id, group_id, name, created_by) VALUES ('t9', 'g1', 'mods', 'ann')", ())
        .await
        .is_err());
    assert!(c.execute("UPDATE group_tag SET group_id = 'g2' WHERE id = 't1'", ()).await.is_err());
    // Migration 000077: no rename onto the built-in Admin role's name, nor its plural.
    for reserved in ["admin", "admins"] {
        assert!(
            c.execute("UPDATE group_tag SET name = ?1 WHERE id = 't1'", libsql::params![reserved.to_string()])
                .await
                .is_err(),
            "{reserved}"
        );
    }
    // Who may mention @admin is 0 or 1, nothing else.
    assert!(c.execute("UPDATE groups SET admin_role_mentionable = 2 WHERE id = 'g1'", ()).await.is_err());
}

/// The built-in Admin role (#294): listed first, its members the group's admins, only admins may
/// mention it until an admin says otherwise; never renamed, deleted or filled through the role
/// writes, and the set-member-role write (the Members page's toggle) is what changes its people.
#[tokio::test]
async fn the_admin_role_is_built_in_and_follows_the_groups_admins() {
    let c = conn().await;
    make(&c, create("t1", "mods", "ann", &[])).await;
    let roles = list_roles(&c, "g1").await.unwrap();
    let admin = &roles[0];
    assert_eq!((admin.id.as_str(), admin.name.as_str(), admin.builtin), (ADMIN_ROLE_ID, "admin", true));
    assert_eq!(admin.member_ids, vec!["ann".to_string()]);
    assert!(!admin.mentionable, "only admins may mention @admin by default");
    assert!(!roles[1].builtin);

    // The Members page's toggle is the Admin role's add and remove.
    let promote = |role: &str, by: &str| SetMemberRoleBody {
        group_id: "g1".into(),
        user_id: "bo".into(),
        role: role.into(),
        requester_id: Some(by.into()),
    };
    assert!(matches!(apply_set_member_role(&c, Some("ann"), &promote("admin", "ann")).await.unwrap(), WriteOutcome::Ok));
    let mut now = members_of(&c, ADMIN_ROLE_ID).await;
    now.sort();
    assert_eq!(now, vec!["ann".to_string(), "bo".to_string()]);
    assert!(matches!(apply_set_member_role(&c, Some("ann"), &promote("member", "ann")).await.unwrap(), WriteOutcome::Ok));
    assert_eq!(members_of(&c, ADMIN_ROLE_ID).await, vec!["ann".to_string()]);
    // Another group's admins are not this group's.
    assert!(!members_of(&c, ADMIN_ROLE_ID).await.contains(&"out".to_string()));

    // Who may mention it: an admin of the group changes it, nobody else.
    let mention = |on: bool, by: &str, group: &str| UpdateGroupRoleBody {
        group_id: group.into(),
        role_id: ADMIN_ROLE_ID.into(),
        name: None,
        mentionable: Some(on),
        requester_id: Some(by.into()),
    };
    assert!(matches!(apply_update_role(&c, Some("bo"), &mention(true, "bo", "g1")).await.unwrap().0, WriteOutcome::Forbidden));
    assert!(matches!(apply_update_role(&c, Some("out"), &mention(true, "out", "g1")).await.unwrap().0, WriteOutcome::Forbidden));
    let (o, group) = apply_update_role(&c, Some("ann"), &mention(true, "ann", "g1")).await.unwrap();
    assert!(matches!(o, WriteOutcome::Ok) && group.as_deref() == Some("g1"));
    assert!(list_roles(&c, "g1").await.unwrap()[0].mentionable);
    assert!(!list_roles(&c, "g2").await.unwrap()[0].mentionable, "each group's own setting");

    // Never renamed, deleted or filled through the role writes.
    let rename = UpdateGroupRoleBody { name: Some("bosses".into()), ..mention(true, "ann", "g1") };
    assert!(matches!(apply_update_role(&c, Some("ann"), &rename).await.unwrap().0, WriteOutcome::Invalid(ADMIN_ROLE_BUILT_IN)));
    let del = DeleteGroupRoleBody { group_id: "g1".into(), role_id: ADMIN_ROLE_ID.into(), requester_id: Some("ann".into()) };
    assert!(matches!(apply_delete_role(&c, Some("ann"), &del).await.unwrap().0, WriteOutcome::Invalid(ADMIN_ROLE_BUILT_IN)));
    let fill = members(ADMIN_ROLE_ID, &["cy"], &[], "ann");
    assert!(matches!(apply_set_members(&c, Some("ann"), &fill).await.unwrap().0, WriteOutcome::Invalid(ADMIN_ROLE_BUILT_IN)));
    assert_eq!(members_of(&c, ADMIN_ROLE_ID).await, vec!["ann".to_string()]);
    // A role of another group is never reached through this one.
    let mut theirs = create("t_other", "crew", "out", &[]);
    theirs.group_id = "g2".into();
    assert!(matches!(make(&c, theirs).await, WriteOutcome::Ok));
    let across = UpdateGroupRoleBody { role_id: "t_other".into(), name: Some("ours".into()), mentionable: None, ..mention(true, "ann", "g1") };
    assert!(matches!(apply_update_role(&c, Some("ann"), &across).await.unwrap().0, WriteOutcome::Forbidden));
    // And no role takes the Admin role's id.
    assert!(matches!(make(&c, create(ADMIN_ROLE_ID, "bosses", "ann", &[])).await, WriteOutcome::Invalid(_)));
}

#[tokio::test]
async fn rename_mentionable_members_and_delete_are_admin_only() {
    let c = conn().await;
    make(&c, create("t1", "mods", "ann", &["bo"])).await;
    let update = UpdateGroupRoleBody {
        group_id: "g1".into(),
        role_id: "t1".into(),
        name: Some("moderators".into()),
        mentionable: Some(false),
        requester_id: Some("bo".into()),
    };
    assert!(matches!(apply_update_role(&c, Some("bo"), &update).await.unwrap().0, WriteOutcome::Forbidden));
    let update = UpdateGroupRoleBody { requester_id: Some("ann".into()), ..update };
    assert!(matches!(apply_update_role(&c, Some("ann"), &update).await.unwrap().0, WriteOutcome::Ok));
    let tags = list_roles(&c, "g1").await.unwrap();
    assert_eq!((tags[1].name.as_str(), tags[1].mentionable), ("moderators", false));

    assert!(matches!(apply_set_members(&c, Some("bo"), &members("t1", &["cy"], &[], "bo")).await.unwrap().0, WriteOutcome::Forbidden));
    assert!(matches!(apply_set_members(&c, Some("ann"), &members("t1", &["cy", "ann"], &["bo"], "ann")).await.unwrap().0, WriteOutcome::Ok));
    let mut now = members_of(&c, "t1").await;
    now.sort();
    assert_eq!(now, vec!["ann".to_string(), "cy".to_string()]);

    let del = |by: &str| DeleteGroupRoleBody { group_id: "g1".into(), role_id: "t1".into(), requester_id: Some(by.into()) };
    assert!(matches!(apply_delete_role(&c, Some("bo"), &del("bo")).await.unwrap().0, WriteOutcome::Forbidden));
    assert!(matches!(apply_delete_role(&c, Some("ann"), &del("ann")).await.unwrap().0, WriteOutcome::Ok));
    let left: Vec<String> = list_roles(&c, "g1").await.unwrap().into_iter().map(|r| r.id).collect();
    assert_eq!(left, vec![ADMIN_ROLE_ID.to_string()], "only the built-in Admin role is left");
    let left = pollis_delivery::util::query_strings(&c, "SELECT user_id FROM group_tag_member", ()).await.unwrap();
    assert!(left.is_empty(), "a deleted tag takes its members with it");
    // Deleting it again is a success.
    assert!(matches!(apply_delete_role(&c, Some("ann"), &del("ann")).await.unwrap().0, WriteOutcome::Ok));
}

#[tokio::test]
async fn the_read_is_for_current_members_only() {
    let c = conn().await;
    make(&c, create("t1", "mods", "ann", &["bo"])).await;
    let ok = roles_answer(&c, "g1", "bo").await.unwrap();
    assert!(ok.authorized);
    assert_eq!(ok.roles[1].member_ids, vec!["bo".to_string()]);
    let outside = roles_answer(&c, "g1", "out").await.unwrap();
    assert!(!outside.authorized && outside.roles.is_empty());
}

#[tokio::test]
async fn leaving_or_removal_from_the_group_leaves_its_tags_and_the_group_takes_them_with_it() {
    let c = conn().await;
    make(&c, create("t1", "mods", "ann", &["bo", "cy"])).await;
    let (o, _) = apply_leave_group(&c, Some("bo"), &LeaveGroupBody { group_id: "g1".into(), user_id: Some("bo".into()) })
        .await
        .unwrap();
    assert!(matches!(o, WriteOutcome::Ok));
    let o = apply_remove_member(
        &c,
        Some("ann"),
        &RemoveMemberBody { group_id: "g1".into(), user_id: "cy".into(), requester_id: Some("ann".into()) },
    )
    .await
    .unwrap();
    assert!(matches!(o, WriteOutcome::Ok));
    assert!(members_of(&c, "t1").await.is_empty());
    // A rejoin does not bring a role membership back.
    c.execute("INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'bo', 'member')", ()).await.unwrap();
    assert!(members_of(&c, "t1").await.is_empty());

    apply_delete_group(&c, Some("ann"), &DeleteGroupBody { group_id: "g1".into(), requester_id: Some("ann".into()) })
        .await
        .unwrap();
    let rows = pollis_delivery::util::query_strings(&c, "SELECT id FROM group_tag", ()).await.unwrap();
    assert!(rows.is_empty(), "the group's tags go with it");
}

async fn seed_move(c: &Connection) {
    c.execute("INSERT INTO discord_move (group_id, state, guild_id, server_name, writer_hash) VALUES ('g1', 'live', '555', 'S', ?1)",
        libsql::params!["a".repeat(64)],
    )
        .await
        .unwrap();
    for (id, name, role) in [("t_mod", "mods", "301"), ("t_raid", "raid", "302")] {
        let mut body = create(id, name, "ann", &[]);
        body.discord_role_id = Some(role.into());
        assert!(matches!(make(c, body).await, WriteOutcome::Ok));
    }
}

fn attestation(discord_user_id: &str, roles: &[&str]) -> Attestation {
    Attestation {
        kid: "k".into(),
        discord_user_id: discord_user_id.into(),
        n: "n".into(),
        iat: 0,
        guild: Some(GuildProof {
            id: "555".into(),
            manage: false,
            channels: Vec::new(),
            roles: roles.iter().map(|s| s.to_string()).collect(),
            profile: None,
        }),
    }
}

#[tokio::test]
async fn a_discord_role_tag_needs_a_move_and_is_one_per_role() {
    let c = conn().await;
    let mut body = create("t1", "mods", "ann", &[]);
    body.discord_role_id = Some("301".into());
    assert!(matches!(make(&c, body).await, WriteOutcome::Forbidden));
    seed_move(&c).await;
    let mut again = create("t9", "mods-again", "ann", &[]);
    again.discord_role_id = Some("301".into());
    assert!(matches!(make(&c, again).await, WriteOutcome::Invalid(_)));
}

/// A claim's roles put its holder in those roles; a role change on Discord moves only the rows
/// Discord made (an admin's own add stands); after Finish or Undo nothing follows any more.
#[tokio::test]
async fn claimed_roles_fill_tags_and_live_role_changes_follow_discord_only() {
    let c = conn().await;
    seed_move(&c).await;
    assert!(apply_discord_proof(&c, "g1", "bo", &attestation("9001", &["301", "302", "399"])).await.unwrap());
    assert_eq!(members_of(&c, "t_mod").await, vec!["bo".to_string()]);
    assert_eq!(members_of(&c, "t_raid").await, vec!["bo".to_string()]);

    // The admin adds Bo to @raid themself: that row is no longer Discord's to take away.
    apply_set_members(&c, Some("ann"), &members("t_raid", &["bo"], &[], "ann")).await.unwrap();

    let roles = |r: &[&str]| RelayMemberRolesBody {
        group_id: "g1".into(),
        discord_user_id: "9001".into(),
        roles: r.iter().map(|s| s.to_string()).collect(),
    };
    assert!(apply_member_roles(&c, &roles(&[])).await.unwrap());
    assert!(members_of(&c, "t_mod").await.is_empty());
    assert_eq!(members_of(&c, "t_raid").await, vec!["bo".to_string()]);
    assert!(apply_member_roles(&c, &roles(&["301"])).await.unwrap());
    assert_eq!(members_of(&c, "t_mod").await, vec!["bo".to_string()]);

    // An account nobody claimed changes nothing.
    let stranger = RelayMemberRolesBody { group_id: "g1".into(), discord_user_id: "9002".into(), roles: vec!["302".into()] };
    assert!(!apply_member_roles(&c, &stranger).await.unwrap());

    // A member removed from the group is forgotten with it.
    apply_discord_proof(&c, "g1", "cy", &attestation("9003", &["302"])).await.unwrap();
    apply_remove_member(&c, Some("ann"), &RemoveMemberBody { group_id: "g1".into(), user_id: "cy".into(), requester_id: Some("ann".into()) })
        .await
        .unwrap();
    let remembered = pollis_delivery::util::query_strings(&c, "SELECT user_id FROM discord_move_member WHERE user_id = 'cy'", ()).await.unwrap();
    assert!(remembered.is_empty());

    // Finish forgets who claimed what: no later role change reaches the roles.
    forget_discord_members(&c, "g1").await.unwrap();
    assert!(!apply_member_roles(&c, &roles(&[])).await.unwrap());
    assert_eq!(members_of(&c, "t_mod").await, vec!["bo".to_string()]);
}

#[tokio::test]
async fn account_deletion_removes_every_row_naming_the_account() {
    let c = conn().await;
    seed_move(&c).await;
    apply_discord_proof(&c, "g1", "bo", &attestation("9001", &["301"])).await.unwrap();
    pollis_delivery::teardown::purge_user_rows(&c, "bo").await.unwrap();
    for sql in [
        "SELECT user_id FROM group_tag_member WHERE user_id = 'bo'",
        "SELECT user_id FROM discord_move_member WHERE user_id = 'bo'",
    ] {
        assert!(pollis_delivery::util::query_strings(&c, sql, ()).await.unwrap().is_empty(), "{sql}");
    }
}

#[tokio::test]
async fn a_group_always_keeps_an_admin() {
    let c = conn().await;
    let set = |group: &str, who: &str, role: &str, by: &str| SetMemberRoleBody {
        group_id: group.into(),
        user_id: who.into(),
        role: role.into(),
        requester_id: Some(by.into()),
    };
    // The only admin can't step down.
    assert!(matches!(
        apply_set_member_role(&c, Some("ann"), &set("g1", "ann", "member", "ann")).await.unwrap(),
        WriteOutcome::Invalid(pollis_api::groups::LAST_ADMIN)
    ));
    assert_eq!(members_of(&c, ADMIN_ROLE_ID).await, vec!["ann".to_string()]);

    // Two admins demoting each other: the first lands, the second is refused.
    assert!(matches!(apply_set_member_role(&c, Some("ann"), &set("g1", "bo", "admin", "ann")).await.unwrap(), WriteOutcome::Ok));
    assert!(matches!(apply_set_member_role(&c, Some("bo"), &set("g1", "ann", "member", "bo")).await.unwrap(), WriteOutcome::Ok));
    assert!(matches!(
        apply_set_member_role(&c, Some("bo"), &set("g1", "bo", "member", "bo")).await.unwrap(),
        WriteOutcome::Invalid(pollis_api::groups::LAST_ADMIN)
    ));
    assert_eq!(members_of(&c, ADMIN_ROLE_ID).await, vec!["bo".to_string()]);

    // The schema holds it under any write, not only this endpoint.
    let raw = c
        .execute("UPDATE group_member SET role = 'member' WHERE group_id = 'g1' AND user_id = 'bo'", ())
        .await;
    assert!(raw.unwrap_err().to_string().contains("last_admin"));
    // One statement demoting every admin at once is refused as a whole.
    c.execute("UPDATE group_member SET role = 'admin' WHERE group_id = 'g1' AND user_id = 'cy'", ()).await.unwrap();
    assert!(c.execute("UPDATE group_member SET role = 'member' WHERE group_id = 'g1'", ()).await.is_err());
    let mut admins = members_of(&c, ADMIN_ROLE_ID).await;
    admins.sort();
    assert_eq!(admins, vec!["bo".to_string(), "cy".to_string()]);
    // With another admin left, stepping down lands.
    assert!(matches!(apply_set_member_role(&c, Some("cy"), &set("g1", "cy", "member", "cy")).await.unwrap(), WriteOutcome::Ok));

    // Each group counts its own admins.
    assert!(matches!(
        apply_set_member_role(&c, Some("out"), &set("g2", "out", "member", "out")).await.unwrap(),
        WriteOutcome::Invalid(pollis_api::groups::LAST_ADMIN)
    ));
    // Deleting the group (rows go, none is demoted) still works for its only admin.
    apply_delete_group(&c, Some("out"), &DeleteGroupBody { group_id: "g2".into(), requester_id: Some("out".into()) })
        .await
        .unwrap();
    assert!(pollis_delivery::util::query_strings(&c, "SELECT user_id FROM group_member WHERE group_id = 'g2'", ())
        .await
        .unwrap()
        .is_empty());
}
