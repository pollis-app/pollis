//! A bot's App grants, applied by the DS to its message writes (#2394).
//!
//! The runtime holds an App to its grants in the sandbox (`pollis-app-host`)
//! and checks each action again before it sends. Those checks run on someone
//! else's machine, so the DS applies the same grants to every message write a
//! bot signs, whatever its runtime does:
//!
//! - **Where.** A bot's send, edit, delete and reaction land only in a channel
//!   its current approved grant names (the admin's channels, narrowed to what
//!   the approved manifest asks for).
//! - **What.** Each needs its action in the grant: a send needs `post` or
//!   `reply` (the DS cannot tell them apart: a reply's target travels sealed),
//!   an edit `edit_own`, a delete `delete_own`, a reaction `react`.
//! - **Whose.** An edit or delete needs the target's deletion capability
//!   (#1086), which only its author holds, and a delete must be the self-delete
//!   branch: a bot never edits or deletes anyone else's message, including a
//!   pre-#1086 one that carries no capability.
//! - **Which grant.** The installation's latest stored approval
//!   (`bot_app_approval`), only when it verifies here: the record parses as its
//!   row's kind, names this bot, its group and its row's `seq`; its signature
//!   verifies under the approving device's registered key (the same ML-DSA-44
//!   key that device signs its requests with); that device is live and its user
//!   is still an admin of the group; and the stored manifest is the one it
//!   pins. Nothing the runtime sends is trusted for any of it. An admin's
//!   narrowing is a new approval, so it applies from the next request.
//!
//! The bound is the record's grants intersected with its approved manifest
//! ([`AppApprovalRecord::bound`]); every build the runtime may run under the
//! record (the exact App, a development build, an automatic update) is held to
//! no more than that, so a legitimate post is never refused here. Called from
//! the one signature gate (`bot_policy::admit`), so every route to these
//! writes passes through it.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use libsql::Connection;
use pollis_api::bot_apps::AppApprovalKind;
use pollis_api::messages::{DeleteMessageBody, EditMessageBody, ReactionBody, SendMessageBody};
use pollis_app_manifest::approval::{signed_message, AppApprovalRecord, APP_APPROVAL_VERSION};
use pollis_app_manifest::{ActionKind, Manifest};

use crate::messages::DeleteCapability;

/// Why a bot's message write is refused. Each is the `error` text of the 403.
pub type GrantRefusal = &'static str;

/// The most a bot's current approval lets it do, as the DS applies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantBound {
    /// The approval this was read from.
    pub seq: i64,
    group_id: String,
    approver_user_id: String,
    approver_device_id: String,
    /// Granted channel ids.
    pub channels: BTreeSet<String>,
    pub actions: BTreeSet<ActionKind>,
}

impl GrantBound {
    fn allows(&self, channel: &str, actions: &[ActionKind]) -> Result<(), GrantRefusal> {
        if !self.channels.contains(channel) {
            return Err("outside the bot's approved App grant: the channel is not granted");
        }
        if !actions.iter().any(|a| self.actions.contains(a)) {
            return Err("outside the bot's approved App grant: the action is not granted");
        }
        Ok(())
    }
}

/// Most bots whose verified approval is cached; past it the cache starts over.
const GRANT_CACHE_MAX: usize = 10_000;

/// Verified approvals by `(bot, seq)`. A stored approval never changes (the
/// schema refuses it), so a verified one is reused until a newer one lands;
/// what can change under it (the approver's role, the device's revocation) is
/// read on every request.
#[derive(Clone, Default)]
pub struct GrantCache {
    inner: Arc<Mutex<HashMap<String, Arc<GrantBound>>>>,
}

impl GrantCache {
    fn get(&self, bot_user_id: &str, seq: i64) -> Option<Arc<GrantBound>> {
        let guard = self.inner.lock().expect("grant cache mutex poisoned");
        guard.get(bot_user_id).filter(|b| b.seq == seq).cloned()
    }

    fn put(&self, bot_user_id: &str, bound: Arc<GrantBound>) {
        let mut guard = self.inner.lock().expect("grant cache mutex poisoned");
        if guard.len() >= GRANT_CACHE_MAX {
            guard.clear();
        }
        guard.insert(bot_user_id.to_string(), bound);
    }
}

