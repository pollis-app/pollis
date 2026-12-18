//! Domain A — message envelopes, edits/deletes, reactions, watermarks, and
//! attachment dedup rows (#419).
//!
//! Every domain-A table lives in the **MAIN DB**.
//!
//! ## Authorization (the security core)
//!
//! `gate` proves *which user* signed the request; each `apply_*` then proves the
//! user is *allowed* to make that specific write:
//!   - send / edit / delete: membership only; authorship is checked CLIENT-side (#607). Admin-delete also needs group admin.
//!   - reactions: the user is a member, and may only write/remove their OWN
//!     reaction (`user_id` is bound to the authenticated user).
//!   - watermark: own `(user, device)` only, as a member; the cursor passes [`check_cursor_stamp`].
//!   - envelope GC: MIN watermark over live member devices (#720), never message age (I3); see [`sweep_envelope_gc`].
//!   - attachment refs (#690): derived from envelope existence ([`live_ref_exists`]); register binds to the author (#1165).
//!
//! With `authed == None` (auth off) the membership/identity checks are skipped.

use axum::{
    extract::State,
    response::Response,
};
use libsql::Connection;
use ulid::Ulid;

use crate::error::AppError;
use crate::writes::{
    gate_and_parse,
    gate_identity_and_parse,
    is_member,
    outcome_response,
    resolve_actor,
    RawRequest,
    WriteOutcome,
};
use crate::AppState;

// Request bodies live in `pollis-api`, shared with pollis-core.
pub use pollis_api::messages::*;

// Envelope GC: delete only `sent_at` below the MIN `last_fetched_at` over LIVE member devices, never by age (I3).
//
// Never add a time-based or other delivery-blind gate here: age is not evidence of delivery (F3).
//
// #720: a device whose last REPORT (`reported_at`, not a cursor) is older than `?2` stops pinning.
//
// Fails CLOSED on `reported_at IS NULL`: unknown report time is not dormancy.
//
// What remains fails CLOSED on every edge:
//   * `COUNT(ud.device_id) = COUNT(cw.last_fetched_at)` — every current member
//     device must have REPORTED a watermark. The LEFT JOIN yields NULL for a
//     device with no `conversation_watermark` row and `COUNT` skips NULLs, so a
//     never-reported device (brand-new, or long absent) breaks the equality, the
//     CASE returns NULL, and `sent_at < NULL` is NULL — nothing is deleted.
//   * `MIN(cw.last_fetched_at)` — the floor is the SLOWEST reporter's cursor, so
//     one eager device racing ahead cannot raise it.
//   * an EMPTY member-device set aggregates to `COUNT 0 = COUNT 0` with
//     `MIN(...) = NULL` over zero rows, so the CASE again returns NULL. A roster
//     that resolves to nobody is not evidence that everybody collected.
//
// Revoked devices are excluded (#685, I5), matching `commit::current_member_devices`. So is a
// device that has never published its cert (#2212): it cannot authenticate a fetch or hold a
// leaf, and its first publish seeds it at the head (`bootstrap::seed_conversation_watermarks`),
// so no envelope stored before then is ever owed to it.
//
// The roster lives in a macro (#722) so `roster_parity_tests` SELECTs exactly what the DELETEs aggregate.

/// The channel roster: every non-revoked, certified device of every member of
/// the group that owns channel `?1`, LEFT JOINed to that device's watermark for `?1`.
macro_rules! channel_member_device_rows {
    () => {
        "FROM group_member gm
       JOIN channels c ON c.id = ?1 AND c.group_id = gm.group_id
                      AND (c.visibility = 'public'
                           OR EXISTS (SELECT 1 FROM secret_channel_member scm
                                      WHERE scm.channel_id = c.id AND scm.user_id = gm.user_id))
       JOIN user_device ud ON ud.user_id = gm.user_id AND ud.revoked_at IS NULL
                         AND ud.mls_signature_pub IS NOT NULL
       LEFT JOIN conversation_watermark cw
              ON cw.conversation_id = ?1
             AND cw.user_id = ud.user_id
             AND cw.device_id = ud.device_id"
    };
}

/// The DM roster: every non-revoked, certified device of every member of DM
/// channel `?1`, LEFT JOINed to that device's watermark for `?1`.
macro_rules! dm_member_device_rows {
    () => {
        "FROM dm_channel_member dcm
       JOIN user_device ud ON ud.user_id = dcm.user_id AND ud.revoked_at IS NULL
                         AND ud.mls_signature_pub IS NOT NULL
       LEFT JOIN conversation_watermark cw
              ON cw.conversation_id = ?1
             AND cw.user_id = ud.user_id
             AND cw.device_id = ud.device_id
       WHERE dcm.dm_channel_id = ?1"
    };
}

// The `?2` staleness arm sits OUTSIDE the roster macro, for parity (I5).
//
// `?2` is a SQLite datetime modifier, bound only via `cleanup_conversation_envelopes` (#720).

/// The channel floor: the highest `seq` every live member device of channel
/// `?1` has collected, or NULL whenever any edge above fails closed. The DELETE
/// collects up to it; the sweep's screen ([`GC_CANDIDATES_SQL`]) evaluates the
/// same text per conversation (#2184).
macro_rules! channel_envelope_floor {
    () => {
        concat!(
            "SELECT CASE
                WHEN COUNT(ud.device_id) = COUNT(cw.last_seq)
                THEN MIN(cw.last_seq)
                ELSE NULL
              END
       ",
            channel_member_device_rows!(),
            "
       WHERE cw.reported_at IS NULL OR cw.reported_at >= datetime('now', ?2)"
        )
    };
}

/// The DM floor, as [`channel_envelope_floor`] for DM channel `?1`.
macro_rules! dm_envelope_floor {
    () => {
        concat!(
            "SELECT CASE
                WHEN COUNT(ud.device_id) = COUNT(cw.last_seq)
                THEN MIN(cw.last_seq)
                ELSE NULL
              END
       ",
            dm_member_device_rows!(),
            "
         AND (cw.reported_at IS NULL OR cw.reported_at >= datetime('now', ?2))"
        )
    };
}

const CLEANUP_CHANNEL_ENVELOPES: &str = concat!(
    "\
DELETE FROM message_envelope
 WHERE conversation_id = ?1
   AND seq <= (
       ",
    channel_envelope_floor!(),
    "
     )"
);

const CLEANUP_DM_ENVELOPES: &str = concat!(
    "\
DELETE FROM message_envelope
 WHERE conversation_id = ?1
   AND seq <= (
       ",
    dm_envelope_floor!(),
    "
     )"
);

/// A floor subquery re-aimed at the screen's row (#2184): the conversation is
/// `cand.cid` instead of the `?1` bind, and the staleness modifier moves from
/// `?2` to `?1`. Nothing else in the text changes, so the floor the sweep
/// screens with is the floor the DELETE collects up to.
fn floor_for_candidate(floor: &str) -> String {
    floor.replace("?1", "cand.cid").replace("?2", "?1")
}

/// Every conversation holding envelopes, in one statement (#2184): its id,
/// whether it is a DM (the probe the sweep always used: an id in
/// `dm_channel_member`), its lowest retained `seq`, and its floor. `?1` is the
/// staleness modifier.
///
/// `seq IS NOT NULL` lets SQLite read `message_envelope` through the partial
/// `idx_envelope_conv_seq` alone. It drops nothing: every envelope has a seq
/// (migration 000058), and `seq <= floor` never matches a NULL one.
///
/// Only a SCREEN. The sweep runs the canonical `CLEANUP_*` DELETE for each
/// conversation with `min_seq <= floor`, and that DELETE re-checks the whole
/// fail-closed predicate itself; the floor is never moved into a DELETE. A
/// screen that wrongly skipped a conversation would only defer its collection,
/// and `gc_sweep_set_tests` pins that it skips none.
static GC_CANDIDATES_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "\
WITH k AS MATERIALIZED (
  SELECT conversation_id AS cid, MIN(seq) AS min_seq
    FROM message_envelope
   WHERE seq IS NOT NULL
   GROUP BY conversation_id
), cand AS MATERIALIZED (
  SELECT k.cid AS cid, k.min_seq AS min_seq,
         EXISTS (SELECT 1 FROM dm_channel_member WHERE dm_channel_id = k.cid) AS is_dm
    FROM k
)
SELECT cand.cid, cand.is_dm, cand.min_seq,
       CASE WHEN cand.is_dm THEN ({dm}) ELSE ({channel}) END
  FROM cand",
        dm = floor_for_candidate(dm_envelope_floor!()),
        channel = floor_for_candidate(channel_envelope_floor!()),
    )
});

/// The staleness window when `POLLIS_DS_WATERMARK_STALE_MONTHS` is unset, as a
/// SQLite `datetime()` modifier: a member device that has not reported a
/// watermark in this long stops pinning envelope retention.
///
/// The documented policy, 12 months (#1486); changing it is a product decision, not a tuning knob.
pub const DEFAULT_WATERMARK_STALE_MODIFIER: &str = "-12 months";

/// The configured device-staleness window as a SQLite `datetime()` modifier,
/// bound as `?2` into the `CLEANUP_*` predicates.
///
/// `POLLIS_DS_WATERMARK_STALE_MONTHS` = N months (default 12); `0` disables it; garbage falls back.
pub fn watermark_stale_modifier() -> String {
    stale_modifier_from(std::env::var("POLLIS_DS_WATERMARK_STALE_MONTHS").ok().as_deref())
}

/// [`watermark_stale_modifier`] over an explicit raw value, so the mapping is
/// testable without mutating the process environment.
fn stale_modifier_from(raw: Option<&str>) -> String {
    match raw.and_then(|v| v.trim().parse::<u32>().ok()) {
        Some(0) => "-1000 years".to_string(),
        Some(n) => format!("-{n} months"),
        None => DEFAULT_WATERMARK_STALE_MODIFIER.to_string(),
    }
}

/// Sweep cadence when `POLLIS_DS_GC_SWEEP_SECS` is unset or unparseable.
pub const DEFAULT_GC_SWEEP_SECS: u64 = 3600;

/// The envelope-GC cadence the sweep loop **actually binds**, in seconds; `0`
/// disables the sweep.
///
/// Shared with `GET /v1/config` so the reported value is the effective one (#760).
pub fn gc_sweep_secs() -> u64 {
    std::env::var("POLLIS_DS_GC_SWEEP_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_GC_SWEEP_SECS)
}

/// Identity-free growth metrics for `message_envelope`, computed by the sweep and
/// served on `GET /v1/retention/metrics`. Deliberately holds NO conversation id
/// or user id (see `docs/metadata-retention-policy.md` §3) — only counts and the
/// shape of the worst offender.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct RetentionSnapshot {
    /// Total surviving `message_envelope` rows across all conversations.
    pub total_envelopes: i64,
    /// How many distinct conversations still hold at least one envelope.
    pub conversations_with_envelopes: i64,
    /// The oldest `sent_at` still retained anywhere (a timestamp, not an id).
    pub oldest_sent_at: Option<String>,
    /// The worst offender's envelope count — the single conversation holding the
    /// most envelopes. No id: the SHAPE only.
    pub largest_conversation_envelopes: i64,
    /// That worst offender's oldest retained `sent_at`.
    pub largest_conversation_oldest_sent_at: Option<String>,
}

impl RetentionSnapshot {
    /// Fold in one conversation holding `count` envelopes, the oldest sent at
    /// `oldest`. Ties keep the first largest seen.
    fn add_conversation(&mut self, count: i64, oldest: Option<String>) {
        if count <= 0 {
            return;
        }
        self.total_envelopes += count;
        self.conversations_with_envelopes += 1;
        self.oldest_sent_at = min_opt(self.oldest_sent_at.take(), oldest.clone());
        if count > self.largest_conversation_envelopes {
            self.largest_conversation_envelopes = count;
            self.largest_conversation_oldest_sent_at = oldest;
        }
    }
}

/// Shared, in-memory home for the latest [`RetentionSnapshot`]. The sweep writes
/// it after each run; `GET /v1/retention/metrics` reads it. `None` until the
/// first sweep completes.
pub type RetentionMetricsHandle = std::sync::Arc<std::sync::Mutex<Option<RetentionSnapshot>>>;

/// The conversation a message belongs to, resolved from any envelope carrying
/// its id (used to membership-gate reactions, which only know `message_id`).
async fn conversation_for_message(
    conn: &Connection,
    message_id: &str,
) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT conversation_id FROM message_envelope WHERE id = ?1 LIMIT 1",
            libsql::params![message_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get::<String>(0)?),
        None => None,
    })
}

/// The caller's role in the group that owns `conversation_id` (a text channel).
/// `None` when the conversation is not a group channel (e.g. a DM, which has no
/// `channels` row and no admin concept) or the caller is not a member. For a
/// secret channel (#2555) the caller must be in the channel itself: group
/// admins moderate only what they can read.
async fn channel_group_role(
    conn: &Connection,
    conversation_id: &str,
    user_id: &str,
) -> anyhow::Result<Option<String>> {
    let sql = format!(
        "SELECT gm.role FROM channels c \
         JOIN group_member gm ON gm.group_id = c.group_id \
         WHERE c.id = ?1 AND gm.user_id = ?2 \
           AND (c.visibility = 'public' OR {})",
        crate::writes::secret_member_predicate("?1", "?2"),
    );
    let mut rows = conn
        .query(&sql, libsql::params![conversation_id.to_string(), user_id.to_string()])
        .await?;
    Ok(match rows.next().await? {
        Some(row) => Some(row.get::<String>(0)?),
        None => None,
    })
}

/// A DS-issued timestamp for the textual `sent_at` / `created_at` columns.
///
/// Lexically compared against client stamps, so always emit nanoseconds (`'+'` < `'.'`).
pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, false)
}

/// **The** value a server-side seed writes into
/// `conversation_watermark.last_fetched_at` (#908). Every seed path — device
/// registration ([`crate::bootstrap`]), DM creation and DM member-add
/// ([`crate::profile`]), group join ([`crate::groups`]) — goes through here.
///
/// Lexically compared against RFC 3339 `sent_at`; SQLite's `datetime('now')` sorts below all of them.
///
/// **Not for `reported_at`**, which is compared against `datetime('now', ?)` and keeps SQLite's format.
pub(crate) fn seeded_watermark_cursor() -> String {
    now_rfc3339()
}

// Client cursor stamps are BOUNDED: a `9999-…` one blacked out a chat.
//
// Kept client-chosen (#844) but must be canonical UTC RFC 3339, at most [`CURSOR_STAMP_SKEW_SECS`] ahead.

/// How far ahead of the DS clock a client-chosen `sent_at` /
/// `last_fetched_at` may sit. The request-signature replay window
/// ([`crate::auth::REPLAY_WINDOW_SECS`]): a client that could not sign inside
/// it cannot post at all, so the bound costs an honest client nothing new.
pub const CURSOR_STAMP_SKEW_SECS: i64 = crate::auth::REPLAY_WINDOW_SECS;

/// Why a client-chosen cursor stamp was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampRejection {
    /// Not one of the canonical UTC RFC 3339 renderings (`…+00:00`, with 0, 3, 6
    /// or 9 fraction digits) — which is the only shape whose lexical order is
    /// chronological order against everything else in the column.
    NotCanonical,
    /// Parses, but denotes an instant more than [`CURSOR_STAMP_SKEW_SECS`] past
    /// the DS clock.
    InFuture,
}

/// The one admission check for a client-chosen `sent_at` or `last_fetched_at`; `now` is injected.
///
/// Canonical = re-renders byte-for-byte as chrono UTC at 0/3/6/9 fraction digits; anything else mis-sorts.
pub fn check_cursor_stamp(
    value: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(), StampRejection> {
    let parsed = chrono::DateTime::parse_from_rfc3339(value)
        .map_err(|_| StampRejection::NotCanonical)?;
    if parsed.offset().local_minus_utc() != 0 {
        return Err(StampRejection::NotCanonical);
    }
    let utc = parsed.to_utc();
    let canonical = [
        chrono::SecondsFormat::Secs,
        chrono::SecondsFormat::Millis,
        chrono::SecondsFormat::Micros,
        chrono::SecondsFormat::Nanos,
    ]
    .iter()
    .any(|fmt| utc.to_rfc3339_opts(*fmt, false) == value);
    if !canonical {
        return Err(StampRejection::NotCanonical);
    }
    if utc > now + chrono::Duration::seconds(CURSOR_STAMP_SKEW_SECS) {
        return Err(StampRejection::InFuture);
    }
    Ok(())
}

/// [`check_cursor_stamp`] at the DS clock, mapped to the `sent_at` refusals.
fn admit_sent_at(value: &str) -> Result<(), WriteOutcome> {
    match check_cursor_stamp(value, chrono::Utc::now()) {
        Ok(()) => Ok(()),
        Err(StampRejection::NotCanonical) => Err(WriteOutcome::Invalid(
            "sent_at must be a canonical UTC RFC 3339 stamp",
        )),
        Err(StampRejection::InFuture) => Err(WriteOutcome::Invalid(
            "sent_at is too far ahead of the server clock",
        )),
    }
}

/// [`check_cursor_stamp`] at the DS clock, mapped to the `last_fetched_at`
/// refusals.
fn admit_last_fetched_at(value: &str) -> Result<(), WriteOutcome> {
    match check_cursor_stamp(value, chrono::Utc::now()) {
        Ok(()) => Ok(()),
        Err(StampRejection::NotCanonical) => Err(WriteOutcome::Invalid(
            "last_fetched_at must be a canonical UTC RFC 3339 stamp",
        )),
        Err(StampRejection::InFuture) => Err(WriteOutcome::Invalid(
            "last_fetched_at is too far ahead of the server clock",
        )),
    }
}

pub async fn send_message(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<SendMessageBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let log = state.log_db.conn().await?;
    let (outcome, replayed) =
        send_envelope_once(&conn, &log, authed.as_deref(), &parsed).await?;

    // Best-effort push AFTER the envelope lands (#987); sender from the AUTHENTICATED user (#331); not on replay (#1335).
    if matches!(outcome, WriteOutcome::Ok) && !replayed {
        if let Some(mut audience) =
            crate::push::PushAudience::from_send(parsed.push_to.clone(), parsed.push_mentions.clone())
        {
            let sender = authed.clone().unwrap_or_else(|| {
                parsed.sender_id.clone().unwrap_or_default()
            });
            let conversation_id = parsed.conversation_id.clone();
            // #2056: the handle records which message it is for, so a read clears it by position.
            let message = crate::push::PushMessage {
                id: parsed.id.clone(),
                sent_at: parsed.sent_at.clone(),
            };
            let state = state.clone();
            tokio::spawn(async move {
                let conn = match state.db.conn().await {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!("push fan-out: conn failed: {e}");
                        return;
                    }
                };
                // #2557: whoever is in the channel's call is not woken by its messages.
                audience.in_call =
                    crate::broker::call_members_for_push(&state, &conn, &conversation_id).await;
                if let Err(e) = crate::push::notify_new_message(
                    &conn,
                    &conversation_id,
                    &sender,
                    &audience,
                    Some(&message),
                )
                .await
                {
                    // No conversation id: push logs name nothing (#1423).
                    tracing::warn!("push fan-out failed: {e}");
                }
            });
        }
    }

    outcome_response::<SendMessageBody>(outcome)
}

/// INSERT a `type='message'` envelope (the send). Authz: the authenticated user
/// is a current member of the conversation.
///
/// The stored row names no author, sealed flag or not (#331, #2478): see
/// [`insert_envelope`]. An unsealed body's `sender_id` is still held to the
/// signer, as the actor it claims to be.
pub async fn apply_send_message(
    conn: &Connection,
    authed: Option<&str>,
    body: &SendMessageBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = send_actor(authed, body);
    let probe = send_probe(conn, body, &actor).await?;
    apply_send_probed(conn, authed, body, actor, &probe).await
}

/// The member-check user of a send: whose membership is verified. Never
/// stored (#2478). `Err` is the refusal [`resolve_actor`] gives an unsealed
/// send signed by someone else.
type SendActor = Result<String, WriteOutcome>;

fn send_actor(authed: Option<&str>, body: &SendMessageBody) -> SendActor {
    if body.sealed != 0 {
        return Ok(match authed {
            // The authenticated writer; a sealed body's `sender_id` is the
            // sentinel, so it names nobody to hold to the signer.
            Some(u) => u.to_string(),
            // No-auth fallback: the body's claim is all there is.
            None => body.sender_id.clone().unwrap_or_default(),
        });
    }
    resolve_actor(authed, body.sender_id.as_deref())
}

/// Everything a send reads before it decides, in ONE round trip (#2180): the
/// stored envelope under `body.id` (a replay), what `body.conversation_id`
/// resolves to (the epoch gate's MLS group), and whether the member-check
/// user is a member of `body.conversation_id`.
///
/// Read together, but evaluated in the order they always were (see
/// [`send_envelope_once`]); one snapshot instead of three only narrows what
/// could change between them.
struct SendProbe {
    /// `(conversation_id, type, delete_token_hash)` of the envelope stored under `body.id`.
    stored: Option<(String, String, Option<String>)>,
    /// [`crate::directory::resolve_conversation`] of `body.conversation_id`.
    resolved: Option<(String, crate::directory::ConversationKind)>,
    /// [`is_member`] of the member-check user in `body.conversation_id`.
    member: bool,
}

async fn send_probe(
    conn: &Connection,
    body: &SendMessageBody,
    actor: &SendActor,
) -> anyhow::Result<SendProbe> {
    let sql = format!(
        "SELECT (SELECT conversation_id FROM message_envelope WHERE id = :envelope_id), \
                (SELECT type FROM message_envelope WHERE id = :envelope_id), \
                (SELECT delete_token_hash FROM message_envelope WHERE id = :envelope_id), \
                {}, {}",
        crate::directory::RESOLVE_COLUMNS,
        crate::writes::member_predicate(":member_conversation", ":member_user"),
    );
    // A refused actor checks nobody's membership; the refusal decides first.
    let member_user = match actor {
        Ok(user) => libsql::Value::from(user.clone()),
        Err(_) => libsql::Value::Null,
    };
    let mut rows = conn
        .query(
            &sql,
            libsql::named_params! {
                ":envelope_id": body.id.clone(),
                ":resolve_id": body.conversation_id.clone(),
                ":member_conversation": body.conversation_id.clone(),
                ":member_user": member_user,
            },
        )
        .await?;
    let row = rows
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("send probe returned no row"))?;
    let stored = match row.get::<Option<String>>(0)? {
        Some(conversation_id) => Some((conversation_id, row.get(1)?, row.get(2)?)),
        None => None,
    };
    Ok(SendProbe {
        stored,
        resolved: crate::directory::decode_resolved(&row, 3, &body.conversation_id)?,
        member: row.get::<i64>(6)? != 0,
    })
}

/// The admission checks and the write of a send, on what [`send_probe`] read.
async fn apply_send_probed(
    conn: &Connection,
    authed: Option<&str>,
    body: &SendMessageBody,
    actor: SendActor,
    probe: &SendProbe,
) -> anyhow::Result<WriteOutcome> {
    if let Err(o) = actor {
        return Ok(o);
    }
    if authed.is_some() && !probe.member {
        return Ok(WriteOutcome::Forbidden);
    }
    // The stamp is the delivery cursor every recipient will adopt — bounded
    // before it can touch the table (see `check_cursor_stamp`).
    if let Err(refused) = admit_sent_at(&body.sent_at) {
        return Ok(refused);
    }
    // Every NEW envelope must carry a deletion capability (#1135); old NULL rows age out (#720).
    //
    // `Invalid`, not `Forbidden`: the caller is entitled to send, the body is
    // what is not admissible.
    if body.delete_token_hash.as_deref().unwrap_or("").is_empty() {
        return Ok(WriteOutcome::Invalid(
            "delete_token_hash is required on every new envelope",
        ));
    }
    // One autocommit statement: the database assigns the seq (see `insert_envelope`).
    insert_envelope(
        conn,
        &body.conversation_id,
        // Deletion capability (#1086): an HMAC only the author's devices can compute; stored as sent.
        "id, ciphertext, reply_to_id, sent_at, delete_token_hash",
        "?2, ?3, ?4, ?5, ?6",
        vec![
            body.id.clone().into(),
            body.ciphertext.clone().into(),
            body.reply_to_id.clone().into(),
            body.sent_at.clone().into(),
            body.delete_token_hash.clone().into(),
        ],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

pub async fn edit_message(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<EditMessageBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let log = state.log_db.conn().await?;
    outcome_response::<EditMessageBody>(
        edit_envelope(&conn, &log, authed.as_deref(), &parsed).await?,
    )
}

// Epoch gate (#1041): an envelope at a closed epoch is refused (409).
//
// The assertion is optional on the wire: older clients are admitted ungated.
//
// Insert-then-verify (two DBs, no spanning tx): insert, read the head, delete + 409 if it moved. Vs a CAS:
//   - CAS before our head read → we see the new head → delete + 409 → the
//     sender re-seals at the new epoch. Nothing at the old epoch remains.
//   - CAS after our head read → the row was already visible when the CAS
//     landed, so the committer's pre-merge sweep fetches it and decrypts it at
//     the epoch it closes. Every other member replays that epoch on their
//     next catch-up, bounded to it by the `head` the response carries.
// Either way no envelope sits at an epoch nobody can still open.

/// The commit-log identity the epoch gate reads the head for: a channel's
/// owning group, a DM's own id. An id the directory does not know resolves to
/// itself, which is the DM shape and what the in-process tests use.
async fn mls_group_of(conn: &Connection, conversation_id: &str) -> anyhow::Result<String> {
    Ok(group_of(
        crate::directory::resolve_conversation(conn, conversation_id).await?,
        conversation_id,
    ))
}

/// [`mls_group_of`] from an already-read resolution.
fn group_of(
    resolved: Option<(String, crate::directory::ConversationKind)>,
    conversation_id: &str,
) -> String {
    resolved
        .map(|(g, _)| g)
        .unwrap_or_else(|| conversation_id.to_string())
}

/// An envelope's asserted lineage, or `None` when the client asserted nothing
/// (admitted ungated).
type Lineage = Option<(i64, i64)>;

/// `Some(EpochBehind)` when `asserted` is not the log head for `mls_group_id`.
async fn behind_head(
    log: &Connection,
    mls_group_id: &str,
    asserted: Lineage,
) -> anyhow::Result<Option<WriteOutcome>> {
    let Some(asserted) = asserted else {
        return Ok(None);
    };
    let (head_generation, head_epoch) = crate::commit::head(log, mls_group_id).await?;
    if asserted == (head_generation, head_epoch) {
        return Ok(None);
    }
    Ok(Some(WriteOutcome::EpochBehind {
        head_generation,
        head_epoch,
    }))
}

/// Run `apply` under the epoch gate. The head is checked BEFORE the write (so a
/// sender that is plainly behind touches nothing — an edit's DELETE of the
/// prior pending edit included) and AGAIN after it, deleting the row `id` the
/// write inserted when the head moved in between.
async fn apply_at_head<F, Fut>(
    main: &Connection,
    log: &Connection,
    mls_group_id: &str,
    id: &str,
    asserted: Lineage,
    apply: F,
) -> anyhow::Result<WriteOutcome>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<WriteOutcome>>,
{
    if let Some(behind) = behind_head(log, mls_group_id, asserted).await? {
        return Ok(behind);
    }
    let outcome = apply().await?;
    if !matches!(outcome, WriteOutcome::Ok) {
        return Ok(outcome);
    }
    let Some(behind) = behind_head(log, mls_group_id, asserted).await? else {
        return Ok(WriteOutcome::Ok);
    };
    main.execute(
        "DELETE FROM message_envelope WHERE id = ?1",
        libsql::params![id.to_string()],
    )
    .await?;
    Ok(behind)
}

/// [`apply_send_message`] under the epoch gate — what `/v1/messages/send` runs.
pub async fn send_envelope(
    main: &Connection,
    log: &Connection,
    authed: Option<&str>,
    body: &SendMessageBody,
) -> anyhow::Result<WriteOutcome> {
    Ok(send_envelope_once(main, log, authed, body).await?.0)
}

/// [`send_envelope`], also saying whether the envelope was a REPLAY of one this
/// DS already holds — `true` means nothing was written, and the handler must
/// not push the recipients a second time.
///
/// A replay is the durable outbox re-posting the same id (#1335): answered as success, row untouched.
///
/// Checked BEFORE the epoch gate, whose post-check would delete the delivered row.
///
/// **One post per envelope id at a time**: the id lock spans the replay check and the gated write.
pub async fn send_envelope_once(
    main: &Connection,
    log: &Connection,
    authed: Option<&str>,
    body: &SendMessageBody,
) -> anyhow::Result<(WriteOutcome, bool)> {
    let _one_at_a_time = EnvelopeIdLock::acquire(&body.id).await;
    // One read for the replay check, the epoch gate's group and the membership
    // check (#2180), evaluated below in the order they always were: replay,
    // then the head, then the actor and membership, then the body.
    let actor = send_actor(authed, body);
    let probe = send_probe(main, body, &actor).await?;
    if let Some(replay) = replayed_send(&probe, body) {
        return Ok((replay, true));
    }
    let mls_group_id = group_of(probe.resolved.clone(), &body.conversation_id);
    let outcome = apply_at_head(
        main,
        log,
        &mls_group_id,
        &body.id,
        body.generation.zip(body.epoch),
        || apply_send_probed(main, authed, body, actor, &probe),
    )
    .await?;
    Ok((outcome, false))
}

/// `Some(outcome)` when `body.id` is already a stored envelope, `None` for a
/// new one.
///
/// `Ok` only for the SAME message from the SAME author (matching #1086 hash), not current membership.
///
/// Anything else is `Forbidden`, as for a non-member, so the id's existence leaks nothing.
fn replayed_send(probe: &SendProbe, body: &SendMessageBody) -> Option<WriteOutcome> {
    use subtle::ConstantTimeEq;
    let (conversation_id, kind, stored_hash) = probe.stored.as_ref()?;
    let same_author = match (stored_hash.as_deref(), body.delete_token_hash.as_deref()) {
        (Some(stored), Some(sent)) if !stored.is_empty() => {
            bool::from(stored.as_bytes().ct_eq(sent.as_bytes()))
        }
        _ => false,
    };
    if *conversation_id == body.conversation_id && kind == "message" && same_author {
        return Some(WriteOutcome::Ok);
    }
    Some(WriteOutcome::Forbidden)
}

/// The per-envelope-id lock [`send_envelope_once`] holds (see there). Entries
/// are removed when the last holder lets go, so the map stays as small as the
/// number of posts in flight.
struct EnvelopeIdLock {
    id: String,
    entry: std::sync::Arc<tokio::sync::Mutex<()>>,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}

type EnvelopeIdLocks =
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>;

fn envelope_id_locks() -> &'static EnvelopeIdLocks {
    static LOCKS: std::sync::OnceLock<EnvelopeIdLocks> = std::sync::OnceLock::new();
    LOCKS.get_or_init(Default::default)
}

impl EnvelopeIdLock {
    async fn acquire(id: &str) -> Self {
        let entry = envelope_id_locks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_string())
            .or_default()
            .clone();
        let guard = entry.clone().lock_owned().await;
        Self {
            id: id.to_string(),
            entry,
            guard: Some(guard),
        }
    }
}

