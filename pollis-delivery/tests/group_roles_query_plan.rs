//! Every query on the role tables (#294) is an index lookup, never a read of every role or
//! membership row: the SQL the DS sends (`roles::*_SQL`) and the statements inside the role
//! tables' triggers (migrations `000075_group_tags`, `000077_admin_role` and `000079_keep_an_admin`), planned on the real
//! schema and indexes. `group_tag` / `group_tag_member` hold the groups' own roles; the built-in
//! Admin role reads `groups` and `group_member` by their keys.

use pollis_delivery::roles as r;

mod common;

/// The tables (and the aliases the queries give them) that must never be scanned.
const GUARDED: &[&str] = &["group_tag", "group_tag_member", "t", "tm", "groups", "group_member", "gm", "dm"];

async fn plan(conn: &libsql::Connection, sql: &str) -> Vec<String> {
    let mut rows = conn
        .query(&format!("EXPLAIN QUERY PLAN {sql}"), ())
        .await
        .unwrap_or_else(|e| panic!("explain {sql}: {e}"));
    let mut details = Vec::new();
    while let Some(row) = rows.next().await.expect("row") {
        details.push(row.get::<String>(3).expect("detail"));
    }
    details
}

fn scans(details: &[String]) -> Vec<&String> {
    details
        .iter()
        .filter(|d| {
            let Some(rest) = d.strip_prefix("SCAN ") else {
                return false;
            };
            let table = rest.split_whitespace().next().unwrap_or("");
            GUARDED.contains(&table)
        })
        .collect()
}

/// The statements inside `sql`'s triggers, `NEW.x` / `OLD.x` as parameters, `RAISE`s left out.
fn trigger_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stmts: Vec<String> = Vec::new();
    for trigger in sql.split("CREATE TRIGGER").skip(1) {
        // A `WHEN` that reads a table runs as a query too.
        if let Some((head, _)) = trigger.split_once("BEGIN") {
            if let Some((_, when)) = head.split_once("\nWHEN ") {
                if when.contains("SELECT") {
                    stmts.push(format!("SELECT {}", when.trim()));
                }
            }
        }
        if let Some((_, body)) = trigger.split_once("BEGIN") {
            let body = body.split("END;").next().unwrap_or("");
            stmts.extend(body.split(';').map(str::to_string));
        }
    }
    {
        for stmt in &stmts {
            let stmt = stmt.trim();
            if stmt.is_empty() || stmt.contains("RAISE(") {
                continue;
            }
            let mut s = String::new();
            let mut rest = stmt;
            while let Some(i) = rest.find("NEW.").or_else(|| rest.find("OLD.")) {
                let i = [rest.find("NEW."), rest.find("OLD.")].into_iter().flatten().min().unwrap_or(i);
                s.push_str(&rest[..i]);
                s.push('?');
                let tail = &rest[i + 4..];
                let end = tail.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(tail.len());
                rest = &tail[end..];
            }
            s.push_str(rest);
            out.push(s);
        }
    }
    out
}

#[tokio::test]
async fn no_role_query_or_trigger_reads_every_role_or_membership_row() {
    let db = common::TempDb::open("roles-plan.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn).await.expect("schema");

    let mut queries: Vec<(String, String)> = [
        ("roles of a group", r::ROLES_OF_GROUP_SQL),
        ("a group's role members", r::ROLE_MEMBERS_OF_GROUP_SQL),
        ("a role's group", r::ROLE_GROUP_SQL),
        ("the name-taken check", r::NAME_TAKEN_SQL),
        ("a create retried", r::SAME_ROLE_SQL),
        ("the group's role count", r::ROLE_COUNT_SQL),
        ("the Discord role lookup", r::DISCORD_ROLE_TAKEN_SQL),
        ("a claim's roles", r::ADMIT_FROM_DISCORD_SQL),
        ("add a member", r::INSERT_MEMBER_SQL),
        ("remove a member", r::REMOVE_MEMBER_SQL),
        ("rename", r::RENAME_ROLE_SQL),
        ("who may mention", r::SET_ROLE_MENTIONABLE_SQL),
        ("delete a role's members", r::DELETE_ROLE_MEMBERS_SQL),
        ("delete a role", r::DELETE_ROLE_SQL),
        ("a user's roles in a group (leave)", r::LEAVE_ROLES_IN_GROUP_SQL),
        ("a role change on Discord", r::DISCORD_ROWS_LEFT_SQL),
        ("the claimed member", r::CLAIMED_MEMBER_SQL),
        ("group teardown: members", r::PURGE_GROUP_ROLE_MEMBERS_SQL),
        ("group teardown: roles", r::PURGE_GROUP_ROLES_SQL),
        ("account deletion: memberships", r::PURGE_USER_ROLE_MEMBERS_SQL),
        ("account deletion: creator", r::PURGE_USER_ROLE_CREATOR_SQL),
        ("account deletion: adder", r::PURGE_USER_ROLE_ADDER_SQL),
        ("the Admin role's members", r::ADMIN_ROLE_MEMBERS_SQL),
        ("who may mention @admin", r::ADMIN_ROLE_MENTIONABLE_SQL),
        ("set who may mention @admin", r::SET_ADMIN_ROLE_MENTIONABLE_SQL),
    ]
    .into_iter()
    .map(|(n, s)| (n.to_string(), s.to_string()))
    .collect();
    for (version, _, sql) in pollis_schema::POST_BASELINE_MIGRATIONS {
        if *version == 75 || *version == 77 || *version == 79 {
            for (i, stmt) in trigger_statements(sql).into_iter().enumerate() {
                queries.push((format!("migration {version} trigger statement {i}"), stmt));
            }
        }
    }
    assert!(
        queries.iter().any(|(n, s)| n.starts_with("migration 75") && s.contains("DELETE FROM group_tag_member")),
        "the leave trigger is among them"
    );
    assert!(
        queries.iter().any(|(n, s)| n.starts_with("migration 79") && s.contains("FROM group_member")),
        "the keep-an-admin check (#2580) is among them"
    );

    // The check itself catches a scan: no index covers `mentionable`.
    assert!(
        !scans(&plan(&conn, "SELECT id FROM group_tag t WHERE t.mentionable = 1").await).is_empty(),
        "a scan must be seen"
    );

    let mut failures = Vec::new();
    for (name, sql) in &queries {
        let details = plan(&conn, sql).await;
        let scanned = scans(&details);
        if !scanned.is_empty() {
            failures.push(format!("{name}: {scanned:?}\n    {sql}\n    plan: {}", details.join(" | ")));
        }
    }
    assert!(failures.is_empty(), "full scans on the role tables:\n{}", failures.join("\n"));
}
