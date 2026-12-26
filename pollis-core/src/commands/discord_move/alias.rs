//! A member's group alias from Discord (#1180, `docs/discord-move.md` → "Alias from Discord"):
//! when a member's Discord identity is linked to them in a moved group, by their own claim or
//! by an admin's assignment, their alias in that group (#2003) becomes their name and picture
//! in the Discord server, as their imported messages show them (`profiles`).
//!
//! An alias is its owner's alone (the DS takes it only from them), so the member's own device
//! applies it. Each claim or assignment record it makes or receives live owes one application
//! (`discord_alias_owed`, written as the record is stored); the device applies it once it
//! holds the author's profile. A claim's guild proof carries the claimer's
//! profile, kept as the record is stored (`profiles::note_claimed`), so a claim is applied at
//! once; without one (an older relay, an assignment) the profile comes from the imported
//! messages (a member who just joined reads the history first). Then it forgets
//! it. It is never applied again, so a change the member makes afterwards in the alias
//! settings stands. A record that no longer stands (a withdrawn claim, a later assignment of
//! that author to someone else), or is older than [`OWED_FOR_MS`] (read late, after a long
//! time offline), is dropped unapplied.

use std::sync::Arc;

use super::{authors, profiles, with_db};
use crate::commands::discord_claim::Stored;
use crate::error::Result;
use crate::state::AppState;

/// How long after its record an owed alias is still applied.
pub const OWED_FOR_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The source whose identities are claimed and assigned here.
const SOURCE: &str = "discord";

/// When `id` (a ULID envelope id) was made; `fallback` when it is not a ULID.
fn event_ms(id: &str, fallback: i64) -> i64 {
    ulid::Ulid::from_string(id).map(|u| u.timestamp_ms() as i64).unwrap_or(fallback)
}

/// A record just stored in `group_id`: a claim owes its poster an alias, an assignment the
/// member it names. Best effort: a display convenience, never a reason to drop the record.
pub(crate) fn owe(conn: &rusqlite::Connection, group_id: &str, record: &Stored) {
    let (id, user, external) = match record {
        Stored::Claim { id, poster, discord_user_id, .. } => (id, poster, discord_user_id),
        Stored::Assign { id, source, external_id, user_id: Some(user), .. } if source == SOURCE => (id, user, external_id),
        _ => return,
    };
    let now = chrono::Utc::now().timestamp_millis();
    if let Err(e) = conn.execute(
        "INSERT OR IGNORE INTO discord_alias_owed (event_id, group_id, user_id, external_id, owed_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![id, group_id, user, external, event_ms(id, now)],
    ) {
        crate::diag!("[discord_alias] {group_id}: not noted: {e}");
    }
}

struct Owed {
    event_id: String,
    user_id: String,
    external_id: String,
    at_ms: i64,
}

