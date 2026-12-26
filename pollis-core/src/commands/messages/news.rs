//! What a realtime wake may announce (#1628).
//!
//! A `new_message` wake names no sender and is not always a message: a delivered or read
//! receipt rides the same wake, and every device launch emits receipts for its catch-up. So a
//! wake alerts only for what was actually stored by the catch-up it caused.
//!
//! Catch-ups of one group are single-flight, so the caller whose wake caused a pass may not be
//! the caller that ran it: it may have joined a pass already running. The answer therefore
//! cannot be the caller's own return value. Every pass records what it stored here, numbered in
//! order; a wake takes a [`mark`] before its ingest and, after it, [`take`]s what any pass of its
//! group stored since. Taking removes the entries, so two wakes that shared one pass announce a
//! message once. Entries stored before a wake began (a launch catch-up) are never its news.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::error::Result;
use crate::state::AppState;

/// How many stored-message entries are kept for wakes to take. Older ones were either taken
/// already or belong to no wake (a launch or resume catch-up); dropping them loses no alert a
/// running wake is still waiting for unless that many messages arrive inside one ingest.
const CAP: usize = 4096;

/// One message a catch-up stored for the first time, authored by someone else.
#[derive(Debug, Clone)]
struct Entry {
    seq: u64,
    group: String,
    conversation_id: String,
    message_id: String,
}

/// The per-`AppState` record of newly stored inbound messages.
#[derive(Debug, Default)]
pub struct Ledger {
    next: u64,
    entries: VecDeque<Entry>,
}

impl Ledger {
    fn mark(&self) -> u64 {
        self.next
    }

    fn record<'a>(&mut self, group: &str, stored: impl Iterator<Item = (&'a str, &'a [String])>) {
        for (conversation_id, ids) in stored {
            for id in ids {
                self.entries.push_back(Entry {
                    seq: self.next,
                    group: group.to_string(),
                    conversation_id: conversation_id.to_string(),
                    message_id: id.clone(),
                });
                self.next += 1;
            }
        }
        while self.entries.len() > CAP {
            self.entries.pop_front();
        }
    }

    /// Remove and return, per conversation, what `group`'s passes stored at or after `mark`.
    fn take(&mut self, group: &str, mark: u64) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        self.entries.retain(|e| {
            if e.seq < mark || e.group != group {
                return true;
            }
            match out.iter_mut().find(|(c, _)| *c == e.conversation_id) {
                Some((_, ids)) => ids.push(e.message_id.clone()),
                None => out.push((e.conversation_id.clone(), vec![e.message_id.clone()])),
            }
            false
        });
        out
    }
}

pub type SharedLedger = Arc<std::sync::Mutex<Ledger>>;

fn with<T>(state: &AppState, f: impl FnOnce(&mut Ledger) -> T) -> T {
    let mut guard = state.inbound_news.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut guard)
}

/// Where the ledger stands now; a wake takes this before its ingest.
pub(crate) fn mark(state: &AppState) -> u64 {
    with(state, |l| l.mark())
}

/// Record what one catch-up pass of `group` stored, per conversation.
pub(crate) fn record<'a>(
    state: &AppState,
    group: &str,
    stored: impl Iterator<Item = (&'a str, &'a [String])>,
) {
    with(state, |l| l.record(group, stored));
}

/// The wake's news: what `group`'s passes stored since `mark`, narrowed to the newest message per
/// conversation that is someone else's, not deleted and past the read cursor, and hydrated.
pub(crate) async fn take(
    state: &Arc<AppState>,
    user_id: &str,
    group: &str,
    mark: u64,
) -> Result<Vec<super::types::ChannelMessage>> {
    let stored = with(state, |l| l.take(group, mark));
    super::read::fresh_unread_messages(state, user_id, &stored).await
}

/// How a channel message addresses this user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MentionKind {
    /// `@all`.
    All,
    /// `@username`, or a `@role` this user is in.
    User,
}

/// One conversation's news after an outage.
#[derive(Debug, serde::Serialize)]
pub struct MissedNews {
    #[serde(flatten)]
    pub message: super::types::ChannelMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mention: Option<MentionKind>,
}

