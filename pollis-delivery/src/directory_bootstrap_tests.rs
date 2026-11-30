//! #2183 reads every listed DM's members in one query per BIND_CHUNK DMs
//! instead of one per DM. The bootstrap answer must be byte for byte what the
//! per-DM reads gave, member order included, for every shape: a group DM whose
//! members were added out of id order, a pending request, a DM with a blocked
//! user (hidden from the blocker, still listed for the blocked), a member with
//! no `users` row, more DMs than one read binds, and a caller with no DMs.
//! `legacy` below is the code as it was before, its SQL verbatim.

use super::*;

mod legacy {
    use super::super::*;

    pub(super) async fn dm_channels(
        conn: &Connection,
        user_id: &str,
        accepted: bool,
    ) -> anyhow::Result<Vec<DmChannelWire>> {
        let accepted_clause = if accepted {
            "dcm.accepted_at IS NOT NULL"
        } else {
            "dcm.accepted_at IS NULL"
        };
        let sql = format!(
            "SELECT dc.id, dc.created_by, dc.created_at \
             FROM dm_channel dc \
             JOIN dm_channel_member dcm ON dcm.dm_channel_id = dc.id \
             WHERE dcm.user_id = ?1 \
               AND {accepted_clause} \
               AND NOT EXISTS ( \
                 SELECT 1 FROM dm_channel_member other \
                 JOIN user_block ub ON ub.blocker_id = ?1 AND ub.blocked_id = other.user_id \
                 WHERE other.dm_channel_id = dc.id AND other.user_id <> ?1 \
               ) \
             ORDER BY dc.created_at DESC"
        );
        let mut rows = conn
            .query(&sql, libsql::params![user_id.to_string()])
            .await?;
        let mut shells: Vec<(String, String, String)> = Vec::new();
        while let Some(row) = rows.next().await? {
            shells.push((row.get(0)?, row.get(1)?, row.get(2)?));
        }
        drop(rows);

        let mut out = Vec::with_capacity(shells.len());
        for (id, created_by, created_at) in shells {
            let members = dm_members(conn, &id).await?;
            out.push(DmChannelWire {
                id,
                created_by,
                created_at,
                members,
            });
        }
        Ok(out)
    }
}

/// More DMs than one members read binds, so the batched read spans chunks.
const HOARDER_DMS: usize = BIND_CHUNK + 37;

async fn conn() -> (tempfile::TempDir, crate::db::Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = crate::db::Db::connect_local(dir.path().join("b.db").to_str().unwrap())
        .await
        .unwrap();
    let c = db.conn().await.unwrap();
    crate::db::apply_schema::single_db(&c).await.unwrap();
    let mut sql = String::from(
        "INSERT INTO users (id, email, username, avatar_url) VALUES ('alice', 'a@x', 'alice', 'av/a');
         INSERT INTO users (id, email, username) VALUES ('bob', 'b@x', 'bob');
         INSERT INTO users (id, email, username) VALUES ('carol', 'c@x', 'carol');
         INSERT INTO users (id, email, username) VALUES ('mallory', 'm@x', 'mallory');
         INSERT INTO users (id, email, username) VALUES ('zed', 'z@x', 'zed');
         INSERT INTO users (id, email, username) VALUES ('hoarder', 'h@x', 'hoarder');
         INSERT INTO users (id, email, username) VALUES ('nobody', 'n@x', 'nobody');
         UPDATE users SET preferred_name = 'Bob B' WHERE id = 'bob';
         -- d1: a group DM, members inserted out of id order.
         INSERT INTO conversation (id, kind) VALUES ('d1', 'dm');
         INSERT INTO dm_channel (id, created_by, created_at) VALUES ('d1', 'alice', '2026-01-04');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d1', 'zed', 'alice', '2026-01-04', '2026-01-05');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d1', 'alice', 'alice', '2026-01-04', '2026-01-04');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at) VALUES ('d1', 'bob', 'alice', '2026-01-04');
         -- d2: a request alice has not accepted.
         INSERT INTO conversation (id, kind) VALUES ('d2', 'dm');
         INSERT INTO dm_channel (id, created_by, created_at) VALUES ('d2', 'carol', '2026-01-03');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d2', 'carol', 'carol', '2026-01-03', '2026-01-03');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at) VALUES ('d2', 'alice', 'carol', '2026-01-03');
         -- d3: with mallory, whom alice blocks; d5: a request from mallory.
         INSERT INTO conversation (id, kind) VALUES ('d3', 'dm');
         INSERT INTO dm_channel (id, created_by, created_at) VALUES ('d3', 'mallory', '2026-01-02');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d3', 'mallory', 'mallory', '2026-01-02', '2026-01-02');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d3', 'alice', 'mallory', '2026-01-02', '2026-01-02');
         INSERT INTO conversation (id, kind) VALUES ('d5', 'dm');
         INSERT INTO dm_channel (id, created_by, created_at) VALUES ('d5', 'mallory', '2026-01-06');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d5', 'mallory', 'mallory', '2026-01-06', '2026-01-06');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at) VALUES ('d5', 'alice', 'mallory', '2026-01-06');
         INSERT INTO user_block (blocker_id, blocked_id) VALUES ('alice', 'mallory');
         -- d4: the other member has no users row.
         INSERT INTO conversation (id, kind) VALUES ('d4', 'dm');
         INSERT INTO dm_channel (id, created_by, created_at) VALUES ('d4', 'alice', '2026-01-01');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d4', 'alice', 'alice', '2026-01-01', '2026-01-01');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d4', 'ghost', 'alice', '2026-01-01', '2026-01-01');
         -- d6: bob and carol only; alice must never see it.
         INSERT INTO conversation (id, kind) VALUES ('d6', 'dm');
         INSERT INTO dm_channel (id, created_by, created_at) VALUES ('d6', 'bob', '2026-01-07');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d6', 'bob', 'bob', '2026-01-07', '2026-01-07');
         INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('d6', 'carol', 'bob', '2026-01-07', '2026-01-07');",
    );
    // hoarder: every tenth DM a request, every DM with one of the others;
    // ids out of creation order so neither order can stand in for the other.
    let others = ["bob", "carol", "zed", "mallory", "ghost"];
    for i in 0..HOARDER_DMS {
        let id = format!("h{:03}", (i * 7) % HOARDER_DMS);
        let other = others[i % others.len()];
        let hoarder_accepted = if i % 10 == 0 { "NULL" } else { "'2026-02-01'" };
        sql.push_str(&format!(
            "INSERT INTO conversation (id, kind) VALUES ('{id}', 'dm');
             INSERT INTO dm_channel (id, created_by, created_at) VALUES ('{id}', '{other}', '2026-02-01 00:{:02}:{:02}');
             INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('{id}', '{other}', '{other}', '2026-02-01', '2026-02-01');
             INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) VALUES ('{id}', 'hoarder', '{other}', '2026-02-01', {hoarder_accepted});",
            i / 60,
            i % 60,
        ));
    }
    c.execute_batch(&sql).await.unwrap();
    drop(c);
    (dir, db)
}

