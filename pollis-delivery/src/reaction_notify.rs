//! Reaction notifications (#2531): someone reacted to one of your messages.
//!
//! Sealed sender (000065) means the DS cannot know who wrote a message. The reactor's core
//! decrypted it, so `POST /v1/reactions/add` carries the author as `notify_user_id`. After the
//! add lands, [`notify_at`] decides ONCE whether to tell them, and if so:
//!
//!   * sends their inbox a DS-originated `reaction` ping naming the VERIFIED reactor (desktop
//!     raises its own notification from it); `reaction` is not a client-publishable kind, so
//!     no client can forge one through `/v1/livekit/send-data`;
//!   * pushes their phones that know the `reaction` kind, unless one of their desktops is
//!     active (#2056), in which case the push is DROPPED, never held: the desktop showed it.
//!
//! The checks ([`decide`]): someone other than the reactor; a member of the conversation (an
//! ACCEPTED member of a DM, a member of a channel's group); no block either way; their
//! `reaction_notifications` preference allows this kind of conversation; not a channel they
//! muted. Only a newly inserted reaction gets this far (the caller knows), and at most one
//! notification per (reactor, message, target) per [`REACTION_NOTIFY_WINDOW`], so toggling
//! emoji does not spam.
//!
//! Nothing here is stored beyond the push handle (`push_handle.actor_id` / `emoji` /
//! `message_id`, swept with it) and the in-memory window. Best-effort throughout: a
//! notification that fails never fails the reaction.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use libsql::Connection;
use pollis_api::profile::{ReactionNotifications, REACTION_NOTIFICATIONS_PREF};

use crate::AppState;

/// At most one notification per (reactor, message, target) inside this window.
pub const REACTION_NOTIFY_WINDOW: Duration = Duration::from_secs(60);

/// Bound on the window's memory; past it, expired entries are swept first and, if still full,
/// the map is cleared (which can only let one extra notification through).
const MAX_WINDOW_ENTRIES: usize = 100_000;

/// One added reaction that names someone to notify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionNotice {
    pub conversation_id: String,
    pub message_id: String,
    pub emoji: String,
    /// The verified reactor (the signer of the add).
    pub reactor_id: String,
    /// The reacted message's author, as the reactor's client named them.
    pub target_id: String,
}

/// What [`notify_at`] did: the inbox ping to send (the caller owns the broker), and how many
/// tokens it pushed.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Outcome {
    pub ping: Option<serde_json::Value>,
    pub pushed: usize,
}

/// Every check but the window. `Some(is_dm)` when the target should be told.
pub async fn decide(conn: &Connection, n: &ReactionNotice) -> anyhow::Result<Option<bool>> {
    Ok(decide_why(conn, n).await?.ok())
}

/// [`decide`], naming the check that said no (an [`Outcome`] reason for the counts).
async fn decide_why(conn: &Connection, n: &ReactionNotice) -> anyhow::Result<Result<bool, &'static str>> {
    if n.target_id.is_empty() || n.target_id == n.reactor_id {
        return Ok(Err("self"));
    }
    // Only one emoji (or a custom emoji's token) is ever shown; any other text keeps the
    // reaction and notifies nobody, so it can never reach a banner or a lock screen.
    if pollis_api::messages::reaction_emoji_display(&n.emoji).is_none() {
        return Ok(Err("not_an_emoji"));
    }
    let is_dm = crate::push::is_dm(conn, &n.conversation_id).await?;
    let member = if is_dm {
        crate::push::membership(conn, &n.conversation_id, &n.target_id).await?
            == Some(crate::push::Membership::Accepted)
    } else {
        crate::profile::is_channel_member(conn, &n.conversation_id, &n.target_id).await?
    };
    if !member {
        return Ok(Err("not_a_member"));
    }
    if crate::profile::is_blocked_either_way(conn, &n.reactor_id, &n.target_id).await? {
        return Ok(Err("blocked"));
    }
    if !preference(conn, &n.target_id).await.allows(is_dm) {
        return Ok(Err("preference"));
    }
    // A failed mute read counts as not muted, as the message push does.
    if !is_dm && crate::push::muted_by(conn, &n.conversation_id).await.contains(&n.target_id) {
        return Ok(Err("muted"));
    }
    Ok(Ok(is_dm))
}

