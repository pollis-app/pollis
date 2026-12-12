//! Channel slugs (#2523): the DS is the only writer, so it is the one place a
//! slug is chosen. The derivation is `pollis_api::channel_slug`, shared with
//! the clients and the Discord importer; the shape and per-group uniqueness are
//! enforced by migration `000067` (a CHECK and a UNIQUE index).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use libsql::Connection;
use pollis_api::channel_slug::{derive_channel_slug, unique_channel_slug};

/// The slugs the group's channels already hold, except `except_id`'s (the
/// channel being renamed keeps its own slug if its new name still derives to
/// it).
async fn taken_slugs(
    conn: &Connection,
    group_id: &str,
    except_id: Option<&str>,
) -> anyhow::Result<HashSet<String>> {
    let mut rows = conn
        .query(
            "SELECT slug FROM channels WHERE group_id = ?1 AND slug IS NOT NULL AND id <> ?2",
            libsql::params![group_id.to_string(), except_id.unwrap_or("").to_string()],
        )
        .await?;
    let mut out = HashSet::new();
    while let Some(row) = rows.next().await? {
        out.insert(row.get::<String>(0)?);
    }
    Ok(out)
}

/// The slug a channel named `name` gets in `group_id`: derived, then suffixed
/// past the group's other channels. Call inside the write transaction that
/// stores it, so no concurrent write can take it in between (the UNIQUE index
/// would refuse that write anyway).
pub(crate) async fn assign_slug(
    conn: &Connection,
    group_id: &str,
    name: &str,
    except_id: Option<&str>,
) -> anyhow::Result<String> {
    let taken = taken_slugs(conn, group_id, except_id).await?;
    Ok(unique_channel_slug(&derive_channel_slug(name), |s| taken.contains(s)))
}

/// Give every channel without a slug one, group by group, in one write
/// transaction per group. Within a group, colliding names are settled in
/// `created_at` order (then id): the oldest gets the bare slug, the next `-2`,
/// and so on, past any slug the group already holds. Returns how many rows
/// were filled. Idempotent: a second run finds nothing to do.
pub async fn backfill_channel_slugs(conn: &Connection) -> anyhow::Result<usize> {
    let mut pending: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    {
        let mut rows = conn
            .query(
                "SELECT group_id, id, name FROM channels WHERE slug IS NULL \
                 ORDER BY group_id, created_at, id",
                (),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            pending
                .entry(row.get::<String>(0)?)
                .or_default()
                .push((row.get::<String>(1)?, row.get::<String>(2)?));
        }
    }
    let mut filled = 0;
    for (group_id, channels) in pending {
        let tx = crate::db::write_tx(conn).await?;
        let mut taken = taken_slugs(&tx, &group_id, None).await?;
        for (id, name) in channels {
            let slug = unique_channel_slug(&derive_channel_slug(&name), |s| taken.contains(s));
            // `slug IS NULL` again: a create or rename since the read above
            // already chose one.
            let n = tx
                .execute(
                    "UPDATE channels SET slug = ?1 WHERE id = ?2 AND slug IS NULL",
                    libsql::params![slug.clone(), id],
                )
                .await?;
            filled += n as usize;
            taken.insert(slug);
        }
        tx.commit().await?;
    }
    Ok(filled)
}

/// Run [`backfill_channel_slugs`] once at boot, in the background. Rows an
/// older DS created before this one started are filled here; after that every
/// write path sets the slug itself.
pub fn spawn_boot_backfill(db: Arc<crate::db::Db>) {
    tokio::spawn(async move {
        let run = async {
            let conn = db.conn().await?;
            backfill_channel_slugs(&conn).await
        };
        match run.await {
            Ok(0) => {}
            Ok(n) => tracing::info!("channel slug backfill: filled {n} channel(s)"),
            Err(e) => tracing::warn!("channel slug backfill failed: {e}"),
        }
    });
}