/// The bot's current grant, verified, or why there is none it may act under.
pub async fn current_bound(
    conn: &Connection,
    cache: &GrantCache,
    bot_user_id: &str,
) -> anyhow::Result<Result<Arc<GrantBound>, GrantRefusal>> {
    let Some(seq) = latest_seq(conn, bot_user_id).await? else {
        return Ok(Err("outside the bot's approved App grant: no App is approved for this bot"));
    };
    let bound = match cache.get(bot_user_id, seq) {
        Some(b) => b,
        None => match verify_latest(conn, bot_user_id, seq).await? {
            Ok(b) => {
                let b = Arc::new(b);
                cache.put(bot_user_id, b.clone());
                b
            }
            Err(why) => return Ok(Err(why)),
        },
    };
    if !approver_still_stands(conn, &bound).await? {
        return Ok(Err(
            "outside the bot's approved App grant: the approving admin or their device no longer stands",
        ));
    }
    Ok(Ok(bound))
}

async fn latest_seq(conn: &Connection, bot_user_id: &str) -> anyhow::Result<Option<i64>> {
    let mut rows = conn
        .query(
            "SELECT MAX(seq) FROM bot_app_approval WHERE installation_id = ?1",
            libsql::params![bot_user_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<Option<i64>>(0)?,
        None => None,
    })
}

/// The approver is still an admin of the group and their device is live.
async fn approver_still_stands(conn: &Connection, bound: &GrantBound) -> anyhow::Result<bool> {
    let mut rows = conn
        .query(
            "SELECT EXISTS (SELECT 1 FROM group_member WHERE group_id = ?1 AND user_id = ?2 AND role = 'admin') \
                AND EXISTS (SELECT 1 FROM user_device WHERE device_id = ?3 AND user_id = ?2 AND revoked_at IS NULL)",
            libsql::params![
                bound.group_id.clone(),
                bound.approver_user_id.clone(),
                bound.approver_device_id.clone()
            ],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<i64>(0)? != 0,
        None => false,
    })
}

/// Read and verify approval `seq` of the bot (see the module docs).
async fn verify_latest(conn: &Connection, bot_user_id: &str, seq: i64) -> anyhow::Result<Result<GrantBound, GrantRefusal>> {
    const UNVERIFIED: GrantRefusal = "outside the bot's approved App grant: its latest approval does not verify";
    let mut rows = conn
        .query(
            "SELECT kind, record, manifest FROM bot_app_approval WHERE installation_id = ?1 AND seq = ?2",
            libsql::params![bot_user_id.to_string(), seq],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(Err(UNVERIFIED));
    };
    let kind = match row.get::<String>(0)?.as_str() {
        "production" => AppApprovalKind::Production,
        "development" => AppApprovalKind::Development,
        _ => return Ok(Err(UNVERIFIED)),
    };
    let record_b64: String = row.get(1)?;
    let manifest_json: String = row.get(2)?;
    drop(rows);

    let Ok((record, payload, signature)) = AppApprovalRecord::decode_unverified(kind, &record_b64) else {
        return Ok(Err(UNVERIFIED));
    };
    let c = record.common();
    if c.v != APP_APPROVAL_VERSION || c.installation_id != bot_user_id || c.bot_user_id != bot_user_id || c.seq != seq {
        return Ok(Err(UNVERIFIED));
    }
    if crate::bots::bot_group(conn, bot_user_id).await?.as_deref() != Some(c.group_id) {
        return Ok(Err(UNVERIFIED));
    }
    let Some(key) = device_key(conn, c.approver_user_id, c.approver_device_id).await? else {
        return Ok(Err(UNVERIFIED));
    };
    if !pollis_device_cert::mldsa44_verifies(&key, &signed_message(record.domain(), &payload), &signature) {
        return Ok(Err(UNVERIFIED));
    }
    let Ok(served) = pollis_app_manifest::manifest_hash(manifest_json.as_bytes()) else {
        return Ok(Err(UNVERIFIED));
    };
    if pollis_app_manifest::hex(&served) != c.manifest_hash {
        return Ok(Err(UNVERIFIED));
    }
    let Ok(manifest) = Manifest::from_json(manifest_json.as_bytes()) else {
        return Ok(Err(UNVERIFIED));
    };
    // The runtime refuses grants wider than the manifest; so does this.
    if c.grants.check_not_wider(&manifest).is_err() {
        return Ok(Err(UNVERIFIED));
    }
    let bound = record.bound(&manifest);
    Ok(Ok(GrantBound {
        seq,
        group_id: c.group_id.to_string(),
        approver_user_id: c.approver_user_id.to_string(),
        approver_device_id: c.approver_device_id.to_string(),
        channels: bound.channels.into_keys().collect(),
        actions: bound.actions,
    }))
}

