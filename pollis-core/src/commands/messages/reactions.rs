use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::error::Result;
use crate::state::AppState;

/// Aggregated emoji reaction for a message.
/// `user_ids` is the list of users who reacted with this emoji.
/// `count` is everyone who did: those Pollis users, plus `imported`, the reactions a message
/// moved from Discord has there (#1180), which are counts only, never people.
#[derive(Debug, Serialize, Deserialize)]
pub struct Reaction {
    pub emoji: String,
    pub user_ids: Vec<String>,
    pub count: u32,
    #[serde(default)]
    pub imported: u32,
}

/// The conversation this device has the message filed under, and its author, if it holds it.
/// The DS gates on the conversation once envelope GC has collected the row (#1161); decryption
/// proved membership. The author is who a reaction notifies (#2531): sealed sender means only a
/// member's decrypted copy knows it.
async fn local_message_of(
    state: &Arc<AppState>,
    message_id: &str,
) -> Result<Option<(String, Option<String>)>> {
    use rusqlite::OptionalExtension as _;
    super::with_local_conn(state, |conn| {
        Ok(conn
            .query_row(
                "SELECT conversation_id, sender_id FROM message WHERE id = ?1",
                rusqlite::params![message_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .optional()?)
    })
    .await
}

/// Whom a reaction by `reactor` to a message written by `author` notifies (#2531): the author,
/// unless it is the reactor or unknown.
pub(crate) fn reaction_notify_target(reactor: &str, author: Option<&str>) -> Option<String> {
    author
        .filter(|a| !a.is_empty() && *a != reactor && *a != "sealed")
        .map(str::to_owned)
}

/// The reacted message as this device holds it (#2531), for a reaction notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactedMessage {
    /// This device holds the message.
    pub held: bool,
    /// This device holds the message and someone else wrote it, or holds it in another
    /// conversation than the reaction names: the notification is not for this user (a reactor
    /// can only claim who the author is and where), so nothing should show.
    pub not_mine: bool,
    /// The message's preview, truncated and stripped like a push preview; `None` when it is not
    /// held here, deleted, or only an attachment placeholder.
    pub text: Option<String>,
    /// The attachment kind (`image`, `video`, …) when the message carries one.
    pub body_key: Option<String>,
}

/// What a notification about a reaction to `message_id` in `conversation_id` may show of it,
/// read from the local DB only (#2531). Pure over the connection, so the push fetch and the
/// desktop share it.
pub(crate) fn reacted_message(
    conn: &rusqlite::Connection,
    user_id: &str,
    conversation_id: &str,
    message_id: &str,
) -> crate::error::Result<ReactedMessage> {
    use rusqlite::OptionalExtension as _;
    let none = |held: bool, not_mine: bool| ReactedMessage { held, not_mine, text: None, body_key: None };
    let row: Option<(String, Option<String>, Option<String>, bool)> = conn
        .query_row(
            "SELECT conversation_id, sender_id, content, deleted_at IS NOT NULL FROM message WHERE id = ?1",
            rusqlite::params![message_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((conversation, sender, content, deleted)) = row else {
        return Ok(none(false, false));
    };
    // Filed under another conversation than the reaction names: it would quote the message
    // under the wrong title and route the tap to the wrong place.
    if conversation != conversation_id {
        return Ok(none(true, true));
    }
    if sender.as_deref().is_some_and(|s| !s.is_empty() && s != user_id) {
        return Ok(none(true, true));
    }
    let Some(content) = content.filter(|_| !deleted) else {
        return Ok(none(true, false));
    };
    let (body, key) = crate::notify::preview::preview(&content);
    let placeholder_only = key.is_some_and(|k| body == k.placeholder());
    let text = Some(body).filter(|b| !b.is_empty() && !placeholder_only);
    Ok(ReactedMessage {
        held: true,
        not_mine: false,
        text,
        body_key: key.map(|k| k.as_str().to_string()),
    })
}

/// [`reacted_message`] for the signed-in user (desktop's reaction notification, #2531).
pub async fn get_reacted_message(
    conversation_id: String,
    message_id: String,
    user_id: String,
    state: &Arc<AppState>,
) -> Result<ReactedMessage> {
    super::with_local_conn(state, move |conn| reacted_message(conn, &user_id, &conversation_id, &message_id)).await
}

/// Add an emoji reaction to a message.
/// Silently succeeds if the reaction already exists (UNIQUE constraint).
pub async fn add_reaction(
    message_id: String,
    user_id: String,
    emoji: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let local = local_message_of(state, &message_id).await?;
    let notify_user_id = local
        .as_ref()
        .and_then(|(_, author)| reaction_notify_target(&user_id, author.as_deref()));
    let body = pollis_api::messages::AddReaction(pollis_api::messages::ReactionBody {
        message_id,
        emoji,
        user_id: Some(user_id),
        conversation_id: local.map(|(c, _)| c),
        notify_user_id,
    });
    crate::commands::mls::ds_post_ok(state, &body).await?;

    Ok(())
}

/// Remove an emoji reaction from a message.
/// Silently succeeds if the reaction does not exist.
pub async fn remove_reaction(
    message_id: String,
    user_id: String,
    emoji: String,
    state: &Arc<AppState>,
) -> Result<()> {
    let conversation_id = local_message_of(state, &message_id).await?.map(|(c, _)| c);
    // Removing a reaction never notifies (#2531).
    let body = pollis_api::messages::RemoveReaction(pollis_api::messages::ReactionBody {
        message_id,
        emoji,
        user_id: Some(user_id),
        conversation_id,
        notify_user_id: None,
    });
    crate::commands::mls::ds_post_ok(state, &body).await?;

    Ok(())
}

/// Reactions on one message, grouped by emoji.
pub async fn get_reactions(
    message_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<Reaction>> {
    let ids = vec![message_id];
    let batched = crate::commands::ds_reads::message_reactions(state, ids.clone()).await?;
    let mut own = batched
        .into_iter()
        .next()
        .map(|m| group_wire(m.reactions))
        .unwrap_or_default();
    let mut imported = imported_counts(state, &ids).await;
    if let Some(counts) = imported.remove(&ids[0]) {
        own = merge_imported(own, counts);
    }
    Ok(own)
}

/// The Discord counts of the moved messages among `ids` (#1180), read from this device. None
/// when there is no local DB to read (they are only ever an addition).
async fn imported_counts(state: &Arc<AppState>, ids: &[String]) -> HashMap<String, Vec<(String, u32)>> {
    let ids = ids.to_vec();
    super::with_local_conn(state, move |conn| crate::commands::discord_move::reactions::imported_for(conn, &ids))
        .await
        .unwrap_or_default()
}

/// The key two spellings of one emoji share: Discord and an emoji picker may differ only in
/// the variation selector (U+FE0F).
fn emoji_key(emoji: &str) -> String {
    emoji.chars().filter(|c| *c != '\u{fe0f}').collect()
}

/// One pill per emoji: the Discord counts, in Discord's order, each with the Pollis reactions
/// of the same emoji added; then the Pollis-only emoji, in their own order.
fn merge_imported(own: Vec<Reaction>, imported: Vec<(String, u32)>) -> Vec<Reaction> {
    let mut own: Vec<Option<Reaction>> = own.into_iter().map(Some).collect();
    let mut out: Vec<Reaction> = Vec::with_capacity(own.len() + imported.len());
    for (emoji, n) in imported {
        let key = emoji_key(&emoji);
        let mine = own.iter_mut().find(|r| r.as_ref().is_some_and(|r| emoji_key(&r.emoji) == key)).and_then(Option::take);
        match mine {
            Some(mut r) => {
                r.imported = n;
                r.count = (r.user_ids.len() as u32).saturating_add(n);
                out.push(r);
            }
            None => out.push(Reaction { emoji, user_ids: Vec::new(), count: n, imported: n }),
        }
    }
    out.extend(own.into_iter().flatten());
    out
}

/// Most ids one DS read carries. A page is 50; bounds each request's body and DS work.
const REACTIONS_BATCH_MAX: usize = 200;

/// Reactions on several messages, keyed by id, in ONE Delivery Service round trip per
/// `REACTIONS_BATCH_MAX` ids (#1337, #2115), the round trips concurrent (#2232).
///
/// Every requested id has an entry: an empty list is "loaded, no reactions", which a
/// caller must be able to tell from "not loaded yet" (#2115).
pub async fn get_reactions_for_messages(
    message_ids: Vec<String>,
    state: &Arc<AppState>,
) -> Result<HashMap<String, Vec<Reaction>>> {
    let (mut out, unique) = empty_entries(message_ids);
    let reads = unique
        .chunks(REACTIONS_BATCH_MAX)
        .map(|chunk| crate::commands::ds_reads::message_reactions(state, chunk.to_vec()));
    for batched in futures_util::future::try_join_all(reads).await? {
        merge_batched(&mut out, batched);
    }
    for (id, counts) in imported_counts(state, &unique).await {
        if let Some(slot) = out.get_mut(&id) {
            *slot = merge_imported(std::mem::take(slot), counts);
        }
    }
    Ok(out)
}

/// An empty entry per requested id, plus the ids deduplicated in request order.
fn empty_entries(message_ids: Vec<String>) -> (HashMap<String, Vec<Reaction>>, Vec<String>) {
    let mut out: HashMap<String, Vec<Reaction>> = HashMap::with_capacity(message_ids.len());
    let mut unique = Vec::with_capacity(message_ids.len());
    for id in message_ids {
        if !out.contains_key(&id) {
            out.insert(id.clone(), Vec::new());
            unique.push(id);
        }
    }
    (out, unique)
}

/// Fill the requested ids' entries from a DS reply; an id that was not requested is dropped.
fn merge_batched(
    out: &mut HashMap<String, Vec<Reaction>>,
    batched: Vec<pollis_api::directory::MessageReactions>,
) {
    for m in batched {
        if let Some(slot) = out.get_mut(&m.message_id) {
            *slot = group_wire(m.reactions);
        }
    }
}

fn group_wire(wire: Vec<pollis_api::directory::ReactionWire>) -> Vec<Reaction> {
    wire.into_iter()
        .map(|r| Reaction {
            count: r.user_ids.len() as u32,
            emoji: r.emoji,
            user_ids: r.user_ids,
            imported: 0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollis_api::directory::{MessageReactions, ReactionWire};

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn every_requested_id_has_an_entry_even_without_reactions() {
        let (mut out, unique) = empty_entries(ids(&["m1", "m2", "m3", "m2"]));
        assert_eq!(unique, ids(&["m1", "m2", "m3"]));
        merge_batched(
            &mut out,
            vec![
                MessageReactions {
                    message_id: "m2".into(),
                    reactions: vec![ReactionWire {
                        emoji: "👍".into(),
                        user_ids: ids(&["u1", "u2"]),
                    }],
                },
                MessageReactions {
                    message_id: "not-requested".into(),
                    reactions: vec![],
                },
            ],
        );
        assert_eq!(out.len(), 3);
        assert!(out["m1"].is_empty());
        assert!(out["m3"].is_empty());
        assert_eq!(out["m2"].len(), 1);
        assert_eq!(out["m2"][0].count, 2);
        assert!(!out.contains_key("not-requested"));
    }

    /// #1180: a moved message's Discord counts and its Pollis reactions are one pill per emoji.
    #[test]
    fn discord_counts_merge_with_pollis_reactions_one_pill_per_emoji() {
        let own = vec![
            Reaction { emoji: "🎉".into(), user_ids: ids(&["u1"]), count: 1, imported: 0 },
            Reaction { emoji: "❤\u{fe0f}".into(), user_ids: ids(&["u1", "u2"]), count: 2, imported: 0 },
        ];
        let merged = merge_imported(own, vec![("❤".into(), 4), ("<:party:abc>".into(), 2)]);
        let seen: Vec<(&str, u32, u32, usize)> =
            merged.iter().map(|r| (r.emoji.as_str(), r.count, r.imported, r.user_ids.len())).collect();
        assert_eq!(
            seen,
            vec![("❤\u{fe0f}", 6, 4, 2), ("<:party:abc>", 2, 2, 0), ("🎉", 1, 0, 1)],
            "Discord's order first, a Pollis reaction added to the same emoji's count"
        );
    }

    /// #2531: a reaction notifies the message's author, never the reactor, and nobody when the
    /// author is unknown.
    #[test]
    fn a_reaction_notifies_the_author_only() {
        assert_eq!(reaction_notify_target("me", Some("alice")), Some("alice".to_string()));
        assert_eq!(reaction_notify_target("me", Some("me")), None);
        assert_eq!(reaction_notify_target("me", None), None);
        assert_eq!(reaction_notify_target("me", Some("")), None);
        assert_eq!(reaction_notify_target("me", Some("sealed")), None);
    }

    fn local() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::local::apply_local_schema(&conn).unwrap();
        for (id, sender, content) in [
            ("mine", "me", "good **job**"),
            ("theirs", "alice", "not yours"),
            ("photo", "me", r#"{"_att":[{"ct":"image/png"}],"_txt":""}"#),
            ("captioned", "me", r#"{"_att":[{"ct":"image/png"}],"_txt":"look"}"#),
        ] {
            conn.execute(
                "INSERT INTO message (id, conversation_id, sender_id, ciphertext, content, sent_at)
                 VALUES (?1, 'c1', ?2, X'00', ?3, '2026-01-01T00:00:00Z')",
                rusqlite::params![id, sender, content],
            )
            .unwrap();
        }
        conn
    }

    /// #2531: the notification shows the reacted message only when it is this user's own, as
    /// a push preview would, and "your message" when there is no text to quote.
    #[test]
    fn the_reacted_message_is_quoted_only_when_it_is_mine() {
        let conn = local();
        let mine = reacted_message(&conn, "me", "c1", "mine").unwrap();
        assert_eq!(mine.text.as_deref(), Some("good job"));
        assert!(mine.held && !mine.not_mine);
        let theirs = reacted_message(&conn, "me", "c1", "theirs").unwrap();
        assert!(theirs.not_mine);
        assert!(theirs.text.is_none());
        let missing = reacted_message(&conn, "me", "c1", "nope").unwrap();
        assert!(!missing.held && !missing.not_mine && missing.text.is_none());
        let photo = reacted_message(&conn, "me", "c1", "photo").unwrap();
        assert!(photo.text.is_none());
        assert_eq!(photo.body_key.as_deref(), Some("image"));
        let captioned = reacted_message(&conn, "me", "c1", "captioned").unwrap();
        assert_eq!(captioned.text.as_deref(), Some("look"));
        // The reactor named another conversation than the one the message is filed under.
        let elsewhere = reacted_message(&conn, "me", "c2", "mine").unwrap();
        assert!(elsewhere.not_mine && elsewhere.text.is_none());
        conn.execute("UPDATE message SET deleted_at = '2026-01-02' WHERE id = 'mine'", []).unwrap();
        assert!(reacted_message(&conn, "me", "c1", "mine").unwrap().text.is_none());
    }

    #[test]
    fn no_ids_is_an_empty_map() {
        let (out, unique) = empty_entries(Vec::new());
        assert!(out.is_empty());
        assert!(unique.is_empty());
    }
}