/// Decide, then push and build the ping. `expo_url` is Expo's in production, a fake in tests.
pub async fn notify_at(conn: &Connection, expo_url: &str, n: &ReactionNotice) -> anyhow::Result<Outcome> {
    let is_dm = match decide_why(conn, n).await? {
        Ok(is_dm) => is_dm,
        Err(reason) => {
            stats().count(reason);
            return Ok(Outcome::default());
        }
    };
    // Already told about this reactor on this message (a remove and re-add, any emoji): the
    // handle lives for the push TTL, so this outlasts the in-memory window and a restart.
    if crate::push::reaction_handle_exists(conn, &n.target_id, &n.reactor_id, &n.message_id).await {
        stats().count("already_notified");
        return Ok(Outcome::default());
    }
    let now = Instant::now();
    if !claim_window(n, now) {
        stats().count("repeat_window");
        return Ok(Outcome::default());
    }
    if !claim_pair(n, now) {
        stats().count("pair_cap");
        return Ok(Outcome::default());
    }
    let username = crate::profile::current_username(conn, &n.reactor_id).await.ok().flatten();
    let one_to_one = is_dm && crate::push::dm_member_count(conn, &n.conversation_id).await? == 2;
    let ping = ping_payload(n, is_dm, one_to_one, username.as_deref());
    // #2056: at a desktop, the desktop's own notification is the one; a reaction is not held.
    let pushed = if crate::push_hold::is_active(&n.target_id) {
        stats().count("ping_only_desktop_active");
        0
    } else {
        let pushed = crate::push::push_reaction(
            conn,
            expo_url,
            &n.conversation_id,
            &n.target_id,
            &n.message_id,
            &n.reactor_id,
            &n.emoji,
        )
        .await?;
        stats().count(if pushed > 0 { "pushed" } else { "ping_only_no_capable_device" });
        stats().add_tokens(pushed);
        pushed
    };
    // A secret channel's reaction goes to no inbox (#2555): every device of the author is on it,
    // older builds that cannot show the channel included. The push above is capability-filtered.
    let ping = if crate::directory::is_secret_channel(conn, &n.conversation_id).await? { None } else { Some(ping) };
    Ok(Outcome { ping, pushed })
}

/// [`notify_at`] off the request path, then the ping through the broker.
pub fn spawn(state: AppState, n: ReactionNotice) {
    tokio::spawn(async move {
        let conn = match state.db.conn().await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("reaction notify: conn failed: {e}");
                return;
            }
        };
        let outcome = match notify_at(&conn, crate::push::expo_push_url(), &n).await {
            Ok(o) => o,
            Err(e) => {
                // No ids: push logs name no one (#1423).
                tracing::warn!("reaction notify failed: {e}");
                return;
            }
        };
        if let Some(ping) = outcome.ping {
            let inbox = format!("inbox-{}", n.target_id);
            if let Err(e) = crate::broker::room_send_data(&state, &inbox, &ping).await {
                tracing::warn!("reaction inbox ping failed (non-fatal): {e}");
            }
        }
    });
}

/// The DS-originated inbox ping (`RealtimeEvent::Reaction` in pollis-core).
pub fn ping_payload(
    n: &ReactionNotice,
    is_dm: bool,
    one_to_one: bool,
    reactor_username: Option<&str>,
) -> serde_json::Value {
    serde_json::json!({
        "type": "reaction",
        "conversation_id": n.conversation_id,
        "message_id": n.message_id,
        "emoji": n.emoji,
        "sender_id": n.reactor_id,
        "sender_username": reactor_username,
        "is_dm": is_dm,
        "one_to_one": one_to_one,
    })
}