impl Drop for EnvelopeIdLock {
    fn drop(&mut self) {
        self.guard.take();
        let mut map = envelope_id_locks().lock().unwrap_or_else(|e| e.into_inner());
        // Ours and the map's are the only references: nobody holds or awaits it.
        if std::sync::Arc::strong_count(&self.entry) <= 2 {
            map.remove(&self.id);
        }
    }
}

/// [`apply_edit_message`] under the epoch gate — what `/v1/messages/edit` runs.
pub async fn edit_envelope(
    main: &Connection,
    log: &Connection,
    authed: Option<&str>,
    body: &EditMessageBody,
) -> anyhow::Result<WriteOutcome> {
    let mls_group_id = mls_group_of(main, &body.conversation_id).await?;
    apply_at_head(
        main,
        log,
        &mls_group_id,
        &body.envelope_id,
        body.generation.zip(body.epoch),
        || apply_edit_message(main, authed, body),
    )
    .await
}

/// Replace the single pending edit envelope (DELETE prior + INSERT new) in one
/// transaction. Authz: the editor is a current member of the conversation.
pub async fn apply_edit_message(
    conn: &Connection,
    authed: Option<&str>,
    body: &EditMessageBody,
) -> anyhow::Result<WriteOutcome> {
    let editor = match resolve_actor(authed, body.sender_id.as_deref()) {
        Ok(s) => s,
        Err(o) => return Ok(o),
    };
    if authed.is_some() && !is_member(conn, &body.conversation_id, &editor).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    // Same bound as a send, and checked BEFORE the DELETE below: a refused edit
    // must not have removed the author's pending edit on its way out.
    if let Err(refused) = admit_sent_at(&body.sent_at) {
        return Ok(refused);
    }
    // An edit REPLACES the target's pending edit, so it is a delete, so it needs
    // the target's capability (#1086).
    //
    // One pending edit per message is a schema rule, so accepting one MUST remove the last; ingest's author check stays.
    //
    // Checked before the transaction opens, so a refusal removes nothing.
    if check_delete_capability(
        conn,
        &body.conversation_id,
        &body.target_message_id,
        body.delete_token.as_deref(),
    )
    .await?
        == DeleteCapability::Refused
    {
        return Ok(WriteOutcome::Forbidden);
    }
    // Read BEFORE the tx: the DELETE below removes the row the fallback reads.
    let inherited_capability =
        edit_capability_hash(conn, &body.conversation_id, &body.target_message_id).await?;
    let tx = crate::db::write_tx(conn).await?;
    tx.execute(
        "DELETE FROM message_envelope \
         WHERE conversation_id = ?1 AND target_message_id = ?2 AND type = 'edit'",
        libsql::params![body.conversation_id.clone(), body.target_message_id.clone()],
    )
    .await?;
    insert_envelope(
        &tx,
        &body.conversation_id,
        "id, ciphertext, sent_at, type, target_message_id, delete_token_hash",
        "?2, ?3, ?4, 'edit', ?5, ?6",
        vec![
            body.envelope_id.clone().into(),
            body.ciphertext.clone().into(),
            body.sent_at.clone().into(),
            body.target_message_id.clone().into(),
            // The edit envelope inherits the TARGET's capability, so the next
            // edit (or a delete) can replace it with the same proof.
            inherited_capability.into(),
        ],
    )
    .await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn delete_message(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<DeleteMessageBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = apply_delete_message(&conn, authed.as_deref(), &parsed).await?;
    // The delete may have released the last reference to a file (#1881).
    if matches!(outcome, WriteOutcome::Ok) {
        spawn_attachment_reclaim(&state);
    }
    outcome_response::<DeleteMessageBody>(outcome)
}

/// A capability hash whose PREIMAGE is known, so a fixture can both write an
/// envelope that requires a capability (#1135) and then present the token to
/// edit or delete it. `base64(SHA-256("fixture-capability"))`.
#[cfg(test)]
pub(crate) const FIXTURE_CAPABILITY_HASH: &str = "MB8lyVjsEQamFuSzLTRZBVKGFQQ8nXoBjHFF7kvNuAo=";
/// The preimage of [`FIXTURE_CAPABILITY_HASH`].
#[cfg(test)]
pub(crate) const FIXTURE_CAPABILITY_TOKEN: &str = "fixture-capability";

/// Whether a caller has proved the right to remove an envelope (#1086).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DeleteCapability {
    /// The row carries no capability — written by a client that predates #1086,
    /// or already gone: the caller falls back to the membership check.
    NotRequired,
    /// The presented token hashes to the stored value.
    Proved,
    /// The row HAS a capability and the caller did not open it.
    Refused,
}

/// Check `token` against the capability stored on `message_id`.
///
/// Sealed sender hides authorship; the DS only compares `SHA-256(token)` with the stored hash.
///
/// Scoped to `conversation_id`, the id the caller was authorized against.
pub(crate) async fn check_delete_capability(
    conn: &Connection,
    conversation_id: &str,
    message_id: &str,
    token: Option<&str>,
) -> anyhow::Result<DeleteCapability> {
    let mut rows = conn
        .query(
            "SELECT delete_token_hash FROM message_envelope \
             WHERE id = ?1 AND conversation_id = ?2",
            libsql::params![message_id.to_string(), conversation_id.to_string()],
        )
        .await?;
    // TEXT, not BLOB: the value travels as base64 and is stored verbatim, so it
    // is a string all the way down. Reading it as bytes panics inside libsql.
    let stored: Option<String> = match rows.next().await? {
        // A row with no hash: the legacy path.
        Some(row) => row.get::<Option<String>>(0).ok().flatten(),
        // Target GONE: its pending edit outlives it, so without this any member could drop that edit (L3).
        //
        // The edit inherited the target's capability; `None` there is still `NotRequired`.
        None => {
            drop(rows);
            pending_edit_capability_hash(conn, conversation_id, message_id).await?
        }
    };
    let Some(stored) = stored else {
        return Ok(DeleteCapability::NotRequired);
    };

    // The row demands a capability from here on: no token is a refusal, not a
    // fallback, or presenting nothing would be the easiest way past the check.
    let Some(token) = token else {
        return Ok(DeleteCapability::Refused);
    };
    if capability_matches(&stored, token) {
        Ok(DeleteCapability::Proved)
    } else {
        Ok(DeleteCapability::Refused)
    }
}

/// Remove envelope `message_id` and its pending edit, both scoped to
/// `conversation_id`. Returns the deletion-capability hash of the envelope
/// this call actually removed, if it removed one that carried a hash: the only
/// envelope whose attachment references the delete may release (#1881).
async fn remove_envelope_and_edit(
    tx: &Connection,
    conversation_id: &str,
    message_id: &str,
) -> anyhow::Result<Option<String>> {
    let params = || libsql::params![message_id.to_string(), conversation_id.to_string()];
    // One statement, so the hash is the one on the row this delete removed, and
    // the transaction's first act is a write (a read first would make the later
    // write's lock upgrade fail at once under contention instead of waiting).
    let removed: Option<String> = crate::db::returning_row(
        tx,
        "DELETE FROM message_envelope WHERE id = ?1 AND conversation_id = ?2 \
         RETURNING delete_token_hash",
        params(),
        |row| Ok(row.get::<Option<String>>(0).ok().flatten()),
    )
    .await?
    .flatten();
    tx.execute(
        "DELETE FROM message_envelope \
         WHERE target_message_id = ?1 AND type = 'edit' AND conversation_id = ?2",
        params(),
    )
    .await?;
    Ok(removed)
}

/// The capability hash carried by the PENDING EDIT of `message_id`, if there is
/// one.
///
/// The edit inherited the target's hash when it was written, so once the target
/// itself is collected this is the last copy of the capability that guards both.
async fn pending_edit_capability_hash(
    conn: &Connection,
    conversation_id: &str,
    message_id: &str,
) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT delete_token_hash FROM message_envelope \
             WHERE conversation_id = ?1 AND target_message_id = ?2 AND type = 'edit' \
             LIMIT 1",
            libsql::params![conversation_id.to_string(), message_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<Option<String>>(0).ok().flatten(),
        None => None,
    })
}

/// The capability hash stored on `message_id`, for an edit envelope to inherit.
///
/// Copying the TARGET's hash lets the next edit prove authorship of the original.
///
/// Falls back to the replaced edit's hash, else a post-GC edit would inherit `NULL` (L3).
async fn edit_capability_hash(
    conn: &Connection,
    conversation_id: &str,
    message_id: &str,
) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT delete_token_hash FROM message_envelope \
             WHERE id = ?1 AND conversation_id = ?2",
            libsql::params![message_id.to_string(), conversation_id.to_string()],
        )
        .await?;
    let from_target = match rows.next().await? {
        Some(row) => row.get::<Option<String>>(0).ok().flatten(),
        None => None,
    };
    drop(rows);
    match from_target {
        Some(h) => Ok(Some(h)),
        None => pending_edit_capability_hash(conn, conversation_id, message_id).await,
    }
}

/// The two triggers that give every envelope its delivery sequence (#1087,
/// migration 000058): `message_envelope_assign_seq` stamps a row inserted
/// without one with its conversation's next `conversation_seq` value, in the
/// same statement; `message_envelope_seq_from_counter` refuses a row that
/// names any seq but the counter's.
const SEQ_TRIGGERS_PRESENT: &str = "(SELECT COUNT(*) FROM sqlite_schema \
     WHERE type = 'trigger' \
       AND name IN ('message_envelope_assign_seq', 'message_envelope_seq_from_counter')) = 2";

/// Insert an envelope; the database assigns its delivery sequence (#1087, #2180).
///
/// **Every envelope goes through here** — send, edit, tombstone. The sequence is
/// what recipients fetch by, what their cursor points into, and what retention
/// compares against, so an envelope without one would be delivered to nobody
/// and collected by nothing.
///
/// The row names no `seq`: `message_envelope_assign_seq` bumps the
/// conversation's `conversation_seq` (never `MAX(seq)+1`: GC empties
/// conversations, #692) and stamps the row inside this one statement, so
/// allocation and insert commit or roll back together, and a failed insert
/// consumes no seq. A send runs it alone, in autocommit, holding the write
/// lock for one statement; an edit or tombstone runs it in its transaction.
///
/// **Fails closed.** The INSERT is conditioned on both triggers existing and
/// must store exactly one row: on a database the migration never reached it
/// stores nothing and errors, so the client keeps the message and retries,
/// rather than an envelope without a seq being acknowledged and lost.
///
/// **Names no author, whatever the kind (#2478).** `sender_id` is always
/// [`SEALED_SENDER_SENTINEL`] and `sealed` always 1, written here and nowhere
/// else: a caller cannot pass either (naming one in `columns` is a duplicate
/// column, which SQLite refuses). The author is the MLS credential inside the
/// ciphertext; recipients attribute by that alone. Migration 000065 enforces
/// the same rule in the schema.
///
/// `columns` names the columns AFTER `conversation_id`; `placeholders`
/// supplies them starting at `?2`, and `params` binds them in that order.
async fn insert_envelope(
    conn: &Connection,
    conversation_id: &str,
    columns: &str,
    placeholders: &str,
    params: Vec<libsql::Value>,
) -> anyhow::Result<()> {
    let sql = format!(
        "INSERT INTO message_envelope (conversation_id, sender_id, sealed, {columns}) \
         SELECT ?1, '{SEALED_SENDER_SENTINEL}', 1, {placeholders} WHERE {SEQ_TRIGGERS_PRESENT}"
    );
    let mut bound: Vec<libsql::Value> = Vec::with_capacity(params.len() + 1);
    bound.push(conversation_id.into());
    bound.extend(params);
    let stored = conn.execute(&sql, bound).await?;
    if stored != 1 {
        anyhow::bail!(
            "envelope not stored: this database lacks the delivery-sequence triggers \
             (migration 000058)"
        );
    }
    Ok(())
}

/// Refuse to serve without the delivery-sequence triggers (#2180): checked at
/// startup, as every insert also checks for itself ([`insert_envelope`]).
pub async fn require_seq_triggers(conn: &Connection) -> anyhow::Result<()> {
    let mut rows = conn
        .query(&format!("SELECT {SEQ_TRIGGERS_PRESENT}"), ())
        .await?;
    let present = match rows.next().await? {
        Some(row) => row.get::<i64>(0)? != 0,
        None => false,
    };
    if !present {
        anyhow::bail!(
            "the main database lacks the delivery-sequence triggers: apply migration 000058 \
             (scripts/db-apply.sh) before starting this DS"
        );
    }
    Ok(())
}

/// Delete a message. Two branches, chosen by the client's `msg_sender_id` hint
/// (#607): sealed sender means the DS cannot derive authorship.
///
/// **Self-branch** (`msg_sender_id == actor`): membership (+ capability); removes envelope and pending edit, no tombstone.
///
/// **Admin-branch**: a re-derived group admin; also writes a `type='delete'` tombstone,
/// which, like every envelope, names no author (#2478).
pub async fn apply_delete_message(
    conn: &Connection,
    authed: Option<&str>,
    body: &DeleteMessageBody,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.actor_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };

    let is_self_delete = body.msg_sender_id.as_deref() == Some(actor.as_str());

    if is_self_delete {
        // Self-branch authz is membership; skipped on the no-auth path.
        if authed.is_some() && !is_member(conn, &body.conversation_id, &actor).await? {
            return Ok(WriteOutcome::Forbidden);
        }
        // ...and, since #1086, capability PROOF; legacy rows keep the membership-only path.
        if check_delete_capability(
            conn,
            &body.conversation_id,
            &body.message_id,
            body.delete_token.as_deref(),
        )
        .await?
            == DeleteCapability::Refused
        {
            return Ok(WriteOutcome::Forbidden);
        }
        // SCOPED to the authorized conversation, or membership anywhere would authorize deleting any envelope.
        let tx = crate::db::write_tx(conn).await?;
        let removed = remove_envelope_and_edit(&tx, &body.conversation_id, &body.message_id).await?;
        // The message's attachments go with it (#1881): those registered
        // against the envelope just removed, or, once envelope GC has
        // collected it, against the capability the author presents.
        let mut proofs: Vec<String> = removed.into_iter().collect();
        proofs.extend(body.delete_token.as_deref().map(capability_digest));
        release_message_references(&tx, &body.message_id, &proofs).await?;
        tx.commit().await?;
        return Ok(WriteOutcome::Ok);
    }

    // Admin-delete: the actor must be an admin of the group owning this channel.
    // Skipped on the no-auth path (mirrors submit / writes.rs).
    if authed.is_some() {
        match channel_group_role(conn, &body.conversation_id, &actor).await? {
            Some(role) if role == "admin" => {}
            _ => return Ok(WriteOutcome::Forbidden),
        }
    }

    let tombstone_id = Ulid::new().to_string();
    // #1087: a tombstone takes the next seq, above every cursor; `sent_at` is display-only.
    let now = now_rfc3339();
    // Scoped like the self-branch, or one group's admin could delete anywhere.
    let tx = crate::db::write_tx(conn).await?;
    let removed = remove_envelope_and_edit(&tx, &body.conversation_id, &body.message_id).await?;
    // The tombstone removes the message for every member, so its attachments
    // are released (#1881): only those registered against the envelope this
    // tombstone removed from its own conversation. A collected one releases
    // nothing; the admin holds no other proof of which message it was.
    let proofs: Vec<String> = removed.into_iter().collect();
    release_message_references(&tx, &body.message_id, &proofs).await?;
    insert_envelope(
        &tx,
        &body.conversation_id,
        "id, ciphertext, sent_at, type, target_message_id",
        "?2, '', ?3, 'delete', ?4",
        vec![
            tombstone_id.into(),
            now.into(),
            body.message_id.clone().into(),
        ],
    )
    .await?;
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

pub async fn add_reaction(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AddReaction>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let (outcome, notice) = apply_add_reaction_noting(&conn, authed.as_deref(), &parsed.0).await?;
    // #2531: tell the author, off the request path, after every check.
    if let Some(notice) = notice {
        crate::reaction_notify::spawn(state.clone(), notice);
    }
    outcome_response::<AddReaction>(outcome)
}

pub async fn remove_reaction(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<RemoveReaction>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    outcome_response::<RemoveReaction>(apply_remove_reaction(&conn, authed.as_deref(), &parsed.0).await?)
}

/// Resolve the conversation a reaction is to be gated against, and refuse if it
/// cannot be established (#1161).
///
/// Envelope GC (#689) collects rows fast, so gating only on the envelope used to skip the check.
///
/// `ReactionBody.conversation_id` (from the client's local copy) fills the gap:
///
///   * envelope present → its `conversation_id` is authoritative, and a body
///     that declares a DIFFERENT one is a lie, refused rather than ignored (it
///     would otherwise ask the membership question about a conversation the
///     actor is in, on behalf of a message in one they are not);
///   * envelope gone, body declares one → gate on that;
///   * neither → refuse (fail closed; the attacker composes the body).
///
/// `is_member`, not `in_desired_roster`: reactions have no pre-acceptance step.
pub(crate) async fn reaction_conversation(
    conn: &Connection,
    body: &ReactionBody,
) -> anyhow::Result<Option<String>> {
    match conversation_for_message(conn, &body.message_id).await? {
        Some(envelope_conv) => match body.conversation_id.as_deref() {
            Some(declared) if declared != envelope_conv => Ok(None),
            _ => Ok(Some(envelope_conv)),
        },
        None => Ok(body.conversation_id.clone().filter(|c| !c.is_empty())),
    }
}

/// A reaction is membership-gated against [`reaction_conversation`].
pub async fn apply_add_reaction(
    conn: &Connection,
    authed: Option<&str>,
    body: &ReactionBody,
) -> anyhow::Result<WriteOutcome> {
    Ok(apply_add_reaction_noting(conn, authed, body).await?.0)
}

/// [`apply_add_reaction`], plus the notification it may raise (#2531): only for a reaction
/// this call newly inserted (re-adding one that exists notifies nobody) whose body names an
/// author to notify. Whether that author is then told is [`crate::reaction_notify::decide`]'s.
pub async fn apply_add_reaction_noting(
    conn: &Connection,
    authed: Option<&str>,
    body: &ReactionBody,
) -> anyhow::Result<(WriteOutcome, Option<crate::reaction_notify::ReactionNotice>)> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok((o, None)),
    };
    let conversation = reaction_conversation(conn, body).await?;
    if authed.is_some() {
        let Some(conv) = conversation.as_deref() else {
            return Ok((WriteOutcome::Forbidden, None));
        };
        if !is_member(conn, conv, &user).await? {
            return Ok((WriteOutcome::Forbidden, None));
        }
    }
    // Records the gated conversation (#1433) for the read gate after GC.
    let id = Ulid::new().to_string();
    let now = now_rfc3339();
    // RETURNING answers the inserted row with OUR id, an updated one with its old id, and
    // nothing when the conflict's WHERE skipped the update: only the first is new.
    let returned = crate::db::returning_row(
        conn,
        "INSERT INTO message_reaction (id, message_id, user_id, emoji, created_at, conversation_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(message_id, user_id, emoji) DO UPDATE \
            SET conversation_id = excluded.conversation_id \
          WHERE message_reaction.conversation_id IS NULL \
         RETURNING id",
        libsql::params![
            id.clone(),
            body.message_id.clone(),
            user.clone(),
            body.emoji.clone(),
            now,
            conversation.clone()
        ],
        |row| Ok(row.get::<String>(0)?),
    )
    .await?;
    let inserted = returned.as_deref() == Some(id.as_str());
    let notice = match (inserted, conversation, body.notify_user_id.as_deref()) {
        (true, Some(conversation_id), Some(target)) if !target.is_empty() && target != user => {
            Some(crate::reaction_notify::ReactionNotice {
                conversation_id,
                message_id: body.message_id.clone(),
                emoji: body.emoji.clone(),
                reactor_id: user,
                target_id: target.to_string(),
            })
        }
        (false, _, Some(_)) => {
            crate::reaction_notify::stats().count("not_new");
            None
        }
        (true, _, None) => {
            crate::reaction_notify::stats().count("no_author");
            None
        }
        _ => None,
    };
    Ok((WriteOutcome::Ok, notice))
}

pub async fn apply_remove_reaction(
    conn: &Connection,
    authed: Option<&str>,
    body: &ReactionBody,
) -> anyhow::Result<WriteOutcome> {
    let user = match resolve_actor(authed, body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok(o),
    };
    // The DELETE is scoped to `user_id = :user`, so it can never touch another's row.
    //
    // Unlike add (#1161) this does not fail closed: removal unwrites only the actor's own row.
    if authed.is_some() {
        if let Some(conv) = reaction_conversation(conn, body).await? {
            if !is_member(conn, &conv, &user).await? {
                return Ok(WriteOutcome::Forbidden);
            }
        }
    }
    conn.execute(
        "DELETE FROM message_reaction WHERE message_id = ?1 AND user_id = ?2 AND emoji = ?3",
        libsql::params![body.message_id.clone(), user, body.emoji.clone()],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

pub async fn advance_watermark(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    // The identity gate, not the user gate: the row is keyed on the DEVICE, so
    // the device half must come from the verified signature too.
    let (authed, parsed) = match gate_identity_and_parse::<WatermarkBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let identity = authed.as_ref().map(|(u, d)| (u.as_str(), d.as_str()));
    outcome_response::<WatermarkBody>(apply_advance_watermark(&conn, identity, &parsed).await?)
}

/// The `/v1/watermarks/advance` body a cursor carried on a catch-up stands for (#2160), so the
/// catch-up applies it through [`apply_advance_watermark`] exactly as the endpoint would. The
/// device is the one the cursor names, never the signer's: the endpoint's own check refuses a
/// cursor for another device (403) just as it refuses such a body.
pub(crate) fn carried_watermark_body(
    advance: &pollis_api::directory::WatermarkAdvance,
    user_id: &str,
) -> WatermarkBody {
    WatermarkBody {
        conversation_id: advance.conversation_id.clone(),
        user_id: Some(user_id.to_string()),
        device_id: advance.device_id.clone(),
        last_seq: Some(advance.last_seq),
        last_fetched_at: advance.last_fetched_at.clone(),
    }
}

/// Monotone UPSERT of the signer's own `(conversation, user, device)` watermark, as a member, via [`check_cursor_stamp`].
///
/// `reported_at` is stamped on EVERY report (#720 liveness), apart from the cursor so a quiet live device still pins.
pub async fn apply_advance_watermark(
    conn: &Connection,
    authed: Option<(&str, &str)>,
    body: &WatermarkBody,
) -> anyhow::Result<WriteOutcome> {
    let user = match resolve_actor(authed.map(|(u, _)| u), body.user_id.as_deref()) {
        Ok(u) => u,
        Err(o) => return Ok(o),
    };
    // The device half: the signing device when authenticated (a body naming a
    // different device is a 403, mirroring `report_commit_since`), the body's
    // on the no-auth path (empty → nothing to key the row on).
    let device = match authed {
        Some((_, d)) => {
            if body.device_id != d {
                return Ok(WriteOutcome::Forbidden);
            }
            d.to_string()
        }
        None => {
            if body.device_id.is_empty() {
                return Ok(WriteOutcome::Forbidden);
            }
            body.device_id.clone()
        }
    };
    if authed.is_some() && !is_member(conn, &body.conversation_id, &user).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    if let Err(refused) = admit_last_fetched_at(&body.last_fetched_at) {
        return Ok(refused);
    }
    // Both columns take `MAX(existing, reported)`; `last_seq` is what delivery and retention read (#1087).
    //
    // A negative `last_seq` is a bug or probe: refuse, don't clamp.
    if body.last_seq.is_some_and(|s| s < 0) {
        return Ok(WriteOutcome::Invalid("last_seq must not be negative"));
    }
    conn.execute(
        "INSERT INTO conversation_watermark \
             (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, datetime('now')) \
         ON CONFLICT(conversation_id, user_id, device_id) DO UPDATE SET \
             last_fetched_at = MAX(last_fetched_at, excluded.last_fetched_at), \
             last_seq = MAX(COALESCE(last_seq, 0), COALESCE(excluded.last_seq, 0)), \
             reported_at = datetime('now')",
        libsql::params![
            body.conversation_id.clone(),
            user,
            device,
            body.last_fetched_at.clone(),
            body.last_seq,
        ],
    )
    .await?;
    Ok(WriteOutcome::Ok)
}

pub async fn envelope_gc(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<EnvelopeGcBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let stale = watermark_stale_modifier();
    outcome_response::<EnvelopeGcBody>(apply_envelope_gc(&conn, authed.as_deref(), &parsed, &stale).await?)
}

/// Run the watermark-gated envelope GC for a SINGLE conversation on demand.
/// Authz: the actor is a current member (skipped on the no-auth path).
///
/// Same predicate and `stale` window as [`sweep_envelope_gc`], via [`cleanup_conversation_envelopes`].
pub async fn apply_envelope_gc(
    conn: &Connection,
    authed: Option<&str>,
    body: &EnvelopeGcBody,
    stale: &str,
) -> anyhow::Result<WriteOutcome> {
    let actor = match resolve_actor(authed, body.actor_id.as_deref()) {
        Ok(a) => a,
        Err(o) => return Ok(o),
    };
    if authed.is_some() && !is_member(conn, &body.conversation_id, &actor).await? {
        return Ok(WriteOutcome::Forbidden);
    }
    cleanup_conversation_envelopes(conn, &body.conversation_id, body.is_dm, stale).await?;
    Ok(WriteOutcome::Ok)
}

/// Run the watermark-gated cleanup for ONE conversation. Pure DB effect, no
/// authz — callers gate. The single place the `CLEANUP_*` predicate is executed,
/// shared by the per-conversation [`apply_envelope_gc`] endpoint and the
/// server-side [`sweep_envelope_gc`], so the two can never drift — including on
/// the `?2` device-liveness window, which both pass through here (#720).
async fn cleanup_conversation_envelopes(
    conn: &Connection,
    conversation_id: &str,
    is_dm: bool,
    stale: &str,
) -> anyhow::Result<()> {
    let sql = if is_dm {
        CLEANUP_DM_ENVELOPES
    } else {
        CLEANUP_CHANNEL_ENVELOPES
    };
    conn.execute(
        sql,
        libsql::params![conversation_id.to_string(), stale.to_string()],
    )
    .await?;
    Ok(())
}

/// The report a sweep returns: how many conversations it visited, plus the
/// identity-free growth snapshot it gathered on the same walk.
#[derive(Clone, Debug, Default)]
pub struct SweepReport {
    /// Conversations holding envelopes when the sweep began.
    pub visited: usize,
    /// Of those, how many had something to collect and got the cleanup DELETE.
    pub collected: usize,
    pub metrics: RetentionSnapshot,
}

// Aged-out records (#762): run on the same sweep as envelope GC.

/// Days a `security_event` row is retained. Default 90.
///
/// A per-user audit trail: long enough for a late investigation, not a standing profile.
///
/// `0` disables the bound (retain forever), for an operator who would rather keep
/// the trail than bound it.
pub fn security_event_retention_days() -> u32 {
    std::env::var("POLLIS_DS_SECURITY_EVENT_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(90)
}

/// Days an unrefreshed `push_token` row is retained. Default 180.
///
/// Clients re-register on launch, so `updated_at` tracks liveness; a reaped token costs one missed push.
///
/// `0` disables the reap.
pub fn push_token_retention_days() -> u32 {
    std::env::var("POLLIS_DS_PUSH_TOKEN_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(180)
}

/// Delete `security_event` rows older than [`security_event_retention_days`] and
/// `push_token` rows unrefreshed for longer than [`push_token_retention_days`].
/// Returns `(security_events_deleted, push_tokens_deleted)`.
///
/// Age-keyed is safe here, unlike envelopes: the age is what's bounded.
///
/// **`conversation_watermark` is deliberately NOT reaped here** — see the module
/// docs and `docs/metadata-retention-policy.md`.
///
/// Windows are parameters resolved once in `main`, so tests needn't mutate env.
pub async fn sweep_aged_records(
    conn: &Connection,
    sec_days: u32,
    tok_days: u32,
) -> anyhow::Result<(u64, u64)> {
    let mut events = 0u64;
    if sec_days > 0 {
        let modifier = format!("-{sec_days} days");
        conn.execute(
            "DELETE FROM security_event WHERE created_at < datetime('now', ?1)",
            libsql::params![modifier.clone()],
        )
        .await?;
        events = conn.changes();
    }

    let mut tokens = 0u64;
    if tok_days > 0 {
        let modifier = format!("-{tok_days} days");
        conn.execute(
            "DELETE FROM push_token WHERE updated_at < datetime('now', ?1)",
            libsql::params![modifier.clone()],
        )
        .await?;
        tokens = conn.changes();
    }
    Ok((events, tokens))
}

/// The server-side envelope-GC trigger (#689): sweep every conversation that
/// still has envelopes and run the watermark-gated cleanup where there is
/// something to collect. `stale` is the device-liveness window (`?2`, #720).
///
/// Set-based (#2184): one statement ([`GC_CANDIDATES_SQL`]) finds each
/// conversation's floor, the canonical DELETE runs only for conversations with
/// an envelope at or below it, and one grouped COUNT gives the identity-free
/// growth metrics (#720 checkbox 1). The round trips grow with conversations
/// that have something to collect, not with all of them.
///
/// DM iff the id is in `dm_channel_member`; a misclassified id matches no roster and deletes nothing.
pub async fn sweep_envelope_gc(conn: &Connection, stale: &str) -> anyhow::Result<SweepReport> {
    let conversations = gc_candidates(conn, stale).await?;
    let mut collected = 0;
    for c in conversations.iter().filter(|c| c.is_due()) {
        cleanup_conversation_envelopes(conn, &c.id, c.is_dm, stale).await?;
        collected += 1;
    }
    // Identity-free metrics, post-cleanup (#720).
    let metrics = retention_snapshot(conn).await?;
    // Envelope GC removes delivered mail, never history (#1881), so it releases
    // no message reference. Orphaned VAULT references are another matter: the
    // entry they named is gone, so what they held is released. Marked first, as
    // the references are the only record of which objects those were.
    let orphaned_vault = crate::util::query_strings(conn, ORPHANED_VAULT_HASHES_SQL, ()).await?;
    mark_released_objects(conn, &orphaned_vault).await?;
    conn.execute(REAP_ORPHANED_VAULT_REFS_SQL, ()).await?;
    // A claim whose message or Vault entry never arrived holds its shared
    // object for a bounded time only (#2109); then it is released like any
    // other unreferenced file.
    expire_attachment_leases(conn).await?;
    Ok(SweepReport {
        visited: conversations.len(),
        collected,
        metrics,
    })
}

/// One row of [`GC_CANDIDATES_SQL`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GcCandidate {
    pub id: String,
    pub is_dm: bool,
    /// The lowest `seq` the conversation still holds.
    pub min_seq: i64,
    /// What the canonical DELETE would collect up to; `None` fails closed.
    pub floor: Option<i64>,
}

impl GcCandidate {
    /// Whether the canonical DELETE has anything to collect here.
    pub fn is_due(&self) -> bool {
        self.floor.is_some_and(|floor| self.min_seq <= floor)
    }
}

/// Every conversation holding envelopes, with its floor, in one round trip.
pub(crate) async fn gc_candidates(
    conn: &Connection,
    stale: &str,
) -> anyhow::Result<Vec<GcCandidate>> {
    let mut rows = conn
        .query(GC_CANDIDATES_SQL.as_str(), libsql::params![stale.to_string()])
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(GcCandidate {
            id: row.get::<String>(0)?,
            is_dm: row.get::<i64>(1)? != 0,
            min_seq: row.get::<i64>(2)?,
            floor: row.get::<Option<i64>>(3)?,
        });
    }
    Ok(out)
}

/// The growth snapshot over every conversation, in one round trip.
async fn retention_snapshot(conn: &Connection) -> anyhow::Result<RetentionSnapshot> {
    let mut metrics = RetentionSnapshot::default();
    let mut rows = conn
        .query(
            "SELECT COUNT(*), MIN(sent_at) FROM message_envelope GROUP BY conversation_id",
            (),
        )
        .await?;
    while let Some(row) = rows.next().await? {
        metrics.add_conversation(row.get::<i64>(0)?, row.get::<Option<String>>(1)?);
    }
    Ok(metrics)
}

/// Lexical min of two optional timestamps, skipping `None` (mirrors SQLite's
/// NULL-skipping `MIN`). `sent_at` sorts lexically = chronologically here (see
/// [`now_rfc3339`]), so a string compare is the right "oldest".
fn min_opt(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if a <= b { a } else { b }),
        (Some(a), None) => Some(a),
        (None, b) => b,
    }
}

