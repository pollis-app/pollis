//! Imported authors' server profiles (#1180, `docs/discord-move.md` → "Imported authors"): the
//! name and picture Discord shows for an author in the moving server (nickname, else global
//! name, else username; server picture, else their own). The relay writes the profile into each
//! of the author's records with the time it read it (`profile_at`); this device keeps the
//! newest per author and group (`ingest_author`) and draws every message of theirs with it, so
//! a rename on Discord while the move is live reaches their older messages too.
//!
//! The picture is a shared object (#2109) the relay stored from Discord's CDN, referenced by
//! the records; the apps open it like any shared attachment (`get_media_url` / `get_media_path`
//! with `{ kind: "content" }`), never from Discord.

use std::collections::HashMap;

use rusqlite::OptionalExtension as _;
use serde::{Deserialize, Serialize};

use crate::error::Result;

/// An imported author's picture, as the apps open a shared attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorAvatar {
    pub object_key: String,
    pub content_hash: String,
    pub sha256: String,
    pub content_type: String,
}

/// The newest server profile this device holds for an author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub avatar: Option<AuthorAvatar>,
}

/// The picture a record names, as it travels: a shared object reference.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct AvatarRef {
    pub id: String,
    pub sha256: String,
    #[serde(default)]
    pub content_type: Option<String>,
}

/// Keep `name` and `avatar` as `author_id`'s profile in `group_id` unless a newer one is held.
/// A picture that is not a well-formed shared object reference is no picture.
pub(super) fn note(
    conn: &rusqlite::Connection,
    group_id: &str,
    author_id: &str,
    name: &str,
    avatar: Option<&AvatarRef>,
    profile_at: i64,
) -> Result<()> {
    let name: String = name.trim().chars().take(pollis_app_manifest::origin::MAX_ORIGIN_NAME_CHARS).collect();
    if name.is_empty() || author_id.is_empty() || author_id.len() > 64 {
        return Ok(());
    }
    let avatar = avatar.filter(|a| pollis_api::messages::is_shared_object_id(&a.id) && crate::commands::avatar::is_hex64(&a.sha256));
    let content_type = avatar.map(|a| {
        a.content_type.clone().filter(|t| t.starts_with("image/") && t.len() <= 64).unwrap_or_else(|| "image/png".to_string())
    });
    conn.execute(
        "INSERT INTO ingest_author (group_id, author_id, name, avatar_id, avatar_sha256, avatar_type, profile_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(group_id, author_id) DO UPDATE SET name = excluded.name, avatar_id = excluded.avatar_id, \
             avatar_sha256 = excluded.avatar_sha256, avatar_type = excluded.avatar_type, profile_at = excluded.profile_at \
         WHERE excluded.profile_at > ingest_author.profile_at",
        rusqlite::params![
            group_id,
            author_id,
            name,
            avatar.map(|a| a.id.clone()),
            avatar.map(|a| a.sha256.clone()),
            content_type,
            profile_at
        ],
    )?;
    Ok(())
}

/// Keep the server profile a claim's guild proof names for its claimer (the relay read it at
/// the claim, `at` its signed time) as Discord author `author_id`'s, unless a newer one is held:
/// the claimer's alias then comes from it though nothing of theirs was imported.
pub(crate) fn note_claimed(
    conn: &rusqlite::Connection,
    group_id: &str,
    author_id: &str,
    profile: &pollis_api::discord_claim::ClaimProfile,
    at: i64,
) -> Result<()> {
    let avatar = profile.avatar.as_ref().map(|a| AvatarRef { id: a.id.clone(), sha256: a.sha256.clone(), content_type: None });
    note(conn, group_id, author_id, &profile.name, avatar.as_ref(), at)
}

fn row_profile(r: &rusqlite::Row<'_>) -> rusqlite::Result<Profile> {
    let id: Option<String> = r.get(1)?;
    let sha: Option<String> = r.get(2)?;
    let ct: Option<String> = r.get(3)?;
    let avatar = match (id, sha, ct) {
        (Some(id), Some(sha256), Some(content_type)) => Some(AuthorAvatar {
            object_key: pollis_api::messages::shared_object_key(&id),
            content_hash: id,
            sha256,
            content_type,
        }),
        _ => None,
    };
    Ok(Profile { name: r.get(0)?, avatar })
}