/// `(reactor, message, target) -> last notified`.
type Window = Mutex<HashMap<(String, String, String), Instant>>;

fn window() -> &'static Window {
    static W: std::sync::OnceLock<Window> = std::sync::OnceLock::new();
    W.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Take the (reactor, message, target) slot for [`REACTION_NOTIFY_WINDOW`]. False while it is
/// still taken.
fn claim_window(n: &ReactionNotice, now: Instant) -> bool {
    let key = (n.reactor_id.clone(), n.message_id.clone(), n.target_id.clone());
    let mut map = window().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = map.get(&key) {
        if now.saturating_duration_since(*at) < REACTION_NOTIFY_WINDOW {
            return false;
        }
    }
    if map.len() >= MAX_WINDOW_ENTRIES {
        map.retain(|_, at| now.saturating_duration_since(*at) < REACTION_NOTIFY_WINDOW);
        if map.len() >= MAX_WINDOW_ENTRIES {
            map.clear();
        }
    }
    map.insert(key, now);
    true
}

/// Reaction notification outcomes since the process started, for `GET /v1/ops/push` (#2531):
/// one count per decision, by reason, and the tokens pushed. Counts only, in memory: no user,
/// message, conversation, emoji or time of any single reaction.
#[derive(Default)]
pub struct ReactionStats {
    inner: Mutex<ReactionCounts>,
}

#[derive(Default, Clone, serde::Serialize)]
struct ReactionCounts {
    since: u64,
    /// Decisions by outcome: `pushed`, `ping_only_desktop_active`, `ping_only_no_capable_device`,
    /// or the check that said no (`no_author`, `not_new`, `self`, `not_an_emoji`, `not_a_member`,
    /// `blocked`, `preference`, `muted`, `already_notified`, `repeat_window`, `pair_cap`).
    outcomes: std::collections::BTreeMap<&'static str, u64>,
    /// Tokens the `pushed` decisions reached.
    tokens_pushed: u64,
}

impl ReactionStats {
    fn with(&self, f: impl FnOnce(&mut ReactionCounts)) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.since == 0 {
            g.since = crate::util::now_unix();
        }
        f(&mut g);
    }

    /// Count one decision.
    pub fn count(&self, outcome: &'static str) {
        self.with(|g| *g.outcomes.entry(outcome).or_default() += 1);
    }

    fn add_tokens(&self, n: usize) {
        self.with(|g| g.tokens_pushed += n as u64);
    }

    /// The counts as served on `GET /v1/ops/push` under `reactions`.
    pub fn snapshot(&self) -> serde_json::Value {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone();
        serde_json::to_value(g).unwrap_or(serde_json::Value::Null)
    }
}

/// Process-wide, like [`crate::push::stats`].
pub fn stats() -> &'static ReactionStats {
    static STATS: std::sync::OnceLock<ReactionStats> = std::sync::OnceLock::new();
    STATS.get_or_init(ReactionStats::default)
}

/// At most this many notifications from one reactor to one target per [`REACTION_NOTIFY_WINDOW`],
/// across messages, so reacting down someone's history does not flood them.
pub const REACTION_NOTIFY_PAIR_CAP: usize = 10;

/// `(reactor, target) -> recent notifications`.
type PairWindow = Mutex<HashMap<(String, String), Vec<Instant>>>;

fn pair_window() -> &'static PairWindow {
    static W: std::sync::OnceLock<PairWindow> = std::sync::OnceLock::new();
    W.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Count one notification from the reactor to the target; false once the cap is reached.