// The attachment reference count (#690, #1881).
//
// A message reference is the `attachment_ref` row itself. It lasts as long as
// the message does in its recipients' history, which outlives the envelope:
// envelope GC, the #720 window, account deletion and conversation teardown all
// leave every member's history in place, and members fetch the file from R2
// lazily. Only an explicit delete of the message releases it
// ([`release_message_references`]).
//
// Registration binds every row to its message's author (#1165), so the
// authenticated path writes no forged row.
//
// The vault leg (#107): a `vault_attachment_ref` on a live `vault_message`.
//
// The lease leg (#2109): a shared object somebody has claimed for a message or
// Vault entry they are still sending. It holds the object from the moment the
// sender learns it is stored (and skips the upload) until their reference
// lands, so another account's delete cannot take the bytes in between. A lease
// lapses after [`ATTACHMENT_LEASE_DAYS`] days if its reference never comes.
macro_rules! live_ref_exists {
    () => {
        "(EXISTS (SELECT 1 FROM attachment_ref ar WHERE ar.content_hash = ?1) \
          OR EXISTS (SELECT 1 FROM vault_attachment_ref var \
                     JOIN vault_message vm ON vm.id = var.vault_message_id \
                     WHERE var.content_hash = ?1) \
          OR EXISTS (SELECT 1 FROM attachment_lease al \
                     WHERE al.content_hash = ?1 \
                       AND al.updated_at > datetime('now', '-30 days')))"
    };
}

/// How long a claim holds a shared object without its reference landing
/// (#2109). The `live_ref_exists` literal above spells the same number.
pub const ATTACHMENT_LEASE_DAYS: i64 = 30;

/// Take (or add one to) the caller's lease on a shared object (#2109).
const TAKE_LEASE_SQL: &str = "\
INSERT INTO attachment_lease (content_hash, user_id, pending, updated_at) \
VALUES (?1, ?2, 1, datetime('now')) \
ON CONFLICT(content_hash, user_id) DO UPDATE SET \
    pending = MIN(attachment_lease.pending + 1, 1000), \
    updated_at = datetime('now')";

/// One of the caller's pending sends of this object landed: the last one
/// drops the lease, an earlier one counts down.
const DROP_LAST_LEASE_SQL: &str = "\
DELETE FROM attachment_lease WHERE content_hash = ?1 AND user_id = ?2 AND pending <= 1";
const COUNT_DOWN_LEASE_SQL: &str = "\
UPDATE attachment_lease SET pending = pending - 1 \
 WHERE content_hash = ?1 AND user_id = ?2 AND pending > 1";

/// Leases whose reference never came, past [`ATTACHMENT_LEASE_DAYS`].
const LAPSED_LEASE_HASHES_SQL: &str = "\
SELECT DISTINCT content_hash FROM attachment_lease \
 WHERE updated_at <= datetime('now', '-30 days')";
const REAP_LAPSED_LEASES_SQL: &str = "\
DELETE FROM attachment_lease WHERE updated_at <= datetime('now', '-30 days')";

/// `SELECT` form of [`live_ref_exists`] — yields a single `0`/`1` row for
/// [`object_is_referenced`].
const OBJECT_IS_REFERENCED_SQL: &str = concat!("SELECT ", live_ref_exists!());

/// Mark the object released iff NO reference remains (#1881): the same
/// predicate as the presign gate.
const MARK_RELEASED_OBJECT_SQL: &str = concat!(
    "UPDATE attachment_object SET reclaim_state = 'released' \
     WHERE content_hash = ?1 AND reclaim_state IS NULL AND NOT ",
    live_ref_exists!()
);

/// A new reference wins over a release that has not started deleting.
const REVIVE_RELEASED_OBJECT_SQL: &str = "\
UPDATE attachment_object SET reclaim_state = NULL \
 WHERE content_hash = ?1 AND reclaim_state = 'released'";

/// Clear a release whose object is referenced again (a reference written by
/// any path that did not revive it).
const UNMARK_REFERENCED_OBJECT_SQL: &str = concat!(
    "UPDATE attachment_object SET reclaim_state = NULL \
     WHERE content_hash = ?1 AND reclaim_state = 'released' AND ",
    live_ref_exists!()
);

/// Claim a released, still-unreferenced object for deletion, just before its
/// blob is deleted. From here the reclaim finishes even if a reference lands.
const CLAIM_RELEASED_OBJECT_SQL: &str = concat!(
    "UPDATE attachment_object SET reclaim_state = 'deleting' \
     WHERE content_hash = ?1 AND reclaim_state = 'released' AND NOT ",
    live_ref_exists!()
);

/// Orphaned vault references: their vault entry is gone (teardown or a crash);
/// `/v1/vault/delete` already removes them inline.
const REAP_ORPHANED_VAULT_REFS_SQL: &str = "\
DELETE FROM vault_attachment_ref \
 WHERE NOT EXISTS (SELECT 1 FROM vault_message vm WHERE vm.id = vault_attachment_ref.vault_message_id)";

/// The hashes [`REAP_ORPHANED_VAULT_REFS_SQL`] is about to drop.
const ORPHANED_VAULT_HASHES_SQL: &str = "\
SELECT DISTINCT content_hash FROM vault_attachment_ref \
 WHERE NOT EXISTS (SELECT 1 FROM vault_message vm WHERE vm.id = vault_attachment_ref.vault_message_id)";

/// The hashes the vault entries `vault_scope` selects reference, read before
/// those entries' references go. `vault_scope` is a `SELECT id FROM
/// vault_message …` bound by `params`.
pub(crate) async fn vault_hashes_of(
    conn: &Connection,
    vault_scope: &str,
    params: impl libsql::params::IntoParams,
) -> anyhow::Result<Vec<String>> {
    crate::util::query_strings(
        conn,
        &format!(
            "SELECT DISTINCT content_hash FROM vault_attachment_ref WHERE vault_message_id IN ({vault_scope})"
        ),
        params,
    )
    .await
}

/// Drop every reference vault entry `vault_message_id` holds, returning the
/// hashes it held, for [`mark_released_objects`] once the caller has written
/// whatever replaces them.
pub(crate) async fn drop_vault_references(
    conn: &Connection,
    vault_message_id: &str,
) -> anyhow::Result<Vec<String>> {
    let held = vault_hashes_of(conn, "?1", libsql::params![vault_message_id.to_string()]).await?;
    conn.execute(
        "DELETE FROM vault_attachment_ref WHERE vault_message_id = ?1",
        libsql::params![vault_message_id.to_string()],
    )
    .await?;
    Ok(held)
}

/// Release the references of message `message_id`, which an explicit delete
/// has just removed for everyone (#1881), and mark what that left
/// unreferenced. Returns the hashes released.
///
/// Message ids are chosen by clients, so an id alone does not say which
/// message a reference belongs to. A reference goes only when the deletion
/// capability hash copied onto it at registration is one of `proofs`: the
/// hash of the envelope this delete removed, or of the capability the author
/// presented. A reference with no hash (a pre-#1086 message) is never
/// released; it pins its file.
pub(crate) async fn release_message_references(
    conn: &Connection,
    message_id: &str,
    proofs: &[String],
) -> anyhow::Result<Vec<String>> {
    if proofs.is_empty() {
        return Ok(Vec::new());
    }
    let marks = (2..proofs.len() + 2).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let scope = format!("message_id = ?1 AND delete_token_hash IN ({marks})");
    let params = || {
        let mut v: Vec<libsql::Value> = vec![message_id.to_string().into()];
        v.extend(proofs.iter().cloned().map(libsql::Value::from));
        v
    };
    let released = crate::util::query_strings(
        conn,
        &format!("SELECT DISTINCT content_hash FROM attachment_ref WHERE {scope}"),
        params(),
    )
    .await?;
    if released.is_empty() {
        return Ok(released);
    }
    conn.execute(&format!("DELETE FROM attachment_ref WHERE {scope}"), params())
        .await?;
    mark_released_objects(conn, &released).await?;
    Ok(released)
}

/// The `reclaim_state` of the object `hash`, if its row exists and has one.
pub(crate) async fn object_state(conn: &Connection, hash: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT reclaim_state FROM attachment_object WHERE content_hash = ?1",
            libsql::params![hash.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<Option<String>>(0).ok().flatten(),
        None => None,
    })
}

/// Clear a release that has not started deleting, because a new reference to
/// `hash` just landed (#1881). A file is never lost to a declaration that
/// arrived late.
pub(crate) async fn revive_released_object(conn: &Connection, hash: &str) -> anyhow::Result<()> {
    conn.execute(REVIVE_RELEASED_OBJECT_SQL, libsql::params![hash.to_string()])
        .await?;
    Ok(())
}

/// Mark released each of `hashes` that nothing still references (#1881). Called
/// in the same transaction as the explicit delete that released them.
/// Returns how many objects were marked.
pub async fn mark_released_objects(conn: &Connection, hashes: &[String]) -> anyhow::Result<u64> {
    let mut marked = 0u64;
    for hash in hashes {
        marked += conn
            .execute(MARK_RELEASED_OBJECT_SQL, libsql::params![hash.clone()])
            .await?;
    }
    Ok(marked)
}

/// Drop the leases past [`ATTACHMENT_LEASE_DAYS`] and release what they alone
/// held (#2109). Returns how many objects that released.
pub async fn expire_attachment_leases(conn: &Connection) -> anyhow::Result<u64> {
    let lapsed = crate::util::query_strings(conn, LAPSED_LEASE_HASHES_SQL, ()).await?;
    if lapsed.is_empty() {
        return Ok(0);
    }
    conn.execute(REAP_LAPSED_LEASES_SQL, ()).await?;
    mark_released_objects(conn, &lapsed).await
}

/// `user`'s reference to shared object `hash` just landed: one of their
/// pending sends of it is done (#2109). A no-op for anything without a lease.
pub(crate) async fn settle_lease(conn: &Connection, hash: &str, user: &str) -> anyhow::Result<()> {
    if !is_shared_object_id(hash) {
        return Ok(());
    }
    let dropped = conn
        .execute(DROP_LAST_LEASE_SQL, libsql::params![hash.to_string(), user.to_string()])
        .await?;
    if dropped == 0 {
        conn.execute(COUNT_DOWN_LEASE_SQL, libsql::params![hash.to_string(), user.to_string()])
            .await?;
    }
    Ok(())
}

/// What one [`reclaim_released_attachments`] pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReclaimReport {
    /// Objects whose blob and row are both gone.
    pub reclaimed: u64,
    /// Objects whose blob delete failed; their rows stay for the next pass.
    pub failed: u64,
}

/// Reclaim every released object (#1881): delete the R2 blob, then the row and
/// any leftover references.
///
/// Safe to stop anywhere. A released object that is referenced again is
/// revived instead. One still unreferenced is claimed (`deleting`) before its
/// blob is deleted; from then on a reference cannot save bytes that may
/// already be gone, so the row and every reference go with them and no row
/// ever names a missing blob. The row is the only record of the key, so it
/// goes only after the blob delete succeeds; a failed delete leaves it for the
/// next pass (the next explicit delete, or the envelope-GC tick).
///
/// The DS deletes only the attachment key its own presign would name for the
/// row's file id; a row whose `r2_key` is anything else loses the row but
/// deletes no blob.
pub async fn reclaim_released_attachments(
    conn: &Connection,
    store: &impl crate::broker::ObjectStore,
) -> anyhow::Result<ReclaimReport> {
    reclaim_pending(conn, store, None).await
}

/// [`reclaim_released_attachments`] for the one object `content_hash`, if a
/// delete released it.
pub async fn reclaim_released_attachment(
    conn: &Connection,
    store: &impl crate::broker::ObjectStore,
    content_hash: &str,
) -> anyhow::Result<ReclaimReport> {
    reclaim_pending(conn, store, Some(content_hash)).await
}

/// The most objects one reclaim pass takes on, so a degraded R2 bounds the
/// pass. Picked at random, so rows whose delete keeps failing cannot starve
/// the rest; anything left waits for the next pass.
const RECLAIM_PASS_LIMIT: i64 = 100;

async fn reclaim_pending(
    conn: &Connection,
    store: &impl crate::broker::ObjectStore,
    only: Option<&str>,
) -> anyhow::Result<ReclaimReport> {
    let mut pending: Vec<(String, String)> = Vec::new();
    {
        let mut rows = conn
            .query(
                "SELECT content_hash, r2_key FROM attachment_object \
                 WHERE reclaim_state IS NOT NULL AND (?1 IS NULL OR content_hash = ?1) \
                 ORDER BY RANDOM() LIMIT ?2",
                libsql::params![only.map(str::to_string), RECLAIM_PASS_LIMIT],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            pending.push((row.get(0)?, row.get(1)?));
        }
    }
    let mut report = ReclaimReport::default();
    for (hash, r2_key) in pending {
        conn.execute(UNMARK_REFERENCED_OBJECT_SQL, libsql::params![hash.clone()])
            .await?;
        conn.execute(CLAIM_RELEASED_OBJECT_SQL, libsql::params![hash.clone()])
            .await?;
        let claimed = {
            let mut rows = conn
                .query(
                    "SELECT 1 FROM attachment_object WHERE content_hash = ?1 AND reclaim_state = 'deleting'",
                    libsql::params![hash.clone()],
                )
                .await?;
            rows.next().await?.is_some()
        };
        if !claimed {
            continue;
        }
        let names_this_object = crate::broker::parse_r2_key(&r2_key).is_some_and(|k| {
            k.family == crate::broker::R2Family::Media && k.content_hash == Some(hash.as_str())
        });
        if names_this_object {
            if let Err(e) = store.delete_object(&r2_key).await {
                tracing::warn!("attachment reclaim: object delete failed, retried next pass: {e}");
                report.failed += 1;
                continue;
            }
        }
        let gone = conn
            .execute(
                "DELETE FROM attachment_object WHERE content_hash = ?1 AND reclaim_state = 'deleting'",
                libsql::params![hash.clone()],
            )
            .await?;
        if gone > 0 {
            clear_declarations(conn, &hash).await?;
            report.reclaimed += 1;
        }
    }
    Ok(report)
}

/// Run [`reclaim_released_attachments`] in the background, one pass at a time
/// (`AppState::attachment_reclaim`): a kick while a pass runs makes it go
/// round once more instead of starting a second. Kicked after an explicit
/// delete commits and on every envelope-GC tick, which is the retry.
pub fn spawn_attachment_reclaim(state: &crate::AppState) {
    if state.broker.r2_ready().is_none() {
        return;
    }
    let db = std::sync::Arc::clone(&state.db);
    let broker = state.broker.clone();
    state.attachment_reclaim.kick(move || {
        let db = std::sync::Arc::clone(&db);
        let broker = broker.clone();
        async move {
            let result = async {
                let conn = db.conn().await?;
                reclaim_released_attachments(&conn, &broker).await
            }
            .await;
            match result {
                Ok(r) if r.reclaimed > 0 || r.failed > 0 => tracing::info!(
                    "attachment reclaim: {} reclaimed, {} retried next pass",
                    r.reclaimed,
                    r.failed
                ),
                Ok(_) => {}
                Err(e) => tracing::warn!("attachment reclaim failed: {e:#}"),
            }
        }
    });
}

/// True when `message_id` names a STILL-EXISTING envelope the caller provably
/// wrote.
///
/// A deleted or GC'd envelope answers `false`.
///
/// Proof is the envelope's deletion capability (#1086); no stored hash →
/// refused. No envelope names its author (#2478), so there is nothing else to
/// prove it by.
async fn envelope_is_authored_by(
    conn: &Connection,
    message_id: &str,
    delete_token: Option<&str>,
) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT delete_token_hash FROM message_envelope WHERE id = ?1 LIMIT 1",
            libsql::params![message_id.to_string()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(false);
    };
    // TEXT, as in `check_delete_capability`.
    let stored: Option<String> = row.get::<Option<String>>(0).ok().flatten();
    Ok(match (stored, delete_token) {
        (Some(stored), Some(token)) => capability_matches(&stored, token),
        _ => false,
    })
}

/// Does `token` hash to the stored capability `stored`? Compared as base64, in
/// constant time: both are fixed-length encodings of a 32-byte digest, so a
/// length difference is itself a mismatch rather than something to branch on.
fn capability_matches(stored: &str, token: &str) -> bool {
    use subtle::ConstantTimeEq;
    capability_digest(token).as_bytes().ct_eq(stored.as_bytes()).into()
}

/// The stored form of a deletion capability: `SHA-256(token)`, base64.
fn capability_digest(token: &str) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(token.as_bytes()))
}

/// Envelope pairs per statement in [`withdraw_envelopes`]: two bound
/// parameters each, far under SQLite's variable limit.
const WITHDRAW_CHUNK: usize = 200;