fn owed_in(conn: &rusqlite::Connection, group_id: &str) -> Result<Vec<Owed>> {
    let mut stmt = conn.prepare(
        "SELECT event_id, user_id, external_id, owed_at_ms FROM discord_alias_owed WHERE group_id = ?1 ORDER BY event_id",
    )?;
    let rows = stmt.query_map(rusqlite::params![group_id], |r| {
        Ok(Owed { event_id: r.get(0)?, user_id: r.get(1)?, external_id: r.get(2)?, at_ms: r.get(3)? })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

fn settle(conn: &rusqlite::Connection, event_id: &str) -> Result<()> {
    conn.execute("DELETE FROM discord_alias_owed WHERE event_id = ?1", rusqlite::params![event_id])?;
    Ok(())
}

/// The alias name a Discord name makes: what a display name refuses dropped, and cut to its
/// length. `None` when nothing is left.
pub fn alias_name(name: &str) -> Option<String> {
    let kept: String = name
        .chars()
        .filter(|c| !pollis_api::profile::is_refused_display_char(*c))
        .take(pollis_api::profile::DISPLAY_NAME_MAX_LEN)
        .collect();
    let kept = kept.trim().to_string();
    pollis_api::profile::is_valid_display_name(&kept).then_some(kept)
}

/// What one owed alias comes to now.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Not this account's, too old, or no longer standing: forget it.
    Drop,
    /// The author's profile is not on this device yet: keep it for a later catch-up.
    Wait,
    Apply,
}

fn step(owed: &Owed, me: &str, now: i64, stands: bool, has_profile: bool) -> Step {
    if owed.user_id != me || now - owed.at_ms > OWED_FOR_MS || !stands {
        return Step::Drop;
    }
    if !has_profile {
        return Step::Wait;
    }
    Step::Apply
}

/// Apply the aliases this device owes in `group_id`, if any. Called after each catch-up of a
/// moved group and after a claim; cheap when nothing is owed.
pub(crate) async fn apply_owed(state: &Arc<AppState>, group_id: &str, user_id: &str) {
    if let Err(e) = apply_owed_inner(state, group_id, user_id).await {
        crate::diag!("[discord_alias] {group_id}: {e}");
    }
}

async fn apply_owed_inner(state: &Arc<AppState>, group_id: &str, user_id: &str) -> Result<()> {
    let owed = with_db(state, |conn| owed_in(conn, group_id)).await?;
    if owed.is_empty() {
        return Ok(());
    }
    let now = chrono::Utc::now().timestamp_millis();
    let mine = owed.iter().any(|o| o.user_id == user_id && now - o.at_ms <= OWED_FOR_MS);
    let attribution = if mine { Some(authors::attribution(state, group_id, user_id).await?) } else { None };
    for o in owed {
        let stands = attribution
            .as_ref()
            .and_then(|a| a.of(SOURCE, &o.external_id))
            .is_some_and(|(member, _)| member == user_id);
        let profile = with_db(state, |conn| profiles::in_group(conn, group_id, &o.external_id)).await?;
        match step(&o, user_id, now, stands, profile.is_some()) {
            Step::Drop => {
                with_db(state, |conn| settle(conn, &o.event_id)).await?;
            }
            Step::Wait => {}
            Step::Apply => {
                let Some(profile) = profile else {
                    continue;
                };
                // A failed upload or write is tried again at the next catch-up.
                apply(state, group_id, user_id, &profile).await?;
                with_db(state, |conn| settle(conn, &o.event_id)).await?;
            }
        }
    }
    Ok(())
}

/// Set `user_id`'s alias in `group_id` to `profile`: the name, and the picture as one of their
/// own avatar objects (the alias names only those), cut and re-encoded as an upload is. A
/// picture that does not decode is left out; the alias's current picture then stays.
async fn apply(state: &Arc<AppState>, group_id: &str, user_id: &str, profile: &profiles::Profile) -> Result<()> {
    let name = alias_name(&profile.name);
    let mut avatar_key = None;
    if let Some(a) = &profile.avatar {
        let bytes = crate::commands::r2::download_media(
            a.object_key.clone(),
            a.content_hash.clone(),
            a.sha256.clone(),
            crate::commands::r2::AttachmentKeyScope::Content,
            state,
        )
        .await?;
        let prepared = tokio::task::spawn_blocking(move || crate::commands::avatar::prepare_upload(&bytes))
            .await
            .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("prepare picture: {e}")))?;
        match prepared {
            Ok((bytes, content_type)) => {
                let uploaded =
                    crate::commands::r2::upload_public_file(format!("avatars/{user_id}"), bytes, content_type.to_string(), state)
                        .await?;
                avatar_key = Some(uploaded.key);
            }
            Err(e) => crate::diag!("[discord_alias] {group_id}: the Discord picture did not decode: {e}"),
        }
    }
    if name.is_none() && avatar_key.is_none() {
        return Ok(());
    }
    crate::commands::groups::set_group_alias(user_id.to_string(), Some(group_id.to_string()), name, avatar_key, state)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owed(user: &str, at: i64) -> Owed {
        Owed { event_id: "e".into(), user_id: user.into(), external_id: "7".into(), at_ms: at }
    }

    #[test]
    fn an_owed_alias_is_applied_once_its_profile_is_here_and_only_while_it_stands() {
        let now = 10 * OWED_FOR_MS;
        assert_eq!(step(&owed("me", now), "me", now, true, true), Step::Apply);
        assert_eq!(step(&owed("me", now), "me", now, true, false), Step::Wait, "the history is not read yet");
        assert_eq!(step(&owed("bob", now), "me", now, true, true), Step::Drop, "another member's: their device applies it");
        assert_eq!(step(&owed("me", now), "me", now, false, true), Step::Drop, "withdrawn or reassigned");
        assert_eq!(step(&owed("me", now - OWED_FOR_MS - 1), "me", now, true, true), Step::Drop, "read too late");
    }

    #[test]
    fn a_discord_name_becomes_a_valid_alias_name() {
        assert_eq!(alias_name("Ash").as_deref(), Some("Ash"));
        assert_eq!(alias_name("  <Ash>\u{202E}  ").as_deref(), Some("Ash"));
        assert_eq!(alias_name("<>"), None);
        assert_eq!(alias_name(&"x".repeat(150)).map(|n| n.chars().count()), Some(pollis_api::profile::DISPLAY_NAME_MAX_LEN));
    }

    #[test]
    fn claims_and_assignments_owe_their_member_an_alias_once() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        let id = ulid::Ulid::new().to_string();
        let claim = Stored::Claim { id: id.clone(), poster: "me".into(), discord_user_id: "7".into(), kid: "k".into(), iat: 1 };
        owe(&conn, "g", &claim);
        owe(&conn, "g", &claim);
        let assign = Stored::Assign { id: "A2".into(), poster: "admin".into(), source: "discord".into(), external_id: "8".into(), user_id: Some("me".into()) };
        owe(&conn, "g", &assign);
        // A cleared assignment, and an unclaim, owe nothing.
        owe(&conn, "g", &Stored::Assign { id: "A3".into(), poster: "admin".into(), source: "discord".into(), external_id: "8".into(), user_id: None });
        owe(&conn, "g", &Stored::Unclaim { id: "U1".into(), poster: "me".into(), target: id.clone() });
        let rows = owed_in(&conn, "g").unwrap();
        assert_eq!(rows.len(), 2);
        let c = rows.iter().find(|r| r.event_id == id).unwrap();
        assert_eq!((c.user_id.as_str(), c.external_id.as_str()), ("me", "7"));
        assert!((chrono::Utc::now().timestamp_millis() - c.at_ms).abs() < 60_000, "its time is the record's");
        settle(&conn, &id).unwrap();
        assert_eq!(owed_in(&conn, "g").unwrap().len(), 1);
    }
}