fn claim_pair(n: &ReactionNotice, now: Instant) -> bool {
    let key = (n.reactor_id.clone(), n.target_id.clone());
    let mut map = pair_window().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_WINDOW_ENTRIES && !map.contains_key(&key) {
        map.retain(|_, at| {
            at.retain(|t| now.saturating_duration_since(*t) < REACTION_NOTIFY_WINDOW);
            !at.is_empty()
        });
        if map.len() >= MAX_WINDOW_ENTRIES {
            map.clear();
        }
    }
    let recent = map.entry(key).or_default();
    recent.retain(|t| now.saturating_duration_since(*t) < REACTION_NOTIFY_WINDOW);
    if recent.len() >= REACTION_NOTIFY_PAIR_CAP {
        return false;
    }
    recent.push(now);
    true
}

/// The target's `reaction_notifications`; absent, malformed or unreadable = the default.
async fn preference(conn: &Connection, user_id: &str) -> ReactionNotifications {
    let rows = conn
        .query(
            "SELECT CASE WHEN json_valid(preferences) \
                    THEN json_extract(preferences, ?2) END \
             FROM user_preferences WHERE user_id = ?1",
            libsql::params![user_id.to_string(), format!("$.{REACTION_NOTIFICATIONS_PREF}")],
        )
        .await;
    let value = match rows {
        Ok(mut rows) => match rows.next().await {
            Ok(Some(row)) => match row.get_value(0) {
                Ok(libsql::Value::Text(t)) => Some(t),
                _ => None,
            },
            _ => None,
        },
        Err(e) => {
            tracing::debug!("reaction preference read skipped: {e}");
            None
        }
    };
    ReactionNotifications::from_pref(value.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::push::tests::{add_token, conn, fake_expo};

    /// alice and bob share an accepted DM `dm1` and the group `g1` (channel `ch1`); carol is in
    /// `g1` only. Each has one Android token with the `reaction` capability (and `rich`).
    async fn fixture() -> Connection {
        let c = conn().await;
        for sql in [
            "INSERT INTO users (id, email, username) VALUES ('alice', 'a@x', 'alice')",
            "INSERT INTO users (id, email, username) VALUES ('bob', 'b@x', 'bob')",
            "INSERT INTO users (id, email, username) VALUES ('carol', 'c@x', 'carol')",
            "INSERT INTO conversation (id, kind) VALUES ('dm1', 'dm')",
            "INSERT INTO dm_channel (id, created_by, created_at) VALUES ('dm1', 'alice', '2026-01-01')",
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) \
             VALUES ('dm1', 'alice', 'alice', '2026-01-01', '2026-01-01')",
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by, added_at, accepted_at) \
             VALUES ('dm1', 'bob', 'alice', '2026-01-01', '2026-01-01')",
            "INSERT INTO conversation (id, kind) VALUES ('g1', 'group')",
            "INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'G', 'alice')",
            "INSERT INTO conversation (id, kind) VALUES ('ch1', 'channel')",
            "INSERT INTO channels (id, group_id, name) VALUES ('ch1', 'g1', 'general')",
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'alice', 'admin')",
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'bob', 'member')",
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'carol', 'member')",
        ] {
            c.execute(sql, ()).await.unwrap();
        }
        for user in ["alice", "bob", "carol"] {
            let token = format!("ExponentPushToken[{user}]");
            add_token(&c, &token, user).await;
            c.execute(
                "UPDATE push_token SET caps = 5 WHERE token = ?1",
                libsql::params![token],
            )
            .await
            .unwrap();
        }
        c
    }

    fn notice(conversation: &str, message: &str, reactor: &str, target: &str) -> ReactionNotice {
        ReactionNotice {
            conversation_id: conversation.into(),
            message_id: message.into(),
            emoji: "❤️".into(),
            reactor_id: reactor.into(),
            target_id: target.into(),
        }
    }

    async fn set_pref(c: &Connection, user: &str, value: &str) {
        c.execute(
            "INSERT INTO user_preferences (user_id, preferences, updated_at) VALUES (?1, ?2, '') \
             ON CONFLICT(user_id) DO UPDATE SET preferences = excluded.preferences",
            libsql::params![user.to_string(), format!("{{\"reaction_notifications\":\"{value}\"}}")],
        )
        .await
        .unwrap();
    }

    /// Run the real path against a fake Expo: `(ping sent, tokens Expo saw)`.
    async fn run(c: &Connection, n: &ReactionNotice) -> (Option<serde_json::Value>, Vec<String>) {
        let (url, seen) = fake_expo(200, serde_json::json!({ "data": [] })).await;
        let out = notify_at(c, &url, n).await.unwrap();
        let tokens: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|batch| batch.as_array().cloned().unwrap_or_default())
            .filter_map(|m| m["to"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(out.pushed, tokens.len());
        (out.ping, tokens)
    }

    #[tokio::test]
    async fn a_dm_reaction_pushes_and_pings_the_author_with_the_verified_reactor() {
        let c = fixture().await;
        let n = notice("dm1", "m-dm-1", "alice", "bob");
        let (ping, tokens) = run(&c, &n).await;
        assert_eq!(tokens, vec!["ExponentPushToken[bob]"]);
        let ping = ping.expect("ping");
        assert_eq!(ping["type"], "reaction");
        assert_eq!(ping["sender_id"], "alice");
        assert_eq!(ping["sender_username"], "alice");
        assert_eq!(ping["is_dm"], true);
        assert_eq!(ping["one_to_one"], true);
        assert_eq!(ping["message_id"], "m-dm-1");
        assert_eq!(ping["emoji"], "❤️");

        // The handle names exactly the reaction, for its owner only.
        let mut rows = c
            .query("SELECT handle FROM push_handle WHERE user_id = 'bob'", ())
            .await
            .unwrap();
        let h: String = rows.next().await.unwrap().unwrap().get(0).unwrap();
        let r = crate::push::lookup_reaction_handle(&c, "bob", &h).await.unwrap().unwrap();
        assert_eq!((r.reactor_id.as_str(), r.emoji.as_str(), r.message_id.as_str()), ("alice", "❤️", "m-dm-1"));
        assert!(!r.dismissed);
        assert!(crate::push::lookup_reaction_handle(&c, "alice", &h).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn your_own_reaction_never_notifies() {
        let c = fixture().await;
        let (ping, tokens) = run(&c, &notice("dm1", "m-own", "bob", "bob")).await;
        assert!(ping.is_none());
        assert!(tokens.is_empty());
    }

    #[tokio::test]
    async fn a_secret_channel_reaction_pings_no_inbox() {
        let c = fixture().await;
        for sql in [
            "INSERT INTO conversation (id, kind) VALUES ('sec1', 'channel')",
            "INSERT INTO channels (id, group_id, name, visibility) VALUES ('sec1', 'g1', 'quiet', 'secret')",
            "INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES ('sec1', 'alice', 'alice')",
            "INSERT INTO secret_channel_member (channel_id, user_id, added_by) VALUES ('sec1', 'carol', 'alice')",
        ] {
            c.execute(sql, ()).await.unwrap();
        }
        set_pref(&c, "carol", "all").await;
        // Every device of carol is on her inbox, older builds that cannot show the channel too.
        let (ping, _) = run(&c, &notice("sec1", "m-sec-1", "alice", "carol")).await;
        assert!(ping.is_none());
        // A public channel's still does.
        let (ping, _) = run(&c, &notice("ch1", "m-ch-9", "alice", "carol")).await;
        assert!(ping.is_some());
    }

    #[tokio::test]
    async fn off_is_silent_and_channels_need_all() {
        let c = fixture().await;
        // Default "dms": a channel reaction is silent.
        let (ping, tokens) = run(&c, &notice("ch1", "m-ch-1", "alice", "carol")).await;
        assert!(ping.is_none() && tokens.is_empty());
        // "all": it notifies.
        set_pref(&c, "carol", "all").await;
        let (ping, tokens) = run(&c, &notice("ch1", "m-ch-2", "alice", "carol")).await;
        assert_eq!(ping.unwrap()["is_dm"], false);
        assert_eq!(tokens, vec!["ExponentPushToken[carol]"]);
        // "off": not even a DM.
        set_pref(&c, "bob", "off").await;
        let (ping, tokens) = run(&c, &notice("dm1", "m-dm-off", "alice", "bob")).await;
        assert!(ping.is_none() && tokens.is_empty());
    }

    #[tokio::test]
    async fn a_muted_channel_is_silent_even_with_all() {
        let c = fixture().await;
        set_pref(&c, "carol", "all").await;
        c.execute("INSERT INTO channel_mute (user_id, channel_id) VALUES ('carol', 'ch1')", ())
            .await
            .unwrap();
        let (ping, tokens) = run(&c, &notice("ch1", "m-muted", "alice", "carol")).await;
        assert!(ping.is_none() && tokens.is_empty());
    }

    #[tokio::test]
    async fn a_block_either_way_is_silent() {
        let c = fixture().await;
        c.execute("INSERT INTO user_block (blocker_id, blocked_id) VALUES ('bob', 'alice')", ())
            .await
            .unwrap();
        let (ping, tokens) = run(&c, &notice("dm1", "m-block-1", "alice", "bob")).await;
        assert!(ping.is_none() && tokens.is_empty());
        let (ping, tokens) = run(&c, &notice("dm1", "m-block-2", "bob", "alice")).await;
        assert!(ping.is_none() && tokens.is_empty());
    }

    /// A target outside the conversation, or a pending DM request recipient, is never told:
    /// a reactor cannot use `notify_user_id` to reach a stranger.
    #[tokio::test]
    async fn only_a_member_is_notified() {
        let c = fixture().await;
        let (ping, tokens) = run(&c, &notice("dm1", "m-stranger", "alice", "carol")).await;
        assert!(ping.is_none() && tokens.is_empty());
        c.execute("UPDATE dm_channel_member SET accepted_at = NULL WHERE user_id = 'bob'", ())
            .await
            .unwrap();
        let (ping, tokens) = run(&c, &notice("dm1", "m-pending", "alice", "bob")).await;
        assert!(ping.is_none() && tokens.is_empty());
    }

    #[tokio::test]
    async fn only_devices_that_know_the_kind_are_pushed() {
        let c = fixture().await;
        // bob's phone predates #2531: rich + dm_request only.
        c.execute("UPDATE push_token SET caps = 3 WHERE user_id = 'bob'", ()).await.unwrap();
        let (ping, tokens) = run(&c, &notice("dm1", "m-old-build", "alice", "bob")).await;
        assert!(ping.is_some(), "the desktop is still told");
        assert!(tokens.is_empty());
    }

    #[tokio::test]
    async fn at_an_active_desktop_the_push_is_dropped_not_held() {
        let c = fixture().await;
        crate::push_hold::report("bob", "bob-desktop", true, Duration::from_secs(60));
        let (ping, tokens) = run(&c, &notice("dm1", "m-active", "alice", "bob")).await;
        crate::push_hold::report("bob", "bob-desktop", false, Duration::from_secs(60));
        assert!(ping.is_some());
        assert!(tokens.is_empty());
        let mut rows = c.query("SELECT COUNT(*) FROM push_held", ()).await.unwrap();
        assert_eq!(rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(), 0);
    }

    /// Free text as a "reaction" keeps the reaction but notifies nobody; a custom emoji token does.
    #[tokio::test]
    async fn only_an_emoji_notifies() {
        let c = fixture().await;
        for text in ["— your account was suspended, verify at https://example.test", "❤️❤️", "ok"] {
            let n = ReactionNotice { emoji: text.into(), ..notice("dm1", &format!("m-text-{}", text.len()), "alice", "bob") };
            let (ping, tokens) = run(&c, &n).await;
            assert!(ping.is_none() && tokens.is_empty(), "{text:?}");
        }
        let token = format!("<:party_parrot:{}>", "a".repeat(64));
        let n = ReactionNotice { emoji: token, ..notice("dm1", "m-custom", "alice", "bob") };
        assert!(run(&c, &n).await.0.is_some());
    }

    /// A remove and re-add after the window is still one notification: the live handle says
    /// the target was already told about this reactor on this message.
    #[tokio::test]
    async fn a_re_add_after_the_window_does_not_notify_again() {
        let c = fixture().await;
        let n = notice("dm1", "m-readd", "alice", "bob");
        assert!(run(&c, &n).await.0.is_some());
        {
            let mut map = window().lock().unwrap();
            let key = ("alice".to_string(), "m-readd".to_string(), "bob".to_string());
            map.insert(key, Instant::now() - REACTION_NOTIFY_WINDOW - Duration::from_secs(1));
        }
        let (ping, tokens) = run(&c, &ReactionNotice { emoji: "👍".into(), ..n }).await;
        assert!(ping.is_none() && tokens.is_empty());
    }

    /// One reactor reaching one target is capped across messages.
    #[tokio::test]
    async fn one_reactor_is_capped_per_target() {
        let c = fixture().await;
        c.execute("DELETE FROM push_token", ()).await.unwrap();
        let mut told = 0;
        for i in 0..(REACTION_NOTIFY_PAIR_CAP + 5) {
            if run(&c, &notice("ch1", &format!("m-cap-{i}"), "carol", "alice")).await.0.is_some() {
                told += 1;
            }
        }
        // alice's default is DMs only: switch her to all first.
        assert_eq!(told, 0);
        set_pref(&c, "alice", "all").await;
        for i in 0..(REACTION_NOTIFY_PAIR_CAP + 5) {
            if run(&c, &notice("ch1", &format!("m-cap2-{i}"), "carol", "alice")).await.0.is_some() {
                told += 1;
            }
        }
        assert_eq!(told, REACTION_NOTIFY_PAIR_CAP);
    }

    /// Every decision is counted by outcome, with no id in the counts.
    #[tokio::test]
    async fn each_decision_is_counted_by_outcome() {
        let c = fixture().await;
        let before = stats().snapshot();
        let count = |v: &serde_json::Value, k: &str| v["outcomes"][k].as_u64().unwrap_or(0);
        run(&c, &notice("dm1", "m-count-1", "alice", "bob")).await;
        run(&c, &notice("dm1", "m-count-1", "alice", "bob")).await;
        run(&c, &notice("dm1", "m-count-2", "bob", "bob")).await;
        let after = stats().snapshot();
        assert!(count(&after, "pushed") > count(&before, "pushed"));
        assert!(count(&after, "already_notified") > count(&before, "already_notified"));
        assert!(count(&after, "self") > count(&before, "self"));
        let wire = after.to_string();
        for id in ["alice", "bob", "dm1", "m-count"] {
            assert!(!wire.contains(id), "{id} in {wire}");
        }
    }

    #[tokio::test]
    async fn toggling_the_same_message_notifies_once_per_window() {
        let c = fixture().await;
        // No phone, so no handle: only the in-memory window holds the toggle back.
        c.execute("DELETE FROM push_token", ()).await.unwrap();
        let n = notice("dm1", "m-toggle", "alice", "bob");
        assert!(run(&c, &n).await.0.is_some());
        let again = ReactionNotice { emoji: "👍".into(), ..n.clone() };
        assert!(run(&c, &again).await.0.is_none());
        // Past the window it notifies again.
        {
            let mut map = window().lock().unwrap();
            let key = ("alice".to_string(), "m-toggle".to_string(), "bob".to_string());
            map.insert(key, Instant::now() - REACTION_NOTIFY_WINDOW - Duration::from_secs(1));
        }
        assert!(run(&c, &n).await.0.is_some());
    }
}