/// Remove the envelopes an account is withdrawing on deletion, each proven by
/// its deletion capability (#1086), with the reactions hanging off them.
/// Returns how many envelopes went. Attachment references stay (#1881).
///
/// A pair matches the envelope with that id and stored hash, and any pending
/// edit of it (an edit envelope carries its target's hash). A pair that matches
/// nothing (already fetched and collected, legacy row with no hash, wrong token)
/// is skipped. Sealed envelopes name no sender, so this is the only way the DS
/// can find an account's undelivered mail. Runs inside the caller's transaction.
pub async fn withdraw_envelopes(
    conn: &Connection,
    items: &[pollis_api::account::WithdrawEnvelope],
) -> anyhow::Result<u64> {
    let mut gone = 0u64;
    for chunk in items.chunks(WITHDRAW_CHUNK) {
        let values = (0..chunk.len())
            .map(|i| format!("(?{}, ?{})", 2 * i + 1, 2 * i + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let mut params: Vec<libsql::Value> = Vec::with_capacity(chunk.len() * 2);
        for item in chunk {
            params.push(item.message_id.clone().into());
            params.push(capability_digest(&item.delete_token).into());
        }

        let mut ids: Vec<String> = Vec::new();
        {
            let mut rows = conn
                .query(
                    &format!(
                        "WITH v(id, h) AS (VALUES {values}) \
                         SELECT me.id FROM v JOIN message_envelope me \
                             ON me.id = v.id AND me.delete_token_hash = v.h \
                         UNION \
                         SELECT me.id FROM v JOIN message_envelope me \
                             ON me.target_message_id = v.id AND me.type = 'edit' \
                            AND me.delete_token_hash = v.h"
                    ),
                    params,
                )
                .await?;
            while let Some(row) = rows.next().await? {
                ids.push(row.get::<String>(0)?);
            }
        }
        if ids.is_empty() {
            continue;
        }

        let marks = (1..=ids.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
        let id_params = || ids.iter().cloned().map(libsql::Value::from).collect::<Vec<_>>();
        // Attachment references stay: members who fetched these keep them in
        // their history, so withdrawing is not a delete of the message (#1881).
        conn.execute(
            &format!("DELETE FROM message_reaction WHERE message_id IN ({marks})"),
            id_params(),
        )
        .await?;
        gone += conn
            .execute(
                &format!("DELETE FROM message_envelope WHERE id IN ({marks})"),
                id_params(),
            )
            .await?;
    }
    Ok(gone)
}

pub async fn register_attachment(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AttachmentRegisterBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = register_attachment_in(&conn, &state.broker, authed.as_deref(), &parsed).await?;
    outcome_response::<AttachmentRegisterBody>(outcome)
}

/// What `/v1/attachments/register` does: a shared object's row is written
/// only once its bytes are seen in the bucket (#2109), so a row never names a
/// file that is not there; then [`apply_register_attachment`].
pub async fn register_attachment_in(
    conn: &Connection,
    store: &impl crate::broker::ObjectStore,
    authed: Option<&str>,
    body: &AttachmentRegisterBody,
) -> anyhow::Result<WriteOutcome> {
    // A removed file stays removed: nothing may name it again.
    if object_is_removed(conn, body.content_hash()).await? {
        return Ok(WriteOutcome::Invalid("this attachment was removed"));
    }
    if is_shared_object_id(body.content_hash()) {
        match ensure_shared_object(conn, store, body.content_hash()).await? {
            SharedObject::Present => {}
            SharedObject::Missing => return Ok(WriteOutcome::Invalid("this attachment is not stored")),
            SharedObject::Deleting => {
                return Ok(WriteOutcome::Invalid("this attachment is being deleted"))
            }
        }
    }
    apply_register_attachment(conn, authed, body).await
}

/// `POST /v1/attachments/format` (#2109): whether new uploads are shared
/// objects. Any authenticated device may ask; the answer is the DS's switch.
pub async fn attachment_format(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    if let Err(resp) = gate_and_parse::<AttachmentFormatBody>(&state, &req).await? {
        return Ok(resp);
    }
    let shared = state.shared_attachments.load(std::sync::atomic::Ordering::SeqCst);
    Ok(crate::writes::ok_response::<AttachmentFormatBody>(AttachmentFormatResponse { shared }))
}

/// `POST /v1/attachments/claim` (#2109): lease a shared object for the
/// caller's send and say whether its bytes still need uploading. Refused
/// (403) while shared uploads are off, so no v2 object is stored before the
/// clients in the stores can open one.
pub async fn claim_attachment(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AttachmentClaimBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if !is_shared_object_id(&parsed.content_hash) {
        return Ok(crate::writes::bad_request("content_hash is not a shared object id"));
    }
    if !state.shared_attachments.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(axum::response::IntoResponse::into_response(crate::error::AuthRejection::Forbidden));
    }
    let Some(actor) = authed.as_deref() else {
        // A lease belongs to someone; the no-auth path has nobody to hold it.
        return Ok(crate::writes::bad_request("a claim needs an authenticated device"));
    };
    let conn = state.db.conn().await?;
    let status = apply_claim_attachment(&conn, actor, &parsed.content_hash).await?;
    Ok(crate::writes::ok_response::<AttachmentClaimBody>(AttachmentClaimResponse { status }))
}

/// Lease shared object `hash` for `actor` and report what is stored (#2109).
///
/// The lease is taken in the same transaction that reads the object's state,
/// so from the answer `Stored` on, no delete can reclaim the object before the
/// actor's reference lands: [`live_ref_exists`] counts the lease. A released
/// object is revived here for the same reason.
pub async fn apply_claim_attachment(
    conn: &Connection,
    actor: &str,
    hash: &str,
) -> anyhow::Result<AttachmentClaimStatus> {
    if object_is_removed(conn, hash).await? {
        return Ok(AttachmentClaimStatus::Removed);
    }
    let tx = crate::db::write_tx(conn).await?;
    tx.execute(TAKE_LEASE_SQL, libsql::params![hash.to_string(), actor.to_string()])
        .await?;
    let known = object_is_known(&tx, hash).await?;
    let status = match object_state(&tx, hash).await?.as_deref() {
        Some("deleting") => AttachmentClaimStatus::Busy,
        _ if known => {
            revive_released_object(&tx, hash).await?;
            AttachmentClaimStatus::Stored
        }
        _ => AttachmentClaimStatus::Upload,
    };
    tx.commit().await?;
    Ok(status)
}

/// True when the operator removed attachment `hash` (#2109).
pub async fn object_is_removed(conn: &Connection, hash: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM attachment_removed WHERE content_hash = ?1",
            libsql::params![hash.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// What an operator removal did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RemovalReport {
    /// Message and Vault references the file had.
    pub references: u64,
}

/// Operator removal of a stored file (#2109): one action takes it from every
/// message and Vault entry holding it, since the file is stored once.
///
/// The tombstone is written first, so from that moment no claim, upload,
/// registration or download presign touches the id, and it stays: sending the
/// identical file again cannot restore it. Then the bytes go, then the row,
/// every reference and every lease. A failed bucket delete returns the error
/// with the tombstone in place; running the removal again finishes it.
///
/// Only the object's own key is deleted: the canonical key of a shared
/// object, or a v1 row's key if it names this id.
pub async fn remove_stored_object(
    conn: &Connection,
    store: &impl crate::broker::ObjectStore,
    hash: &str,
) -> anyhow::Result<RemovalReport> {
    conn.execute(
        "INSERT OR IGNORE INTO attachment_removed (content_hash) VALUES (?1)",
        libsql::params![hash.to_string()],
    )
    .await?;
    let row_key = crate::util::query_strings(
        conn,
        "SELECT r2_key FROM attachment_object WHERE content_hash = ?1",
        libsql::params![hash.to_string()],
    )
    .await?
    .into_iter()
    .next();
    let key = if is_shared_object_id(hash) {
        Some(shared_object_key(hash))
    } else {
        row_key
            .filter(|k| {
                crate::broker::parse_r2_key(k).is_some_and(|p| {
                    p.family == crate::broker::R2Family::Media && p.content_hash == Some(hash)
                })
            })
            .or_else(|| Some(format!("media/{hash}.enc")))
    };
    if let Some(key) = key {
        store.delete_object(&key).await?;
    }
    let references = conn
        .execute(
            "DELETE FROM attachment_ref WHERE content_hash = ?1",
            libsql::params![hash.to_string()],
        )
        .await?
        + conn
            .execute(
                "DELETE FROM vault_attachment_ref WHERE content_hash = ?1",
                libsql::params![hash.to_string()],
            )
            .await?;
    conn.execute(
        "DELETE FROM attachment_lease WHERE content_hash = ?1",
        libsql::params![hash.to_string()],
    )
    .await?;
    conn.execute(
        "DELETE FROM attachment_object WHERE content_hash = ?1",
        libsql::params![hash.to_string()],
    )
    .await?;
    Ok(RemovalReport { references })
}

/// Whether a shared object's row stands for bytes in the bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedObject {
    /// The row exists (or was just written) and its bytes are stored.
    Present,
    /// Nothing is stored under this id; no row was written.
    Missing,
    /// The DS is deleting this object.
    Deleting,
}

/// The one place a shared object's row is created (#2109): only after the
/// bucket answers that its key exists. The bucket accepted those bytes only
/// if they hash to the id (the presigned PUT signs the checksum), so a row
/// always names the right bytes, and nobody can create a row for a file and
/// thereby stop its real upload.
///
/// The bucket is asked again once the row exists, which closes the window in
/// which a reclaim deleted the bytes between the first answer and the insert.
pub async fn ensure_shared_object(
    conn: &Connection,
    store: &impl crate::broker::ObjectStore,
    hash: &str,
) -> anyhow::Result<SharedObject> {
    if object_is_known(conn, hash).await? {
        return Ok(match object_state(conn, hash).await?.as_deref() {
            Some("deleting") => SharedObject::Deleting,
            _ => SharedObject::Present,
        });
    }
    let key = shared_object_key(hash);
    if !store.object_exists(&key).await? {
        return Ok(SharedObject::Missing);
    }
    conn.execute(
        "INSERT OR IGNORE INTO attachment_object (content_hash, r2_key) VALUES (?1, ?2)",
        libsql::params![hash.to_string(), key.clone()],
    )
    .await?;
    if store.object_exists(&key).await? {
        return Ok(SharedObject::Present);
    }
    // Gone after all: take back the row this call wrote. No row may name
    // bytes that are not there, whoever already holds a lease on it.
    conn.execute(
        "DELETE FROM attachment_object WHERE content_hash = ?1 AND reclaim_state IS NULL",
        libsql::params![hash.to_string()],
    )
    .await?;
    Ok(SharedObject::Missing)
}

pub async fn delete_attachment(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AttachmentDeleteBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    // The verified actor is passed and deliberately unused: the collect asks
    // only whether anything still references the object, never who is asking.
    let outcome = apply_delete_attachment(&conn, authed.as_deref(), &parsed).await?;
    // The client asks for the collect right after its delete released the
    // file, so finish that file now: blob, then row (#1881). A failure leaves
    // it for the envelope-GC tick, and the request still succeeds.
    reclaim_now(&state, &conn, &parsed.content_hash).await;
    outcome_response::<AttachmentDeleteBody>(outcome)
}

/// Finish `hash` now if nothing references it (#1881); a failure leaves it
/// for the envelope-GC tick, and the request still succeeds.
async fn reclaim_now(state: &AppState, conn: &Connection, hash: &str) {
    if state.broker.r2_ready().is_some() {
        if let Err(e) = reclaim_released_attachment(conn, &state.broker, hash).await {
            tracing::warn!("attachment reclaim failed: {e}");
        }
    }
}

pub async fn release_attachment(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let (authed, parsed) = match gate_and_parse::<AttachmentReleaseBody>(&state, &req).await? {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    let conn = state.db.conn().await?;
    let outcome = apply_release_attachment(&conn, authed.as_deref(), &parsed).await?;
    // Finish the file now if that was its last reference; otherwise the GC tick does.
    reclaim_now(&state, &conn, &parsed.content_hash).await;
    outcome_response::<AttachmentReleaseBody>(outcome)
}

/// Release ONE reference — `content_hash` held by `message_id` — for the
/// message's author, leaving the message and its other references alone
/// (#1987: an edit replaced the link-preview thumbnail).
///
/// Authz is the deletion capability alone: the reference must carry the hash
/// copied from the message's envelope at registration, and the token must hash
/// to it. That holds after envelope GC, and nobody without the token can name a
/// reference that releases. A reference with no hash (pre-#1086) pins its file.
/// Releasing what is already gone is `Ok`, so a retry is harmless.
pub async fn apply_release_attachment(
    conn: &Connection,
    _authed: Option<&str>,
    body: &AttachmentReleaseBody,
) -> anyhow::Result<WriteOutcome> {
    if body.delete_token.is_empty() {
        return Ok(WriteOutcome::Forbidden);
    }
    let proof = capability_digest(&body.delete_token);
    let tx = crate::db::write_tx(conn).await?;
    let released = tx
        .execute(
            "DELETE FROM attachment_ref
             WHERE content_hash = ?1 AND message_id = ?2 AND delete_token_hash = ?3",
            libsql::params![body.content_hash.clone(), body.message_id.clone(), proof],
        )
        .await?;
    if released > 0 {
        mark_released_objects(&tx, std::slice::from_ref(&body.content_hash)).await?;
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// Register an attachment object row (`content_hash → r2_key`) and, when a
/// `message_id` is supplied, a `(content_hash, message_id)` REFERENCE
/// declaration (#690). `content_hash` is the object's random file id since
/// #1382 — a name, not key material and not derived from the content.
///
/// ## Authz
///
/// The OBJECT row is content-addressed, so any authenticated device may register one.
///
/// The REFERENCE row pins a shared blob, so it is bound to the message's author (#1165, [`envelope_is_authored_by`]).
///
/// Skipped when `authed` is `None`: the no-auth (harness/dev) path has no actor
/// to bind to, exactly as the membership gates elsewhere in this module are.
///
/// Both INSERTs are `OR IGNORE`; the count tracks messages, not uploads.
pub async fn apply_register_attachment(
    conn: &Connection,
    authed: Option<&str>,
    body: &AttachmentRegisterBody,
) -> anyhow::Result<WriteOutcome> {
    // Decided BEFORE the tx, so a refusal writes nothing.
    if let (Some(_), Some(message_id)) = (authed, body.message_id()) {
        if !envelope_is_authored_by(conn, message_id, body.delete_token()).await? {
            return Ok(WriteOutcome::Forbidden);
        }
    }
    let shared = is_shared_object_id(body.content_hash());
    let tx = crate::db::write_tx(conn).await?;
    if shared {
        // A shared object's row is written by `ensure_shared_object` alone,
        // once its bytes are seen (#2109); here it must already exist.
        if !object_is_known(&tx, body.content_hash()).await? {
            tx.rollback().await?;
            return Ok(WriteOutcome::Invalid("this attachment is not stored"));
        }
    } else {
        // No uploader recorded: lifetime depends only on live references (000032).
        tx.execute(
            "INSERT OR IGNORE INTO attachment_object (content_hash, r2_key) VALUES (?1, ?2)",
            libsql::params![body.content_hash().to_string(), body.r2_key().to_string()],
        )
        .await?;
    }
    // The reference exists only on the send variant (#925).
    if let Some(message_id) = body.message_id() {
        // The DS is deleting this file's bytes: a reference now could not keep
        // them, so say so rather than accept one that would be dropped (#1881).
        if object_state(&tx, body.content_hash()).await?.as_deref() == Some("deleting") {
            tx.rollback().await?;
            return Ok(WriteOutcome::Invalid("this attachment is being deleted"));
        }
        let is_new = {
            let mut rows = tx
                .query(
                    "SELECT 1 FROM attachment_ref WHERE content_hash = ?1 AND message_id = ?2",
                    libsql::params![body.content_hash().to_string(), message_id.to_string()],
                )
                .await?;
            rows.next().await?.is_none()
        };
        // No registrar recorded either (000032). The envelope's deletion
        // capability hash rides along, so the author's delete can release this
        // reference after envelope GC has collected the envelope (#1881).
        tx.execute(
            "INSERT INTO attachment_ref (content_hash, message_id, delete_token_hash) \
             VALUES (?1, ?2, (SELECT delete_token_hash FROM message_envelope WHERE id = ?2 LIMIT 1)) \
             ON CONFLICT(content_hash, message_id) DO UPDATE SET \
                 delete_token_hash = COALESCE(attachment_ref.delete_token_hash, excluded.delete_token_hash)",
            libsql::params![body.content_hash().to_string(), message_id.to_string()],
        )
        .await?;
        // A send whose declaration lands after another message's delete
        // released the object revives it, rather than losing the file (#1881).
        revive_released_object(&tx, body.content_hash()).await?;
        // The sender's claim did its job: this reference holds the file now.
        if let (true, Some(actor)) = (is_new, authed) {
            settle_lease(&tx, body.content_hash(), actor).await?;
        }
    }
    tx.commit().await?;
    Ok(WriteOutcome::Ok)
}

/// The collect shipped clients send after a delete (#690). It changes nothing
/// (#1881): the delete itself released the file's references and marked it,
/// and only the DS removes a file, through [`reclaim_released_attachments`],
/// which the handler runs for this file next. A row no delete released stays,
/// whatever the caller believes about it; an unreferenced file is kept, not
/// lost. Answers `Ok`, so a shipped client's call still succeeds.
pub async fn apply_delete_attachment(
    _conn: &Connection,
    _authed: Option<&str>,
    _body: &AttachmentDeleteBody,
) -> anyhow::Result<WriteOutcome> {
    Ok(WriteOutcome::Ok)
}

/// Drop every declaration naming `content_hash`, message-side and vault-side.
///
/// Only after the object row is collected: stale declarations would refuse the PUT that restores it.
async fn clear_declarations(conn: &Connection, content_hash: &str) -> anyhow::Result<()> {
    conn.execute(
        "DELETE FROM attachment_ref WHERE content_hash = ?1",
        libsql::params![content_hash.to_string()],
    )
    .await?;
    conn.execute(
        "DELETE FROM vault_attachment_ref WHERE content_hash = ?1",
        libsql::params![content_hash.to_string()],
    )
    .await?;
    Ok(())
}

/// True when the DS holds a row for attachment `content_hash`, in any state:
/// its file id is taken, so no client may write to its key (#1881).
pub async fn object_is_known(conn: &Connection, content_hash: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM attachment_object WHERE content_hash = ?1",
            libsql::params![content_hash.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// True when a message or live Vault entry still references the attachment
/// object `content_hash` ([`live_ref_exists`], #690, #1881).
pub async fn object_is_referenced(conn: &Connection, content_hash: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            OBJECT_IS_REFERENCED_SQL,
            libsql::params![content_hash.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<i64>(0)? != 0,
        None => false,
    })
}

#[cfg(test)]
mod timestamp_tests {

    /// The exact shape a client writes for `sent_at` (`pollis-core` sends
    /// `chrono::Utc::now().to_rfc3339()`, i.e. `SecondsFormat::AutoSi`).
    fn client_stamp(nanos: u32) -> String {
        chrono::DateTime::from_timestamp(1_800_000_000, nanos)
            .expect("valid instant")
            .to_rfc3339()
    }

    /// The regression: a DS timestamp must sort ABOVE a client timestamp taken
    /// earlier in the same wall-clock second (`'+'` < `'.'`).
    #[test]
    fn a_ds_stamp_sorts_above_a_client_stamp_from_the_same_second() {
        let client = client_stamp(1);
        let ds = chrono::DateTime::from_timestamp(1_800_000_000, 500_000_000)
            .expect("valid instant")
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, false);
        assert!(
            ds > client,
            "DS stamp {ds} must sort above same-second client stamp {client}"
        );

        // What the old formatter produced, pinned as the thing we must not regress to.
        let whole_second = "2027-01-15T08:00:00+00:00";
        assert!(
            whole_second < client.as_str(),
            "a whole-second stamp sorts below a sub-second one — this is the bug"
        );
    }

    /// Lexical order must match chronological order across every fraction width
    /// chrono's `AutoSi` can emit (0, 3, 6, 9 digits), because both formats live
    /// in the same column and the watermark only ever compares them as text.
    #[test]
    fn lexical_order_matches_chronological_order_across_precisions() {
        let stamps = [
            client_stamp(0),
            client_stamp(1_000_000),
            client_stamp(1_001_000),
            client_stamp(1_001_001),
            client_stamp(999_999_999),
        ];
        for pair in stamps.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{} must sort below {}",
                pair[0],
                pair[1]
            );
        }
    }

}

#[cfg(test)]
mod gc_sql_tests {
    //! The envelope-GC cleanup SQL, driven directly against a real (in-memory)
    //! libsql DB. Two invariants are encoded here.
    //!
    //! **I3**: an envelope far older than 30 days that a member has not collected must survive.
    //!
    //! **#685**: a revoked device (stale row or no row) must not wedge deletion.

    use super::*;


    /// A staleness window wide enough that none of the legacy fixtures (which seed
    /// `reported_at = NULL`) are ever excluded.
    const TEST_STALE: &str = "-6 months";

    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        // Production Turso has FKs off; libsql's local backend turns them on.
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn
    }

    /// Run one `CLEANUP_*` statement with the standard test staleness window.
    async fn run_cleanup(conn: &Connection, sql: &str, conv: &str) {
        conn.execute(sql, libsql::params![conv.to_string(), TEST_STALE.to_string()])
            .await
            .unwrap();
    }

    async fn add_device(conn: &Connection, user: &str, device: &str, revoked: bool) {
        conn.execute(
            "INSERT INTO user_device (user_id, device_id, mls_signature_pub, revoked_at) \
             VALUES (?1, ?2, x'01', CASE WHEN ?3 THEN datetime('now') ELSE NULL END)",
            libsql::params![user.to_string(), device.to_string(), revoked as i64],
        )
        .await
        .unwrap();
    }

    /// Seed a watermark row whose cursor is the delivery sequence `seq` (#1087).
    /// `reported_at` is left NULL — "report time unknown", treated as live — so
    /// these fixtures keep their pre-#720 meaning.
    async fn seed_watermark(conn: &Connection, conv: &str, user: &str, device: &str, seq: i64) {
        conn.execute(
            "INSERT INTO conversation_watermark \
                 (conversation_id, user_id, device_id, last_fetched_at, last_seq) \
             VALUES (?1, ?2, ?3, datetime('now'), ?4)",
            libsql::params![conv.to_string(), user.to_string(), device.to_string(), seq],
        )
        .await
        .unwrap();
    }

    /// Seed a watermark row with BOTH the delivery cursor (`last_seq`) and the
    /// wall-clock report time (`reported_at`): a position and a time, kept distinct (#720).
    async fn seed_watermark_reported(
        conn: &Connection,
        conv: &str,
        user: &str,
        device: &str,
        seq: i64,
        reported: &str,
    ) {
        conn.execute(
            "INSERT INTO conversation_watermark \
                 (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
             VALUES (?1, ?2, ?3, datetime('now'), ?4, datetime('now', ?5))",
            libsql::params![
                conv.to_string(),
                user.to_string(),
                device.to_string(),
                seq,
                reported.to_string()
            ],
        )
        .await
        .unwrap();
    }

    /// Insert one envelope at delivery sequence `seq`.
    async fn add_envelope(conn: &Connection, id: &str, conv: &str, seq: i64) {
        // Take `seq` from the counter first, as a DS writing an explicit seq must
        // (migration 000058 refuses any other value).
        conn.execute(
            "INSERT INTO conversation_seq (conversation_id, next_seq) VALUES (?1, ?2) \
             ON CONFLICT(conversation_id) DO UPDATE SET next_seq = MAX(next_seq, excluded.next_seq)",
            libsql::params![conv.to_string(), seq],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO message_envelope \
                 (id, conversation_id, sent_at, sender_id, ciphertext, seq) \
             VALUES (?1, ?2, datetime('now'), 'sender', 'ct', ?3)",
            libsql::params![id.to_string(), conv.to_string(), seq],
        )
        .await
        .unwrap();
    }

    async fn envelope_count(conn: &Connection, conv: &str) -> i64 {
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM message_envelope WHERE conversation_id = ?1",
                libsql::params![conv.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap()
    }

    async fn channel_fixture(conn: &Connection) {
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'alice')", ())
            .await
            .unwrap();
        // Registry claim first: 000017's guard triggers refuse unclaimed rows (#948).
        conn.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('c1', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('c1', 'g1', 'chan');",
        )
        .await
        .unwrap();
    }

    /// A revoked device with a STALE watermark row must not keep an envelope the
    /// live device has already read past.
    #[tokio::test]
    async fn channel_stale_revoked_watermark_does_not_pin_gc() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a-live", false).await;
        add_device(&conn, "alice", "a-old", true).await;
        // Live cursor is recent; the revoked device is stuck 10 days back.
        seed_watermark(&conn, "c1", "alice", "a-live", 10).await;
        seed_watermark(&conn, "c1", "alice", "a-old", 5).await;
        // The envelope sits between them: above the stale cursor, below the live one.
        add_envelope(&conn, "e1", "c1", 7).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            0,
            "envelope below the LIVE device's cursor must be pruned; the revoked \
             device's stale watermark must not pin MIN(cw) (#685)"
        );
    }

    /// A revoked device with NO watermark row must not disable pruning via the
    /// `COUNT(ud) != COUNT(cw)` "every device reported" check.
    #[tokio::test]
    async fn channel_missing_revoked_watermark_does_not_disable_gc() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a-live", false).await;
        add_device(&conn, "alice", "a-old", true).await;
        // Only the live device has a watermark; the revoked device has none.
        seed_watermark(&conn, "c1", "alice", "a-live", 10).await;
        add_envelope(&conn, "e1", "c1", 7).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            0,
            "with the revoked device excluded, COUNT(ud) == COUNT(cw) and the \
             watermark gate prunes; its absent row must not disable GC (#685)"
        );
    }

    /// A registered device that never published its cert (#2212): no key,
    /// so it cannot fetch, and no watermark row. It must not pin the channel.
    async fn add_unpublished_device(conn: &Connection, user: &str, device: &str) {
        conn.execute(
            "INSERT INTO user_device (user_id, device_id) VALUES (?1, ?2)",
            libsql::params![user.to_string(), device.to_string()],
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn channel_unpublished_device_does_not_pin_gc() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a-live", false).await;
        add_unpublished_device(&conn, "alice", "a-unpublished").await;
        seed_watermark(&conn, "c1", "alice", "a-live", 10).await;
        add_envelope(&conn, "e1", "c1", 7).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            0,
            "a device with no published cert must not hold the floor (#2212)"
        );
    }

    #[tokio::test]
    async fn dm_unpublished_device_does_not_pin_gc() {
        let conn = conn().await;
        dm_fixture(&conn).await;
        add_device(&conn, "alice", "a-live", false).await;
        add_unpublished_device(&conn, "alice", "a-unpublished").await;
        seed_watermark(&conn, "d1", "alice", "a-live", 10).await;
        add_envelope(&conn, "e1", "d1", 7).await;

        run_cleanup(&conn, CLEANUP_DM_ENVELOPES, "d1").await;

        assert_eq!(
            envelope_count(&conn, "d1").await,
            0,
            "a device with no published cert must not hold the floor (#2212)"
        );
    }

    async fn dm_fixture(conn: &Connection) {
        conn.execute("INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('d1', 'alice', 'creator')", ())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dm_stale_revoked_watermark_does_not_pin_gc() {
        let conn = conn().await;
        dm_fixture(&conn).await;
        add_device(&conn, "alice", "a-live", false).await;
        add_device(&conn, "alice", "a-old", true).await;
        seed_watermark(&conn, "d1", "alice", "a-live", 10).await;
        seed_watermark(&conn, "d1", "alice", "a-old", 5).await;
        add_envelope(&conn, "e1", "d1", 7).await;

        run_cleanup(&conn, CLEANUP_DM_ENVELOPES, "d1").await;

        assert_eq!(
            envelope_count(&conn, "d1").await,
            0,
            "DM: the revoked device's stale watermark must not pin MIN(cw) (#685)"
        );
    }

    #[tokio::test]
    async fn dm_missing_revoked_watermark_does_not_disable_gc() {
        let conn = conn().await;
        dm_fixture(&conn).await;
        add_device(&conn, "alice", "a-live", false).await;
        add_device(&conn, "alice", "a-old", true).await;
        seed_watermark(&conn, "d1", "alice", "a-live", 10).await;
        add_envelope(&conn, "e1", "d1", 7).await;

        run_cleanup(&conn, CLEANUP_DM_ENVELOPES, "d1").await;

        assert_eq!(
            envelope_count(&conn, "d1").await,
            0,
            "DM: the revoked device's absent watermark must not disable GC (#685)"
        );
    }

    /// **The regression test for F3.** A LIVE member device whose cursor sits
    /// below an envelope must keep that envelope alive no matter how old it is.
    /// The envelope is 400 days old, far past the deleted 30-day TTL (F3).
    #[tokio::test]
    async fn no_ttl_channel_uncollected_ancient_envelope_survives() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "bob", "b1", false).await;
        // Alice is fully caught up. Bob's device has been offline for 500 days —
        // its cursor is BELOW the envelope, so the envelope is still owed to it.
        seed_watermark(&conn, "c1", "alice", "a1", 10).await;
        seed_watermark(&conn, "c1", "bob", "b1", 1).await;
        add_envelope(&conn, "ancient", "c1", 2).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "a 400-day-old envelope BELOW a live member device's cursor must \
             survive — retention is bounded by the slowest member device, never by \
             wall-clock age (I3/F3). A TTL arm would have deleted it."
        );
    }

    /// The same property with the other never-collected shape: the absent member
    /// device has never reported a watermark AT ALL. `COUNT(ud) != COUNT(cw)` →
    /// CASE NULL → nothing deleted, however old the envelope is.
    #[tokio::test]
    async fn no_ttl_channel_never_reported_device_holds_ancient_envelope() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "bob", "b-silent", false).await;
        // Only alice has ever reported; bob's device has no watermark row.
        seed_watermark(&conn, "c1", "alice", "a1", 10).await;
        add_envelope(&conn, "ancient", "c1", 2).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "a member device that has never reported must hold even a 400-day-old \
             envelope: no watermark is no evidence of delivery (I3/F3)"
        );
    }

    /// DM shape, same regression.
    #[tokio::test]
    async fn no_ttl_dm_uncollected_ancient_envelope_survives() {
        let conn = conn().await;
        dm_fixture(&conn).await;
        conn.execute("INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('d1', 'bob', 'creator')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "bob", "b1", false).await;
        seed_watermark(&conn, "d1", "alice", "a1", 10).await;
        seed_watermark(&conn, "d1", "bob", "b1", 1).await;
        add_envelope(&conn, "ancient", "d1", 2).await;

        run_cleanup(&conn, CLEANUP_DM_ENVELOPES, "d1").await;

        assert_eq!(
            envelope_count(&conn, "d1").await,
            1,
            "DM: a 400-day-old envelope below the slowest member device's cursor \
             must survive (I3/F3)"
        );
    }

    /// GC is not simply disabled: once EVERY current member device has collected
    /// past an envelope, it goes — including one far younger than the old TTL, so
    /// this cannot be passing via the deleted arm.
    #[tokio::test]
    async fn channel_envelope_is_deleted_once_every_device_collected_past_it() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "alice", "a2", false).await;
        add_device(&conn, "bob", "b1", false).await;
        // Every device's cursor is strictly above `collected`, and strictly below
        // `pending` — so exactly one of the two envelopes may go.
        add_envelope(&conn, "collected", "c1", 8).await;
        add_envelope(&conn, "pending", "c1", 11).await;
        seed_watermark(&conn, "c1", "alice", "a1", 9).await;
        seed_watermark(&conn, "c1", "alice", "a2", 9).await;
        seed_watermark(&conn, "c1", "bob", "b1", 9).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "the envelope every member device collected must be pruned, and the \
             one still above the floor must remain — GC is bounded, not disabled"
        );
        let mut rows = conn
            .query("SELECT id FROM message_envelope WHERE conversation_id = 'c1'", ())
            .await
            .unwrap();
        let survivor = rows.next().await.unwrap().unwrap().get::<String>(0).unwrap();
        assert_eq!(survivor, "pending", "the wrong envelope was pruned");
    }

    /// The slowest device sets the floor: one device racing ahead must not raise
    /// it and evict mail a sibling device still needs.
    #[tokio::test]
    async fn channel_floor_is_the_minimum_not_the_maximum() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a-fast", false).await;
        add_device(&conn, "alice", "a-slow", false).await;
        seed_watermark(&conn, "c1", "alice", "a-fast", 11).await;
        seed_watermark(&conn, "c1", "alice", "a-slow", 6).await;
        // Above the slow cursor, below the fast one: MIN keeps it, MAX would not.
        add_envelope(&conn, "between", "c1", 8).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "the floor must be MIN over member devices — the fast device's cursor \
             must not evict what the slow one has yet to collect"
        );
    }

    /// A conversation with ZERO current member devices deletes NOTHING. The
    /// aggregate yields NULL; an empty roster is not "everybody collected".
    #[tokio::test]
    async fn an_empty_member_device_set_deletes_nothing() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        // A member row exists but the member has no device at all.
        add_envelope(&conn, "ancient", "c1", 2).await;
        add_envelope(&conn, "fresh", "c1", 11).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            2,
            "an empty member-device set must delete NOTHING, not everything"
        );
    }

    /// The same, one step further: the conversation id resolves to no membership
    /// row whatsoever (unknown/deleted conversation).
    #[tokio::test]
    async fn an_unknown_conversation_deletes_nothing() {
        let conn = conn().await;
        add_envelope(&conn, "ancient", "ghost", 2).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "ghost").await;
        run_cleanup(&conn, CLEANUP_DM_ENVELOPES, "ghost").await;

        assert_eq!(
            envelope_count(&conn, "ghost").await,
            1,
            "a conversation with no resolvable membership must delete nothing"
        );
    }

    /// The revoked-device exclusion must not be able to *manufacture* an empty
    /// roster that deletes: when EVERY device is revoked the roster is empty, and
    /// an empty roster deletes nothing.
    #[tokio::test]
    async fn an_all_revoked_roster_deletes_nothing() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a-old", true).await;
        seed_watermark(&conn, "c1", "alice", "a-old", 1).await;
        add_envelope(&conn, "ancient", "c1", 2).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "excluding revoked devices must never leave a roster that deletes by \
             virtue of being empty"
        );
    }

    /// The GC trigger is a DS-internal sweep, not a member's ingest path. With NO
    /// member calling the per-conversation endpoint, one sweep collects every
    /// conversation whose devices have caught up (a channel AND a DM) and spares an uncollected one.
    #[tokio::test]
    async fn sweep_collects_quiet_conversations_without_any_ingest() {
        let conn = conn().await;

        // Distinct users per conversation: `user_device` is global.
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a1", false).await;
        seed_watermark(&conn, "c1", "alice", "a1", 10).await;
        add_envelope(&conn, "eA", "c1", 7).await;

        // A DM whose one member device has caught up (exercises the DM predicate).
        conn.execute("INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('d1', 'dave', 'creator')", ())
            .await
            .unwrap();
        add_device(&conn, "dave", "d-dev", false).await;
        seed_watermark(&conn, "d1", "dave", "d-dev", 10).await;
        add_envelope(&conn, "eD", "d1", 7).await;

        // A channel with an uncollected recipient: bob's device never reported.
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g2', 'bob')", ())
            .await
            .unwrap();
        conn.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('c2', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('c2', 'g2', 'chan');",
        )
        .await
        .unwrap();
        add_device(&conn, "bob", "b1", false).await;
        add_envelope(&conn, "eB", "c2", 7).await;

        // No member ingests; the sweep is the sole trigger.
        let report = sweep_envelope_gc(&conn, TEST_STALE).await.unwrap();

        assert_eq!(report.visited, 3, "the sweep visits every conversation that still has envelopes");
        assert_eq!(envelope_count(&conn, "c1").await, 0, "quiet channel, all caught up → swept");
        assert_eq!(envelope_count(&conn, "d1").await, 0, "quiet DM, all caught up → swept");
        assert_eq!(
            envelope_count(&conn, "c2").await,
            1,
            "a conversation with an uncollected recipient must NOT be swept"
        );

        // The growth snapshot is gathered on the SAME walk (#720 checkbox 1) and
        // reflects POST-cleanup survivors: only c2's uncollected envelope remains.
        assert_eq!(report.metrics.total_envelopes, 1, "one envelope survives GC (eB in c2)");
        assert_eq!(report.metrics.conversations_with_envelopes, 1, "held by one conversation");
        assert_eq!(report.metrics.largest_conversation_envelopes, 1, "worst offender holds one");
    }

    // #720 device-liveness bound: each test asserts a collection the pre-#720 predicate never performs.

    /// A dormant device — one that reported a watermark long ago and then went
    /// silent — stops pinning after the staleness window: its envelope is
    /// collected once every LIVE device has read past it.
    #[tokio::test]
    async fn channel_dormant_device_stops_pinning_after_the_bound() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "bob", "b1", false).await;
        // Alice is live and caught up. Bob reported 400 days ago (past the 6-month
        // window) and his cursor is stuck 500 days back — dormant.
        seed_watermark_reported(&conn, "c1", "alice", "a1", 10, "-1 day").await;
        seed_watermark_reported(&conn, "c1", "bob", "b1", 1, "-400 days").await;
        // The envelope sits above bob's stuck cursor but below alice's.
        add_envelope(&conn, "e1", "c1", 3).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            0,
            "a device silent past the window stops pinning; the envelope every LIVE \
             device read past is collected (#720). Pre-change bob pins it forever."
        );
    }

    /// **The anti-F3 test — the important one.** A device that reported RECENTLY
    /// still pins every envelope below its cursor, no matter how ANCIENT the
    /// envelope is: liveness is `reported_at`, never the message's age or the
    /// cursor's age. Both legs share one fixture and differ ONLY in `reported_at`,
    /// so the outcome provably pivots on liveness alone.
    #[tokio::test]
    async fn channel_recent_report_pins_ancient_envelope_but_dormant_does_not() {
        // Leg 1 — bob reported yesterday, cursor and envelope both ancient: PINS.
        {
            let conn = conn().await;
            channel_fixture(&conn).await;
            conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
                .await
                .unwrap();
            add_device(&conn, "alice", "a1", false).await;
            add_device(&conn, "bob", "b1", false).await;
            seed_watermark_reported(&conn, "c1", "alice", "a1", 10, "-1 day").await;
            // Cursor 500 days back, but reported ONE day ago — live.
            seed_watermark_reported(&conn, "c1", "bob", "b1", 1, "-1 day").await;
            add_envelope(&conn, "ancient", "c1", 2).await;

            run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

            assert_eq!(
                envelope_count(&conn, "c1").await,
                1,
                "a 400-day-old envelope below a RECENTLY-REPORTED device's cursor \
                 must survive — age is not dormancy (anti-F3, #720)"
            );
        }
        // Leg 2 — identical, except bob reported 400 days ago: stale → COLLECTED.
        {
            let conn = conn().await;
            channel_fixture(&conn).await;
            conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
                .await
                .unwrap();
            add_device(&conn, "alice", "a1", false).await;
            add_device(&conn, "bob", "b1", false).await;
            seed_watermark_reported(&conn, "c1", "alice", "a1", 10, "-1 day").await;
            // Same cursor, but reported 400 days ago — dormant.
            seed_watermark_reported(&conn, "c1", "bob", "b1", 1, "-400 days").await;
            add_envelope(&conn, "ancient", "c1", 2).await;

            run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

            assert_eq!(
                envelope_count(&conn, "c1").await,
                0,
                "flipping ONLY reported_at to stale collects the same envelope: the \
                 outcome pivots on liveness, not age (#720). Fails pre-change."
            );
        }
    }

    /// A `reported_at IS NULL` device (never stamped — a pre-migration row, or a
    /// device with no watermark row at all) is treated as LIVE and keeps pinning:
    /// unknown report time is not evidence of dormancy (fail-closed). Guards
    /// against a staleness arm that would exclude NULLs and drop mail on rollout.
    #[tokio::test]
    async fn channel_null_reported_at_still_pins() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        conn.execute("INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "bob", "b1", false).await;
        seed_watermark_reported(&conn, "c1", "alice", "a1", 10, "-1 day").await;
        // Legacy row: cursor set, reported_at NULL.
        seed_watermark(&conn, "c1", "bob", "b1", 1).await;
        add_envelope(&conn, "e1", "c1", 3).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "a NULL reported_at must pin (fail-closed) — unknown ≠ dormant (#720)"
        );
    }

    /// Whole-roster dormancy must not manufacture an empty roster that deletes:
    /// when EVERY device is stale, the empty roster deletes nothing.
    #[tokio::test]
    async fn an_all_stale_roster_deletes_nothing() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a1", false).await;
        seed_watermark_reported(&conn, "c1", "alice", "a1", 3, "-400 days").await;
        add_envelope(&conn, "ancient", "c1", 4).await;

        run_cleanup(&conn, CLEANUP_CHANNEL_ENVELOPES, "c1").await;

        assert_eq!(
            envelope_count(&conn, "c1").await,
            1,
            "an all-stale roster is empty, and an empty roster deletes nothing — \
             staleness must not wipe a fully-dormant conversation (#720)"
        );
    }

    /// The DM predicate carries the same bound (the `?2` arm is `AND`-ed onto the
    /// DM roster's existing `WHERE`).
    #[tokio::test]
    async fn dm_dormant_device_stops_pinning_after_the_bound() {
        let conn = conn().await;
        dm_fixture(&conn).await;
        conn.execute("INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('d1', 'bob', 'creator')", ())
            .await
            .unwrap();
        add_device(&conn, "alice", "a1", false).await;
        add_device(&conn, "bob", "b1", false).await;
        seed_watermark_reported(&conn, "d1", "alice", "a1", 10, "-1 day").await;
        seed_watermark_reported(&conn, "d1", "bob", "b1", 1, "-400 days").await;
        add_envelope(&conn, "e1", "d1", 3).await;

        run_cleanup(&conn, CLEANUP_DM_ENVELOPES, "d1").await;

        assert_eq!(
            envelope_count(&conn, "d1").await,
            0,
            "DM: a device silent past the window stops pinning (#720)"
        );
    }

    /// Insert an attachment object + a `(content_hash, message_id)`
    /// declaration keyed to `msg`.
    async fn add_attachment(conn: &Connection, hash: &str, msg: &str) {
        conn.execute(
            "INSERT OR IGNORE INTO attachment_object (content_hash, r2_key) VALUES (?1, ?2)",
            libsql::params![hash.to_string(), format!("media/{hash}/f.enc")],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO attachment_ref (content_hash, message_id) VALUES (?1, ?2)",
            libsql::params![hash.to_string(), msg.to_string()],
        )
        .await
        .unwrap();
    }

    async fn raw_ref_count(conn: &Connection, hash: &str) -> i64 {
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM attachment_ref WHERE content_hash = ?1",
                libsql::params![hash.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap()
    }

    /// Envelope GC collects DELIVERED mail; the message stays in every member's
    /// history and its file is fetched from R2 lazily, so the sweep must keep
    /// the reference and the object (#1881).
    #[tokio::test]
    async fn gc_keeps_a_swept_messages_attachment_reference() {
        let conn = conn().await;
        channel_fixture(&conn).await;
        add_device(&conn, "alice", "a1", false).await;
        // Alice's one device has collected past the message, so GC will sweep it.
        seed_watermark(&conn, "c1", "alice", "a1", 10).await;
        add_envelope(&conn, "m1", "c1", 7).await;
        add_attachment(&conn, "h", "m1").await;

        let report = sweep_envelope_gc(&conn, TEST_STALE).await.unwrap();
        assert_eq!(report.visited, 1, "the sweep visits the one conversation with envelopes");
        assert_eq!(envelope_count(&conn, "c1").await, 0, "the message was swept");
        assert!(
            object_is_referenced(&conn, "h").await.unwrap(),
            "a delivered message still shows its file; GC must not release it"
        );
        assert_eq!(raw_ref_count(&conn, "h").await, 1);
        let mut rows = conn
            .query("SELECT reclaim_state FROM attachment_object WHERE content_hash = 'h'", ())
            .await
            .unwrap();
        let state: Option<String> = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(state, None, "GC marked a file still in history");
    }

    /// References count without an envelope, so a forged one would pin a file:
    /// registration refuses a declaration naming a message the caller did not
    /// write, including one that never existed (#1165).
    #[tokio::test]
    async fn a_declaration_for_a_message_that_does_not_exist_is_refused() {
        let conn = conn().await;
        let body = AttachmentRegisterBody::ForMessage {
            content_hash: "h".into(),
            r2_key: "media/h.enc".into(),
            message_id: "ghost".into(),
            delete_token: None,
        };
        let out = apply_register_attachment(&conn, Some("mallory"), &body).await.unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden));
        assert_eq!(raw_ref_count(&conn, "h").await, 0);
    }
}