/// [`take`] for a reconnect. The mention pings of the messages sent meanwhile were lost, so a
/// conversation reports its newest message that names this user, else its newest `@all`, else its
/// newest. (A live wake needs none of this: the ping arrives beside it.)
pub(crate) async fn take_missed(
    state: &Arc<AppState>,
    user_id: &str,
    group: &str,
    mark: u64,
) -> Result<Vec<MissedNews>> {
    let stored = with(state, |l| l.take(group, mark));
    let mut unread = Vec::with_capacity(stored.len());
    {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or(crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        for (conversation_id, ids) in stored {
            let rows = super::read_state::unread_stored(db.conn(), user_id, &conversation_id, &ids, None)?;
            unread.push((conversation_id, rows));
        }
    }
    let me = [(user_id.to_string(), crate::accounts::username_of(user_id).unwrap_or_default())];
    let mut picked: Vec<(String, Vec<String>)> = Vec::new();
    let mut kinds: std::collections::HashMap<String, MentionKind> = std::collections::HashMap::new();
    for (conversation_id, rows) in unread {
        let Some(newest) = rows.first() else {
            continue;
        };
        let (id, kind) = match pick_mention(state, user_id, &me, &conversation_id, &rows).await {
            Some((id, kind)) => (id, Some(kind)),
            None => (newest.id.clone(), None),
        };
        if let Some(kind) = kind {
            kinds.insert(id.clone(), kind);
        }
        picked.push((conversation_id, vec![id]));
    }
    let messages = super::read::fresh_unread_messages(state, user_id, &picked).await?;
    Ok(messages
        .into_iter()
        .map(|message| MissedNews { mention: kinds.get(&message.id).copied(), message })
        .collect())
}

/// The message of `rows` (newest first) that addresses this user most directly.
async fn pick_mention(
    state: &Arc<AppState>,
    user_id: &str,
    me: &[(String, String)],
    conversation_id: &str,
    rows: &[super::read_state::UnreadStored],
) -> Option<(String, MentionKind)> {
    let parsed: Vec<_> = rows
        .iter()
        .map(|r| (r, super::Mentions::parse(r.content.as_deref().unwrap_or_default())))
        .collect();
    if let Some((r, _)) = parsed.iter().find(|(_, m)| !super::direct_mentions(m, me).is_empty()) {
        return Some((r.id.clone(), MentionKind::User));
    }
    if parsed.iter().any(|(_, m)| !m.tokens().is_empty()) {
        match RoleRoster::read(state, user_id, conversation_id).await {
            Ok(roster) => {
                if let Some((r, _)) = parsed.iter().find(|(r, m)| roster.names(user_id, &r.sender_id, m.tokens())) {
                    return Some((r.id.clone(), MentionKind::User));
                }
            }
            // The message still alerts, as an ordinary one.
            Err(e) => crate::diag!("[news] roles for a missed mention: {e}"),
        }
    }
    parsed.iter().find(|(_, m)| m.says_all()).map(|(r, _)| (r.id.clone(), MentionKind::All))
}

/// A group's roles and admins, read once for the messages checked against them (#294).
pub(crate) struct RoleRoster {
    admins: Vec<String>,
    roles: Vec<crate::commands::groups::GroupRole>,
}

impl RoleRoster {
    /// Of the group `conversation_id` belongs to.
    pub(crate) async fn read(state: &Arc<AppState>, user_id: &str, conversation_id: &str) -> Result<Self> {
        let group = crate::commands::ds_reads::group(state, conversation_id, user_id, false).await?;
        let roles = crate::commands::groups::roles_of(state, user_id, &group.group_id).await?;
        let admins = group.members.into_iter().filter(|m| m.role == "admin").map(|m| m.user_id).collect();
        Ok(Self { admins, roles })
    }

    /// Whether `tokens` name a role `user_id` is in and `sender_id` may mention.
    pub(crate) fn names(&self, user_id: &str, sender_id: &str, tokens: &[String]) -> bool {
        let me = [(user_id.to_string(), String::new())];
        let sender_is_admin = self.admins.iter().any(|a| a == sender_id);
        !crate::commands::groups::role_mention_audience(tokens, &self.roles, sender_is_admin, &me).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_wake_gets_what_a_pass_it_joined_stored() {
        let mut l = Ledger::default();
        let mark = l.mark();
        // Another caller ran the pass; this one only waited for it.
        l.record("g", [("c1", ids(&["m1"]).as_slice())].into_iter());
        assert_eq!(l.take("g", mark), vec![("c1".to_string(), ids(&["m1"]))]);
    }

    #[test]
    fn two_wakes_sharing_one_pass_announce_it_once() {
        let mut l = Ledger::default();
        let (a, b) = (l.mark(), l.mark());
        l.record("g", [("c1", ids(&["m1"]).as_slice())].into_iter());
        assert_eq!(l.take("g", a).len(), 1);
        assert!(l.take("g", b).is_empty());
    }

    #[test]
    fn what_was_stored_before_the_wake_began_is_not_its_news() {
        let mut l = Ledger::default();
        // A launch catch-up stored it.
        l.record("g", [("c1", ids(&["old"]).as_slice())].into_iter());
        let mark = l.mark();
        assert!(l.take("g", mark).is_empty(), "a receipt wake re-announced an old message");
    }

    #[test]
    fn a_wake_takes_only_its_own_group() {
        let mut l = Ledger::default();
        let mark = l.mark();
        l.record("other", [("c9", ids(&["x"]).as_slice())].into_iter());
        l.record("g", [("c1", ids(&["m1"]).as_slice()), ("c2", ids(&["n1"]).as_slice())].into_iter());
        let got = l.take("g", mark);
        assert_eq!(got, vec![("c1".to_string(), ids(&["m1"])), ("c2".to_string(), ids(&["n1"]))]);
        assert_eq!(l.take("other", mark).len(), 1);
    }

    #[test]
    fn the_ledger_stays_bounded() {
        let mut l = Ledger::default();
        let many: Vec<String> = (0..CAP + 10).map(|i| format!("m{i}")).collect();
        l.record("g", [("c1", many.as_slice())].into_iter());
        assert_eq!(l.entries.len(), CAP);
    }
}
