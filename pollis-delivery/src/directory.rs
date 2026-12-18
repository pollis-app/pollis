//! The directory and conversation READ handlers (#987).
//!
//! Moved off the client (#987), behind the same authz predicate as each table's write half.
//!
//! Two rules hold throughout:
//!
//! **Non-membership is data, not an error:** `authorized: false` with empty payloads, never an oracle.
//!
//! **`user_groups` / `user_dms` are retired (#1085);** all derives from `group_member` / `dm_channel_member`.

use axum::{
    extract::State,
    response::Response,
};
use std::collections::HashMap;

use libsql::Connection;

use crate::error::AppError;
use crate::groups::group_role;
use crate::reads::authed_user;
use crate::writes::{bad_request, ok_response, RawRequest};
use crate::AppState;
use crate::util::{BIND_CHUNK, placeholders};

pub use pollis_api::directory::*;

/// Cap on how many groups one [`members`] call may name.
const MAX_GROUPS: usize = 128;

/// POST `/v1/conversations/catch-up` — resolve a conversation to its MLS group,
/// enumerate what that group backs, and optionally return the envelopes this
/// device has not fetched.
pub async fn catch_up(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: CatchUpBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    // The device half comes from the verified signature (#2160): the owed cursors and the
    // pending Welcomes are keyed on it, as on their own endpoints.
    let who = match crate::reads::reader(
        &state,
        &req,
        parsed.user_id.as_deref(),
        Some(parsed.device_id.as_deref().unwrap_or_default()),
    )
    .await?
    {
        Ok(r) => r,
        Err(resp) => return Ok(resp),
    };
    // With auth on, a body naming a DIFFERENT user is a 403, as `authed_user` refuses it.
    if let Some(claimed) = parsed.user_id.as_deref() {
        if state.require_auth && !claimed.is_empty() && claimed != who.user_id {
            return Ok(axum::response::IntoResponse::into_response(crate::error::AuthRejection::Forbidden));
        }
    }
    let answer = catch_up_answer(&state, &who.user_id, &who.device_id, &parsed).await?;
    Ok(ok_response::<CatchUpBody>(answer))
}

/// The `/v1/conversations/catch-up` answer for one authenticated user; shared
/// with `/v1/push/fetch` (#1804).
///
/// `device_id` is the verified signing device when the DS enforces auth.
pub(crate) async fn catch_up_answer(
    state: &AppState,
    who: &str,
    device_id: &str,
    parsed: &CatchUpBody,
) -> Result<CatchUpResponse, AppError> {
    let who = who.to_string();
    let device_id = device_id.to_string();

    let conn = state.db.conn().await?;
    // The owed cursors first (#2160), so the envelope read below starts past them.
    let advanced = Some(apply_advances(&conn, state.require_auth, &who, &device_id, &parsed.advance).await);

    // Three round trips, in this order (#2181): (1) everything the main DB
    // decides first, in one read; (2) the log head; (3) the envelopes.
    let first = catch_up_probe(&conn, &parsed.conversation_id, &who).await?;
    let unauthorized = |mls_group_id: String, kind: ConversationKind| CatchUpResponse {
        authorized: false,
        mls_group_id,
        kind,
        conversation_ids: Vec::new(),
        envelopes: Vec::new(),
        dm: None,
        roster: Vec::new(),
        head: None,
        membership_version: None,
        pending: None,
        group_info_head: None,
        blocked: None,
        advanced,
        ingest: None,
        group_id: None,
    };
    let Some((mls_group_id, kind)) = first.resolved else {
        // Unknown id: unauthorized, never invented.
        return Ok(unauthorized(parsed.conversation_id.clone(), ConversationKind::Group));
    };

    // Authorization decides before any envelope query is sent; nothing else
    // the first read found leaves this function for a non-member.
    if !first.member {
        return Ok(unauthorized(mls_group_id, kind));
    }
    // #2555: nor for a device whose build cannot show the secret channel.
    if kind == ConversationKind::Channel
        && mls_group_id == parsed.conversation_id
        && !crate::secret_channels::device_capable(&conn, &who, &device_id).await?
    {
        return Ok(unauthorized(mls_group_id, kind));
    }

    let conversation_ids = match kind {
        ConversationKind::Dm => vec![mls_group_id.clone()],
        _ => first.channel_ids,
    };

    // The log head is read BEFORE the envelopes (#1041), so the client bounds its replay to `head`.
    let mut pending = None;
    let mut group_info_head = None;
    let (head, envelopes) = if parsed.want_envelopes {
        let log_read = async {
            let log = state.log_db.conn().await?;
            match parsed.pending_in_suite {
                Some(_) => head_and_pending(&log, &mls_group_id, &who, &device_id).await,
                None => {
                    let (generation, epoch) = crate::commit::head(&log, &mls_group_id).await?;
                    Ok(LogRead { head: LogHead { generation, epoch }, welcome_pending: false, group_info_head: None })
                }
            }
        };
        // The pool size rides alongside, best-effort, as the Welcome drain reports it (#1412).
        let pool = async {
            match parsed.pending_in_suite {
                Some(suite) => crate::account_reads::key_package_pool(state, &who, &device_id, suite).await,
                None => (None, None),
            }
        };
        let (log_read, (unclaimed_key_packages, has_last_resort_key_package)) =
            tokio::join!(log_read, pool);
        let log_read = log_read?;
        if parsed.pending_in_suite.is_some() {
            pending = Some(DevicePending {
                welcome_pending: log_read.welcome_pending,
                unclaimed_key_packages,
                has_last_resort_key_package,
            });
            group_info_head = log_read.group_info_head;
        }
        let envelopes = fetch_envelopes(&conn, &conversation_ids, &who, &device_id).await?;
        (Some(log_read.head), envelopes)
    } else {
        (None, Vec::new())
    };

    let dm = if parsed.want_dm && kind == ConversationKind::Dm {
        dm_channel(&conn, &mls_group_id).await?
    } else {
        None
    };

    // The send's block gate (#2160), over the members just read, by the one block predicate.
    let blocked = match (&dm, parsed.want_blocked) {
        (Some(dm), true) => {
            let others: Vec<String> = dm
                .members
                .iter()
                .map(|m| m.user_id.clone())
                .filter(|id| id != &who)
                .collect();
            Some(!blocked_among(&conn, &who, &others).await?.is_empty())
        }
        _ => None,
    };

    let roster = if parsed.want_roster {
        desired_roster(&conn, &mls_group_id).await?
    } else {
        Vec::new()
    };

    let membership_version = if parsed.want_membership_version {
        Some(first.membership_version)
    } else {
        None
    };

    // Where the group's imported records stand (#1180), for a group's catch-up only: a
    // secret channel's are its group's (#2555), the ones the caller may read.
    let ingest_group = first.owning_group.clone().unwrap_or_else(|| mls_group_id.clone());
    let ingest = if parsed.want_envelopes && kind != ConversationKind::Dm {
        crate::ingest::ingest_head_for(&conn, &ingest_group, Some(&who)).await?
    } else {
        None
    };

    Ok(CatchUpResponse {
        authorized: true,
        mls_group_id,
        kind,
        conversation_ids,
        envelopes,
        dm,
        roster,
        head,
        membership_version,
        pending,
        group_info_head,
        blocked,
        advanced,
        ingest,
        group_id: first.owning_group,
    })
}

/// Apply the owed cursors a catch-up carries (#2160), each through
/// [`crate::messages::apply_advance_watermark`], the watermark endpoint's own write: the same
/// identity rule, membership check and `MAX` upsert, so one carried here and one posted there
/// cannot differ. A refusal (not a member any more, a bad value) counts as processed, as the
/// endpoint's answer would end it; a database error stops the list, so what follows stays owed.
/// Returns how many were processed, from the front.
async fn apply_advances(
    conn: &Connection,
    require_auth: bool,
    who: &str,
    device_id: &str,
    advances: &[WatermarkAdvance],
) -> u32 {
    let authed = require_auth.then_some((who, device_id));
    let mut processed = 0u32;
    for advance in advances.iter().take(MAX_ADVANCES) {
        let body = crate::messages::carried_watermark_body(advance, who);
        if let Err(e) = crate::messages::apply_advance_watermark(conn, authed, &body).await {
            tracing::warn!("catch-up: an owed watermark was not applied: {e}");
            break;
        }
        processed += 1;
    }
    processed
}