#[cfg(test)]
mod roster_parity_tests {
    //! **I5 — the three rosters must agree (#722).**
    //!
    //! Envelope GC's SQL rosters and [`crate::commit::current_member_devices`] are one rule in three places.
    //!
    //!   * SQL roster **narrower** than the Rust one → envelope GC deletes mail a
    //!     device the commit log still serves has not collected (loss, F3-shaped).
    //!   * SQL roster **wider** → a device that cannot rejoin the tree holds the
    //!     watermark floor down forever and envelopes never clear (stuck
    //!     retention).
    //!
    //! The SELECTs below reuse the DELETE's own roster macros; expected rosters are spelled out literally.

    use super::*;
    use crate::commit::current_member_devices;

    /// The row set `COUNT(ud.device_id)` is counted over in the channel DELETE —
    /// same text, projected instead of aggregated.
    const CHANNEL_ROSTER_SELECT: &str = concat!(
        "SELECT ud.device_id
       ",
        channel_member_device_rows!()
    );

    /// The DM equivalent.
    const DM_ROSTER_SELECT: &str = concat!(
        "SELECT ud.device_id
       ",
        dm_member_device_rows!()
    );


    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        // Production Turso has FKs off; libsql's local backend turns them on.
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn
    }

    async fn exec(conn: &Connection, sql: &str) {
        conn.execute(sql, ()).await.unwrap();
    }

    async fn device(conn: &Connection, user: &str, device: &str, revoked: bool) {
        conn.execute(
            "INSERT INTO user_device (device_id, user_id, mls_signature_pub, revoked_at) \
             VALUES (?1, ?2, x'01', CASE WHEN ?3 THEN datetime('now') ELSE NULL END)",
            libsql::params![device.to_string(), user.to_string(), revoked as i64],
        )
        .await
        .unwrap();
    }

    async fn watermark(conn: &Connection, conv: &str, user: &str, device: &str, seq: i64) {
        conn.execute(
            "INSERT INTO conversation_watermark \
                 (conversation_id, user_id, device_id, last_fetched_at, last_seq) \
             VALUES (?1, ?2, ?3, datetime('now'), ?4)",
            libsql::params![conv.to_string(), user.to_string(), device.to_string(), seq],
        )
        .await
        .unwrap();
    }

    async fn envelope(conn: &Connection, id: &str, conv: &str, seq: i64) {
        // Take `seq` from the counter first, as a DS writing an explicit seq must
        // (migration 000058 refuses any other value).
        conn.execute(
            "INSERT INTO conversation_seq (conversation_id, next_seq) VALUES (?1, ?2) \
             ON CONFLICT(conversation_id) DO UPDATE SET next_seq = MAX(next_seq, excluded.next_seq)",
            libsql::params![conv.to_string(), seq],
        )
        .await
        .unwrap();
        conn.execute(
            "INSERT INTO message_envelope \
                 (id, conversation_id, sent_at, sender_id, ciphertext, seq) \
             VALUES (?1, ?2, datetime('now'), 'sender', 'ct', ?3)",
            libsql::params![id.to_string(), conv.to_string(), seq],
        )
        .await
        .unwrap();
    }

    async fn envelope_count(conn: &Connection, conv: &str) -> i64 {
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM message_envelope WHERE conversation_id = ?1",
                libsql::params![conv.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap()
    }

    /// The roster the cleanup SQL measures against, as a sorted device list.
    /// Duplicates are deliberately NOT collapsed: a repeated row would inflate
    /// `COUNT(ud.device_id)` and break the "every device reported" gate, so it
    /// must show up as a mismatch rather than be normalised away.
    async fn sql_roster(conn: &Connection, select: &str, conv: &str) -> Vec<String> {
        let mut rows = conn
            .query(select, libsql::params![conv.to_string()])
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            out.push(r.get::<String>(0).unwrap());
        }
        out.sort();
        out
    }

    async fn rust_roster(conn: &Connection, conv: &str) -> Vec<String> {
        let mut out = current_member_devices(conn, conv).await.unwrap();
        out.sort();
        out
    }

    /// Every drift-prone shape in one fixture, seeded identically for a channel
    /// (`c-main`, owned by group `g-main`) and a DM (`dm-main`):
    ///
    ///   * `alice` — a plain member with a single active device.
    ///   * `bob` — several devices, one of them revoked, one active device
    ///     that has never reported a watermark, and one registered device that
    ///     never published its cert (#2212), which no roster counts.
    ///   * `carol` — a member whose devices are ALL revoked.
    ///   * `dave` — a member whose one active device has no watermark row.
    ///   * `mallory` — not a member of anything, with an active device (and a
    ///     stray watermark row for both conversations, so a roster that reached
    ///     through `conversation_watermark` instead of through membership would
    ///     be caught).
    ///   * `eve` — a member of a DIFFERENT group/DM, to pin conversation scoping.
    async fn fixture(conn: &Connection) {
        // Registry claims first — 000017's guard triggers refuse unclaimed rows.
        exec(conn, "INSERT INTO conversation (id, kind) VALUES ('c-main', 'channel')").await;
        exec(conn, "INSERT INTO conversation (id, kind) VALUES ('c-other', 'channel')").await;
        exec(conn, "INSERT INTO channels (id, group_id, name) VALUES ('c-main', 'g-main', 'chan')").await;
        exec(conn, "INSERT INTO channels (id, group_id, name) VALUES ('c-other', 'g-other', 'chan')").await;
        for user in ["alice", "bob", "carol", "dave"] {
            conn.execute(
                "INSERT INTO group_member (group_id, user_id) VALUES ('g-main', ?1)",
                libsql::params![user.to_string()],
            )
            .await
            .unwrap();
            conn.execute(
                "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('dm-main', ?1, 'creator')",
                libsql::params![user.to_string()],
            )
            .await
            .unwrap();
        }
        exec(conn, "INSERT INTO group_member (group_id, user_id) VALUES ('g-other', 'eve')").await;
        exec(
            conn,
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('dm-other', 'eve', 'creator')",
        )
        .await;

        device(conn, "alice", "alice-1", false).await;
        device(conn, "bob", "bob-live", false).await;
        device(conn, "bob", "bob-revoked", true).await;
        device(conn, "bob", "bob-silent", false).await;
        // Registered, never published its cert (#2212): no key, no watermark row.
        exec(conn, "INSERT INTO user_device (device_id, user_id) VALUES ('bob-unpublished', 'bob')").await;
        device(conn, "carol", "carol-old-1", true).await;
        device(conn, "carol", "carol-old-2", true).await;
        device(conn, "dave", "dave-1", false).await;
        device(conn, "eve", "eve-1", false).await;
        device(conn, "mallory", "mallory-1", false).await;
    }

    /// The devices the fixture's rosters must resolve to, for BOTH conversation
    /// shapes, spelled out so a symmetric change still fails.
    const EXPECTED: [&str; 4] = ["alice-1", "bob-live", "bob-silent", "dave-1"];

    fn expected() -> Vec<String> {
        let mut v: Vec<String> = EXPECTED.iter().map(|s| s.to_string()).collect();
        v.sort();
        v
    }

    /// Seed the watermark spread the roster must be insensitive to: some roster
    /// devices reported, some never did, revoked devices carry ancient cursors,
    /// and a non-member has a row for the conversation.
    async fn seed_mixed_watermarks(conn: &Connection, conv: &str) {
        watermark(conn, conv, "alice", "alice-1", 4).await;
        watermark(conn, conv, "bob", "bob-live", 3).await;
        // `bob-silent` and `dave-1` deliberately have NO row.
        watermark(conn, conv, "bob", "bob-revoked", 1).await;
        watermark(conn, conv, "carol", "carol-old-1", 1).await;
        watermark(conn, conv, "carol", "carol-old-2", 1).await;
        watermark(conn, conv, "mallory", "mallory-1", 1).await;
    }

    #[tokio::test]
    async fn channel_sql_and_rust_rosters_agree() {
        let conn = conn().await;
        fixture(&conn).await;
        seed_mixed_watermarks(&conn, "c-main").await;

        let sql = sql_roster(&conn, CHANNEL_ROSTER_SELECT, "c-main").await;
        let rust = rust_roster(&conn, "c-main").await;

        assert_eq!(
            sql, rust,
            "CLEANUP_CHANNEL_ENVELOPES and commit::current_member_devices must \
             resolve the SAME member-device roster for a channel (I5, #722). \
             SQL: {sql:?} / Rust: {rust:?}"
        );
        assert_eq!(
            sql,
            expected(),
            "the agreed roster is not the intended one: active devices of current \
             members only — revoked devices excluded, a member with no live device \
             contributing nothing, and non-members absent"
        );
    }

    #[tokio::test]
    async fn dm_sql_and_rust_rosters_agree() {
        let conn = conn().await;
        fixture(&conn).await;
        seed_mixed_watermarks(&conn, "dm-main").await;

        let sql = sql_roster(&conn, DM_ROSTER_SELECT, "dm-main").await;
        let rust = rust_roster(&conn, "dm-main").await;

        assert_eq!(
            sql, rust,
            "CLEANUP_DM_ENVELOPES and commit::current_member_devices must resolve \
             the SAME member-device roster for a DM (I5, #722). \
             SQL: {sql:?} / Rust: {rust:?}"
        );
        assert_eq!(sql, expected(), "the agreed DM roster is not the intended one");
    }

    /// Scoping: the roster of a sibling conversation is its own, on both paths.
    #[tokio::test]
    async fn a_sibling_conversation_resolves_its_own_roster_on_both_paths() {
        let conn = conn().await;
        fixture(&conn).await;

        for (select, conv) in [
            (CHANNEL_ROSTER_SELECT, "c-other"),
            (DM_ROSTER_SELECT, "dm-other"),
        ] {
            let sql = sql_roster(&conn, select, conv).await;
            let rust = rust_roster(&conn, conv).await;
            assert_eq!(sql, rust, "{conv}: rosters diverge");
            assert_eq!(
                sql,
                vec!["eve-1".to_string()],
                "{conv} must see only its own member's device"
            );
        }
    }

    /// A member whose devices are ALL revoked, alone in the conversation: both
    /// paths must return the EMPTY roster.
    #[tokio::test]
    async fn an_all_revoked_member_yields_the_empty_roster_on_both_paths() {
        let conn = conn().await;
        exec(&conn, "INSERT INTO conversation (id, kind) VALUES ('c-dead', 'channel')").await;
        exec(&conn, "INSERT INTO channels (id, group_id, name) VALUES ('c-dead', 'g-dead', 'chan')").await;
        exec(&conn, "INSERT INTO group_member (group_id, user_id) VALUES ('g-dead', 'carol')").await;
        exec(
            &conn,
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('dm-dead', 'carol', 'creator')",
        )
        .await;
        device(&conn, "carol", "carol-old-1", true).await;
        device(&conn, "carol", "carol-old-2", true).await;
        watermark(&conn, "c-dead", "carol", "carol-old-1", 1).await;

        for (select, conv) in [
            (CHANNEL_ROSTER_SELECT, "c-dead"),
            (DM_ROSTER_SELECT, "dm-dead"),
        ] {
            let sql = sql_roster(&conn, select, conv).await;
            let rust = rust_roster(&conn, conv).await;
            assert_eq!(sql, rust, "{conv}: rosters diverge on an all-revoked member");
            assert!(
                sql.is_empty(),
                "{conv}: an all-revoked member contributes no devices, got {sql:?}"
            );
        }
    }

    /// An id that names no conversation: both paths must return nothing rather
    /// than, say, every device in the table.
    #[tokio::test]
    async fn an_unknown_conversation_yields_the_empty_roster_on_both_paths() {
        let conn = conn().await;
        fixture(&conn).await;

        for select in [CHANNEL_ROSTER_SELECT, DM_ROSTER_SELECT] {
            let sql = sql_roster(&conn, select, "ghost").await;
            assert!(sql.is_empty(), "unknown conversation resolved {sql:?}");
        }
        assert!(rust_roster(&conn, "ghost").await.is_empty());
    }

    /// Factoring the roster out of the DELETE must not have changed the SQL the
    /// DS executes; pinned against the pre-extraction literal statements.
    #[test]
    fn the_extraction_did_not_change_the_cleanup_sql() {
        assert_eq!(
            CLEANUP_CHANNEL_ENVELOPES,
            "\
DELETE FROM message_envelope
 WHERE conversation_id = ?1
   AND seq <= (
       SELECT CASE
                WHEN COUNT(ud.device_id) = COUNT(cw.last_seq)
                THEN MIN(cw.last_seq)
                ELSE NULL
              END
       FROM group_member gm
       JOIN channels c ON c.id = ?1 AND c.group_id = gm.group_id
                      AND (c.visibility = 'public'
                           OR EXISTS (SELECT 1 FROM secret_channel_member scm
                                      WHERE scm.channel_id = c.id AND scm.user_id = gm.user_id))
       JOIN user_device ud ON ud.user_id = gm.user_id AND ud.revoked_at IS NULL
                         AND ud.mls_signature_pub IS NOT NULL
       LEFT JOIN conversation_watermark cw
              ON cw.conversation_id = ?1
             AND cw.user_id = ud.user_id
             AND cw.device_id = ud.device_id
       WHERE cw.reported_at IS NULL OR cw.reported_at >= datetime('now', ?2)
     )"
        );
        assert_eq!(
            CLEANUP_DM_ENVELOPES,
            "\
DELETE FROM message_envelope
 WHERE conversation_id = ?1
   AND seq <= (
       SELECT CASE
                WHEN COUNT(ud.device_id) = COUNT(cw.last_seq)
                THEN MIN(cw.last_seq)
                ELSE NULL
              END
       FROM dm_channel_member dcm
       JOIN user_device ud ON ud.user_id = dcm.user_id AND ud.revoked_at IS NULL
                         AND ud.mls_signature_pub IS NOT NULL
       LEFT JOIN conversation_watermark cw
              ON cw.conversation_id = ?1
             AND cw.user_id = ud.user_id
             AND cw.device_id = ud.device_id
       WHERE dcm.dm_channel_id = ?1
         AND (cw.reported_at IS NULL OR cw.reported_at >= datetime('now', ?2))
     )"
        );
    }

    /// The parity above compares a FRAGMENT of the DELETE against the Rust
    /// roster; this ties that fragment to the DELETE's observable behaviour, so a
    /// roster condition smuggled in ELSEWHERE in the statement cannot hide.
    #[tokio::test]
    async fn the_roster_is_what_the_delete_actually_gates_on() {
        for (conv, sql, select) in [
            ("c-main", CLEANUP_CHANNEL_ENVELOPES, CHANNEL_ROSTER_SELECT),
            ("dm-main", CLEANUP_DM_ENVELOPES, DM_ROSTER_SELECT),
        ] {
            // Leg 1 — every roster device collected past the envelope.
            let caught_up = conn().await;
            fixture(&caught_up).await;
            let roster = sql_roster(&caught_up, select, conv).await;
            assert_eq!(roster, expected(), "{conv}: unexpected roster");
            for d in &roster {
                let user = d.split('-').next().unwrap().to_string();
                watermark(&caught_up, conv, &user, d, 4).await;
            }
            // Excluded devices are far behind — they must not be consulted.
            watermark(&caught_up, conv, "bob", "bob-revoked", 1).await;
            watermark(&caught_up, conv, "carol", "carol-old-1", 1).await;
            watermark(&caught_up, conv, "carol", "carol-old-2", 1).await;
            watermark(&caught_up, conv, "mallory", "mallory-1", 1).await;
            envelope(&caught_up, "e1", conv, 2).await;
            // `reported_at` NULL (live), so this isolates the roster.
            caught_up
                .execute(sql, libsql::params![conv.to_string(), "-6 months".to_string()])
                .await
                .unwrap();
            assert_eq!(
                envelope_count(&caught_up, conv).await,
                0,
                "{conv}: with every device the roster lists caught up, the envelope \
                 must go — a device the roster EXCLUDES must not hold it"
            );

            // Leg 2 — one roster device, and only it, falls behind.
            let held = conn().await;
            fixture(&held).await;
            for d in &roster {
                let user = d.split('-').next().unwrap().to_string();
                // Only `bob-silent` is below the envelope's seq (2).
                let cursor = if d.as_str() == "bob-silent" { 1 } else { 4 };
                watermark(&held, conv, &user, d, cursor).await;
            }
            watermark(&held, conv, "bob", "bob-revoked", 4).await;
            watermark(&held, conv, "carol", "carol-old-1", 4).await;
            watermark(&held, conv, "carol", "carol-old-2", 4).await;
            watermark(&held, conv, "mallory", "mallory-1", 4).await;
            envelope(&held, "e1", conv, 2).await;
            held.execute(sql, libsql::params![conv.to_string(), "-6 months".to_string()])
                .await
                .unwrap();
            assert_eq!(
                envelope_count(&held, conv).await,
                1,
                "{conv}: a single device the roster LISTS still holds the envelope, \
                 however caught-up the excluded devices are"
            );
        }
    }
}

#[cfg(test)]
mod admin_delete_visibility_tests {
    //! #693 / #661: the admin-delete tombstone always reaches a caught-up recipient, at the envelope layer.
    //!
    //! Two connections of ONE shared `Database` model the flows harness's single `Db`.
    //!
    //! So #661's residual flake lives downstream, in the client's application of the tombstone.

    use super::*;
    use tempfile::TempDir;


    /// The exact shape a CLIENT writes for `sent_at`
    /// (`chrono::Utc::now().to_rfc3339()`, i.e. `SecondsFormat::AutoSi`), at a
    /// fixed instant plus `nanos` (0/3/6/9 fraction digits).
    fn client_stamp(secs: i64, nanos: u32) -> String {
        chrono::DateTime::from_timestamp(secs, nanos)
            .expect("valid instant")
            .to_rfc3339()
    }

    /// One shared libsql `Database` on a WAL file — the faithful model of the
    /// single `Db` the flows harness hands to its in-process DS.
    async fn shared_db() -> (TempDir, libsql::Database) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("main.db");
        let db = libsql::Builder::new_local(&path).build().await.expect("build");
        {
            let conn = db.connect().expect("connect");
            conn.query("PRAGMA journal_mode=WAL", ()).await.expect("wal");
            // Production Turso has FKs off; libsql's local backend turns them on.
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        }
        (dir, db)
    }

    /// The EXACT per-conversation fetch `ingest_group_envelopes_interleaved` runs
    /// (`pollis_core::commands::messages::ingest`): strictly past the recipient's
    /// own `(conversation, user, device)` watermark, ordered `sent_at ASC, id
    /// ASC`. Returns `(id, type, target_message_id)` for each fetched envelope.
    async fn ingest_fetch(
        conn: &Connection,
        conversation_id: &str,
        user_id: &str,
        device_id: &str,
    ) -> Vec<(String, String, Option<String>)> {
        // The PRODUCTION fetch, never a copy of its predicate (a copy drifted at #1087).
        crate::directory::envelopes_for_device(conn, conversation_id, user_id, device_id)
            .await
            .expect("ingest fetch")
            .into_iter()
            .map(|e| (e.id, e.kind, e.target_message_id))
            .collect()
    }

    /// A catch-up spans every channel of a group, and each envelope carries
    /// where it arrived in the WHOLE group, not just its own channel: a sender's
    /// MLS generations run across channels, so the client decrypts in this order
    /// (`ingest::into_sealing_order`). Sent a, b, b, a — the fetch lists them
    /// channel by channel, the arrival order still says a, b, b, a.
    #[tokio::test]
    async fn a_catch_up_carries_the_group_wide_arrival_order() {
        let (_dir, db) = shared_db().await;
        let conn = db.connect().expect("conn");
        let order = [("e1", "chan-a"), ("e2", "chan-b"), ("e3", "chan-b"), ("e4", "chan-a")];
        for (id, conv) in order {
            apply_send_message(
                &conn,
                None,
                &SendMessageBody {
                    id: id.to_string(),
                    conversation_id: conv.to_string(),
                    sender_id: Some("sealed".to_string()),
                    ciphertext: "mls:00".to_string(),
                    reply_to_id: None,
                    sent_at: "2026-09-01T00:00:00+00:00".to_string(),
                    sealed: 1,
                    generation: None,
                    epoch: None,
                    push_to: None,
                    push_mentions: None,
                    delete_token_hash: Some(FIXTURE_CAPABILITY_HASH.to_string()),
                },
            )
            .await
            .expect("send");
        }
        let mut got = crate::directory::envelopes_for_conversations(
            &conn,
            &["chan-a".to_string(), "chan-b".to_string()],
            "carol",
            "carol-dev",
        )
        .await
        .expect("fetch");
        assert!(got.iter().all(|e| e.arrival.is_some()), "every envelope has a position");
        got.sort_by_key(|e| e.arrival);
        let ids: Vec<&str> = got.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["e1", "e2", "e3", "e4"]);
    }

    /// Drive the full #661 envelope-layer dance for a given client `sent_at`
    /// shape and assert carol's SECOND fetch, on another connection, sees the admin tombstone.
    async fn assert_tombstone_reaches_carol(msg_sent_at: &str) {
        let (_dir, db) = shared_db().await;
        // Two distinct connections on the SHARED handle: `w` stands in for the
        // DS's write connection, `carol` for carol's read connection.
        let w = db.connect().expect("write conn");
        let carol = db.connect().expect("carol read conn");

        let conv = "chan-general";
        let msg_id = "msg-bobs-post";

        // bob sends (sealed sentinel sender, no-auth path).
        apply_send_message(
            &w,
            None,
            &SendMessageBody {
                id: msg_id.to_string(),
                conversation_id: conv.to_string(),
                sender_id: Some("sealed".to_string()),
                ciphertext: "mls:00".to_string(),
                reply_to_id: None,
                sent_at: msg_sent_at.to_string(),
                sealed: 1,
                // Unasserted lineage; the epoch gate has its own tests.
                generation: None,
                epoch: None,
                // No push from a unit test — these assert envelope columns.
                push_to: None,
                push_mentions: None,
                delete_token_hash: Some(FIXTURE_CAPABILITY_HASH.to_string()),
            },
        )
        .await
        .expect("send");

        // carol's FIRST fetch sees bob's message; she reports her watermark as ingest does.
        let first = ingest_fetch(&carol, conv, "carol", "carol-dev").await;
        assert_eq!(
            first.len(),
            1,
            "carol's first fetch must see bob's message (sent_at {msg_sent_at})"
        );
        apply_advance_watermark(
            &w,
            None,
            &WatermarkBody {
                conversation_id: conv.to_string(),
                user_id: Some("carol".to_string()),
                device_id: "carol-dev".to_string(),
                last_fetched_at: msg_sent_at.to_string(),
                last_seq: None,
            },
        )
        .await
        .expect("carol watermark");
        // alice reports hers too (she also fetched in the scenario).
        apply_advance_watermark(
            &w,
            None,
            &WatermarkBody {
                conversation_id: conv.to_string(),
                user_id: Some("alice".to_string()),
                device_id: "alice-dev".to_string(),
                last_fetched_at: msg_sent_at.to_string(),
                last_seq: None,
            },
        )
        .await
        .expect("alice watermark");

        // alice admin-deletes (`msg_sender_id != actor` selects the admin branch; no-auth skips the role check).
        let outcome = apply_delete_message(
            &w,
            None,
            &DeleteMessageBody {
                message_id: msg_id.to_string(),
                conversation_id: conv.to_string(),
                msg_sender_id: Some("bob".to_string()),
                actor_id: Some("alice".to_string()),
                delete_token: None,
            },
        )
        .await
        .expect("admin delete");
        assert!(matches!(outcome, WriteOutcome::Ok), "admin delete must succeed");

        // carol's SECOND fetch MUST see the tombstone (the #661 flake).
        let second = ingest_fetch(&carol, conv, "carol", "carol-dev").await;
        let tombstones: Vec<_> = second
            .iter()
            .filter(|(_, ty, target)| ty == "delete" && target.as_deref() == Some(msg_id))
            .collect();
        assert_eq!(
            tombstones.len(),
            1,
            "carol's second fetch must return exactly one admin tombstone for the \
             deleted message (client sent_at {msg_sent_at}); fetched: {second:?}. \
             A miss here would be candidate 1 (read-after-write / sent_at ordering) \
             — it never happens, so #661 lives in the client's APPLICATION of the \
             tombstone, not its delivery."
        );
        // …and the original message envelope is gone from the server.
        assert!(
            !second.iter().any(|(id, ty, _)| id == msg_id && ty == "message"),
            "the admin-deleted original envelope must be removed"
        );
    }

    /// A whole second in the DS's near future, inside [`CURSOR_STAMP_SKEW_SECS`].
    fn base_second_ahead() -> i64 {
        chrono::Utc::now().timestamp() + CURSOR_STAMP_SKEW_SECS / 2
    }

    /// The headline: across every `sent_at` fraction width a client clock can
    /// emit — including the whole-second (`'+' < '.'`) shape and a stamp in the
    /// DS's FUTURE (client clock ahead) — carol always fetches the tombstone.
    #[tokio::test]
    async fn admin_tombstone_always_reaches_a_caught_up_recipient() {
        // A base second ahead of the DS clock, then the fraction widths AutoSi
        // produces (0/3/6/9 digits) plus the max-nanos edge.
        let base = base_second_ahead();
        for nanos in [0u32, 1_000_000, 1_001_000, 1_001_001, 999_999_999] {
            assert_tombstone_reaches_carol(&client_stamp(base, nanos)).await;
        }
        // Client clock AHEAD of the DS, as far as the stamp bound admits.
        let ahead = (chrono::Utc::now() + chrono::Duration::seconds(CURSOR_STAMP_SKEW_SECS - 30))
            .to_rfc3339();
        assert_tombstone_reaches_carol(&ahead).await;
    }

    /// The other direction of the same ordering question, and the one the
    /// tombstone tests above do not reach: after a DS tombstone lands, does a
    /// message the CLIENT stamps next still get fetched?
    ///
    /// **Since #1087 a tombstone takes `MAX(seq)+1`**, so it is delivered even when its `sent_at` sorts below.
    #[tokio::test]
    async fn a_zero_nanosecond_client_message_still_outsorts_the_preceding_tombstone() {
        let (_dir, db) = shared_db().await;
        let w = db.connect().expect("write conn");
        let carol = db.connect().expect("carol read conn");

        let base = base_second_ahead();
        let conv = "chan-general";

        // An existing message at `…:00.999999999`, the highest fraction there is.
        apply_send_message(
            &w,
            None,
            &SendMessageBody {
                id: "msg-bobs-post".to_string(),
                conversation_id: conv.to_string(),
                sender_id: Some("sealed".to_string()),
                ciphertext: "mls:00".to_string(),
                reply_to_id: None,
                sent_at: client_stamp(base, 999_999_999),
                sealed: 1,
                // Unasserted lineage; the epoch gate has its own tests.
                generation: None,
                epoch: None,
                // No push from a unit test — these assert envelope columns.
                push_to: None,
                push_mentions: None,
                delete_token_hash: Some(FIXTURE_CAPABILITY_HASH.to_string()),
            },
        )
        .await
        .expect("send");

        // Carol catches up and reports her watermark, then alice admin-deletes.
        assert_eq!(ingest_fetch(&carol, conv, "carol", "carol-dev").await.len(), 1);
        apply_advance_watermark(
            &w,
            None,
            &WatermarkBody {
                conversation_id: conv.to_string(),
                user_id: Some("carol".to_string()),
                device_id: "carol-dev".to_string(),
                last_fetched_at: client_stamp(base, 999_999_999),
                last_seq: None,
            },
        )
        .await
        .expect("carol watermark");
        apply_delete_message(
            &w,
            None,
            &DeleteMessageBody {
                message_id: "msg-bobs-post".to_string(),
                conversation_id: conv.to_string(),
                msg_sender_id: Some("bob".to_string()),
                actor_id: Some("alice".to_string()),
                delete_token: None,
            },
        )
        .await
        .expect("admin delete");

        // Carol fetches the tombstone and advances onto it — the cursor is now a
        // DS-shaped, nanosecond-precision stamp.
        let fetched = ingest_fetch(&carol, conv, "carol", "carol-dev").await;
        let tombstone = fetched
            .iter()
            .find(|(_, ty, _)| ty == "delete")
            .expect("carol must fetch the tombstone");
        let cursor: String = {
            let mut rows = w
                .query(
                    "SELECT sent_at FROM message_envelope WHERE id = ?1",
                    libsql::params![tombstone.0.clone()],
                )
                .await
                .expect("tombstone sent_at");
            rows.next().await.expect("row").expect("row").get(0).expect("sent_at")
        };
        // #1087: the tombstone's SEQUENCE, not its `sent_at`, puts it above every cursor.
        let (tomb_seq, msg_seq): (i64, Option<i64>) = {
            let mut rows = w
                .query(
                    "SELECT \
                       (SELECT seq FROM message_envelope WHERE id = ?1), \
                       (SELECT seq FROM message_envelope WHERE id = 'msg-bobs-post')",
                    libsql::params![tombstone.0.clone()],
                )
                .await
                .expect("sequences");
            let row = rows.next().await.expect("row").expect("row");
            (row.get(0).expect("tombstone seq"), row.get(1).expect("message seq"))
        };
        assert!(
            msg_seq.is_none(),
            "the admin delete removes the message it redacts"
        );
        assert!(
            tomb_seq > 0,
            "the tombstone must carry a delivery sequence, got {tomb_seq}"
        );
        // Carol fetched it even though its `sent_at` ({cursor}) sorts BELOW her `last_fetched_at`.
        let _ = &cursor;
        apply_advance_watermark(
            &w,
            None,
            &WatermarkBody {
                conversation_id: conv.to_string(),
                user_id: Some("carol".to_string()),
                device_id: "carol-dev".to_string(),
                last_fetched_at: cursor.clone(),
                last_seq: None,
            },
        )
        .await
        .expect("carol watermark 2");

        // A fraction-less stamp far in the past, below the tombstone's `now`: admissible and, since #1087, harmless.
        let boundary = "2020-01-01T00:00:00+00:00".to_string();
        assert!(
            !boundary.contains('.'),
            "the premise of this test is a fraction-less stamp; got {boundary}"
        );
        apply_send_message(
            &w,
            None,
            &SendMessageBody {
                id: "msg-after-tombstone".to_string(),
                conversation_id: conv.to_string(),
                sender_id: Some("sealed".to_string()),
                ciphertext: "mls:01".to_string(),
                reply_to_id: None,
                sent_at: boundary.clone(),
                sealed: 1,
                // Unasserted lineage; the epoch gate has its own tests.
                generation: None,
                epoch: None,
                // No push from a unit test — these assert envelope columns.
                push_to: None,
                push_mentions: None,
                delete_token_hash: Some(FIXTURE_CAPABILITY_HASH.to_string()),
            },
        )
        .await
        .expect("send after tombstone");
        // Delivered even though it sorts BELOW: the cursor is a sequence, the stamp decoration (#1087).
        assert!(
            boundary < cursor,
            "premise: this message's stamp ({boundary}) must sort BELOW the \
             tombstone's ({cursor}) — that is the burial case"
        );

        let after = ingest_fetch(&carol, conv, "carol", "carol-dev").await;
        assert!(
            after.iter().any(|(id, _, _)| id == "msg-after-tombstone"),
            "a message sent after an admin delete must reach a caught-up recipient \
             EVEN THOUGH its sent_at ({boundary}) sorts below the tombstone's \
             ({cursor}); fetched: {after:?}"
        );
    }

    /// The candidate-1 primitive in isolation: a row written on one connection of
    /// a shared `Database` is IMMEDIATELY visible on another connection of it (a second `Database` need not be).
    #[tokio::test]
    async fn read_your_writes_holds_across_connections_of_one_shared_database() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("main.db");

        let db = libsql::Builder::new_local(&path).build().await.expect("build");
        {
            let c = db.connect().expect("connect");
            c.query("PRAGMA journal_mode=WAL", ()).await.expect("wal");
            // Production Turso has FKs off; libsql's local backend turns them on.
        c.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&c).await.expect("schema");
        }

        let writer = db.connect().expect("writer");
        let reader = db.connect().expect("reader");

        writer
            .execute(
                "INSERT INTO message_envelope \
                     (id, conversation_id, sender_id, ciphertext, sent_at, type, target_message_id) \
                 VALUES ('t1', 'c1', 'alice', '', '2026-01-01T00:00:00.000000001+00:00', 'delete', 'm1')",
                (),
            )
            .await
            .expect("write tombstone");

        // Same-handle sibling connection: the write is visible with no lag.
        let seen: i64 = {
            let mut rows = reader
                .query(
                    "SELECT COUNT(*) FROM message_envelope WHERE id = 't1'",
                    (),
                )
                .await
                .expect("read");
            rows.next().await.expect("row").expect("some").get(0).expect("count")
        };
        assert_eq!(
            seen, 1,
            "a sibling connection of the SAME libsql Database must see the just-\
             written row immediately — this is the read-your-writes property the \
             flows harness relies on to make #661 candidate 1 impossible"
        );
    }
}