/// `author_id`'s profile in `group_id`, if this device holds one.
pub fn in_group(conn: &rusqlite::Connection, group_id: &str, author_id: &str) -> Result<Option<Profile>> {
    Ok(conn
        .query_row(
            "SELECT name, avatar_id, avatar_sha256, avatar_type FROM ingest_author WHERE group_id = ?1 AND author_id = ?2",
            rusqlite::params![group_id, author_id],
            row_profile,
        )
        .optional()?)
}

/// `author_id`'s profile in the moved group `conversation_id` belongs to, if any.
pub fn in_conversation(conn: &rusqlite::Connection, conversation_id: &str, author_id: &str) -> Result<Option<Profile>> {
    Ok(conn
        .query_row(
            "SELECT a.name, a.avatar_id, a.avatar_sha256, a.avatar_type FROM ingest_author a \
             JOIN ingest_channel c ON c.group_id = a.group_id \
             WHERE c.conversation_id = ?1 AND a.author_id = ?2",
            rusqlite::params![conversation_id, author_id],
            row_profile,
        )
        .optional()?)
}

/// Every profile held for `group_id`, by author id.
pub fn of_group(conn: &rusqlite::Connection, group_id: &str) -> Result<HashMap<String, Profile>> {
    let mut stmt = conn.prepare(
        "SELECT name, avatar_id, avatar_sha256, avatar_type, author_id FROM ingest_author WHERE group_id = ?1",
    )?;
    let rows = stmt.query_map(rusqlite::params![group_id], |r| Ok((r.get::<_, String>(4)?, row_profile(r)?)))?;
    Ok(rows.collect::<std::result::Result<HashMap<_, _>, _>>()?)
}

/// Forget `group_id`'s profiles (Undo).
pub(super) fn purge(conn: &rusqlite::Connection, group_id: &str) -> Result<()> {
    conn.execute("DELETE FROM ingest_author WHERE group_id = ?1", rusqlite::params![group_id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        conn
    }

    fn pic(n: char) -> AvatarRef {
        AvatarRef { id: format!("v2-{}", n.to_string().repeat(64)), sha256: n.to_string().repeat(64), content_type: Some("image/png".into()) }
    }

    #[test]
    fn the_newest_profile_stands_whatever_order_records_arrive_in() {
        let conn = db();
        note(&conn, "g1", "7", "Ash", Some(&pic('a')), 200).unwrap();
        // An older read (a backfilled record that came later) changes nothing.
        note(&conn, "g1", "7", "Ashley", None, 100).unwrap();
        let p = in_group(&conn, "g1", "7").unwrap().unwrap();
        assert_eq!(p.name, "Ash");
        let a = p.avatar.unwrap();
        assert_eq!(a.content_hash, pic('a').id);
        assert_eq!(a.object_key, pollis_api::messages::shared_object_key(&pic('a').id));
        // A newer one replaces both, a removed picture included.
        note(&conn, "g1", "7", "Ash K", None, 300).unwrap();
        let p = in_group(&conn, "g1", "7").unwrap().unwrap();
        assert_eq!((p.name.as_str(), p.avatar), ("Ash K", None));
        // Per group: the same Discord account has another nickname in another server.
        assert_eq!(in_group(&conn, "g2", "7").unwrap(), None);
        conn.execute("INSERT INTO ingest_channel (group_id, conversation_id) VALUES ('g1', 'c1')", []).unwrap();
        assert_eq!(in_conversation(&conn, "c1", "7").unwrap().unwrap().name, "Ash K");
        assert_eq!(in_conversation(&conn, "c2", "7").unwrap(), None);
        purge(&conn, "g1").unwrap();
        assert!(of_group(&conn, "g1").unwrap().is_empty());
    }

    #[test]
    fn a_malformed_picture_is_no_picture_and_an_empty_name_is_not_kept() {
        let conn = db();
        let bad = AvatarRef { id: "../etc".into(), sha256: "a".repeat(64), content_type: None };
        note(&conn, "g1", "7", "Ash", Some(&bad), 1).unwrap();
        assert_eq!(in_group(&conn, "g1", "7").unwrap().unwrap().avatar, None);
        note(&conn, "g1", "8", "   ", Some(&pic('b')), 1).unwrap();
        assert_eq!(in_group(&conn, "g1", "8").unwrap(), None);
        // A content type that is not a picture's is read as PNG.
        let odd = AvatarRef { content_type: Some("text/html".into()), ..pic('c') };
        note(&conn, "g1", "9", "Cy", Some(&odd), 1).unwrap();
        assert_eq!(in_group(&conn, "g1", "9").unwrap().unwrap().avatar.unwrap().content_type, "image/png");
    }
}