/// What the catch-up's one log read answers (#2160).
struct LogRead {
    head: LogHead,
    welcome_pending: bool,
    group_info_head: Option<GroupInfoHead>,
}

/// The head ([`crate::commit::HEAD_COLUMNS`]), whether a Welcome is pending for this device
/// anywhere ([`crate::reads::PENDING_WELCOME_WHERE`], the drain's own selection) and the
/// GroupInfo's position, in ONE statement, so all three are one snapshot of the log: a commit
/// that added this device and the Welcome it wrote are seen together or not at all.
async fn head_and_pending(
    log: &Connection,
    mls_group_id: &str,
    user_id: &str,
    device_id: &str,
) -> anyhow::Result<LogRead> {
    let sql = format!(
        "SELECT {head}, \
                EXISTS (SELECT 1 FROM mls_welcome WHERE {welcome}), \
                (SELECT generation FROM mls_group_info WHERE conversation_id = :head_cid), \
                (SELECT epoch FROM mls_group_info WHERE conversation_id = :head_cid) \
         FROM {from}",
        head = crate::commit::HEAD_COLUMNS,
        welcome = crate::reads::PENDING_WELCOME_WHERE,
        from = crate::commit::HEAD_FROM,
    );
    let mut rows = log
        .query(
            &sql,
            libsql::named_params! {
                ":head_cid": mls_group_id.to_string(),
                ":welcome_user": user_id.to_string(),
                ":welcome_device": device_id.to_string(),
            },
        )
        .await?;
    let row = rows
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("catch-up log read returned no row"))?;
    let (generation, epoch) = crate::commit::head_from_row(&row, 0)?;
    let group_info_head = match (row.get::<Option<i64>>(3)?, row.get::<Option<i64>>(4)?) {
        (Some(generation), Some(epoch)) => Some(GroupInfoHead { generation, epoch }),
        _ => None,
    };
    Ok(LogRead {
        head: LogHead { generation, epoch },
        welcome_pending: row.get::<i64>(2)? != 0,
        group_info_head,
    })
}

/// The user ids that SHOULD have a leaf in this conversation's MLS tree.
///
/// `group_member` plus pending `group_invite` invitees, falling back to
/// `dm_channel_member` when neither yields anything (a DM has no group rows).
/// Pending invitees are included so their devices get a Welcome at invite time.
///
/// THE definition of "desired roster": `reconcile` and `migrate` must never disagree.
pub async fn desired_roster(conn: &Connection, conversation_id: &str) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let push = |id: String, out: &mut Vec<String>| {
        if !out.contains(&id) {
            out.push(id);
        }
    };

    // A secret channel (#2555): its own members, each still in the group. Never
    // the group's other members or invitees.
    if is_secret_channel(conn, conversation_id).await? {
        let mut rows = conn
            .query(
                "SELECT scm.user_id FROM secret_channel_member scm \
                 JOIN channels c ON c.id = scm.channel_id \
                 JOIN group_member gm ON gm.group_id = c.group_id AND gm.user_id = scm.user_id \
                 WHERE scm.channel_id = ?1 ORDER BY scm.added_at, scm.user_id",
                libsql::params![conversation_id.to_string()],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            push(row.get::<String>(0)?, &mut out);
        }
        return Ok(out);
    }

    let mut rows = conn
        .query(
            "SELECT user_id FROM group_member WHERE group_id = ?1 \
             UNION \
             SELECT invitee_id FROM group_invite WHERE group_id = ?1",
            libsql::params![conversation_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        push(row.get::<String>(0)?, &mut out);
    }
    drop(rows);

    if out.is_empty() {
        let mut rows = conn
            .query(
                "SELECT user_id FROM dm_channel_member WHERE dm_channel_id = ?1",
                libsql::params![conversation_id.to_string()],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            push(row.get::<String>(0)?, &mut out);
        }
    }
    Ok(out)
}

/// The roster-departure counter for an MLS group (#1874); 0 when never bumped.
pub async fn membership_version(conn: &Connection, mls_group_id: &str) -> anyhow::Result<i64> {
    let mut rows = conn
        .query(
            "SELECT version FROM conversation_membership_version WHERE conversation_id = ?1",
            libsql::params![mls_group_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get(0)?,
        None => 0,
    })
}

/// Record that an account or device left `mls_group_id`'s roster (#1874), so
/// every sender re-checks its tree before it next seals there.
pub async fn bump_membership_version(conn: &Connection, mls_group_id: &str) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO conversation_membership_version (conversation_id, version) VALUES (?1, 1) \
         ON CONFLICT(conversation_id) DO UPDATE SET \
             version = version + 1, updated_at = datetime('now')",
        libsql::params![mls_group_id.to_string()],
    )
    .await?;
    Ok(())
}

/// True when `id` names a secret channel (#2555), its own MLS group.
pub async fn is_secret_channel(conn: &Connection, id: &str) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT 1 FROM channels WHERE id = ?1 AND visibility = 'secret'",
            libsql::params![id.to_string()],
        )
        .await?;
    Ok(rows.next().await?.is_some())
}