#[cfg(test)]
mod delete_scope_tests {
    //! `/v1/messages/delete` must only ever touch the conversation it authorised
    //! against.
    //!
    //! The bug: authz read `conversation_id` while the DELETE acted on an unrelated `message_id`.
    //!
    //! Both tests assert the VICTIM row survives. Asserting only that the call
    //! returns Ok would pass against the vulnerable code.

    use super::*;
    use libsql::Connection;


    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let c = db.connect().unwrap();
        // Production Turso has FKs off; libsql's local backend turns them on.
        c.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&c).await.expect("schema");
        c
    }

    async fn seed_envelope(c: &Connection, id: &str, conv: &str, sender: &str) {
        c.execute(
            "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at) \
             VALUES (?1, ?2, ?3, 'x', '2026-01-01T00:00:00.000000000+00:00')",
            libsql::params![id.to_string(), conv.to_string(), sender.to_string()],
        )
        .await
        .unwrap();
    }

    async fn exists(c: &Connection, id: &str) -> bool {
        let mut rows = c
            .query(
                "SELECT 1 FROM message_envelope WHERE id = ?1",
                libsql::params![id.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().is_some()
    }

    /// Self-branch: a member of their own DM cannot delete an envelope that
    /// lives in someone else's conversation.
    #[tokio::test]
    async fn self_delete_cannot_reach_another_conversation() {
        let c = conn().await;
        // The attacker is a legitimate member of exactly one conversation.
        c.execute(
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('mine', 'mallory', 'creator')",
            (),
        )
        .await
        .unwrap();
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('mine', 'dm');
             INSERT INTO dm_channel (id, created_by) VALUES ('mine', 'creator');",
        )
        .await
        .unwrap();
        seed_envelope(&c, "victim-envelope", "someone-elses-conversation", "alice").await;

        let body = DeleteMessageBody {
            message_id: "victim-envelope".to_string(),
            // Authorised against a conversation they really are in …
            conversation_id: "mine".to_string(),
            // … and the self-branch is entered by naming themselves as author.
            msg_sender_id: Some("mallory".to_string()),
            actor_id: None,
            delete_token: None,
        };
        let outcome = apply_delete_message(&c, Some("mallory"), &body).await.unwrap();

        assert!(
            exists(&c, "victim-envelope").await,
            "a member of 'mine' deleted an envelope in another conversation \
             (outcome was {outcome:?}) — authz and the DELETE are keyed on \
             different attacker-supplied fields"
        );
    }

    /// Admin-branch: being an admin somewhere does not grant deletion everywhere.
    #[tokio::test]
    async fn admin_delete_cannot_reach_another_conversation() {
        let c = conn().await;
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('g1', 'group');
             INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'grp', 'owner');
             INSERT INTO conversation (id, kind) VALUES ('my-channel', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('my-channel', 'g1', 'chan');",
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO group_member (group_id, user_id, role) VALUES ('g1', 'mallory', 'admin')",
            (),
        )
        .await
        .unwrap();
        seed_envelope(&c, "victim-envelope", "someone-elses-conversation", "alice").await;

        let body = DeleteMessageBody {
            message_id: "victim-envelope".to_string(),
            conversation_id: "my-channel".to_string(),
            // A different author than the actor takes the admin branch.
            msg_sender_id: Some("alice".to_string()),
            actor_id: None,
            delete_token: None,
        };
        let outcome = apply_delete_message(&c, Some("mallory"), &body).await.unwrap();

        assert!(
            exists(&c, "victim-envelope").await,
            "an admin of 'g1' deleted an envelope in another conversation \
             (outcome was {outcome:?})"
        );
    }

    /// The legitimate path still works — otherwise the fix above could be
    /// "delete nothing, ever" and both tests would still pass.
    #[tokio::test]
    async fn self_delete_still_removes_your_own_envelope() {
        let c = conn().await;
        c.execute(
            "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) VALUES ('mine', 'mallory', 'creator')",
            (),
        )
        .await
        .unwrap();
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('mine', 'dm');
             INSERT INTO dm_channel (id, created_by) VALUES ('mine', 'creator');",
        )
        .await
        .unwrap();
        seed_envelope(&c, "my-envelope", "mine", "mallory").await;

        let body = DeleteMessageBody {
            message_id: "my-envelope".to_string(),
            conversation_id: "mine".to_string(),
            msg_sender_id: Some("mallory".to_string()),
            actor_id: None,
            delete_token: None,
        };
        apply_delete_message(&c, Some("mallory"), &body).await.unwrap();

        assert!(
            !exists(&c, "my-envelope").await,
            "the legitimate self-delete must still remove the envelope"
        );
    }
}

#[cfg(test)]
mod epoch_gate_tests {
    //! The epoch gate (#1041): `/v1/messages/send` and `/v1/messages/edit`
    //! keep an envelope only when the `(generation, epoch)` it asserts is the
    //! commit log's head. The invalid state — an envelope stored at an epoch
    //! the group has already left — is what these prove cannot be created.

    use super::*;

    /// One DB standing in for both handles (the flows harness's shape).
    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn
    }

    /// Append the head commit of `generation` — the log's head epoch becomes
    /// `epoch + 1`, exactly as a real CAS win does.
    async fn append_commit(conn: &Connection, conv: &str, generation: i64, epoch: i64) {
        conn.execute(
            "INSERT INTO mls_commit_log (conversation_id, generation, epoch, sender_id, commit_data) \
             VALUES (?1, ?2, ?3, 'alice', x'00')",
            libsql::params![conv.to_string(), generation, epoch],
        )
        .await
        .expect("append commit");
    }

    async fn stored(conn: &Connection, id: &str) -> bool {
        let mut rows = conn
            .query(
                "SELECT 1 FROM message_envelope WHERE id = ?1",
                libsql::params![id.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().is_some()
    }

    fn send(id: &str, conv: &str, generation: Option<i64>, epoch: Option<i64>) -> SendMessageBody {
        SendMessageBody {
            id: id.to_string(),
            conversation_id: conv.to_string(),
            sender_id: Some("sealed".to_string()),
            ciphertext: "mls:00".to_string(),
            reply_to_id: None,
            sent_at: "2026-09-01T00:00:00+00:00".to_string(),
            sealed: 1,
            generation,
            epoch,
            push_to: None,
            push_mentions: None,
            delete_token_hash: Some(FIXTURE_CAPABILITY_HASH.to_string()),
        }
    }

    fn edit(
        id: &str,
        conv: &str,
        target: &str,
        generation: Option<i64>,
        epoch: Option<i64>,
    ) -> EditMessageBody {
        EditMessageBody {
            envelope_id: id.to_string(),
            conversation_id: conv.to_string(),
            target_message_id: target.to_string(),
            sender_id: Some("alice".to_string()),
            ciphertext: "mls:00".to_string(),
            sent_at: "2026-09-01T00:00:00+00:00".to_string(),
            generation,
            epoch,
            delete_token: None,
        }
    }

    #[tokio::test]
    async fn an_envelope_sealed_at_the_head_epoch_lands() {
        let c = conn().await;
        append_commit(&c, "dm", 0, 0).await;
        append_commit(&c, "dm", 0, 1).await;
        // Head is (0, 2).
        let out = send_envelope(&c, &c, None, &send("m1", "dm", Some(0), Some(2)))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(stored(&c, "m1").await);
    }

    #[tokio::test]
    async fn an_envelope_sealed_at_a_left_epoch_is_refused_and_nothing_remains() {
        let c = conn().await;
        append_commit(&c, "dm", 0, 0).await;
        append_commit(&c, "dm", 0, 1).await;
        // Sealed at epoch 1, but the group is at 2.
        let out = send_envelope(&c, &c, None, &send("m1", "dm", Some(0), Some(1)))
            .await
            .unwrap();
        assert!(
            matches!(
                out,
                WriteOutcome::EpochBehind {
                    head_generation: 0,
                    head_epoch: 2
                }
            ),
            "{out:?}"
        );
        assert!(!stored(&c, "m1").await, "a behind envelope must leave no row");
    }

    #[tokio::test]
    async fn an_envelope_from_a_closed_generation_is_refused() {
        let c = conn().await;
        append_commit(&c, "dm", 0, 0).await;
        append_commit(&c, "dm", 1, 0).await;
        // Head is (1, 1); an envelope at (0, 1) is from the migrated-away lineage.
        let out = send_envelope(&c, &c, None, &send("m1", "dm", Some(0), Some(1)))
            .await
            .unwrap();
        assert!(
            matches!(
                out,
                WriteOutcome::EpochBehind {
                    head_generation: 1,
                    head_epoch: 1
                }
            ),
            "{out:?}"
        );
        assert!(!stored(&c, "m1").await);
    }

    #[tokio::test]
    async fn an_empty_log_is_head_zero() {
        let c = conn().await;
        let ok = send_envelope(&c, &c, None, &send("m0", "dm", Some(0), Some(0)))
            .await
            .unwrap();
        assert!(matches!(ok, WriteOutcome::Ok), "{ok:?}");
        let behind = send_envelope(&c, &c, None, &send("m1", "dm", Some(0), Some(1)))
            .await
            .unwrap();
        assert!(matches!(behind, WriteOutcome::EpochBehind { .. }), "{behind:?}");
        assert!(stored(&c, "m0").await);
        assert!(!stored(&c, "m1").await);
    }

    /// #1335: a sender's outbox re-posting an envelope that already landed is
    /// told it succeeded, and nothing is stored twice — even when the re-post
    /// was sealed at an epoch the group has since left, because the epoch
    /// gate's clean-up would otherwise delete the DELIVERED row.
    #[tokio::test]
    async fn a_replayed_envelope_is_success_and_stores_nothing_new() {
        let c = conn().await;
        append_commit(&c, "dm", 0, 0).await;
        // Head is (0, 1); the first post lands.
        let (first, replayed) =
            send_envelope_once(&c, &c, None, &send("m1", "dm", Some(0), Some(1)))
                .await
                .unwrap();
        assert!(matches!(first, WriteOutcome::Ok) && !replayed, "{first:?}");

        // The group moves on, and the retry is sealed at the old epoch.
        append_commit(&c, "dm", 0, 1).await;
        let mut again = send("m1", "dm", Some(0), Some(1));
        again.ciphertext = "mls:01".to_string();
        let (second, replayed) = send_envelope_once(&c, &c, None, &again).await.unwrap();
        assert!(matches!(second, WriteOutcome::Ok), "{second:?}");
        assert!(replayed, "the handler must know not to push again");

        let mut rows = c
            .query(
                "SELECT COUNT(*), MIN(ciphertext) FROM message_envelope WHERE id = 'm1'",
                (),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 1, "one envelope, not two");
        assert_eq!(
            row.get::<String>(1).unwrap(),
            "mls:00",
            "the delivered envelope is untouched"
        );
    }

    /// An id another conversation's envelope holds is refused with the same
    /// answer a non-member gets, never treated as a replay — and so is the
    /// same id and conversation from someone who cannot produce the author's
    /// capability hash.
    #[tokio::test]
    async fn a_replay_is_bound_to_its_conversation_and_its_author() {
        let c = conn().await;
        let ok = send_envelope(&c, &c, None, &send("m1", "dm", None, None))
            .await
            .unwrap();
        assert!(matches!(ok, WriteOutcome::Ok), "{ok:?}");
        let elsewhere = send_envelope(&c, &c, None, &send("m1", "other-dm", None, None))
            .await
            .unwrap();
        assert!(matches!(elsewhere, WriteOutcome::Forbidden), "{elsewhere:?}");
        let mut impostor = send("m1", "dm", None, None);
        impostor.delete_token_hash = Some("not-the-authors-hash".to_string());
        let (out, replayed) = send_envelope_once(&c, &c, None, &impostor).await.unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden) && replayed, "{out:?}");
    }

    /// A delivered-but-unrecorded post replays as delivered even after its
    /// author left the conversation: they were a member when it landed.
    #[tokio::test]
    async fn a_replay_settles_even_after_the_author_was_removed() {
        let c = conn().await;
        let (first, _) = send_envelope_once(&c, &c, None, &send("m1", "dm", None, None))
            .await
            .unwrap();
        assert!(matches!(first, WriteOutcome::Ok), "{first:?}");
        // Authenticated as someone with no membership row at all.
        let (again, replayed) =
            send_envelope_once(&c, &c, Some("removed-user"), &send("m1", "dm", None, None))
                .await
                .unwrap();
        assert!(matches!(again, WriteOutcome::Ok) && replayed, "{again:?}");
    }

    /// The race the per-id lock closes: a retry must not answer "replay" while
    /// the first post can still be rolled back by its own epoch post-check.
    /// Holding the id's lock simulates that post mid-write; the retry must write its own envelope.
    #[tokio::test]
    async fn a_retry_waits_for_the_first_post_to_settle() {
        let c = conn().await;
        send_envelope(&c, &c, None, &send("m1", "dm", None, None))
            .await
            .unwrap();
        let first_post = EnvelopeIdLock::acquire("m1").await;

        let c2 = c.clone();
        let retry = tokio::spawn(async move {
            send_envelope_once(&c2, &c2, None, &send("m1", "dm", None, None)).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!retry.is_finished(), "the retry must wait for the first post");

        // The first post's post-check finds the head moved and deletes its row.
        c.execute("DELETE FROM message_envelope WHERE id = 'm1'", ())
            .await
            .unwrap();
        drop(first_post);

        let (out, replayed) = retry.await.unwrap().unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(!replayed, "the row it would have replayed is gone");
        assert!(stored(&c, "m1").await, "the retry stored its own envelope");
    }

    #[tokio::test]
    async fn an_envelope_asserting_nothing_is_admitted_ungated() {
        let c = conn().await;
        append_commit(&c, "dm", 0, 0).await;
        let out = send_envelope(&c, &c, None, &send("m1", "dm", None, None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(stored(&c, "m1").await);
    }

    #[tokio::test]
    async fn an_edit_behind_the_head_is_refused_and_the_prior_edit_survives() {
        let c = conn().await;
        append_commit(&c, "dm", 0, 0).await;
        // Head is (0, 1). A first edit lands at head.
        let first = edit_envelope(&c, &c, None, &edit("e1", "dm", "m", Some(0), Some(1)))
            .await
            .unwrap();
        assert!(matches!(first, WriteOutcome::Ok), "{first:?}");
        // The group moves on; a second edit still sealed at epoch 1 is refused
        // BEFORE it replaces the pending one.
        append_commit(&c, "dm", 0, 1).await;
        let second = edit_envelope(&c, &c, None, &edit("e2", "dm", "m", Some(0), Some(1)))
            .await
            .unwrap();
        assert!(
            matches!(second, WriteOutcome::EpochBehind { head_epoch: 2, .. }),
            "{second:?}"
        );
        assert!(
            stored(&c, "e1").await,
            "the pending edit at the old head must survive a refused replacement"
        );
        assert!(!stored(&c, "e2").await);
        // Re-sealed at the new head it replaces e1.
        let third = edit_envelope(&c, &c, None, &edit("e3", "dm", "m", Some(0), Some(2)))
            .await
            .unwrap();
        assert!(matches!(third, WriteOutcome::Ok), "{third:?}");
        assert!(!stored(&c, "e1").await);
        assert!(stored(&c, "e3").await);
    }

    #[tokio::test]
    async fn a_channel_envelope_is_gated_on_its_owning_groups_log() {
        let c = conn().await;
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('g', 'group'), ('ch', 'channel');
             INSERT INTO groups (id, name, owner_id) VALUES ('g', 'g', 'alice');",
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO channels (id, group_id, name) VALUES ('ch', 'g', 'general')",
            (),
        )
        .await
        .unwrap();
        append_commit(&c, "g", 0, 0).await;
        // The channel id itself has no log; the gate must read the group's.
        let behind = send_envelope(&c, &c, None, &send("m1", "ch", Some(0), Some(0)))
            .await
            .unwrap();
        assert!(
            matches!(behind, WriteOutcome::EpochBehind { head_epoch: 1, .. }),
            "{behind:?}"
        );
        let ok = send_envelope(&c, &c, None, &send("m2", "ch", Some(0), Some(1)))
            .await
            .unwrap();
        assert!(matches!(ok, WriteOutcome::Ok), "{ok:?}");
        assert!(!stored(&c, "m1").await);
        assert!(stored(&c, "m2").await);
    }

    /// #2180 folds the replay check, the epoch gate's resolve and the
    /// membership check into one read. The answers, and which check wins when
    /// several would refuse, must be exactly what they were when each was its
    /// own read: replay first, then the head, then the actor and membership,
    /// then the body.
    #[tokio::test]
    async fn the_folded_send_checks_keep_their_order() {
        let c = conn().await;
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('g', 'group');
             INSERT INTO groups (id, name, owner_id) VALUES ('g', 'G', 'alice');
             INSERT INTO group_member (group_id, user_id) VALUES ('g', 'alice');
             INSERT INTO conversation (id, kind) VALUES ('ch', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('ch', 'g', 'general');",
        )
        .await
        .unwrap();
        // The channel's MLS group `g` is at head (0, 1); `dm` (an unknown id,
        // its own group) at head (0, 0).
        append_commit(&c, "g", 0, 0).await;
        let at = |id: &str, epoch: i64| send(id, "ch", Some(0), Some(epoch));
        let run = |authed: Option<&'static str>, body: SendMessageBody| {
            let c = c.clone();
            async move { send_envelope_once(&c, &c, authed, &body).await.unwrap() }
        };

        // A send at the head by a member lands.
        let (out, replayed) = run(Some("alice"), at("m1", 1)).await;
        assert!(matches!(out, WriteOutcome::Ok) && !replayed, "{out:?}");

        // Replay by the same author, at a stale epoch: Ok, nothing written,
        // and the head is never consulted (its post-check would delete m1).
        let (out, replayed) = run(Some("alice"), at("m1", 0)).await;
        assert!(matches!(out, WriteOutcome::Ok) && replayed, "{out:?}");
        assert!(stored(&c, "m1").await);

        // The same id from another author (another capability): Forbidden,
        // as for a non-member, so the id's existence reveals nothing.
        let mut other = at("m1", 1);
        other.delete_token_hash = Some("another-authors-capability".into());
        let (out, replayed) = run(Some("bob"), other).await;
        assert!(matches!(out, WriteOutcome::Forbidden) && replayed, "{out:?}");

        // The same id and capability, aimed at another conversation: Forbidden.
        let mut elsewhere = send("m1", "dm", Some(0), Some(0));
        elsewhere.delete_token_hash = at("m1", 1).delete_token_hash;
        let (out, replayed) = run(Some("alice"), elsewhere).await;
        assert!(matches!(out, WriteOutcome::Forbidden) && replayed, "{out:?}");

        // A non-member at a stale epoch learns the head (EpochBehind), not Forbidden.
        let (out, _) = run(Some("bob"), at("m2", 0)).await;
        assert!(
            matches!(out, WriteOutcome::EpochBehind { head_generation: 0, head_epoch: 1 }),
            "{out:?}"
        );
        // A non-member at the head is Forbidden.
        let (out, _) = run(Some("bob"), at("m2", 1)).await;
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(!stored(&c, "m2").await);

        // Sealed: the membership checked is the SIGNER's, never the stored
        // sentinel's. Bob claiming alice's name as the sentinel is still bob.
        let mut sealed_as_alice = at("m3", 1);
        sealed_as_alice.sender_id = Some("alice".into());
        let (out, _) = run(Some("bob"), sealed_as_alice).await;
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");

        // Unsealed and signed by someone other than the named sender: the
        // actor refusal, which comes after the head (a stale one still wins).
        let mut unsealed = at("m4", 1);
        unsealed.sealed = 0;
        unsealed.sender_id = Some("bob".into());
        let (out, _) = run(Some("alice"), unsealed).await;
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        let mut unsealed_stale = at("m4", 0);
        unsealed_stale.sealed = 0;
        unsealed_stale.sender_id = Some("bob".into());
        let (out, _) = run(Some("alice"), unsealed_stale).await;
        assert!(matches!(out, WriteOutcome::EpochBehind { .. }), "{out:?}");

        // A member's bad body: the stamp, then the capability.
        let mut bad_stamp = at("m5", 1);
        bad_stamp.sent_at = "yesterday".into();
        let (out, _) = run(Some("alice"), bad_stamp).await;
        assert!(matches!(out, WriteOutcome::Invalid(_)), "{out:?}");
        let mut no_capability = at("m6", 1);
        no_capability.delete_token_hash = None;
        let (out, _) = run(Some("alice"), no_capability).await;
        assert!(matches!(out, WriteOutcome::Invalid(_)), "{out:?}");
        // A non-member's bad body is still just Forbidden.
        let mut bob_bad_stamp = at("m7", 1);
        bob_bad_stamp.sent_at = "yesterday".into();
        let (out, _) = run(Some("bob"), bob_bad_stamp).await;
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");

        // The no-auth path checks no membership.
        let (out, _) = run(None, at("m8", 1)).await;
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");

        for id in ["m3", "m4", "m5", "m6", "m7"] {
            assert!(!stored(&c, id).await, "{id} was refused but stored");
        }
    }
}

#[cfg(test)]
mod cursor_stamp_tests {
    //! [`check_cursor_stamp`] — the admission rule for every client-chosen
    //! `sent_at` / `last_fetched_at`. The invalid state it makes unrepresentable
    //! is a stored cursor stamp that either sorts somewhere other than where its
    //! instant belongs, or sits in the far future — the `9999-…` blackout.

    use super::*;

    fn at(secs: i64, nanos: u32) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(secs, nanos).expect("valid instant")
    }

    /// Every shape the two real writers produce is admitted: the client's
    /// `AutoSi` at each fraction width, and the DS's own `Nanos`.
    #[test]
    fn admits_every_canonical_width_at_or_below_now() {
        let now = at(1_800_000_000, 0);
        for nanos in [0u32, 1_000_000, 1_001_000, 1_001_001, 999_999_999] {
            let client = at(1_799_999_000, nanos).to_rfc3339();
            assert_eq!(check_cursor_stamp(&client, now), Ok(()), "{client}");
        }
        let ds = at(1_799_999_000, 5).to_rfc3339_opts(chrono::SecondsFormat::Nanos, false);
        assert_eq!(check_cursor_stamp(&ds, now), Ok(()), "{ds}");
        // A zero-fraction instant rendered with explicit nanoseconds is also
        // canonical (it is what `now_rfc3339` writes on a second boundary).
        let ds_zero = at(1_799_999_000, 0).to_rfc3339_opts(chrono::SecondsFormat::Nanos, false);
        assert_eq!(check_cursor_stamp(&ds_zero, now), Ok(()), "{ds_zero}");
    }

    /// The skew allowance is inclusive at the boundary and refuses one
    /// nanosecond past it.
    #[test]
    fn the_future_bound_is_the_signature_window() {
        let now = at(1_800_000_000, 0);
        let at_bound = at(1_800_000_000 + CURSOR_STAMP_SKEW_SECS, 0).to_rfc3339();
        assert_eq!(check_cursor_stamp(&at_bound, now), Ok(()));
        let past_bound = at(1_800_000_000 + CURSOR_STAMP_SKEW_SECS, 1).to_rfc3339();
        assert_eq!(
            check_cursor_stamp(&past_bound, now),
            Err(StampRejection::InFuture)
        );
    }

    /// The attack value, and its close relatives.
    #[test]
    fn refuses_the_far_future() {
        let now = at(1_800_000_000, 0);
        for poison in [
            "9999-12-31T23:59:59.000000000+00:00",
            "9999-12-31T23:59:59+00:00",
            "2100-01-01T00:00:00+00:00",
        ] {
            assert_eq!(
                check_cursor_stamp(poison, now),
                Err(StampRejection::InFuture),
                "{poison}"
            );
        }
    }

    /// Strings that parse (or nearly parse) as a time but whose lexical position
    /// is not their instant's — each would let a cursor sort away from where it
    /// belongs, incl. a non-zero offset (past instant, future-sorting string).
    #[test]
    fn refuses_every_non_canonical_shape() {
        let now = at(1_800_000_000, 0);
        let past = at(1_799_990_000, 123_000_000);
        let shapes = [
            // `Z` sorts above `.` and `+` within its second.
            past.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            // A non-zero offset: instant in the past, string in the future.
            past.with_timezone(&chrono::FixedOffset::east_opt(12 * 3600).unwrap()).to_rfc3339(),
            // SQLite's own shape (the #908 seed bug): a space sorts below `T`.
            past.format("%Y-%m-%d %H:%M:%S").to_string(),
            // Lowercase separator.
            past.to_rfc3339().replacen('T', "t", 1),
            // A truncated fraction (the #692 shape) and a padded one.
            format!("{}+00:00", past.format("%Y-%m-%dT%H:%M:%S.1")),
            format!("{}+00:00", past.format("%Y-%m-%dT%H:%M:%S.1230")),
            // Not a time at all.
            String::new(),
            "not-a-timestamp".to_string(),
        ];
        for shape in shapes {
            assert_eq!(
                check_cursor_stamp(&shape, now),
                Err(StampRejection::NotCanonical),
                "{shape:?}"
            );
        }
    }

    /// The two writers this rule guards agree with it on live values, so the
    /// honest client is never refused.
    #[test]
    fn live_stamps_from_both_writers_are_admitted() {
        let now = chrono::Utc::now();
        assert_eq!(check_cursor_stamp(&now_rfc3339(), now), Ok(()));
        assert_eq!(check_cursor_stamp(&seeded_watermark_cursor(), now), Ok(()));
        assert_eq!(check_cursor_stamp(&chrono::Utc::now().to_rfc3339(), now), Ok(()));
    }
}

/// Fixtures shared by the two #1086 test modules.
#[cfg(test)]
mod delete_capability_tests_support {
    use super::*;
    use pollis_api::messages::SendMessageBody;

    /// Two members of one conversation, `alice` and `bob`, both in group `g1`.
    pub(super) async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        // Production Turso has FKs off; libsql's local backend turns them on.
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('c1', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('c1', 'g1', 'chan');
             INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'alice');
             INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'bob');",
        )
        .await
        .unwrap();
        conn
    }

    /// Stand-in for the author's HMAC; the DS only ever hashes what it is handed.
    pub(super) const TOKEN: &str = "the-authors-capability";

    pub(super) fn hash_of(token: &str) -> String {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        base64::engine::general_purpose::STANDARD.encode(Sha256::digest(token.as_bytes()))
    }

    /// Write an envelope the way a **pre-#1135 client** did: no capability at
    /// all, NULL `delete_token_hash`.
    ///
    /// A direct insert: since #1135 the send endpoint refuses such a body.
    pub(super) async fn insert_pre_1135_envelope(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO message_envelope \
                 (id, conversation_id, sender_id, ciphertext, sent_at, sealed) \
             VALUES (?1, 'c1', 'sealed', 'mls:00', ?2, 1)",
            libsql::params![id.to_string(), chrono::Utc::now().to_rfc3339()],
        )
        .await
        .unwrap();
    }

    pub(super) fn send(id: &str, delete_token_hash: Option<String>) -> SendMessageBody {
        SendMessageBody {
            id: id.to_string(),
            conversation_id: "c1".to_string(),
            sender_id: Some("sealed".to_string()),
            ciphertext: "mls:00".to_string(),
            reply_to_id: None,
            sent_at: chrono::Utc::now().to_rfc3339(),
            sealed: 1,
            generation: None,
            epoch: None,
            push_to: None,
            push_mentions: None,
            delete_token_hash,
        }
    }
}