const CALLERS: [&str; 9] = [
    "alice", "bob", "carol", "mallory", "zed", "ghost", "hoarder", "nobody", "no-such-user",
];

#[tokio::test]
async fn the_batched_member_read_answers_exactly_as_before() {
    let (_dir, db) = conn().await;
    let conn = db.conn().await.unwrap();
    let mut compared = 0;
    for who in CALLERS {
        for accepted in [true, false] {
            let new = dm_channels(&conn, who, accepted).await.unwrap();
            let old = legacy::dm_channels(&conn, who, accepted).await.unwrap();
            assert_eq!(
                serde_json::to_string(&new).unwrap(),
                serde_json::to_string(&old).unwrap(),
                "{who}, accepted = {accepted}"
            );
            compared += 1;
        }
    }
    assert_eq!(compared, CALLERS.len() * 2);
}

/// No member of a DM the caller is not in is ever returned, and every DM the
/// caller is shown carries exactly that DM's rows.
#[tokio::test]
async fn only_the_callers_own_dms_are_read() {
    let (_dir, db) = conn().await;
    let conn = db.conn().await.unwrap();
    for who in CALLERS {
        for accepted in [true, false] {
            for dm in dm_channels(&conn, who, accepted).await.unwrap() {
                let ids: Vec<&str> = dm.members.iter().map(|m| m.user_id.as_str()).collect();
                assert!(ids.contains(&who), "{who} shown {} without being in it", dm.id);
                let mut rows = conn
                    .query(
                        "SELECT user_id FROM dm_channel_member WHERE dm_channel_id = ?1 ORDER BY user_id",
                        libsql::params![dm.id.clone()],
                    )
                    .await
                    .unwrap();
                let mut want = Vec::new();
                while let Some(r) = rows.next().await.unwrap() {
                    want.push(r.get::<String>(0).unwrap());
                }
                assert_eq!(ids, want, "{who}: {}", dm.id);
            }
        }
    }
}

/// The shapes the comparison above must have exercised, pinned so a fixture
/// change cannot quietly drop one.
#[tokio::test]
async fn the_fixture_covers_every_shape() {
    let (_dir, db) = conn().await;
    let conn = db.conn().await.unwrap();
    let ids = |v: &[DmChannelWire]| v.iter().map(|d| d.id.clone()).collect::<Vec<_>>();

    let alice = dm_channels(&conn, "alice", true).await.unwrap();
    assert_eq!(ids(&alice), ["d1", "d4"], "d3 hidden by alice's block");
    let members: Vec<&str> = alice[0].members.iter().map(|m| m.user_id.as_str()).collect();
    assert_eq!(members, ["alice", "bob", "zed"], "primary-key order, not insert order");
    assert_eq!(alice[0].members[1].preferred_name.as_deref(), Some("Bob B"));
    let ghost = &alice[1].members[1];
    assert_eq!(ghost.user_id, "ghost");
    assert!(ghost.username.is_none(), "a member with no users row still listed");

    let requests = dm_channels(&conn, "alice", false).await.unwrap();
    assert_eq!(ids(&requests), ["d2"], "d5 hidden by alice's block");

    let mallory = dm_channels(&conn, "mallory", true).await.unwrap();
    assert!(ids(&mallory).contains(&"d3".to_string()), "the block is not visible to mallory");

    let hoarder = dm_channels(&conn, "hoarder", true).await.unwrap();
    let hoarder_requests = dm_channels(&conn, "hoarder", false).await.unwrap();
    assert!(hoarder.len() > BIND_CHUNK, "spans two member reads");
    assert_eq!(hoarder.len() + hoarder_requests.len(), HOARDER_DMS);
    assert!(hoarder.iter().all(|d| d.members.len() == 2));

    assert!(dm_channels(&conn, "nobody", true).await.unwrap().is_empty());
}