/// The MLS groups `user_id` is in: every group, DM and secret channel. Read
/// BEFORE the membership rows go, for [`bump_membership_version`].
pub async fn mls_groups_of(conn: &Connection, user_id: &str) -> anyhow::Result<MlsGroupsOf> {
    let mut out = MlsGroupsOf {
        secret_channels: crate::secret_channels::secret_channels_of(conn, user_id, None).await?,
        ..MlsGroupsOf::default()
    };
    let mut rows = conn
        .query(
            "SELECT group_id FROM group_member WHERE user_id = ?1",
            libsql::params![user_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        out.groups.push(row.get::<String>(0)?);
    }
    drop(rows);
    let mut rows = conn
        .query(
            "SELECT dm_channel_id FROM dm_channel_member WHERE user_id = ?1",
            libsql::params![user_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        out.dms.push(row.get::<String>(0)?);
    }
    Ok(out)
}

/// What [`mls_groups_of`] found, split by kind: the wake-up payload differs.
#[derive(Debug, Default, Clone)]
pub struct MlsGroupsOf {
    pub groups: Vec<String>,
    pub dms: Vec<String>,
    /// Secret channels (#2555): conversation-keyed rooms, like a DM's.
    pub secret_channels: Vec<String>,
}

impl MlsGroupsOf {
    pub fn all(&self) -> impl Iterator<Item = &String> {
        self.groups
            .iter()
            .chain(self.dms.iter())
            .chain(self.secret_channels.iter())
    }
}

/// [`bump_membership_version`] for every MLS group `user_id` is in.
pub async fn bump_membership_versions_of(conn: &Connection, user_id: &str) -> anyhow::Result<()> {
    for id in mls_groups_of(conn, user_id).await?.all() {
        bump_membership_version(conn, id).await?;
    }
    Ok(())
}

/// Resolve an id in the shared conversation namespace to `(mls_group_id, kind)`.
///
/// A public `channels` row maps to its group, a secret one (#2555) and a
/// `dm_channel` are their own group, a `groups` row is direct.
pub async fn resolve_conversation(
    conn: &Connection,
    id: &str,
) -> anyhow::Result<Option<(String, ConversationKind)>> {
    // One round trip (#1960); the precedence is unchanged: channel, then DM, then group.
    let mut rows = conn
        .query(
            &format!("SELECT {RESOLVE_COLUMNS}"),
            libsql::named_params! { ":resolve_id": id.to_string() },
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    decode_resolved(&row, 0, id)
}

/// The three columns [`resolve_conversation`] reads for the id bound as
/// `:resolve_id`, for statements that fold it into a larger read (the send
/// path, #2180; catch-up, #2181). Decode them with [`decode_resolved`].
pub(crate) const RESOLVE_COLUMNS: &str = "(SELECT CASE WHEN visibility = 'secret' THEN id ELSE group_id END \
       FROM channels WHERE id = :resolve_id), \
     EXISTS (SELECT 1 FROM dm_channel WHERE id = :resolve_id), \
     EXISTS (SELECT 1 FROM groups WHERE id = :resolve_id)";

/// The MLS group of the id bound as `:resolve_id`, as SQL: a public channel's
/// owning group, otherwise the id itself (what [`resolve_conversation`] answers
/// for a secret channel, a DM and a group; an unknown id is refused before it
/// matters).
pub(crate) const RESOLVED_GROUP_SQL: &str =
    "COALESCE((SELECT CASE WHEN visibility = 'secret' THEN id ELSE group_id END \
               FROM channels WHERE id = :resolve_id), :resolve_id)";

/// [`RESOLVE_COLUMNS`] at `offset` in `row`, in their one precedence: channel,
/// then DM, then group.
pub(crate) fn decode_resolved(
    row: &libsql::Row,
    offset: i32,
    id: &str,
) -> anyhow::Result<Option<(String, ConversationKind)>> {
    if let Some(group_id) = row.get::<Option<String>>(offset)? {
        return Ok(Some((group_id, ConversationKind::Channel)));
    }
    if row.get::<i64>(offset + 1)? != 0 {
        return Ok(Some((id.to_string(), ConversationKind::Dm)));
    }
    if row.get::<i64>(offset + 2)? != 0 {
        return Ok(Some((id.to_string(), ConversationKind::Group)));
    }
    Ok(None)
}

/// What catch-up's first read decides, in one round trip (#2181).
struct CatchUpProbe {
    /// [`resolve_conversation`] of the requested id.
    resolved: Option<(String, ConversationKind)>,
    /// [`crate::writes::is_member`] of the caller in the RESOLVED MLS group.
    member: bool,
    /// The resolved group's channels, in the order `channels` yields them.
    channel_ids: Vec<String>,
    /// [`membership_version`] of the resolved group.
    membership_version: i64,
    /// The group owning the requested id when it is a channel (#2555).
    owning_group: Option<String>,
}

/// One statement of scalar subqueries over the shared definitions: the
/// resolve ([`RESOLVE_COLUMNS`], precedence channel, then DM, then group), the
/// membership predicate on the resolved group (`writes::member_predicate`, the
/// one `is_member` runs), the group's channel list and its membership version.
///
/// The membership version is now read before the head, the envelopes and the
/// roster, never after: an older or equal value only makes a sender re-check
/// its tree sooner (#1874).
async fn catch_up_probe(
    conn: &Connection,
    conversation_id: &str,
    user_id: &str,
) -> anyhow::Result<CatchUpProbe> {
    let sql = format!(
        "SELECT {RESOLVE_COLUMNS}, {member}, \
                (SELECT json_group_array(id) FROM channels \
                  WHERE (group_id = {group} AND visibility = 'public') \
                     OR (id = {group} AND visibility = 'secret')), \
                COALESCE((SELECT version FROM conversation_membership_version \
                          WHERE conversation_id = {group}), 0), \
                (SELECT group_id FROM channels WHERE id = :resolve_id)",
        member = crate::writes::member_predicate(RESOLVED_GROUP_SQL, ":user_id"),
        group = RESOLVED_GROUP_SQL,
    );
    let mut rows = conn
        .query(
            &sql,
            libsql::named_params! {
                ":resolve_id": conversation_id.to_string(),
                ":user_id": user_id.to_string(),
            },
        )
        .await?;
    let row = rows
        .next()
        .await?
        .ok_or_else(|| anyhow::anyhow!("catch-up probe returned no row"))?;
    let channels: String = row.get(4)?;
    Ok(CatchUpProbe {
        resolved: decode_resolved(&row, 0, conversation_id)?,
        member: row.get::<i64>(3)? != 0,
        channel_ids: serde_json::from_str(&channels)?,
        membership_version: row.get(5)?,
        owning_group: row.get::<Option<String>>(6)?,
    })
}

/// The envelope read for `conversations` conversations, as the production
/// code sends it, so `tests/envelope_query_plan.rs` EXPLAINs the real SQL.
///
/// Binds: `?1` user, `?2` device, then one conversation id each from `?3`.
///
/// Each conversation's watermark is inlined as a NON-correlated scalar
/// subquery on the watermark's primary key, so the range on
/// `idx_envelope_conv_seq` stays a bound seek (#875) and the watermark and the
/// envelopes are one snapshot. The outer `COALESCE(.., 0)` is load-bearing:
/// it maps BOTH a missing watermark row (a new device, a channel never
/// fetched) and a NULL `last_seq` to 0, i.e. fetch everything; without it
/// `seq > NULL` would match nothing and the device would never be delivered
/// to (#1087).
#[doc(hidden)]
pub fn envelope_fetch_sql(conversations: usize) -> String {
    let clauses: Vec<String> = (0..conversations)
        .map(|i| {
            let k = i + 3;
            format!(
                "(conversation_id = ?{k} AND seq > COALESCE(\
                    (SELECT last_seq FROM conversation_watermark \
                      WHERE conversation_id = ?{k} AND user_id = ?1 AND device_id = ?2), 0))"
            )
        })
        .collect();
    // `rowid` is the order this DS accepted the envelopes in, ACROSS the
    // group's conversations — see `EnvelopeWire::arrival`.
    format!(
        "SELECT conversation_id, id, sender_id, ciphertext, reply_to_id, \
                target_message_id, sent_at, type, seq, rowid \
         FROM message_envelope \
         WHERE {} \
         ORDER BY conversation_id ASC, seq ASC",
        clauses.join(" OR ")
    )
}

/// [`fetch_envelopes`] for ONE conversation — the production delivery query,
/// exposed so tests assert against the real predicate instead of a copy of it.
#[cfg(test)]
pub(crate) async fn envelopes_for_conversations(
    conn: &Connection,
    conversation_ids: &[String],
    user_id: &str,
    device_id: &str,
) -> anyhow::Result<Vec<EnvelopeWire>> {
    fetch_envelopes(conn, conversation_ids, user_id, device_id).await
}

#[cfg(test)]
pub(crate) async fn envelopes_for_device(
    conn: &Connection,
    conversation_id: &str,
    user_id: &str,
    device_id: &str,
) -> anyhow::Result<Vec<EnvelopeWire>> {
    fetch_envelopes(conn, &[conversation_id.to_string()], user_id, device_id).await
}

async fn fetch_envelopes(
    conn: &Connection,
    conversation_ids: &[String],
    user_id: &str,
    device_id: &str,
) -> anyhow::Result<Vec<EnvelopeWire>> {
    let mut out = Vec::new();
    // One read per chunk, its watermarks inlined (see `envelope_fetch_sql`).
    // The chunk is half the bind budget, as when each conversation bound its
    // id and its watermark.
    for chunk in conversation_ids.chunks(BIND_CHUNK / 2) {
        let mut params: Vec<libsql::Value> = Vec::with_capacity(chunk.len() + 2);
        params.push(user_id.to_string().into());
        params.push(device_id.to_string().into());
        for cid in chunk {
            params.push(cid.clone().into());
        }
        let mut rows = conn.query(&envelope_fetch_sql(chunk.len()), params).await?;
        while let Some(row) = rows.next().await? {
            out.push(EnvelopeWire {
                conversation_id: row.get(0)?,
                id: row.get(1)?,
                sender_id: row.get(2)?,
                ciphertext: row.get(3)?,
                reply_to_id: row.get(4)?,
                target_message_id: row.get(5)?,
                sent_at: row.get(6)?,
                kind: row.get(7)?,
                seq: row.get::<Option<i64>>(8).ok().flatten(),
                arrival: row.get::<Option<i64>>(9).ok().flatten(),
            });
        }
    }
    Ok(out)
}

/// One DM channel with its members. The caller's membership is already
/// established by the time this runs.
async fn dm_channel(
    conn: &Connection,
    dm_channel_id: &str,
) -> anyhow::Result<Option<DmChannelWire>> {
    let mut rows = conn
        .query(
            "SELECT id, created_by, created_at FROM dm_channel WHERE id = ?1",
            libsql::params![dm_channel_id.to_string()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let (id, created_by, created_at): (String, String, String) =
        (row.get(0)?, row.get(1)?, row.get(2)?);
    drop(rows);
    Ok(Some(DmChannelWire {
        members: dm_members(conn, &id).await?,
        id,
        created_by,
        created_at,
    }))
}

/// POST `/v1/messages/lookup` — which conversation an envelope belongs to.
///
/// `None` for both "no such envelope" and "not a member": no existence oracle.
pub async fn message_lookup(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: MessageLookupBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    let conn = state.db.conn().await?;
    let conversation_id = if parsed.message_id.is_empty() {
        None
    } else {
        envelope_conversation(&conn, &parsed.message_id, &who).await?
    };

    // Reactions are gated per row on the same membership.
    let reactions = visible_reactions(&conn, &parsed.reactions_for, &who).await?;

    Ok(ok_response::<MessageLookupBody>(MessageLookupResponse {
        conversation_id,
        reactions,
    }))
}

/// The conversation an envelope belongs to, or `None` when it does not exist OR
/// the caller is not a member of it.
async fn envelope_conversation(
    conn: &Connection,
    message_id: &str,
    user_id: &str,
) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT conversation_id FROM message_envelope WHERE id = ?1 AND type = 'message'",
            libsql::params![message_id.to_string()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let cid: String = row.get(0)?;
    drop(rows);
    if crate::writes::is_member(conn, &cid, user_id).await? {
        Ok(Some(cid))
    } else {
        Ok(None)
    }
}

/// The reactions on each of `message_ids` that `user_id` may see, grouped by
/// emoji in insertion order: one entry per requested id that has any, in
/// request order.
///
/// Visible to members of the conversation it was gated against (#1433), or the envelope's.
///
/// Per row: one declared against another conversation shows only to that one's members.
///
/// One statement per [`BIND_CHUNK`] ids, the gate folded in (#2232): a
/// 200-id page was ~600 serial reads, one envelope, membership and reaction
/// read per id.
pub async fn visible_reactions(
    conn: &Connection,
    message_ids: &[String],
    user_id: &str,
) -> anyhow::Result<Vec<MessageReactions>> {
    // Each id read once, so a repeat in another chunk cannot double its rows.
    let mut unique: Vec<&String> = Vec::with_capacity(message_ids.len());
    let mut seen = std::collections::HashSet::with_capacity(message_ids.len());
    for id in message_ids {
        if seen.insert(id.as_str()) {
            unique.push(id);
        }
    }
    let mut by_id: HashMap<String, Vec<ReactionWire>> = HashMap::new();
    for chunk in unique.chunks(BIND_CHUNK) {
        let mut params: Vec<(String, libsql::Value)> = Vec::with_capacity(chunk.len() + 1);
        params.push((":user_id".to_string(), user_id.to_string().into()));
        let mut names = Vec::with_capacity(chunk.len());
        for (i, id) in chunk.iter().enumerate() {
            let name = format!(":m{i}");
            params.push((name.clone(), (*id).clone().into()));
            names.push(name);
        }
        let mut rows = conn
            .query(
                &visible_reactions_sql(&names.join(",")),
                libsql::params::Params::Named(params),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let (message_id, emoji, reactor): (String, String, String) =
                (row.get(0)?, row.get(1)?, row.get(2)?);
            let out = by_id.entry(message_id).or_default();
            match out.iter_mut().find(|r| r.emoji == emoji) {
                Some(existing) => existing.user_ids.push(reactor),
                None => out.push(ReactionWire {
                    emoji,
                    user_ids: vec![reactor],
                }),
            }
        }
    }
    Ok(message_ids
        .iter()
        .filter_map(|id| {
            by_id.get(id).map(|reactions| MessageReactions {
                message_id: id.clone(),
                reactions: reactions.clone(),
            })
        })
        .collect())
}

/// The visible reaction rows on the messages named by `ids` (named
/// parameters), per message in `created_at` order.
///
/// The gate: a row declared against a conversation shows to that
/// conversation's members; an undeclared (legacy) row to the members of its
/// envelope's conversation, and to no one once the envelope is gone. The same
/// predicate as [`crate::writes::is_member`].
///
/// Public so `tests/reaction_lookup_batch.rs` EXPLAINs the real SQL.
#[doc(hidden)]
pub fn visible_reactions_sql(ids: &str) -> String {
    format!(
        "SELECT r.message_id, r.emoji, r.user_id FROM message_reaction r \
         LEFT JOIN message_envelope e ON e.id = r.message_id AND e.type = 'message' \
         WHERE r.message_id IN ({ids}) AND {member} \
         ORDER BY r.message_id, r.created_at ASC",
        member = crate::writes::member_predicate(
            "COALESCE(r.conversation_id, e.conversation_id)",
            ":user_id"
        ),
    )
}

/// POST `/v1/directory/bootstrap` — the whole sidebar, actor-scoped, in one
/// request.
pub async fn bootstrap(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: DirectoryBootstrapBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    let conn = state.db.conn().await?;
    Ok(ok_response::<DirectoryBootstrapBody>(
        DirectoryBootstrapResponse {
            groups: groups_with_channels(&conn, &who, parsed.secret_channels).await?,
            dms: dm_channels(&conn, &who, true).await?,
            dm_requests: dm_channels(&conn, &who, false).await?,
            pending_invites: pending_invites(&conn, &who).await?,
            blocks: blocked_users(&conn, &who).await?,
            preferences: preferences(&conn, &who).await?,
        },
    ))
}

/// Every group the caller belongs to, each carrying its channels (in display
/// order, #2031), its categories and the caller's role. One `LEFT JOIN` so a
/// group with no channels still appears.
///
/// `secret`: the caller's client knows secret channels (#2555). Then the
/// secret channels it is in are listed among the others, and an admin's
/// groups carry the ones it is not in, as policy allows. Without it, public
/// channels only.
pub async fn groups_with_channels(
    conn: &Connection,
    user_id: &str,
    secret: bool,
) -> anyhow::Result<Vec<GroupWithChannelsWire>> {
    let sql = format!(
        "SELECT g.id, g.name, g.description, g.owner_id, g.created_at, \
                c.id, c.group_id, c.name, c.description, c.channel_type, gm.role, cc.id, c.slug, \
                c.visibility \
         FROM groups g \
         JOIN group_member gm ON gm.group_id = g.id \
         LEFT JOIN channels c ON c.group_id = g.id AND {visible} \
         LEFT JOIN channel_category cc ON {CATEGORY_JOIN} \
         WHERE gm.user_id = ?1 \
         ORDER BY g.created_at, g.id, {CHANNEL_ORDER_SQL}",
        visible = crate::secret_channels::visible_channel_sql("c", "?1", secret),
    );
    let mut rows = conn.query(&sql, libsql::params![user_id.to_string()]).await?;

    let mut out: Vec<GroupWithChannelsWire> = Vec::new();
    while let Some(row) = rows.next().await? {
        let group_id: String = row.get(0)?;
        let channel_id: Option<String> = row.get(5)?;
        let channel = match channel_id {
            Some(cid) => Some(ChannelWire {
                id: cid,
                group_id: row.get(6)?,
                name: row.get(7)?,
                description: row.get(8)?,
                channel_type: row
                    .get::<Option<String>>(9)?
                    .unwrap_or_else(|| "text".to_string()),
                slug: row.get(12)?,
                category_id: row.get(11)?,
                visibility: row
                    .get::<Option<String>>(13)?
                    .unwrap_or_else(pollis_api::directory::public_visibility),
            }),
            None => None,
        };
        match out.iter_mut().find(|g| g.group.id == group_id) {
            Some(existing) => {
                if let Some(c) = channel {
                    existing.channels.push(c);
                }
            }
            None => out.push(GroupWithChannelsWire {
                group: GroupWire {
                    id: group_id,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    owner_id: row.get(3)?,
                    created_at: row.get(4)?,
                },
                channels: channel.into_iter().collect(),
                role: row.get(10)?,
                categories: Vec::new(),
                hidden_secret_channels: Vec::new(),
            }),
        }
    }
    drop(rows);
    if secret {
        for g in out.iter_mut().filter(|g| g.role == "admin") {
            g.hidden_secret_channels =
                crate::secret_channels::hidden_from_admin(conn, &g.group.id, user_id).await?;
        }
    }

    // Every category of every one of those groups, in one read.
    let mut rows = conn
        .query(
            "SELECT cc.id, cc.group_id, cc.name FROM channel_category cc \
             JOIN group_member gm ON gm.group_id = cc.group_id \
             WHERE gm.user_id = ?1 \
             ORDER BY cc.group_id, cc.position",
            libsql::params![user_id.to_string()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let category = ChannelCategoryWire {
            id: row.get(0)?,
            group_id: row.get(1)?,
            name: row.get(2)?,
        };
        if let Some(g) = out.iter_mut().find(|g| g.group.id == category.group_id) {
            g.categories.push(category);
        }
    }
    Ok(out)
}

/// The caller's DMs, `accepted = true` for the sidebar list and `false` for the
/// request list.
///
/// The block filter is deliberately ASYMMETRIC: a blocked user sees no sign of the block.
pub async fn dm_channels(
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

    // Every listed DM's members in one read per BIND_CHUNK shells (#2183), not
    // one per DM. Only shells that passed the filters above are named, so the
    // caller's membership and the block filter carry over unchanged.
    let ids: Vec<&String> = shells.iter().map(|(id, _, _)| id).collect();
    let mut by_dm = dm_members_of(conn, &ids).await?;

    let mut out = Vec::with_capacity(shells.len());
    for (id, created_by, created_at) in shells {
        let members = by_dm.remove(&id).unwrap_or_default();
        out.push(DmChannelWire {
            id,
            created_by,
            created_at,
            members,
        });
    }
    Ok(out)
}

/// One DM as `/v1/dm/create` answers with it.
pub async fn dm_row(
    conn: &Connection,
    dm_id: &str,
    existing: bool,
) -> anyhow::Result<Option<pollis_api::profile::CreatedDm>> {
    let mut rows = conn
        .query(
            "SELECT id, created_by, created_at FROM dm_channel WHERE id = ?1",
            libsql::params![dm_id.to_string()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let (id, created_by, created_at): (String, String, String) =
        (row.get(0)?, row.get(1)?, row.get(2)?);
    drop(rows);
    let members = dm_members(conn, &id)
        .await?
        .into_iter()
        .map(|m| pollis_api::profile::DmMember {
            user_id: m.user_id,
            username: m.username,
            preferred_name: m.preferred_name,
            avatar_url: m.avatar_url,
            accepted_at: m.accepted_at,
        })
        .collect();
    Ok(Some(pollis_api::profile::CreatedDm::Ok {
        id,
        created_by,
        created_at,
        members,
        existing,
    }))
}

pub async fn dm_members(conn: &Connection, dm_id: &str) -> anyhow::Result<Vec<DmMemberWire>> {
    let mut rows = conn
        .query(
            "SELECT dcm.user_id, u.username, u.avatar_url, dcm.added_by, dcm.added_at, \
                    dcm.accepted_at, u.preferred_name \
             FROM dm_channel_member dcm \
             LEFT JOIN users u ON u.id = dcm.user_id \
             WHERE dcm.dm_channel_id = ?1",
            libsql::params![dm_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(dm_member_wire(&row, 0)?);
    }
    Ok(out)
}

/// One member row, its seven columns starting at `at`, in [`dm_members`]' order.
fn dm_member_wire(row: &libsql::Row, at: i32) -> anyhow::Result<DmMemberWire> {
    Ok(DmMemberWire {
        user_id: row.get(at)?,
        username: row.get(at + 1)?,
        avatar_url: row.get(at + 2)?,
        added_by: row.get(at + 3)?,
        added_at: row.get(at + 4)?,
        accepted_at: row.get(at + 5)?,
        preferred_name: row.get(at + 6)?,
    })
}

/// [`dm_members`] for many DMs at once, keyed by DM id. The explicit
/// `ORDER BY` is the primary key's order, the order [`dm_members`] returns.
async fn dm_members_of(
    conn: &Connection,
    dm_ids: &[&String],
) -> anyhow::Result<HashMap<String, Vec<DmMemberWire>>> {
    let mut out: HashMap<String, Vec<DmMemberWire>> = HashMap::new();
    for chunk in dm_ids.chunks(BIND_CHUNK) {
        let sql = format!(
            "SELECT dcm.dm_channel_id, dcm.user_id, u.username, u.avatar_url, dcm.added_by, \
                    dcm.added_at, dcm.accepted_at, u.preferred_name \
             FROM dm_channel_member dcm \
             LEFT JOIN users u ON u.id = dcm.user_id \
             WHERE dcm.dm_channel_id IN ({}) \
             ORDER BY dcm.dm_channel_id, dcm.user_id",
            placeholders(chunk.len(), 1)
        );
        let params: Vec<libsql::Value> = chunk.iter().map(|id| (*id).clone().into()).collect();
        let mut rows = conn.query(&sql, params).await?;
        while let Some(row) = rows.next().await? {
            out.entry(row.get(0)?).or_default().push(dm_member_wire(&row, 1)?);
        }
    }
    Ok(out)
}

async fn pending_invites(
    conn: &Connection,
    user_id: &str,
) -> anyhow::Result<Vec<PendingInviteWire>> {
    let mut rows = conn
        .query(
            "SELECT gi.id, gi.group_id, g.name, gi.inviter_id, u.username, gi.created_at \
             FROM group_invite gi \
             JOIN groups g ON g.id = gi.group_id \
             LEFT JOIN users u ON u.id = gi.inviter_id \
             WHERE gi.invitee_id = ?1 \
             ORDER BY gi.created_at DESC",
            libsql::params![user_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(PendingInviteWire {
            id: row.get(0)?,
            group_id: row.get(1)?,
            group_name: row.get(2)?,
            inviter_id: row.get(3)?,
            inviter_username: row.get(4)?,
            created_at: row.get(5)?,
        });
    }
    Ok(out)
}

async fn blocked_users(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<BlockedUserWire>> {
    let mut rows = conn
        .query(
            "SELECT ub.blocked_id, u.username, ub.created_at \
             FROM user_block ub \
             LEFT JOIN users u ON u.id = ub.blocked_id \
             WHERE ub.blocker_id = ?1 \
             ORDER BY ub.created_at DESC",
            libsql::params![user_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(BlockedUserWire {
            user_id: row.get(0)?,
            username: row.get(1)?,
            blocked_at: row.get(2)?,
        });
    }
    Ok(out)
}

async fn preferences(conn: &Connection, user_id: &str) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT preferences FROM user_preferences WHERE user_id = ?1",
            libsql::params![user_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(row.get::<String>(0)?)),
        None => Ok(None),
    }
}

/// POST `/v1/directory/group` — one group's detail, gated per section.
///
/// Admin-only sections come back EMPTY for members rather than refusing the request.
pub async fn group(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let parsed: DirectoryGroupBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    let conn = state.db.conn().await?;
    // The id may name a group or one of its channels (one id namespace). A
    // channel answers for its OWNING group: a secret channel resolves to its
    // own MLS group (#2555), which is not the group this read describes.
    let group_id = match resolve_conversation(&conn, &parsed.group_id).await? {
        Some((id, ConversationKind::Group)) => id,
        Some((_, ConversationKind::Channel)) => {
            crate::secret_channels::owning_group(&conn, &parsed.group_id)
                .await?
                .unwrap_or_else(|| parsed.group_id.clone())
        }
        // A DM, or nothing at all. Neither is a group, and `exists: false` is
        // the honest answer to "is this a group I could be in".
        _ => {
            return Ok(ok_response::<DirectoryGroupBody>(DirectoryGroupResponse {
                group_id: parsed.group_id.clone(),
                exists: false,
                authorized: false,
                role: None,
                group: None,
                channels: Vec::new(),
                categories: Vec::new(),
                members: Vec::new(),
                invite_links: Vec::new(),
                join_requests: Vec::new(),
                emoji: Vec::new(),
                invites: Vec::new(),
                hidden_secret_channels: Vec::new(),
            }))
        }
    };

    let role = group_role(&conn, &group_id, &who).await?;
    let Some(role) = role else {
        return Ok(ok_response::<DirectoryGroupBody>(DirectoryGroupResponse {
            group_id,
            exists: true,
            authorized: false,
            role: None,
            group: None,
            channels: Vec::new(),
            categories: Vec::new(),
            members: Vec::new(),
            invite_links: Vec::new(),
            join_requests: Vec::new(),
            emoji: Vec::new(),
            invites: Vec::new(),
            hidden_secret_channels: Vec::new(),
        }));
    };
    let admin = role == "admin";
    if parsed.role_only {
        return Ok(ok_response::<DirectoryGroupBody>(DirectoryGroupResponse {
            group_id,
            exists: true,
            authorized: true,
            role: Some(role),
            group: None,
            channels: Vec::new(),
            categories: Vec::new(),
            members: Vec::new(),
            invite_links: Vec::new(),
            join_requests: Vec::new(),
            emoji: Vec::new(),
            invites: Vec::new(),
            hidden_secret_channels: Vec::new(),
        }));
    }

    Ok(ok_response::<DirectoryGroupBody>(DirectoryGroupResponse {
        exists: true,
        authorized: true,
        group: group_row(&conn, &group_id).await?,
        group_id: group_id.clone(),
        channels: channels_of(&conn, &group_id, &who, parsed.secret_channels).await?,
        hidden_secret_channels: if admin && parsed.secret_channels {
            crate::secret_channels::hidden_from_admin(&conn, &group_id, &who).await?
        } else {
            Vec::new()
        },
        categories: categories_of(&conn, &group_id).await?,
        members: group_members(&conn, &group_id).await?,
        invite_links: if admin {
            invite_links(&conn, &group_id).await?
        } else {
            Vec::new()
        },
        join_requests: if admin {
            join_requests(&conn, &group_id).await?
        } else {
            Vec::new()
        },
        emoji: if parsed.want_emoji {
            group_emoji(&conn, &group_id).await?
        } else {
            Vec::new()
        },
        invites: if parsed.want_invites {
            group_invites(&conn, &group_id).await?
        } else {
            Vec::new()
        },
        role: Some(role),
    }))
}

pub async fn group_row(conn: &Connection, group_id: &str) -> anyhow::Result<Option<GroupWire>> {
    let mut rows = conn
        .query(
            "SELECT id, name, description, owner_id, created_at FROM groups WHERE id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(GroupWire {
            id: row.get(0)?,
            name: row.get(1)?,
            description: row.get(2)?,
            owner_id: row.get(3)?,
            created_at: row.get(4)?,
        })),
        None => Ok(None),
    }
}

/// The `ORDER BY` that puts a group's channels in display order (#2031), over
/// `channels c LEFT JOIN channel_category cc ON` [`CATEGORY_JOIN`]:
/// uncategorised first, then category by category in category order; inside a
/// block by `position`, then any channel without one by creation time (so a
/// group nobody has arranged keeps its creation order, and a new channel lands
/// at the bottom of its block). The id breaks a creation-time tie.
pub const CHANNEL_ORDER_SQL: &str =
    "(cc.id IS NOT NULL), cc.position, (c.position IS NULL), c.position, c.created_at, c.id";

/// The join [`CHANNEL_ORDER_SQL`] reads. A category of another group never
/// matches, so a channel naming one sorts (and reports) as uncategorised.
pub const CATEGORY_JOIN: &str = "cc.id = c.category_id AND cc.group_id = c.group_id";

/// One group's channels that `user_id` may see, in display order (#2031):
/// the public ones, and with `secret` the secret ones it is in (#2555).
async fn channels_of(
    conn: &Connection,
    group_id: &str,
    user_id: &str,
    secret: bool,
) -> anyhow::Result<Vec<ChannelWire>> {
    let sql = format!(
        "SELECT c.id, c.group_id, c.name, c.description, c.channel_type, cc.id, c.slug, \
                c.visibility \
         FROM channels c \
         LEFT JOIN channel_category cc ON {CATEGORY_JOIN} \
         WHERE c.group_id = ?1 AND {visible} \
         ORDER BY {CHANNEL_ORDER_SQL}",
        visible = crate::secret_channels::visible_channel_sql("c", "?2", secret),
    );
    let mut rows = conn
        .query(&sql, libsql::params![group_id.to_string(), user_id.to_string()])
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(ChannelWire {
            id: row.get(0)?,
            group_id: row.get(1)?,
            name: row.get(2)?,
            description: row.get(3)?,
            channel_type: row
                .get::<Option<String>>(4)?
                .unwrap_or_else(|| "text".to_string()),
            slug: row.get(6)?,
            category_id: row.get(5)?,
            visibility: row
                .get::<Option<String>>(7)?
                .unwrap_or_else(pollis_api::directory::public_visibility),
        });
    }
    Ok(out)
}

/// One group's categories, in display order (#2031).
pub async fn categories_of(
    conn: &Connection,
    group_id: &str,
) -> anyhow::Result<Vec<ChannelCategoryWire>> {
    let mut rows = conn
        .query(
            "SELECT id, group_id, name FROM channel_category WHERE group_id = ?1 ORDER BY position",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(ChannelCategoryWire {
            id: row.get(0)?,
            group_id: row.get(1)?,
            name: row.get(2)?,
        });
    }
    Ok(out)
}

pub async fn group_members(
    conn: &Connection,
    group_id: &str,
) -> anyhow::Result<Vec<GroupMemberWire>> {
    let mut rows = conn
        .query(
            "SELECT gm.user_id, u.username, u.avatar_url, gm.role, gm.joined_at, \
                    COALESCE(u.kind = 'bot', 0), u.preferred_name \
             FROM group_member gm \
             LEFT JOIN users u ON u.id = gm.user_id \
             WHERE gm.group_id = ?1",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(GroupMemberWire {
            user_id: row.get(0)?,
            username: row.get(1)?,
            avatar_url: row.get(2)?,
            role: row.get(3)?,
            joined_at: row.get(4)?,
            is_bot: row.get::<i64>(5)? != 0,
            preferred_name: row.get(6)?,
        });
    }
    Ok(out)
}

/// A group's pending invites, newest first (#1506). Every `group_invite` row is
/// pending: accept and decline both delete it, and so does a revoke.
pub async fn group_invites(
    conn: &Connection,
    group_id: &str,
) -> anyhow::Result<Vec<GroupInviteWire>> {
    let mut rows = conn
        .query(
            "SELECT gi.id, gi.invitee_id, ie.username, gi.inviter_id, ir.username, gi.created_at, \
                    ie.preferred_name \
             FROM group_invite gi \
             LEFT JOIN users ie ON ie.id = gi.invitee_id \
             LEFT JOIN users ir ON ir.id = gi.inviter_id \
             WHERE gi.group_id = ?1 \
             ORDER BY gi.created_at DESC",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(GroupInviteWire {
            id: row.get(0)?,
            invitee_id: row.get(1)?,
            invitee_username: row.get(2)?,
            inviter_id: row.get(3)?,
            inviter_username: row.get(4)?,
            created_at: row.get(5)?,
            invitee_preferred_name: row.get(6)?,
        });
    }
    Ok(out)
}

/// `is_live` is computed by SQLite with the same `datetime()` normalisation the
/// redeem path uses, so the badge cannot disagree with what redemption will
/// actually do.
async fn invite_links(conn: &Connection, group_id: &str) -> anyhow::Result<Vec<InviteLinkWire>> {
    let mut rows = conn
        .query(
            "SELECT l.id, l.created_at, u.username, l.expires_at, l.max_uses, l.uses, \
                    l.revoked_at, \
                    CASE WHEN l.revoked_at IS NULL \
                          AND (l.expires_at IS NULL OR datetime(l.expires_at) > datetime('now')) \
                          AND (l.max_uses IS NULL OR l.uses < l.max_uses) \
                         THEN 1 ELSE 0 END AS is_live \
             FROM group_invite_link l \
             LEFT JOIN users u ON u.id = l.created_by \
             WHERE l.group_id = ?1 \
             ORDER BY l.created_at DESC",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(InviteLinkWire {
            id: row.get(0)?,
            created_at: row.get(1)?,
            creator_username: row.get(2)?,
            expires_at: row.get(3)?,
            max_uses: row.get(4)?,
            uses: row.get(5)?,
            revoked_at: row.get(6)?,
            is_live: row.get::<i64>(7)? != 0,
        });
    }
    Ok(out)
}

async fn join_requests(conn: &Connection, group_id: &str) -> anyhow::Result<Vec<JoinRequestWire>> {
    let mut rows = conn
        .query(
            "SELECT jr.id, jr.group_id, jr.requester_id, u.username, jr.status, jr.created_at \
             FROM group_join_request jr \
             LEFT JOIN users u ON u.id = jr.requester_id \
             WHERE jr.group_id = ?1 AND jr.status = 'pending' \
             ORDER BY jr.created_at ASC",
            libsql::params![group_id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(JoinRequestWire {
            id: row.get(0)?,
            group_id: row.get(1)?,
            requester_id: row.get(2)?,
            requester_username: row.get(3)?,
            status: row.get(4)?,
            created_at: row.get(5)?,
        });
    }
    Ok(out)
}

pub async fn group_emoji(
    conn: &Connection,
    group_id: &str,
) -> anyhow::Result<Vec<CustomEmojiWire>> {
    let mut rows = conn
        .query(
            "SELECT ge.group_id, COALESCE(g.name, ''), ge.shortcode, ge.content_hash, \
                    o.content_type, o.animated, o.size_bytes, ge.created_by \
             FROM group_emoji ge \
             JOIN custom_emoji_object o ON o.content_hash = ge.content_hash \
             LEFT JOIN groups g ON g.id = ge.group_id \
             WHERE ge.group_id = ?1 \
             ORDER BY ge.shortcode",
            libsql::params![group_id.to_string()],
        )
        .await?;
    collect_emoji(&mut rows).await
}

pub async fn collect_emoji(rows: &mut libsql::Rows) -> anyhow::Result<Vec<CustomEmojiWire>> {
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(CustomEmojiWire {
            group_id: row.get(0)?,
            group_name: row.get(1)?,
            shortcode: row.get(2)?,
            content_hash: row.get(3)?,
            content_type: row.get(4)?,
            animated: row.get::<i64>(5)? != 0,
            size_bytes: row.get::<i64>(6)?.max(0),
            created_by: row.get(7)?,
        });
    }
    Ok(out)
}

/// POST `/v1/directory/members` — member lists for several groups at once.
///
/// Each group is authorized independently; the palette's list can be stale.
pub async fn members(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let parsed: DirectoryMembersBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };
    if parsed.group_ids.len() > MAX_GROUPS {
        return Ok(bad_request("too many groups"));
    }

    let conn = state.db.conn().await?;
    let mut groups = Vec::with_capacity(parsed.group_ids.len());
    for group_id in &parsed.group_ids {
        let authorized = crate::groups::is_member(&conn, group_id, &who).await?;
        groups.push(GroupMembersWire {
            group_id: group_id.clone(),
            authorized,
            members: if authorized {
                group_members(&conn, group_id).await?
            } else {
                Vec::new()
            },
        });
    }
    Ok(ok_response::<DirectoryMembersBody>(
        DirectoryMembersResponse { groups },
    ))
}

/// Resolve ONE person from a username-or-email identifier — the single lookup
/// behind `/v1/directory/users` (and so the client's `search_user_by_username`)
/// and `groups::apply_create_invite`.
///
/// Matched against ONE column by shape: `@` means `users.email`, else `users.username`.
///
/// Matching is exact, as it always was — a lookup, not a search index.
pub async fn user_by_identifier(
    conn: &Connection,
    identifier: &str,
) -> anyhow::Result<Option<UserWire>> {
    let is_email = identifier.contains('@');
    let column = if is_email { "email" } else { "username" };
    // Emails compare in canonical `trim(lower(..))` form (#1088); usernames as typed.
    let needle = if is_email {
        crate::otp::normalize_email(identifier)
    } else {
        identifier.to_string()
    };
    // #1182: a bot is found by nobody; it is reached only through its group.
    let sql = format!(
        "SELECT id, username, preferred_name, avatar_url FROM users \
         WHERE {column} = ?1 AND kind = 'human'"
    );
    let mut rows = conn.query(&sql, libsql::params![needle]).await?;
    match rows.next().await? {
        Some(row) => Ok(Some(UserWire {
            id: row.get(0)?,
            username: row.get(1)?,
            preferred_name: row.get(2)?,
            avatar_url: row.get(3)?,
            // Lookups match people only.
            is_bot: false,
        })),
        None => Ok(None),
    }
}

/// Identifier lookups allowed per user per UTC day (#1089).
///
/// 50 a day turns harvesting a mailing list into a multi-year job.
pub const IDENTIFIER_LOOKUPS_PER_DAY: i64 = 50;

/// Charge one identifier lookup against `user`'s daily budget and report whether
/// it may proceed.
///
/// Keyed on the user, in the DB: attackers rotate IPs, so only a durable bound binds.
///
/// Charges BEFORE deciding, so a refused attempt still costs.
pub async fn charge_identifier_lookup(conn: &Connection, user: &str) -> anyhow::Result<bool> {
    conn.execute(
        "INSERT INTO directory_lookup_budget (user_id, day, lookups) \
           VALUES (?1, strftime('%Y-%m-%d','now'), 1) \
         ON CONFLICT(user_id, day) DO UPDATE SET lookups = lookups + 1",
        libsql::params![user.to_string()],
    )
    .await?;
    let mut rows = conn
        .query(
            "SELECT lookups FROM directory_lookup_budget \
             WHERE user_id = ?1 AND day = strftime('%Y-%m-%d','now')",
            libsql::params![user.to_string()],
        )
        .await?;
    let used: i64 = match rows.next().await? {
        Some(row) => row.get(0)?,
        None => 0,
    };
    Ok(used <= IDENTIFIER_LOOKUPS_PER_DAY)
}

/// Which of `candidates` are in a block relationship with `who`, in either direction, and
/// direction-blind. The one block predicate: `/v1/directory/users`' `block_check` and the
/// catch-up's DM `blocked` (#2160) both answer by it.
pub(crate) async fn blocked_among(
    conn: &Connection,
    who: &str,
    candidates: &[String],
) -> anyhow::Result<Vec<String>> {
    let mut blocked = Vec::new();
    for chunk in candidates.chunks(BIND_CHUNK) {
        let sql = format!(
            "SELECT CASE WHEN blocker_id = ?1 THEN blocked_id ELSE blocker_id END \
             FROM user_block \
             WHERE (blocker_id = ?1 AND blocked_id IN ({0})) \
                OR (blocked_id = ?1 AND blocker_id IN ({0}))",
            placeholders(chunk.len(), 2)
        );
        let mut params: Vec<libsql::Value> = Vec::with_capacity(chunk.len() + 1);
        params.push(who.to_string().into());
        for id in chunk {
            params.push(id.clone().into());
        }
        let mut rows = conn.query(&sql, params).await?;
        while let Some(row) = rows.next().await? {
            let other: String = row.get(0)?;
            if !blocked.contains(&other) {
                blocked.push(other);
            }
        }
    }
    Ok(blocked)
}

/// POST `/v1/directory/users` — profile hydration and username/email lookup.
///
/// Omits `phone`: nothing renders it, and it is the most re-identifying column.
pub async fn users(State(state): State<AppState>, req: RawRequest) -> Result<Response, AppError> {
    let parsed: DirectoryUsersBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    // Block checks are for the AUTHENTICATED caller only, or the block graph leaks.
    let who = match authed_user(&state, &req, None).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    let conn = state.db.conn().await?;
    let mut out: Vec<UserWire> = Vec::new();

    for chunk in parsed.user_ids.chunks(BIND_CHUNK) {
        let sql = format!(
            "SELECT id, username, preferred_name, avatar_url, kind = 'bot' FROM users WHERE id IN ({})",
            placeholders(chunk.len(), 1)
        );
        let params: Vec<libsql::Value> = chunk.iter().map(|id| id.clone().into()).collect();
        let mut rows = conn.query(&sql, params).await?;
        while let Some(row) = rows.next().await? {
            out.push(UserWire {
                id: row.get(0)?,
                username: row.get(1)?,
                preferred_name: row.get(2)?,
                avatar_url: row.get(3)?,
                is_bot: row.get::<i64>(4)? != 0,
            });
        }
    }

    if let Some(identifier) = parsed.identifier.as_deref().filter(|s| !s.is_empty()) {
        // #1089: only identifier lookups are charged; bulk id hydration isn't enumeration.
        if !charge_identifier_lookup(&conn, &who).await? {
            return Ok(crate::ratelimit::too_many_requests());
        }
        if let Some(user) = user_by_identifier(&conn, identifier).await? {
            if !out.iter().any(|u| u.id == user.id) {
                out.push(user);
            }
        }
    }

    let blocked = blocked_among(&conn, &who, &parsed.block_check).await?;

    Ok(ok_response::<DirectoryUsersBody>(DirectoryUsersResponse {
        users: out,
        blocked,
    }))
}

/// POST `/v1/directory/group-by-slug` — the join flow's discovery step.
///
/// Not membership-gated (#917); guarded by the narrow [`GroupPreview`] and the per-IP limit.
pub async fn group_by_slug(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: GroupBySlugBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    if let Err(resp) = authed_user(&state, &req, None).await? {
        return Ok(resp);
    }

    let target = parsed.slug.trim().to_lowercase();
    let conn = state.db.conn().await?;
    // Only the preview's three columns are SELECTed.
    let mut rows = conn
        .query("SELECT id, name, description FROM groups", ())
        .await?;
    let mut found = None;
    while let Some(row) = rows.next().await? {
        let name: String = row.get(1)?;
        if derive_slug(&name) == target {
            found = Some(GroupPreview {
                id: row.get(0)?,
                name,
                description: row.get(2)?,
            });
            break;
        }
    }
    Ok(ok_response::<GroupBySlugBody>(GroupBySlugResponse {
        group: found,
    }))
}

/// POST `/v1/directory/conversations` — id-only enumeration of everything the
/// caller participates in.
pub async fn conversations(
    State(state): State<AppState>,
    req: RawRequest,
) -> Result<Response, AppError> {
    let parsed: DirectoryConversationsBody = match serde_json::from_slice(&req.body) {
        Ok(b) => b,
        Err(_) => return Ok(bad_request("invalid body")),
    };
    let who = match authed_user(&state, &req, parsed.user_id.as_deref()).await? {
        Ok(u) => u,
        Err(resp) => return Ok(resp),
    };

    let conn = state.db.conn().await?;
    Ok(ok_response::<DirectoryConversationsBody>(
        DirectoryConversationsResponse {
            group_ids: user_group_ids(&conn, &who).await?,
            dm_ids: user_dm_ids(&conn, &who).await?,
            dm_with: match parsed.dm_with_user_id.as_deref() {
                Some(other) => one_to_one_dm(&conn, &who, other).await?,
                None => None,
            },
            secret_channel_ids: crate::secret_channels::secret_channels_of(&conn, &who, None)
                .await?,
        },
    ))
}

/// The 1:1 DM channel shared by two users, if any.
///
/// `HAVING COUNT(*) = 2` keeps a group DM from matching, which would leak a call key.
async fn one_to_one_dm(
    conn: &Connection,
    user_id: &str,
    other_user_id: &str,
) -> anyhow::Result<Option<String>> {
    let mut rows = conn
        .query(
            "SELECT dcm.dm_channel_id \
             FROM dm_channel_member dcm \
             WHERE dcm.dm_channel_id IN ( \
                 SELECT dm_channel_id FROM dm_channel_member WHERE user_id = ?1 \
             ) \
             AND dcm.user_id = ?2 \
             AND ( \
                 SELECT COUNT(*) FROM dm_channel_member \
                 WHERE dm_channel_id = dcm.dm_channel_id \
             ) = 2 \
             ORDER BY dcm.dm_channel_id LIMIT 1",
            libsql::params![user_id.to_string(), other_user_id.to_string()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(Some(row.get::<String>(0)?)),
        None => Ok(None),
    }
}

pub async fn user_group_ids(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<String>> {
    crate::util::query_strings(
        conn,
        "SELECT g.id FROM groups g \
         JOIN group_member gm ON gm.group_id = g.id \
         WHERE gm.user_id = ?1",
        libsql::params![user_id.to_string()],
    )
    .await
}

pub async fn user_dm_ids(conn: &Connection, user_id: &str) -> anyhow::Result<Vec<String>> {
    crate::util::query_strings(
        conn,
        "SELECT dm_channel_id FROM dm_channel_member WHERE user_id = ?1",
        libsql::params![user_id.to_string()],
    )
    .await
}

/// Every emoji the caller may USE: the picker and the send rule in one query.
///
/// Discord's rule (#848): no conversation argument.
pub async fn usable_emoji(
    conn: &Connection,
    user_id: &str,
) -> anyhow::Result<Vec<CustomEmojiWire>> {
    let mut rows = conn
        .query(
            "SELECT ge.group_id, COALESCE(g.name, ''), ge.shortcode, ge.content_hash, \
                    o.content_type, o.animated, o.size_bytes, ge.created_by \
             FROM group_emoji ge \
             JOIN group_member gm ON gm.group_id = ge.group_id AND gm.user_id = ?1 \
             JOIN custom_emoji_object o ON o.content_hash = ge.content_hash \
             LEFT JOIN groups g ON g.id = ge.group_id \
             ORDER BY g.name COLLATE NOCASE, ge.shortcode",
            libsql::params![user_id.to_string()],
        )
        .await?;
    collect_emoji(&mut rows).await
}

#[cfg(test)]
#[path = "directory_catch_up_tests.rs"]
mod catch_up_fold_tests;

#[cfg(test)]
#[path = "directory_bootstrap_tests.rs"]
mod bootstrap_member_batch_tests;