/// The per-envelope deletion capability (#1086).
#[cfg(test)]
mod delete_capability_tests {
    use super::delete_capability_tests_support::*;
    use super::*;
    use pollis_api::messages::DeleteMessageBody;

    fn del(id: &str, actor: &str, delete_token: Option<String>) -> DeleteMessageBody {
        DeleteMessageBody {
            message_id: id.to_string(),
            conversation_id: "c1".to_string(),
            // The self-branch hint: the caller claims to be the author.
            msg_sender_id: Some(actor.to_string()),
            actor_id: Some(actor.to_string()),
            delete_token,
        }
    }

    async fn envelope_exists(conn: &Connection, id: &str) -> bool {
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM message_envelope WHERE id = ?1",
                libsql::params![id.to_string()],
            )
            .await
            .unwrap();
        let n: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        n > 0
    }

    /// **The attack.** Bob is a member of the conversation, so the pre-#1086
    /// membership and self-branch checks passed; he cannot compute Alice's capability.
    #[tokio::test]
    async fn a_member_cannot_delete_another_members_envelope() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();

        // No token at all: presenting nothing must not be the easy way past.
        let out = apply_delete_message(&c, Some("bob"), &del("m1", "bob", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(envelope_exists(&c, "m1").await, "the envelope must survive");

        // A guessed token fares no better.
        let out = apply_delete_message(
            &c,
            Some("bob"),
            &del("m1", "bob", Some("not-the-token".to_string())),
        )
        .await
        .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(envelope_exists(&c, "m1").await, "the envelope must survive");
    }

    /// The author still deletes their own message — the capability must not
    /// break the thing it protects.
    #[tokio::test]
    async fn the_author_deletes_with_the_capability() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();

        let out = apply_delete_message(
            &c,
            Some("alice"),
            &del("m1", "alice", Some(TOKEN.to_string())),
        )
        .await
        .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(!envelope_exists(&c, "m1").await, "the envelope must be gone");
    }

    /// A capability opens exactly one envelope. Holding a token for your own
    /// message must not let you remove somebody else's.
    #[tokio::test]
    async fn a_capability_does_not_travel_between_envelopes() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("mine", Some(hash_of("token-mine"))))
            .await
            .unwrap();
        apply_send_message(&c, Some("bob"), &send("theirs", Some(hash_of("token-theirs"))))
            .await
            .unwrap();

        let out = apply_delete_message(
            &c,
            Some("alice"),
            &del("theirs", "alice", Some("token-mine".to_string())),
        )
        .await
        .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(envelope_exists(&c, "theirs").await);
    }

    /// The rollout path: a row written before capabilities existed has a NULL
    /// hash and keeps the membership-only behaviour.
    #[tokio::test]
    async fn an_envelope_from_an_older_client_keeps_the_legacy_path() {
        let c = conn().await;
        insert_pre_1135_envelope(&c, "m1").await;

        let out = apply_delete_message(&c, Some("bob"), &del("m1", "bob", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(!envelope_exists(&c, "m1").await);
    }

    /// **L3 — the capability must outlive its target.** An edit envelope is a
    /// separate row that names the message it edits, and envelope GC collects
    /// each row on its own watermark — so the ORIGINAL goes first (it is older)
    /// and the pending edit is left behind.
    ///
    /// The edit INHERITED the target's hash, so it is read from there now.
    #[tokio::test]
    async fn a_pending_edit_keeps_its_capability_after_the_original_is_collected() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();
        let edit = |id: &str, sender: &str, token: Option<String>| {
            pollis_api::messages::EditMessageBody {
                envelope_id: id.to_string(),
                conversation_id: "c1".to_string(),
                target_message_id: "m1".to_string(),
                sender_id: Some(sender.to_string()),
                ciphertext: "mls:01".to_string(),
                sent_at: chrono::Utc::now().to_rfc3339(),
                generation: None,
                epoch: None,
                delete_token: token,
            }
        };
        let out = apply_edit_message(&c, Some("alice"), &edit("e1", "alice", Some(TOKEN.into())))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");

        // Envelope GC collects the original; the edit that names it survives.
        c.execute("DELETE FROM message_envelope WHERE id = 'm1'", ())
            .await
            .unwrap();
        assert!(envelope_exists(&c, "e1").await);

        // Bob, a member, tries to drop Alice's pending edit — as a delete of the
        // (now absent) original, which is what removes it.
        let out = apply_delete_message(&c, Some("bob"), &del("m1", "bob", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(
            envelope_exists(&c, "e1").await,
            "the pending edit must survive a member who cannot prove the capability"
        );

        // ...and as a replacing EDIT, the other door onto the same row.
        let out = apply_edit_message(&c, Some("bob"), &edit("e2", "bob", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(envelope_exists(&c, "e1").await);

        // The author, holding the capability, still can — through both doors.
        let out = apply_edit_message(&c, Some("alice"), &edit("e3", "alice", Some(TOKEN.into())))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(!envelope_exists(&c, "e1").await, "the edit was replaced");
        assert!(
            envelope_exists(&c, "e3").await,
            "and the replacement landed"
        );

        let out = apply_delete_message(&c, Some("alice"), &del("m1", "alice", Some(TOKEN.into())))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(!envelope_exists(&c, "e3").await);
    }

    /// The replacement edit must carry the capability forward even though the
    /// original it inherited from is already gone — otherwise the chain drops
    /// back to the legacy no-capability path one edit later.
    #[tokio::test]
    async fn a_replacement_edit_inherits_the_capability_from_the_edit_it_replaces() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();
        let edit = |id: &str, token: Option<String>| pollis_api::messages::EditMessageBody {
            envelope_id: id.to_string(),
            conversation_id: "c1".to_string(),
            target_message_id: "m1".to_string(),
            sender_id: Some("alice".to_string()),
            ciphertext: "mls:01".to_string(),
            sent_at: chrono::Utc::now().to_rfc3339(),
            generation: None,
            epoch: None,
            delete_token: token,
        };
        apply_edit_message(&c, Some("alice"), &edit("e1", Some(TOKEN.into())))
            .await
            .unwrap();
        c.execute("DELETE FROM message_envelope WHERE id = 'm1'", ())
            .await
            .unwrap();
        apply_edit_message(&c, Some("alice"), &edit("e2", Some(TOKEN.into())))
            .await
            .unwrap();

        let mut rows = c
            .query(
                "SELECT delete_token_hash FROM message_envelope WHERE id = 'e2'",
                (),
            )
            .await
            .unwrap();
        let stored: Option<String> = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(
            stored.as_deref(),
            Some(hash_of(TOKEN).as_str()),
            "the replacement must carry the capability forward"
        );
    }

    /// A non-member is refused before the capability is even consulted — the
    /// membership gate stays, the capability is added to it.
    #[tokio::test]
    async fn membership_is_still_required() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();

        let out = apply_delete_message(
            &c,
            Some("mallory"),
            &del("m1", "mallory", Some(TOKEN.to_string())),
        )
        .await
        .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        assert!(envelope_exists(&c, "m1").await);
    }

    /// #1135: a send with no capability is refused outright, so no NEW envelope
    /// can land on the legacy path.
    #[tokio::test]
    async fn a_send_without_a_capability_is_refused() {
        let c = conn().await;

        let out = apply_send_message(&c, Some("alice"), &send("m1", None))
            .await
            .unwrap();
        assert!(
            matches!(out, WriteOutcome::Invalid(_)),
            "a send with no delete_token_hash must be refused, got {out:?}"
        );
        assert!(
            !envelope_exists(&c, "m1").await,
            "the refused send must store nothing"
        );

        // An empty string is the same omission wearing a different hat.
        let out = apply_send_message(&c, Some("alice"), &send("m2", Some(String::new())))
            .await
            .unwrap();
        assert!(
            matches!(out, WriteOutcome::Invalid(_)),
            "an empty delete_token_hash must be refused too, got {out:?}"
        );
        assert!(!envelope_exists(&c, "m2").await);

        // And the same send with a capability lands, so the gate is not simply
        // rejecting everything.
        let out = apply_send_message(&c, Some("alice"), &send("m3", Some(hash_of(TOKEN))))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert!(envelope_exists(&c, "m3").await);
    }

    /// The check itself, in isolation: a missing row is `NotRequired` (the
    /// delete is a no-op, so there is nothing to refuse) and a NULL hash is the
    /// legacy path.
    #[tokio::test]
    async fn the_check_classifies_every_state() {
        let c = conn().await;
        assert_eq!(
            check_delete_capability(&c, "c1", "absent", None).await.unwrap(),
            DeleteCapability::NotRequired
        );

        // A row that EXISTS with a NULL hash — distinct from the absent case
        // above, and the only thing the legacy fallback is still for.
        insert_pre_1135_envelope(&c, "legacy").await;
        assert_eq!(
            check_delete_capability(&c, "c1", "legacy", None).await.unwrap(),
            DeleteCapability::NotRequired
        );

        apply_send_message(&c, Some("alice"), &send("guarded", Some(hash_of(TOKEN))))
            .await
            .unwrap();
        assert_eq!(
            check_delete_capability(&c, "c1", "guarded", Some(TOKEN)).await.unwrap(),
            DeleteCapability::Proved
        );
        assert_eq!(
            check_delete_capability(&c, "c1", "guarded", None).await.unwrap(),
            DeleteCapability::Refused
        );
        assert_eq!(
            check_delete_capability(&c, "c1", "guarded", Some("wrong")).await.unwrap(),
            DeleteCapability::Refused
        );

        // Scoped: the same id in another conversation is a different row, and
        // the lookup must not reach across.
        assert_eq!(
            check_delete_capability(&c, "other", "guarded", Some(TOKEN)).await.unwrap(),
            DeleteCapability::NotRequired
        );
    }
}

/// The edit half of #1086: replacing a pending edit needs proof, inserting one
/// does not.
#[cfg(test)]
mod edit_capability_tests {
    use super::delete_capability_tests_support::*;
    use super::*;
    use pollis_api::messages::EditMessageBody;

    fn edit(envelope_id: &str, target: &str, sender: &str, token: Option<&str>) -> EditMessageBody {
        EditMessageBody {
            envelope_id: envelope_id.to_string(),
            conversation_id: "c1".to_string(),
            target_message_id: target.to_string(),
            sender_id: Some(sender.to_string()),
            ciphertext: "mls:01".to_string(),
            sent_at: chrono::Utc::now().to_rfc3339(),
            generation: None,
            epoch: None,
            delete_token: token.map(str::to_string),
        }
    }

    async fn pending_edits(conn: &Connection, target: &str) -> i64 {
        let mut rows = conn
            .query(
                "SELECT COUNT(*) FROM message_envelope \
                 WHERE target_message_id = ?1 AND type = 'edit'",
                libsql::params![target.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get(0).unwrap()
    }

    /// The clobber. `idx_envelope_one_edit_per_message` allows exactly one
    /// pending edit per message, so accepting Bob's MUST remove Alice's — there
    /// is no "accept but do not clobber" state, so Bob's edit is refused.
    #[tokio::test]
    async fn a_member_cannot_clobber_another_authors_pending_edit() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();

        // Alice edits her own message, proving the capability.
        let out = apply_edit_message(&c, Some("alice"), &edit("e1", "m1", "alice", Some(TOKEN)))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok), "{out:?}");
        assert_eq!(pending_edits(&c, "m1").await, 1);

        // Bob forges one, with no capability and then with a guess.
        for token in [None, Some("not-the-token")] {
            let out = apply_edit_message(&c, Some("bob"), &edit("e2", "m1", "bob", token))
                .await
                .unwrap();
            assert!(matches!(out, WriteOutcome::Forbidden), "{out:?}");
        }

        assert_eq!(
            pending_edits(&c, "m1").await,
            1,
            "alice's pending edit must survive bob's"
        );
        let mut rows = c
            .query("SELECT COUNT(*) FROM message_envelope WHERE id = 'e1'", ())
            .await
            .unwrap();
        let alices: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(alices, 1, "MESSAGE LOSS: bob clobbered alice's pending edit");
    }

    /// The author replaces their own pending edit, so repeated edits do not pile
    /// up — the behaviour the DELETE exists for.
    #[tokio::test]
    async fn the_author_replaces_their_own_pending_edit() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", Some(hash_of(TOKEN))))
            .await
            .unwrap();

        for envelope in ["e1", "e2", "e3"] {
            apply_edit_message(
                &c,
                Some("alice"),
                &edit(envelope, "m1", "alice", Some(TOKEN)),
            )
            .await
            .unwrap();
        }
        assert_eq!(
            pending_edits(&c, "m1").await,
            1,
            "the author's edits must replace, not accumulate"
        );
    }

    /// A target written before capabilities existed keeps the old replace
    /// behaviour, or editing an older message would start piling up envelopes.
    #[tokio::test]
    async fn a_legacy_target_still_replaces() {
        let c = conn().await;
        apply_send_message(&c, Some("alice"), &send("m1", None)).await.unwrap();
        apply_edit_message(&c, Some("alice"), &edit("e1", "m1", "alice", None))
            .await
            .unwrap();
        apply_edit_message(&c, Some("alice"), &edit("e2", "m1", "alice", None))
            .await
            .unwrap();
        assert_eq!(pending_edits(&c, "m1").await, 1);
    }
}

/// The delivery sequence (#1087) — the property the counter table exists for.
#[cfg(test)]
mod delivery_sequence_tests {
    use super::*;
    use pollis_api::messages::SendMessageBody;

    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('c1', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('c1', 'g1', 'chan');
             INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'alice');
             INSERT INTO user_device (user_id, device_id, mls_signature_pub) VALUES ('alice', 'a1', x'01');",
        )
        .await
        .unwrap();
        conn
    }

    fn send(id: &str) -> SendMessageBody {
        SendMessageBody {
            id: id.to_string(),
            conversation_id: "c1".to_string(),
            sender_id: Some("sealed".to_string()),
            ciphertext: "mls:00".to_string(),
            reply_to_id: None,
            sent_at: chrono::Utc::now().to_rfc3339(),
            sealed: 1,
            delete_token_hash: Some(FIXTURE_CAPABILITY_HASH.to_string()),
            generation: None,
            epoch: None,
            push_to: None,
            push_mentions: None,
        }
    }

    /// `conversation_seq.next_seq` as this connection can see it.
    async fn visible_counter(conn: &Connection) -> i64 {
        let mut rows = conn
            .query(
                "SELECT next_seq FROM conversation_seq WHERE conversation_id = 'c1'",
                (),
            )
            .await
            .unwrap();
        rows.next().await.unwrap().map(|r| r.get::<i64>(0).unwrap()).unwrap_or(0)
    }

    async fn seq_of(conn: &Connection, id: &str) -> Option<i64> {
        let mut rows = conn
            .query(
                "SELECT seq FROM message_envelope WHERE id = ?1",
                libsql::params![id.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().and_then(|r| r.get::<Option<i64>>(0).ok().flatten())
    }

    /// The counter bump and the envelope row must become visible together.
    ///
    /// Otherwise a concurrent `N+1` could publish first and strand `N` below every cursor.
    #[tokio::test]
    async fn an_in_flight_send_never_exposes_a_sequence_without_its_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ds.db");

        let writer = libsql::Builder::new_local(&path).build().await.unwrap();
        let writer = writer.connect().unwrap();
        writer.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&writer).await.expect("schema");
        writer
            .execute_batch(
                "INSERT INTO conversation (id, kind) VALUES ('c1', 'channel');
                 INSERT INTO channels (id, group_id, name) VALUES ('c1', 'g1', 'chan');
                 INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'alice');
                 INSERT INTO user_device (user_id, device_id, mls_signature_pub) VALUES ('alice', 'a1', x'01');",
            )
            .await
            .unwrap();

        // A genuinely separate connection, the way a second DS worker would be.
        let reader = libsql::Builder::new_local(&path).build().await.unwrap();
        let reader = reader.connect().unwrap();

        // One committed envelope, so the reader has a real cursor to sit on.
        apply_send_message(&writer, None, &send("m1")).await.unwrap();
        let first = seq_of(&writer, "m1").await.expect("committed envelope has a seq");

        // A send caught mid-flight: sequence taken, row written, not yet committed.
        let tx = crate::db::write_tx(&writer).await.unwrap();
        insert_envelope(
            &tx,
            "c1",
            "id, ciphertext, sent_at",
            "?2, ?3, ?4",
            vec![
                "m2".into(),
                "mls:00".into(),
                chrono::Utc::now().to_rfc3339().into(),
            ],
        )
        .await
        .unwrap();

        assert_eq!(
            seq_of(&reader, "m2").await,
            None,
            "an uncommitted envelope must not be visible to another connection"
        );
        assert_eq!(
            visible_counter(&reader).await,
            first,
            "the sequence bump must not commit ahead of the row it belongs to — \
             a reader that sees the higher counter can be handed a gap"
        );

        tx.commit().await.unwrap();

        let second = seq_of(&reader, "m2").await.expect("committed envelope has a seq");
        assert!(
            second > first,
            "a committed send must sit strictly above the cursor a reader could \
             have advanced to while it was in flight ({second} vs {first})"
        );
    }

    /// Sequences are handed out strictly increasing, per conversation.
    #[tokio::test]
    async fn sequences_increase() {
        let c = conn().await;
        for id in ["m1", "m2", "m3"] {
            apply_send_message(&c, None, &send(id)).await.unwrap();
        }
        let mut seqs: Vec<i64> = Vec::new();
        for id in ["m1", "m2", "m3"] {
            seqs.push(
                seq_of(&c, id)
                    .await
                    .expect("every envelope the DS writes carries a sequence"),
            );
        }
        assert!(seqs[0] < seqs[1] && seqs[1] < seqs[2], "{seqs:?}");
    }

    /// **The bug the counter table exists to prevent.**
    ///
    /// `MAX(seq)+1` would reissue seq 1 after GC empties a conversation, below every cursor.
    #[tokio::test]
    async fn a_sequence_is_never_reused_after_gc_empties_the_conversation() {
        let c = conn().await;
        apply_send_message(&c, None, &send("m1")).await.unwrap();
        let first = seq_of(&c, "m1").await.expect("assigned");

        // The only member device reads past it, so the real cleanup collects it.
        // The legacy cursor column uses the production RFC 3339 format (`watermark_seed_format`).
        c.execute(
            "INSERT INTO conversation_watermark \
                 (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
             VALUES ('c1', 'alice', 'a1', ?2, ?1, datetime('now'))",
            libsql::params![first, seeded_watermark_cursor()],
        )
        .await
        .unwrap();
        cleanup_conversation_envelopes(&c, "c1", false, "-12 months").await.unwrap();
        let remaining: i64 = {
            let mut rows = c
                .query("SELECT COUNT(*) FROM message_envelope WHERE conversation_id = 'c1'", ())
                .await
                .unwrap();
            rows.next().await.unwrap().unwrap().get(0).unwrap()
        };
        assert_eq!(remaining, 0, "fixture precondition: GC must have emptied it");

        // The next envelope must NOT reuse the collected sequence.
        apply_send_message(&c, None, &send("m2")).await.unwrap();
        let second = seq_of(&c, "m2").await.expect("assigned");
        assert!(
            second > first,
            "MESSAGE LOSS: sequence {second} reuses or regresses below {first} after GC \
             emptied the conversation — every device's cursor is already at {first}, so \
             this envelope reaches nobody"
        );
    }

    /// A sequence is per conversation, so two conversations number independently
    /// and one busy channel does not push another's cursor forward.
    #[tokio::test]
    async fn sequences_are_scoped_to_their_conversation() {
        let c = conn().await;
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('c2', 'channel');
             INSERT INTO channels (id, group_id, name) VALUES ('c2', 'g1', 'other');",
        )
        .await
        .unwrap();
        apply_send_message(&c, None, &send("m1")).await.unwrap();
        apply_send_message(&c, None, &send("m2")).await.unwrap();

        let mut other = send("n1");
        other.conversation_id = "c2".to_string();
        apply_send_message(&c, None, &other).await.unwrap();

        assert_eq!(seq_of(&c, "m2").await, Some(2));
        assert_eq!(
            seq_of(&c, "n1").await,
            Some(1),
            "a fresh conversation starts at 1 regardless of another's traffic"
        );
    }

    /// Edits and tombstones take sequences too — an envelope that skipped the
    /// chokepoint would be fetched by nobody and collected by nothing.
    #[tokio::test]
    async fn every_envelope_kind_is_sequenced() {
        let c = conn().await;
        apply_send_message(&c, None, &send("m1")).await.unwrap();

        apply_edit_message(
            &c,
            None,
            &pollis_api::messages::EditMessageBody {
                envelope_id: "e1".to_string(),
                conversation_id: "c1".to_string(),
                target_message_id: "m1".to_string(),
                sender_id: Some("alice".to_string()),
                ciphertext: "mls:01".to_string(),
                sent_at: chrono::Utc::now().to_rfc3339(),
                generation: None,
                epoch: None,
                // The target has a capability (#1135); replacing its edit is a delete, so present the preimage.
                delete_token: Some(FIXTURE_CAPABILITY_TOKEN.to_string()),
            },
        )
        .await
        .unwrap();
        assert!(seq_of(&c, "e1").await.is_some(), "an edit must be sequenced");

        let unsequenced: i64 = {
            let mut rows = c
                .query(
                    "SELECT COUNT(*) FROM message_envelope WHERE seq IS NULL",
                    (),
                )
                .await
                .unwrap();
            rows.next().await.unwrap().unwrap().get(0).unwrap()
        };
        assert_eq!(unsequenced, 0, "no envelope may be written without a sequence");
    }
}

/// The `000028` backfill — order preservation on a database that already holds
/// envelopes.
#[cfg(test)]
mod delivery_sequence_backfill_tests {
    use super::*;

    /// A database whose envelopes and watermarks predate the sequence: rows are
    /// inserted with `seq` NULL, exactly as they exist before the migration, and
    /// the migration's own statements are then applied.
    ///
    /// Runs the REAL migration SQL, not a re-typed copy.
    async fn migrated(rows: &[(&str, &str, &str)], cursors: &[(&str, &str)]) -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();

        // Everything up to but NOT including 000028, so the fixture can write
        // pre-migration rows.
        conn.execute_batch(pollis_schema::BASELINE_SQL).await.expect("baseline");
        for (v, _, sql) in pollis_schema::POST_BASELINE_MIGRATIONS {
            if *v < 28 {
                conn.execute_batch(sql).await.unwrap_or_else(|e| panic!("migration {v}: {e}"));
            }
        }

        for (id, conv, sent_at) in rows {
            conn.execute(
                "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at) \
                 VALUES (?1, ?2, 'sender', 'ct', ?3)",
                libsql::params![id.to_string(), conv.to_string(), sent_at.to_string()],
            )
            .await
            .unwrap();
        }
        for (device, cursor) in cursors {
            conn.execute(
                "INSERT INTO conversation_watermark \
                     (conversation_id, user_id, device_id, last_fetched_at) \
                 VALUES ('c1', 'alice', ?1, ?2)",
                libsql::params![device.to_string(), cursor.to_string()],
            )
            .await
            .unwrap();
        }

        let (_, _, sql) = pollis_schema::POST_BASELINE_MIGRATIONS
            .iter()
            .find(|(v, _, _)| *v == 28)
            .expect("000028 is registered");
        conn.execute_batch(sql).await.expect("000028");
        conn
    }

    async fn seqs(conn: &Connection, conv: &str) -> Vec<(String, i64)> {
        let mut rows = conn
            .query(
                "SELECT id, seq FROM message_envelope WHERE conversation_id = ?1 ORDER BY seq",
                libsql::params![conv.to_string()],
            )
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            out.push((r.get::<String>(0).unwrap(), r.get::<i64>(1).unwrap()));
        }
        out
    }

    /// The backfill numbers existing envelopes in the order the OLD cursor would
    /// have delivered them — `sent_at`, then `id`. Getting this wrong would
    /// reorder history for anyone who had already read part of it.
    #[tokio::test]
    async fn the_backfill_preserves_the_delivery_order() {
        let conn = migrated(
            &[
                ("m3", "c1", "2026-01-01T00:00:03+00:00"),
                ("m1", "c1", "2026-01-01T00:00:01+00:00"),
                ("m2", "c1", "2026-01-01T00:00:02+00:00"),
            ],
            &[],
        )
        .await;
        let got: Vec<String> = seqs(&conn, "c1").await.into_iter().map(|(id, _)| id).collect();
        assert_eq!(got, vec!["m1", "m2", "m3"], "sequence order must match sent_at order");
    }

    /// Sequences start at 1 and are contiguous over a fresh backfill, and the
    /// counter is seeded ABOVE them so the next real send continues rather than
    /// colliding.
    #[tokio::test]
    async fn the_backfill_seeds_the_counter_above_what_it_assigned() {
        let conn = migrated(
            &[
                ("m1", "c1", "2026-01-01T00:00:01+00:00"),
                ("m2", "c1", "2026-01-01T00:00:02+00:00"),
            ],
            &[],
        )
        .await;
        assert_eq!(
            seqs(&conn, "c1").await,
            vec![("m1".to_string(), 1), ("m2".to_string(), 2)]
        );

        let (_, _, trigger) = pollis_schema::POST_BASELINE_MIGRATIONS
            .iter()
            .find(|(v, _, _)| *v == 58)
            .expect("000058 is registered");
        conn.execute_batch(trigger).await.expect("000058");
        insert_envelope(
            &conn,
            "c1",
            "id, ciphertext, sent_at",
            "?2, 'ct', ?3",
            vec!["m3".into(), "2026-01-01T00:00:03+00:00".into()],
        )
        .await
        .unwrap();
        let next = seqs(&conn, "c1").await.last().cloned();
        assert_eq!(
            next,
            Some(("m3".to_string(), 3)),
            "the next send must continue, not collide with m2"
        );
    }

    /// An existing cursor maps to the highest sequence at or below where that
    /// device had read — so a device that had consumed two of three messages
    /// still receives exactly the third, and no more.
    #[tokio::test]
    async fn an_existing_cursor_maps_to_the_right_position() {
        let conn = migrated(
            &[
                ("m1", "c1", "2026-01-01T00:00:01+00:00"),
                ("m2", "c1", "2026-01-01T00:00:02+00:00"),
                ("m3", "c1", "2026-01-01T00:00:03+00:00"),
            ],
            // read through m2; and a device that has read nothing at all
            &[("read-two", "2026-01-01T00:00:02+00:00"), ("read-none", "2020-01-01T00:00:00+00:00")],
        )
        .await;

        let cursor = |device: &'static str| {
            let conn = &conn;
            async move {
                let mut rows = conn
                    .query(
                        "SELECT last_seq FROM conversation_watermark WHERE device_id = ?1",
                        libsql::params![device.to_string()],
                    )
                    .await
                    .unwrap();
                rows.next().await.unwrap().unwrap().get::<Option<i64>>(0).unwrap()
            }
        };
        assert_eq!(cursor("read-two").await, Some(2), "must not re-deliver m1 and m2");
        assert_eq!(
            cursor("read-none").await,
            Some(0),
            "a device that read nothing maps below every sequence, so it gets everything"
        );
    }
}

/// The envelope-write chokepoint, enforced on the source (#1087).
#[cfg(test)]
mod envelope_insert_site_tests {
    use std::path::{Path, PathBuf};

    /// The only production function allowed to INSERT into `message_envelope`.
    const ALLOWED_FN: &str = "insert_envelope";

