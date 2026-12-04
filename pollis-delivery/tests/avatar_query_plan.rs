//! The avatar reclaim's "is this key still referenced?" check must be an index
//! lookup on each table, not a read of every user and alias row (#2184).
//!
//! The plan is taken of the SQL the production code sends
//! (`aliases::AVATAR_KEY_REFERENCED_SQL`), on the real schema and indexes.

use pollis_delivery::aliases::AVATAR_KEY_REFERENCED_SQL;

mod common;

#[tokio::test]
async fn the_avatar_reference_check_searches_both_partial_indexes() {
    let db = common::TempDb::open("plan.db").await;
    let conn = db.conn().await.unwrap();
    pollis_delivery::db::apply_schema::single_db(&conn)
        .await
        .expect("schema");
    let mut rows = conn
        .query(
            &format!("EXPLAIN QUERY PLAN {AVATAR_KEY_REFERENCED_SQL}"),
            libsql::params!["avatars/u/key.png"],
        )
        .await
        .expect("explain");
    let mut details = Vec::new();
    while let Some(row) = rows.next().await.expect("row") {
        details.push(row.get::<String>(3).expect("detail"));
    }
    let plan = details.join(" | ");

    for (table, index) in [
        ("users", "idx_users_avatar_url"),
        ("group_alias", "idx_group_alias_avatar_url"),
    ] {
        assert!(
            plan.contains(&format!(
                "SEARCH {table} USING COVERING INDEX {index} (avatar_url=?)"
            )) || plan.contains(&format!(
                "SEARCH {table} USING INDEX {index} (avatar_url=?)"
            )),
            "{table} must be looked up through {index} (migration 000060). Plan:\n  {plan}"
        );
        assert!(
            !plan.contains(&format!("SCAN {table}")),
            "{table} is scanned. Plan:\n  {plan}"
        );
    }
}