/// The registered request key of `(user_id, device_id)`: the ML-DSA-44 key the
/// device signs both its requests and its approvals with. `None` when there is
/// no such device or no usable key.
async fn device_key(conn: &Connection, user_id: &str, device_id: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let mut rows = conn
        .query(
            "SELECT mls_signature_pub_pq FROM user_device WHERE device_id = ?1 AND user_id = ?2",
            libsql::params![device_id.to_string(), user_id.to_string()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(row) => row.get::<Option<Vec<u8>>>(0)?,
        None => None,
    })
}

/// Whether `path` is a message write the grant governs.
pub fn is_message_write(path: &str) -> bool {
    matches!(
        path,
        "/v1/messages/send" | "/v1/messages/edit" | "/v1/messages/delete" | "/v1/reactions/add" | "/v1/reactions/remove"
    )
}

/// Admit or refuse a bot's message write against its current grant.
/// `Ok(Ok(()))`: within it. A body that does not parse is refused here (the
/// endpoint would refuse it too), so nothing reaches a write unchecked.
pub async fn check_message_write(
    conn: &Connection,
    cache: &GrantCache,
    bot_user_id: &str,
    path: &str,
    body: &[u8],
) -> anyhow::Result<Result<(), GrantRefusal>> {
    const UNREADABLE: GrantRefusal = "outside the bot's approved App grant: the request does not parse";
    const NOT_OWN: GrantRefusal = "outside the bot's approved App grant: a bot edits and deletes only its own messages";
    let bound = match current_bound(conn, cache, bot_user_id).await? {
        Ok(b) => b,
        Err(why) => return Ok(Err(why)),
    };
    match path {
        "/v1/messages/send" => {
            let Ok(b) = serde_json::from_slice::<SendMessageBody>(body) else {
                return Ok(Err(UNREADABLE));
            };
            Ok(bound.allows(&b.conversation_id, &[ActionKind::Post, ActionKind::Reply]))
        }
        "/v1/messages/edit" => {
            let Ok(b) = serde_json::from_slice::<EditMessageBody>(body) else {
                return Ok(Err(UNREADABLE));
            };
            if let Err(why) = bound.allows(&b.conversation_id, &[ActionKind::EditOwn]) {
                return Ok(Err(why));
            }
            let proof = crate::messages::check_delete_capability(
                conn,
                &b.conversation_id,
                &b.target_message_id,
                b.delete_token.as_deref(),
            )
            .await?;
            Ok(if proof == DeleteCapability::Proved { Ok(()) } else { Err(NOT_OWN) })
        }
        "/v1/messages/delete" => {
            let Ok(b) = serde_json::from_slice::<DeleteMessageBody>(body) else {
                return Ok(Err(UNREADABLE));
            };
            if let Err(why) = bound.allows(&b.conversation_id, &[ActionKind::DeleteOwn]) {
                return Ok(Err(why));
            }
            // Only the self-delete branch: never the admin branch.
            if b.msg_sender_id.as_deref() != Some(bot_user_id) {
                return Ok(Err(NOT_OWN));
            }
            let proof = crate::messages::check_delete_capability(
                conn,
                &b.conversation_id,
                &b.message_id,
                b.delete_token.as_deref(),
            )
            .await?;
            Ok(if proof == DeleteCapability::Proved { Ok(()) } else { Err(NOT_OWN) })
        }
        "/v1/reactions/add" | "/v1/reactions/remove" => {
            let Ok(b) = serde_json::from_slice::<ReactionBody>(body) else {
                return Ok(Err(UNREADABLE));
            };
            // The conversation the endpoint itself gates the reaction on.
            let Some(conversation) = crate::messages::reaction_conversation(conn, &b).await? else {
                return Ok(Err("outside the bot's approved App grant: the channel is not granted"));
            };
            Ok(bound.allows(&conversation, &[ActionKind::React]))
        }
        _ => Ok(Ok(())),
    }
}