    /// Every envelope must carry a delivery sequence, and the only way to be
    /// sure is for every write to go through the one function that assigns one.
    ///
    /// A seq-less envelope is silently never fetched nor collected (`NULL > n`).
    ///
    /// A source-shape guard over production code only, not a proof.
    #[test]
    fn every_envelope_insert_goes_through_the_sequence_chokepoint() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&src, &mut files);
        assert!(files.len() > 5, "walked only {} files — the walk is broken", files.len());

        // Split so this file's own source does not match itself.
        let needle = concat!("INSERT INTO ", "message_envelope");

        let mut offenders = Vec::new();
        for file in &files {
            let Ok(text) = std::fs::read_to_string(file) else {
                continue;
            };
            let rel = file.strip_prefix(&src).unwrap_or(file).display().to_string();
            let lines: Vec<&str> = text.lines().collect();
            let test_spans = cfg_test_spans(&lines);
            for (i, line) in lines.iter().enumerate() {
                if !line.contains(needle) {
                    continue;
                }
                let t = line.trim_start();
                if t.starts_with("//") || t.starts_with("///") {
                    continue;
                }
                if test_spans.iter().any(|(a, b)| i >= *a && i <= *b) {
                    continue;
                }
                let enclosing = enclosing_fn(&lines, i).unwrap_or_else(|| "<none>".into());
                if enclosing == ALLOWED_FN {
                    continue;
                }
                offenders.push(format!("{rel}:{} in fn {enclosing}", i + 1));
            }
        }

        assert!(
            offenders.is_empty(),
            "an envelope written outside `{ALLOWED_FN}` carries no delivery sequence, so it \
             is fetched by nobody and collected by nothing (#1087):\n  {}",
            offenders.join("\n  ")
        );
    }

    /// Line ranges covered by `#[cfg(test)] mod … { … }`, by brace counting.
    fn cfg_test_spans(lines: &[&str]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if lines[i].trim() == "#[cfg(test)]" {
                // Find the `{` that opens the module and count to its match.
                let mut depth = 0i32;
                let mut opened = false;
                let mut j = i;
                while j < lines.len() {
                    for ch in lines[j].chars() {
                        match ch {
                            '{' => {
                                depth += 1;
                                opened = true;
                            }
                            '}' => depth -= 1,
                            _ => {}
                        }
                    }
                    if opened && depth <= 0 {
                        break;
                    }
                    j += 1;
                }
                out.push((i, j.min(lines.len() - 1)));
                i = j + 1;
                continue;
            }
            i += 1;
        }
        out
    }

    /// The nearest `fn` at or above `line`.
    fn enclosing_fn(lines: &[&str], line: usize) -> Option<String> {
        for l in lines[..=line].iter().rev() {
            let t = l.trim_start();
            let t = t.strip_prefix("pub ").unwrap_or(t);
            let t = match t.find(") ") {
                Some(i) if t.starts_with("pub(") => &t[i + 2..],
                _ => t,
            };
            let t = t.strip_prefix("async ").unwrap_or(t);
            if let Some(rest) = t.strip_prefix("fn ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
        None
    }

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
}

#[cfg(test)]
mod reaction_membership_tests {
    //! A reaction must be membership-gated even when the envelope is gone
    //! (#1161).
    //!
    //! The tests pin all three arms of the `ReactionBody.conversation_id` gate.

    use super::*;
    use libsql::Connection;

    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let c = db.connect().unwrap();
        c.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&c).await.expect("schema");
        // `alice` is in g1. `mallory` is in a group of her own, so she is a real
        // authenticated account with a real membership — just not this one.
        c.execute_batch(
            "INSERT INTO conversation (id, kind) VALUES ('g1', 'group');
             INSERT INTO conversation (id, kind) VALUES ('g2', 'group');
             INSERT INTO groups (id, name, owner_id) VALUES ('g1', 'g1', 'alice');
             INSERT INTO groups (id, name, owner_id) VALUES ('g2', 'g2', 'mallory');
             INSERT INTO group_member (group_id, user_id) VALUES ('g1', 'alice');
             INSERT INTO group_member (group_id, user_id) VALUES ('g2', 'mallory');",
        )
        .await
        .unwrap();
        c
    }

    async fn seed_envelope(c: &Connection, id: &str, conv: &str) {
        c.execute(
            "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at) \
             VALUES (?1, ?2, 'alice', 'x', '2026-01-01T00:00:00.000000000+00:00')",
            libsql::params![id.to_string(), conv.to_string()],
        )
        .await
        .unwrap();
    }

    fn body(message_id: &str, conversation_id: Option<&str>) -> ReactionBody {
        ReactionBody {
            message_id: message_id.to_string(),
            emoji: "🔥".to_string(),
            user_id: None,
            conversation_id: conversation_id.map(str::to_string),
            notify_user_id: None,
        }
    }

    /// #2531: only a reaction this call inserted names someone to notify; re-adding the same
    /// one, or a body naming nobody or the reactor, notifies nobody.
    #[tokio::test]
    async fn only_a_new_reaction_names_its_author_to_notify() {
        let c = conn().await;
        seed_envelope(&c, "m-live", "g1").await;
        let mut b = body("m-live", Some("g1"));
        b.notify_user_id = Some("bob".into());
        let (out, notice) = apply_add_reaction_noting(&c, Some("alice"), &b).await.unwrap();
        assert!(matches!(out, WriteOutcome::Ok));
        let notice = notice.expect("a new reaction notifies");
        assert_eq!(notice.reactor_id, "alice");
        assert_eq!(notice.target_id, "bob");
        assert_eq!(notice.conversation_id, "g1");
        assert_eq!(notice.message_id, "m-live");

        let (_, again) = apply_add_reaction_noting(&c, Some("alice"), &b).await.unwrap();
        assert!(again.is_none(), "re-adding the same reaction notifies nobody");

        let mut other = body("m-live", Some("g1"));
        other.emoji = "👍".into();
        let (_, none) = apply_add_reaction_noting(&c, Some("alice"), &other).await.unwrap();
        assert!(none.is_none(), "no notify_user_id, nobody");

        other.emoji = "🎉".into();
        other.notify_user_id = Some("alice".into());
        let (_, own) = apply_add_reaction_noting(&c, Some("alice"), &other).await.unwrap();
        assert!(own.is_none(), "never the reactor");

        let mut refused = body("m-live", Some("g1"));
        refused.notify_user_id = Some("bob".into());
        let (out, n) = apply_add_reaction_noting(&c, Some("mallory"), &refused).await.unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden));
        assert!(n.is_none());
    }

    async fn reaction_count(c: &Connection, message_id: &str) -> i64 {
        let mut rows = c
            .query(
                "SELECT COUNT(*) FROM message_reaction WHERE message_id = ?1",
                libsql::params![message_id.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap()
    }

    /// **The finding.** The envelope has been collected, so the old gate had
    /// nothing to check and allowed the write. FAILS before the change: the
    /// outcome is `Ok` and the row lands.
    #[tokio::test]
    async fn a_non_member_cannot_react_to_a_collected_envelope() {
        let c = conn().await;
        let out = apply_add_reaction(&c, Some("mallory"), &body("m-gone", Some("g1")))
            .await
            .unwrap();
        assert!(
            matches!(out, WriteOutcome::Forbidden),
            "a declared conversation the actor is not in must be refused"
        );
        assert_eq!(reaction_count(&c, "m-gone").await, 0);
    }

    /// Declaring nothing is not an opt-out. An attacker composes the body, so a
    /// missing `conversation_id` treated as "unknown, therefore allowed" would
    /// leave the hole exactly where it was.
    #[tokio::test]
    async fn an_undeclared_conversation_is_refused_when_the_envelope_is_gone() {
        let c = conn().await;
        let out = apply_add_reaction(&c, Some("mallory"), &body("m-gone", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden));
        assert_eq!(reaction_count(&c, "m-gone").await, 0);

        // And the same refusal for an account that IS a member somewhere — the
        // refusal is about the absent evidence, not about who is asking.
        let out = apply_add_reaction(&c, Some("alice"), &body("m-gone", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden));
        assert_eq!(reaction_count(&c, "m-gone").await, 0);
    }

    /// The control: a member reacting to a collected envelope — the ordinary act
    /// the old skip existed to allow — still works.
    #[tokio::test]
    async fn a_member_can_still_react_to_a_collected_envelope() {
        let c = conn().await;
        let out = apply_add_reaction(&c, Some("alice"), &body("m-gone", Some("g1")))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok));
        assert_eq!(reaction_count(&c, "m-gone").await, 1);
    }

    /// A surviving envelope stays authoritative, and a body that names a
    /// DIFFERENT conversation is refused rather than ignored.
    #[tokio::test]
    async fn a_declaration_that_contradicts_the_envelope_is_refused() {
        let c = conn().await;
        seed_envelope(&c, "m-live", "g1").await;

        let out = apply_add_reaction(&c, Some("mallory"), &body("m-live", Some("g2")))
            .await
            .unwrap();
        assert!(
            matches!(out, WriteOutcome::Forbidden),
            "mallory is a member of g2, but the message is in g1"
        );
        assert_eq!(reaction_count(&c, "m-live").await, 0);

        // The envelope-present path is otherwise unchanged: a member lands, a
        // non-member does not.
        let out = apply_add_reaction(&c, Some("alice"), &body("m-live", Some("g1")))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok));
        let out = apply_add_reaction(&c, Some("mallory"), &body("m-live", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Forbidden));
        assert_eq!(reaction_count(&c, "m-live").await, 1);
    }

    /// Removal deliberately does NOT fail closed on an unresolvable
    /// conversation: the DELETE is scoped to the actor's own row, so it can only
    /// unwrite something the add gate already admitted, and refusing would
    /// strand an un-react on a message whose envelope has been collected.
    #[tokio::test]
    async fn removal_stays_possible_once_the_envelope_is_gone() {
        let c = conn().await;
        apply_add_reaction(&c, Some("alice"), &body("m-gone", Some("g1")))
            .await
            .unwrap();
        assert_eq!(reaction_count(&c, "m-gone").await, 1);

        let out = apply_remove_reaction(&c, Some("alice"), &body("m-gone", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok));
        assert_eq!(reaction_count(&c, "m-gone").await, 0);
    }

    /// And removal still cannot reach anyone else's row, declared conversation
    /// or not — the property that makes the permissive arm above safe.
    #[tokio::test]
    async fn removal_cannot_reach_another_accounts_reaction() {
        let c = conn().await;
        apply_add_reaction(&c, Some("alice"), &body("m-gone", Some("g1")))
            .await
            .unwrap();

        let out = apply_remove_reaction(&c, Some("mallory"), &body("m-gone", None))
            .await
            .unwrap();
        assert!(matches!(out, WriteOutcome::Ok));
        assert_eq!(
            reaction_count(&c, "m-gone").await,
            1,
            "the DELETE is scoped to the actor's own user_id"
        );
    }

    async fn seen_by(c: &Connection, who: &str, message_id: &str) -> Vec<(String, Vec<String>)> {
        crate::directory::visible_reactions(c, &[message_id.to_string()], who)
            .await
            .unwrap()
            .into_iter()
            .flat_map(|m| m.reactions)
            .map(|r| (r.emoji, r.user_ids))
            .collect()
    }

    async fn collect_envelope(c: &Connection, id: &str) {
        c.execute(
            "DELETE FROM message_envelope WHERE id = ?1",
            libsql::params![id.to_string()],
        )
        .await
        .unwrap();
    }

    /// #1433, the finding. A member's reaction to a message whose envelope GC
    /// has collected is written (the add gate above) but was never readable:
    /// the read gate asked only the envelope. FAILS before the change — empty.
    #[tokio::test]
    async fn a_reaction_to_a_collected_envelope_is_readable_by_members() {
        let c = conn().await;
        apply_add_reaction(&c, Some("alice"), &body("m-gone", Some("g1")))
            .await
            .unwrap();
        assert_eq!(
            seen_by(&c, "alice", "m-gone").await,
            vec![("🔥".to_string(), vec!["alice".to_string()])]
        );
        assert!(seen_by(&c, "mallory", "m-gone").await.is_empty());
    }

    /// #2094: the pickers offer every RGI emoji, so a reaction can be a long
    /// ZWJ, tag or toned sequence. It is stored and read back byte for byte,
    /// with no length cap or normalisation, and removed by the same string.
    #[tokio::test]
    async fn a_multi_codepoint_reaction_round_trips_byte_for_byte() {
        let c = conn().await;
        seed_envelope(&c, "m-seq", "g1").await;
        let sequences = [
            "\u{1FAE1}",
            "\u{2764}\u{FE0F}\u{200D}\u{1F525}",
            "\u{1F9D1}\u{1F3FD}\u{200D}\u{1F4BB}",
            "\u{1F9D1}\u{1F3FB}\u{200D}\u{2764}\u{FE0F}\u{200D}\u{1F48B}\u{200D}\u{1F9D1}\u{1F3FC}",
            "\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
        ];
        for emoji in sequences {
            let mut b = body("m-seq", None);
            b.emoji = emoji.to_string();
            let out = apply_add_reaction(&c, Some("alice"), &b).await.unwrap();
            assert!(matches!(out, WriteOutcome::Ok), "{emoji} refused");
        }
        let mut seen: Vec<String> = seen_by(&c, "alice", "m-seq")
            .await
            .into_iter()
            .map(|(emoji, _)| emoji)
            .collect();
        seen.sort();
        let mut want: Vec<String> = sequences.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(seen, want);

        let mut b = body("m-seq", None);
        b.emoji = sequences[3].to_string();
        apply_remove_reaction(&c, Some("alice"), &b).await.unwrap();
        assert_eq!(reaction_count(&c, "m-seq").await, 4);
    }

    /// #1433: a reaction made while the envelope existed outlives it. FAILS
    /// before the change — the pill vanished with the sweep.
    #[tokio::test]
    async fn a_reaction_survives_its_envelope_being_collected() {
        let c = conn().await;
        seed_envelope(&c, "m-live", "g1").await;
        apply_add_reaction(&c, Some("alice"), &body("m-live", None))
            .await
            .unwrap();
        assert_eq!(seen_by(&c, "alice", "m-live").await.len(), 1);

        collect_envelope(&c, "m-live").await;
        assert_eq!(seen_by(&c, "alice", "m-live").await.len(), 1);
        assert!(seen_by(&c, "mallory", "m-live").await.is_empty());
    }

    /// A row declared against another conversation once the envelope is gone
    /// stays in that conversation: mallory sees her own row, alice never sees
    /// it in her pills, and mallory cannot read alice's.
    #[tokio::test]
    async fn a_row_declared_elsewhere_does_not_cross_conversations() {
        let c = conn().await;
        apply_add_reaction(&c, Some("alice"), &body("m-gone", Some("g1")))
            .await
            .unwrap();
        let mut forged = body("m-gone", Some("g2"));
        forged.emoji = "💀".to_string();
        apply_add_reaction(&c, Some("mallory"), &forged).await.unwrap();

        assert_eq!(
            seen_by(&c, "alice", "m-gone").await,
            vec![("🔥".to_string(), vec!["alice".to_string()])]
        );
        assert_eq!(
            seen_by(&c, "mallory", "m-gone").await,
            vec![("💀".to_string(), vec!["mallory".to_string()])]
        );
    }

    /// A row from before the column existed is envelope-gated, as it always
    /// was, and the actor's own repeat add stamps it so it survives GC.
    #[tokio::test]
    async fn a_legacy_row_is_stamped_by_a_repeat_add() {
        let c = conn().await;
        c.execute(
            "INSERT INTO message_reaction (id, message_id, user_id, emoji) \
             VALUES ('r1', 'm-old', 'alice', '🔥')",
            (),
        )
        .await
        .unwrap();
        seed_envelope(&c, "m-old", "g1").await;
        assert_eq!(seen_by(&c, "alice", "m-old").await.len(), 1);

        collect_envelope(&c, "m-old").await;
        assert!(seen_by(&c, "alice", "m-old").await.is_empty());

        apply_add_reaction(&c, Some("alice"), &body("m-old", Some("g1")))
            .await
            .unwrap();
        assert_eq!(reaction_count(&c, "m-old").await, 1, "still one row");
        assert_eq!(seen_by(&c, "alice", "m-old").await.len(), 1);
    }
}

#[cfg(test)]
mod stale_window_tests {
    use super::{stale_modifier_from, DEFAULT_WATERMARK_STALE_MODIFIER};

    /// The code default is the documented policy (12 months, CLAUDE.md and
    /// `docs/metadata-retention-policy.md` §1), so a DS that omits the var does
    /// not silently get a shorter loss window (#1486).
    #[test]
    fn unset_or_unparseable_falls_back_to_the_documented_twelve_months() {
        assert_eq!(DEFAULT_WATERMARK_STALE_MODIFIER, "-12 months");
        assert_eq!(stale_modifier_from(None), "-12 months");
        assert_eq!(stale_modifier_from(Some("")), "-12 months");
        assert_eq!(stale_modifier_from(Some("twelve")), "-12 months");
        assert_eq!(stale_modifier_from(Some("-3")), "-12 months");
    }

    #[test]
    fn explicit_values_and_zero_disable() {
        assert_eq!(stale_modifier_from(Some("12")), "-12 months");
        assert_eq!(stale_modifier_from(Some(" 6 ")), "-6 months");
        assert_eq!(stale_modifier_from(Some("0")), "-1000 years");
    }
}

#[cfg(test)]
mod gc_sweep_set_tests {
    //! **The set-based sweep (#2184) collects exactly what the per-conversation
    //! sweep did.**
    //!
    //! The sweep screens conversations with one statement ([`GC_CANDIDATES_SQL`])
    //! and runs the canonical `CLEANUP_*` DELETE only where the screen says there
    //! is something to collect. Three things must hold:
    //!
    //!   * **parity**: the screen's floor for each conversation equals the floor
    //!     the canonical DELETE computes, on every fail-closed edge;
    //!   * **superset**: every conversation the DELETE would collect from is
    //!     screened in (a miss only defers collection, but it is still a bug);
    //!   * **end state**: the old walk and the new sweep leave the same envelopes
    //!     and report the same snapshot.

    use super::*;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    const STALE: &str = DEFAULT_WATERMARK_STALE_MODIFIER;

    /// The DELETE's own floor subqueries, as SELECTs bound like the DELETE.
    const CHANNEL_FLOOR_SELECT: &str = concat!("SELECT (", channel_envelope_floor!(), ")");
    const DM_FLOOR_SELECT: &str = concat!("SELECT (", dm_envelope_floor!(), ")");

    async fn conn() -> Connection {
        let db = libsql::Builder::new_local(":memory:").build().await.unwrap();
        let conn = db.connect().unwrap();
        // Production Turso has FKs off; libsql's local backend turns them on.
        conn.execute_batch("PRAGMA foreign_keys=OFF;").await.unwrap();
        crate::db::apply_schema::single_db(&conn).await.expect("schema");
        conn
    }

    async fn canonical_floor(conn: &Connection, conv: &str, is_dm: bool) -> Option<i64> {
        let sql = if is_dm { DM_FLOOR_SELECT } else { CHANNEL_FLOOR_SELECT };
        let mut rows = conn
            .query(sql, libsql::params![conv.to_string(), STALE.to_string()])
            .await
            .unwrap();
        rows.next().await.unwrap().unwrap().get::<Option<i64>>(0).unwrap()
    }

    async fn probe_is_dm(conn: &Connection, conv: &str) -> bool {
        let mut rows = conn
            .query(
                "SELECT 1 FROM dm_channel_member WHERE dm_channel_id = ?1 LIMIT 1",
                libsql::params![conv.to_string()],
            )
            .await
            .unwrap();
        rows.next().await.unwrap().is_some()
    }

    async fn strings(conn: &Connection, sql: &str) -> Vec<String> {
        crate::util::query_strings(conn, sql, ()).await.unwrap()
    }

    /// The sweep as it was before #2184: every conversation, three statements
    /// each. The reference the new sweep must match.
    async fn per_conversation_sweep(conn: &Connection) -> RetentionSnapshot {
        let conversations =
            strings(conn, "SELECT DISTINCT conversation_id FROM message_envelope").await;
        let mut metrics = RetentionSnapshot::default();
        for conv in &conversations {
            let is_dm = probe_is_dm(conn, conv).await;
            cleanup_conversation_envelopes(conn, conv, is_dm, STALE).await.unwrap();
            let mut rows = conn
                .query(
                    "SELECT COUNT(*), MIN(sent_at) FROM message_envelope WHERE conversation_id = ?1",
                    libsql::params![conv.clone()],
                )
                .await
                .unwrap();
            let row = rows.next().await.unwrap().unwrap();
            metrics.add_conversation(row.get(0).unwrap(), row.get(1).unwrap());
        }
        metrics
    }

    /// Exec helpers for the hand-written fixture.
    async fn exec(conn: &Connection, sql: &str) {
        conn.execute_batch(sql).await.unwrap();
    }

    /// `state`: "ok", "revoked" or "uncertified".
    fn device_sql(user: &str, device: &str, state: &str) -> String {
        let (cert, revoked) = match state {
            "revoked" => ("x'01'", "datetime('now')"),
            "uncertified" => ("NULL", "NULL"),
            _ => ("x'01'", "NULL"),
        };
        format!(
            "INSERT INTO user_device (device_id, user_id, mls_signature_pub, revoked_at) \
             VALUES ('{device}', '{user}', {cert}, {revoked});"
        )
    }

    /// `reported`: an SQL expression for `reported_at`.
    fn watermark_sql(conv: &str, user: &str, device: &str, seq: i64, reported: &str) -> String {
        format!(
            "INSERT INTO conversation_watermark \
                 (conversation_id, user_id, device_id, last_fetched_at, last_seq, reported_at) \
             VALUES ('{conv}', '{user}', '{device}', datetime('now'), {seq}, {reported});"
        )
    }

    /// `n` envelopes; the schema's trigger numbers them 1..=n (migration 000058).
    fn envelopes_sql(conv: &str, n: usize, day: impl Fn(usize) -> u32) -> String {
        (1..=n)
            .map(|i| {
                format!(
                    "INSERT INTO message_envelope (id, conversation_id, sender_id, ciphertext, sent_at) \
                     VALUES ('{conv}-e{i}', '{conv}', 'sender', 'ct', '2026-10-{:02}T00:00:00.000Z');",
                    day(i)
                )
            })
            .collect()
    }

    /// A membership row: a channel's group member, or a DM member.
    fn member_sql(conv: &str, user: &str, is_dm: bool) -> String {
        if is_dm {
            format!(
                "INSERT INTO dm_channel_member (dm_channel_id, user_id, added_by) \
                 VALUES ('{conv}', '{user}', '{user}');"
            )
        } else {
            format!("INSERT INTO group_member (group_id, user_id) VALUES ('g-{conv}', '{user}');")
        }
    }

    fn conversation_sql(conv: &str, is_dm: bool) -> String {
        if is_dm {
            format!(
                "INSERT INTO conversation (id, kind) VALUES ('{conv}', 'dm');\
                 INSERT INTO dm_channel (id, created_by) VALUES ('{conv}', 'creator');"
            )
        } else {
            format!(
                "INSERT INTO conversation (id, kind) VALUES ('g-{conv}', 'group');\
                 INSERT INTO groups (id, name, owner_id) VALUES ('g-{conv}', 'G', 'owner');\
                 INSERT INTO conversation (id, kind) VALUES ('{conv}', 'channel');\
                 INSERT INTO channels (id, group_id, name) VALUES ('{conv}', 'g-{conv}', 'x');"
            )
        }
    }

    /// Every fail-closed edge, once as a channel and once as a DM. Each case
    /// is its own conversation (5 envelopes) with its own users, so one case
    /// cannot leak into another's roster. The expected floor is spelled out.
    async fn edge_fixture(conn: &Connection) -> Vec<(String, bool, Option<i64>)> {
        const FRESH: &str = "datetime('now')";
        const OLD: &str = "datetime('now', '-2 years')";
        let mut expected = Vec::new();
        for is_dm in [false, true] {
            let k = if is_dm { "dm" } else { "ch" };
            let mut sql = String::new();
            let mut case = |name: &str, floor: Option<i64>, body: &dyn Fn(&str) -> String| {
                let conv = format!("{k}-{name}");
                sql.push_str(&conversation_sql(&conv, is_dm));
                sql.push_str(&envelopes_sql(&conv, 5, |i| i as u32));
                sql.push_str(&body(&conv));
                expected.push((conv, is_dm, floor));
            };
            // Both devices caught up to different points: the slower one wins.
            case("caught-up", Some(3), &|c| {
                format!(
                    "{}{}{}{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 5, FRESH),
                    member_sql(c, &format!("{c}-b"), is_dm),
                    device_sql(&format!("{c}-b"), &format!("{c}-b1"), "ok"),
                    watermark_sql(c, &format!("{c}-b"), &format!("{c}-b1"), 3, FRESH),
                )
            });
            // A watermark reported before #720's column existed counts.
            case("legacy-null-report", Some(4), &|c| {
                format!(
                    "{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 4, "NULL"),
                )
            });
            // A live device that never reported holds everything.
            case("never-reported", None, &|c| {
                format!(
                    "{}{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 5, FRESH),
                    device_sql(&format!("{c}-a"), &format!("{c}-a2"), "ok"),
                )
            });
            // Members, but no device: a roster of nobody is not evidence.
            case("no-devices", None, &|c| member_sql(c, &format!("{c}-a"), is_dm));
            // No members at all (a channel row with an empty group, or no DM row).
            case("empty-roster", None, &|_| String::new());
            // A device silent past the window stops pinning (#720).
            case("stale-device", Some(5), &|c| {
                format!(
                    "{}{}{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 5, FRESH),
                    device_sql(&format!("{c}-a"), &format!("{c}-a2"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a2"), 0, OLD),
                )
            });
            // Only a stale device: nobody live has reported, so nothing goes.
            case("only-stale", None, &|c| {
                format!(
                    "{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 5, OLD),
                )
            });
            // A revoked device behind, with or without a watermark, pins nothing (#685).
            case("revoked", Some(5), &|c| {
                format!(
                    "{}{}{}{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 5, FRESH),
                    device_sql(&format!("{c}-a"), &format!("{c}-a2"), "revoked"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a2"), 0, FRESH),
                    device_sql(&format!("{c}-a"), &format!("{c}-a3"), "revoked"),
                )
            });
            // A device that never published its cert pins nothing (#2212).
            case("uncertified", Some(2), &|c| {
                format!(
                    "{}{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 2, FRESH),
                    device_sql(&format!("{c}-a"), &format!("{c}-a2"), "uncertified"),
                )
            });
            // Everyone is behind the oldest envelope: a floor, but nothing due.
            case("behind", Some(0), &|c| {
                format!(
                    "{}{}{}",
                    member_sql(c, &format!("{c}-a"), is_dm),
                    device_sql(&format!("{c}-a"), &format!("{c}-a1"), "ok"),
                    watermark_sql(c, &format!("{c}-a"), &format!("{c}-a1"), 0, FRESH),
                )
            });
            exec(conn, &sql).await;
        }
        expected
    }

    /// The screen's floor is the canonical floor on every fail-closed edge,
    /// and both are the floor the rules say.
    #[tokio::test]
    async fn the_screen_floor_matches_the_delete_floor_on_every_edge() {
        let conn = conn().await;
        let expected = edge_fixture(&conn).await;
        let screened = gc_candidates(&conn, STALE).await.unwrap();
        assert_eq!(screened.len(), expected.len(), "{screened:#?}");
        for (conv, is_dm, floor) in expected {
            let row = screened.iter().find(|c| c.id == conv).expect(&conv);
            // A DM with no members is not in `dm_channel_member`, so it is
            // swept as a channel, exactly as before #2184; its floor is NULL
            // either way.
            let probed = probe_is_dm(&conn, &conv).await;
            assert_eq!(probed, is_dm && !conv.ends_with("empty-roster"), "{conv}: kind");
            assert_eq!(row.is_dm, probed, "{conv}: kind");
            let canonical = canonical_floor(&conn, &conv, probed).await;
            assert_eq!(canonical, floor, "{conv}: the canonical floor is not what the rules say");
            assert_eq!(row.floor, canonical, "{conv}: the screen's floor drifted from the DELETE's");
            assert_eq!(row.min_seq, 1, "{conv}");
        }
    }

    /// A conversation with envelopes but neither a channel nor a DM row is
    /// screened as a channel with no roster: no floor, nothing collected.
    #[tokio::test]
    async fn an_unknown_conversation_is_never_due() {
        let conn = conn().await;
        exec(&conn, &envelopes_sql("ghost", 3, |_| 1)).await;
        let screened = gc_candidates(&conn, STALE).await.unwrap();
        assert_eq!(
            screened,
            vec![GcCandidate {
                id: "ghost".into(),
                is_dm: false,
                min_seq: 1,
                floor: None
            }]
        );
    }

    /// A random roster: users with several devices in assorted states, in
    /// channels, DMs and unknown conversations, watermarks at assorted seqs and
    /// report ages. Deterministic in `seed`.
    async fn random_fixture(conn: &Connection, seed: u64) {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut sql = String::new();
        let users = 6;
        let mut devices: Vec<(String, String)> = Vec::new();
        for u in 0..users {
            for d in 0..rng.gen_range(0..=3) {
                let state = match rng.gen_range(0..10) {
                    0 => "revoked",
                    1 => "uncertified",
                    _ => "ok",
                };
                let (user, device) = (format!("u{u}"), format!("u{u}-d{d}"));
                sql.push_str(&device_sql(&user, &device, state));
                devices.push((user, device));
            }
        }
        for c in 0..30 {
            let kind = rng.gen_range(0..20);
            let (conv, is_dm) = match kind {
                0 => (format!("x{c}"), false),
                1..=9 => (format!("dm{c}"), true),
                _ => (format!("ch{c}"), false),
            };
            let n = rng.gen_range(1..=6);
            if kind != 0 {
                sql.push_str(&conversation_sql(&conv, is_dm));
                for u in 0..users {
                    if rng.gen_bool(0.5) {
                        sql.push_str(&member_sql(&conv, &format!("u{u}"), is_dm));
                    }
                }
            }
            let days: Vec<u32> = (0..n).map(|_| rng.gen_range(1..=28)).collect();
            sql.push_str(&envelopes_sql(&conv, n, |i| days[i - 1]));
            // Watermarks for any device, member or not.
            for (user, device) in &devices {
                if rng.gen_bool(0.75) {
                    let seq = rng.gen_range(0..=(n as i64 + 1));
                    let reported = match rng.gen_range(0..10) {
                        0 => "NULL",
                        1 => "datetime('now', '-2 years')",
                        _ => "datetime('now')",
                    };
                    sql.push_str(&watermark_sql(&conv, user, device, seq, reported));
                }
            }
        }
        exec(conn, &sql).await;
    }

    /// On generated rosters: the screen covers every conversation holding
    /// envelopes, with the probe's kind and the canonical floor, and the
    /// canonical DELETE removes something exactly where the screen says it is due.
    #[tokio::test]
    async fn the_screen_lets_through_every_conversation_the_delete_would_collect() {
        let mut due_seen = 0;
        let mut held_seen = 0;
        for seed in 0..60 {
            let conn = conn().await;
            random_fixture(&conn, seed).await;
            let mut all = strings(&conn, "SELECT DISTINCT conversation_id FROM message_envelope").await;
            all.sort();
            let screened = gc_candidates(&conn, STALE).await.unwrap();
            let mut ids: Vec<String> = screened.iter().map(|c| c.id.clone()).collect();
            ids.sort();
            assert_eq!(ids, all, "seed {seed}: the screen must cover every conversation");
            for c in &screened {
                assert_eq!(c.is_dm, probe_is_dm(&conn, &c.id).await, "seed {seed} {}", c.id);
                assert_eq!(
                    c.floor,
                    canonical_floor(&conn, &c.id, c.is_dm).await,
                    "seed {seed} {}: the screen's floor drifted from the DELETE's",
                    c.id
                );
                cleanup_conversation_envelopes(&conn, &c.id, c.is_dm, STALE)
                    .await
                    .unwrap();
                let removed = conn.changes() > 0;
                assert!(
                    !removed || c.is_due(),
                    "seed {seed} {}: the DELETE collected from a conversation the screen skipped: {c:?}",
                    c.id
                );
                assert!(
                    removed || !c.is_due(),
                    "seed {seed} {}: screened in, but the DELETE collected nothing: {c:?}",
                    c.id
                );
                if removed {
                    due_seen += 1;
                } else {
                    held_seen += 1;
                }
            }
        }
        // The generator must exercise both outcomes, or the test proves little.
        assert!(due_seen > 50 && held_seen > 50, "due {due_seen}, held {held_seen}");
    }

    /// The old walk and the new sweep, each on its own copy of the same
    /// generated database, leave the same envelopes and the same snapshot.
    #[tokio::test]
    async fn the_set_based_sweep_ends_where_the_per_conversation_sweep_did() {
        for seed in 100..140 {
            let (old, new) = (conn().await, conn().await);
            random_fixture(&old, seed).await;
            random_fixture(&new, seed).await;
            let old_metrics = per_conversation_sweep(&old).await;
            let report = sweep_envelope_gc(&new, STALE).await.unwrap();
            let left = "SELECT id FROM message_envelope ORDER BY id";
            assert_eq!(strings(&old, left).await, strings(&new, left).await, "seed {seed}");
            assert_eq!(old_metrics, report.metrics, "seed {seed}");
            assert!(report.collected <= report.visited);
        }
    }

    /// The screen reads `message_envelope` once, through an index, and reaches
    /// every roster table by index lookups: no full read of a roster table.
    #[tokio::test]
    async fn the_screen_reads_rosters_by_index() {
        let conn = conn().await;
        let mut rows = conn
            .query(
                &format!("EXPLAIN QUERY PLAN {}", GC_CANDIDATES_SQL.as_str()),
                libsql::params![STALE.to_string()],
            )
            .await
            .unwrap();
        let mut details = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            details.push(row.get::<String>(3).unwrap());
        }
        let plan = details.join(" | ");
        let scans: Vec<&String> = details
            .iter()
            .filter(|d| d.starts_with("SCAN ") && !d.starts_with("SCAN k") && !d.starts_with("SCAN cand"))
            .collect();
        assert_eq!(
            scans.len(),
            1,
            "only message_envelope may be scanned, once. Plan:\n  {plan}"
        );
        assert!(
            scans[0].starts_with("SCAN message_envelope USING COVERING INDEX idx_envelope_conv_seq"),
            "message_envelope must be read through its (conversation_id, seq) index alone, \
             never row by row. Plan:\n  {plan}"
        );
    }
}
