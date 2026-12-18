//! Cold-launch (or post-reconnect) MLS catch-up sweep.
//!
//! Catches every MLS group up (decrypting en route) before the user can take any MLS action (#371).
//!
//! Best-effort per group: one failure never blocks the rest. Conversations are caught up and
//! reconciled concurrently, the budgeted backstops after them in order (#2161; see [`sweep`]).
//!
//! ## Eviction/remove reconcile backstop (issue #430 P1)
//!
//! A dropped remove leaves the removed device in every local tree, still sealed to: a forward-secrecy gap.
//!
//! So the sweep reconciles too, gated by the cheap [`local_tree_has_stale_leaf`] pre-check.
//!
//! ## Missing-device re-add backstop (issue #1412)
//!
//! It also re-adds a leafless device whose KeyPackage pool was empty at add time.
//!
//! ## On mobile, and before every seal (#1571, #1880)
//!
//! Mobile runs its own catch-up, so two more callers reach the backstops:
//!
//! * [`reconcile_backstop_all`]: every conversation, after mobile's ingest pass on landing and on
//!   each return to the foreground — the reconcile backstop and the self-update backstop, through
//!   the same [`sweep`] with the same order and per-pass cap;
//! * [`backstop_before_seal`]: one conversation, before a seal, at most once per [`PRE_SEAL_CHECK_INTERVAL`].

use std::collections::HashSet;
use std::sync::Arc;

use crate::error::Result;
use crate::state::AppState;

use super::provider::{
    load_stored_group, parse_credential_device_id, parse_credential_user_id, StoredGroup,
};

/// Desktop's launch sweep (`AppShell`, and `pollis-bot`): [`sweep`] with every step.
///
/// Returns only once every conversation's catch-up has finished, so `isSyncing` and the first
/// outbox flush, which wait on this command, stay behind all of them (#2161).
pub async fn catch_up_all_mls_groups(state: &Arc<AppState>, user_id: &str) -> Result<()> {
    sweep(state, user_id, Pass::Launch).await.map(|_| ())
}

/// What [`reconcile_backstop_all`] did.
#[derive(Debug, Default, serde::Serialize)]
pub struct BackstopReport {
    /// Conversations looked at.
    pub checked: usize,
    /// Conversations whose tree had drifted and were reconciled.
    pub reconciled: usize,
    /// Conversations where this device rotated its own leaf (#1880).
    pub self_updated: usize,
}

/// The reconcile and self-update backstops for every conversation the user is
/// in, without the catch-up and migration the full sweep adds (#1571, #1880).
///
/// Mobile's entry, run after its own ingest pass; cheap in steady state (see
/// [`local_tree_drift`]; the self-update due check is a local read). [`sweep`] with
/// [`Pass::Backstop`]: the same order and the same `MAX_SELF_UPDATES_PER_SWEEP` cap as the
/// launch sweep.
pub async fn reconcile_backstop_all(
    state: &Arc<AppState>,
    user_id: &str,
) -> Result<BackstopReport> {
    sweep(state, user_id, Pass::Backstop).await
}

/// Conversations a sweep works on at once (#2161). Bounds the open sockets while the client
/// speaks HTTP/1.1, and the catch-ups queued on `local_db`.
pub const SWEEP_CONCURRENCY: usize = 8;

/// Which sweep runs: the steps differ, the order does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Desktop's launch sweep: catch up (draining Welcomes first when pending), reconcile,
    /// migrate, self-update.
    Launch,
    /// Mobile's backstop after its own ingest pass, which drained and caught up: reconcile and
    /// self-update only.
    Backstop,
}

impl Pass {
    fn tag(self) -> &'static str {
        match self {
            Pass::Launch => "[mls-sweep]",
            Pass::Backstop => "[mls-backstop]",
        }
    }
}

/// The one sweep, in one order (#2161):
///
/// 1. **Directory read**: every group, then every DM, in ONE request (#987).
/// 2. **Per conversation, concurrently** (at most [`SWEEP_CONCURRENCY`] at once): catch up
///    (launch only) through the interleaved path, so nothing sealed before a membership change
///    is lost, then the reconcile backstop (#430 P1, #1412), so the roster is settled before
///    anything below commits. Every MLS group is independent: the catch-up is single-flight
///    per group, the group's MLS lock serializes its replay, its reconcile and any Welcome
///    for it (`apply_welcome` takes that lock's witness, so a Welcome never lands under a
///    replay of its group), and `local_db` is taken in short scoped sections. Driven on the
///    caller's task by `for_each_concurrent`, nothing spawned: this returns only once every
///    one has finished.
///    The Welcome drain is the catch-up's own (#2160): a pass whose read says one is pending
///    for this device drains first, so a group this device was just added to is held before
///    its replay, as when the sweep drained up front.
/// 3. **Serially, groups then DMs**: the migration backstop (launch only, #454 P4), then the
///    self-update backstop (#666), last because a migration already records the rotation. In
///    order and one at a time, so `MAX_MIGRATIONS_PER_SWEEP` and `MAX_SELF_UPDATES_PER_SWEEP`
///    are exact and spent on the same conversations as before.
///
/// Best-effort per conversation: one failure never blocks the rest.
async fn sweep(state: &Arc<AppState>, user_id: &str, pass: Pass) -> Result<BackstopReport> {
    use futures_util::stream::{self, StreamExt};

    let tag = pass.tag();
    // No Welcome drain up front (#2160): each catch-up below drains first when its own read
    // says a Welcome or a KeyPackage refill is pending for this device, the one rule every
    // caller follows; concurrent ones share one drain (`drain_owed_welcomes`).

    let dirs = crate::commands::ds_reads::conversations(state, user_id).await?;
    crate::diag!(
        "{tag} {user_id}: {} group(s), {} dm(s), {} secret channel(s)",
        dirs.group_ids.len(),
        dirs.dm_ids.len(),
        dirs.secret_channel_ids.len()
    );
    // Regular groups: mls_group_id IS the group id. DMs: it IS the dm_channel_id.
    // Secret channels (#2555): it IS the channel id.
    let conversations: Vec<(&str, &str)> = dirs
        .group_ids
        .iter()
        .map(|id| (id.as_str(), "group"))
        .chain(dirs.dm_ids.iter().map(|id| (id.as_str(), "dm")))
        .chain(dirs.secret_channel_ids.iter().map(|id| (id.as_str(), "secret channel")))
        .collect();

    let reconciled = std::sync::atomic::AtomicUsize::new(0);
    let reconciled_ref = &reconciled;
    stream::iter(conversations.iter().copied())
        .for_each_concurrent(SWEEP_CONCURRENCY, |(conversation_id, kind)| {
            // Boxed: the catch-up is the largest future on the receive path.
            Box::pin(async move {
                if pass == Pass::Launch {
                    if let Err(e) = crate::commands::messages::catch_up_mls_group_interleaved(
                        state,
                        conversation_id,
                        user_id,
                    )
                    .await
                    {
                        crate::diag!("{tag} catch_up_mls_group for {kind} {conversation_id}: {e}");
                    }
                }
                match reconcile_if_tree_drifted(state, conversation_id, user_id).await {
                    Ok(true) => {
                        reconciled_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    Ok(false) => {}
                    Err(e) => {
                        crate::diag!("{tag} reconcile backstop for {kind} {conversation_id}: {e}");
                    }
                }
            })
        })
        .await;

    // Capped more sharply: migration is the sweep's most expensive step (#454 P4).
    let mut migrations = 0usize;
    // Capped so an overdue-everywhere device does not storm the log.
    let mut self_updated = 0usize;
    for (conversation_id, _) in &conversations {
        if pass == Pass::Launch {
            migrate_backstop(state, conversation_id, user_id, &mut migrations).await;
        }
        self_update_backstop(state, conversation_id, user_id, &mut self_updated).await;
    }

    let report = BackstopReport {
        checked: conversations.len(),
        reconciled: reconciled.into_inner(),
        self_updated,
    };
    crate::diag!(
        "{tag} {user_id}: {} conversation(s) checked, {} reconciled, {} self-updated, {} migrated",
        report.checked,
        report.reconciled,
        report.self_updated,
        migrations
    );
    Ok(report)
}

/// The reconcile backstop for ONE conversation: reconcile it only if its local
/// tree has drifted from what reconcile wants. Answers whether it reconciled.
pub async fn reconcile_backstop_one(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
) -> Result<bool> {
    reconcile_if_tree_drifted(state, conversation_id, user_id).await
}

/// How long a sender trusts its last pre-seal check of a conversation.
pub(crate) const PRE_SEAL_CHECK_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(10 * 60);

/// Before sealing into `conversation_id`, re-add any device that belongs in its
/// tree and is missing — or evict a stale leaf — so the message is sealed to the
/// tree reconcile wants (#1571). Best-effort, never fails a send.
///
/// At most once per conversation per [`PRE_SEAL_CHECK_INTERVAL`] on this device,
/// unless `membership_version` (from the send's catch-up read) differs from the
/// one the last check saw: an account or device has left the roster since, and
/// its leaves must go before anything else is sealed (#1874). `None` (a DS that
/// predates the field) keeps the interval alone.
///
/// The caller has caught up and holds no MLS lock.
pub async fn backstop_before_seal(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
    membership_version: Option<i64>,
) {
    let due = pre_seal_check_due(
        &mut *state.pre_seal_checked.lock().await,
        conversation_id,
        membership_version,
        std::time::Instant::now(),
        CheckWhen::IntervalOrChange,
    );
    if due {
        run_pre_seal_check(state, conversation_id, user_id).await;
    }
}

/// The pre-seal check for the seals that never ran one (edits, redactions):
/// only when `membership_version` shows an account or device has left the
/// roster since this device last checked (#1874), so they add no reads in
/// steady state.
pub async fn backstop_on_membership_change(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
    membership_version: Option<i64>,
) {
    let due = pre_seal_check_due(
        &mut *state.pre_seal_checked.lock().await,
        conversation_id,
        membership_version,
        std::time::Instant::now(),
        CheckWhen::ChangeOnly,
    );
    if due {
        run_pre_seal_check(state, conversation_id, user_id).await;
    }
}

async fn run_pre_seal_check(state: &Arc<AppState>, conversation_id: &str, user_id: &str) {
    if let Err(e) = reconcile_if_tree_drifted(state, conversation_id, user_id).await {
        crate::diag!("[mls-backstop] pre-seal check for {conversation_id}: {e}");
        // Forget the version, so the next send that carries one checks again.
        if let Some(entry) = state.pre_seal_checked.lock().await.get_mut(conversation_id) {
            entry.1 = None;
        }
    }
}

/// Which pre-seal checks are due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckWhen {
    /// A send: the first in a while, or the roster changed.
    IntervalOrChange,
    /// An edit or redaction: only when the roster changed.
    ChangeOnly,
}

/// Whether a pre-seal check is due, recording it as done when it is. Pure.
///
/// "Changed" is a known version other than the one last seen; with no record
/// yet, any departure ever (`> 0`) counts, as nothing says it was handled.
fn pre_seal_check_due(
    checked: &mut std::collections::HashMap<String, (std::time::Instant, Option<i64>)>,
    conversation_id: &str,
    membership_version: Option<i64>,
    now: std::time::Instant,
    when: CheckWhen,
) -> bool {
    let due = match (checked.get(conversation_id), when) {
        (None, CheckWhen::IntervalOrChange) => true,
        (None, CheckWhen::ChangeOnly) => membership_version.is_some_and(|v| v > 0),
        (Some((at, seen)), _) => {
            let changed = membership_version.is_some() && membership_version != *seen;
            let stale = now.duration_since(*at) >= PRE_SEAL_CHECK_INTERVAL;
            changed || (when == CheckWhen::IntervalOrChange && stale)
        }
    };
    if due {
        checked.insert(conversation_id.to_string(), (now, membership_version));
    }
    due
}

/// Post-quantum suite migration for a single conversation (#454 P4).
///
/// Best-effort and capped by the shared `budget`.
async fn migrate_backstop(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
    budget: &mut usize,
) {
    if *budget >= super::migrate::MAX_MIGRATIONS_PER_SWEEP {
        return;
    }
    match super::migrate::migrate_to_current_suite_if_due(state, conversation_id, user_id).await {
        // Only a landed migration spends budget: an ineligible conversation did
        // no work, and a lost race left it eligible for the next sweep to retry.
        Ok(true) => {
            *budget += 1;
        }
        Ok(false) => {}
        Err(e) => {
            crate::diag!("[mls-sweep] suite migration for {conversation_id}: {e}");
        }
    }
}

/// Periodic own-leaf rotation for a single conversation (issue #666).
///
/// Bounds how long a stolen leaf key keeps reading: post-compromise security needs this device's own commit.
///
/// Also catches post-join rotations the live path missed.
///
/// Best-effort and capped by the shared `budget`.
async fn self_update_backstop(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
    budget: &mut usize,
) {
    if *budget >= super::self_update::MAX_SELF_UPDATES_PER_SWEEP {
        return;
    }
    match super::self_update::self_update_if_due(state, conversation_id, user_id).await {
        // Only a landed commit spends budget: a not-due group did no work, and a
        // lost race left the rotation due for the next sweep to retry.
        Ok(true) => {
            *budget += 1;
            crate::diag!("[mls-sweep] {conversation_id}: rotated own leaf");
        }
        Ok(false) => {}
        Err(e) => {
            crate::diag!("[mls-sweep] self-update for {conversation_id}: {e}");
        }
    }
}

/// Everything a device does when a `membership_changed` wake-up names one of its conversations.
///
/// Order matters, and it is the same order `groups::membership` uses:
///
/// 1. **Interleaved group catch-up**, so no un-ingested message's keys are dropped
///    (`max_past_epochs = 0`). It drains Welcomes first when its read says one is pending
///    for this device (#2160): this device may be the one that was just added.
/// 2. **On a leave only**, stage the remove: the leaver cannot remove itself (#1081); racing members converge via `LostRace`.
///
/// Every step is best-effort.
pub async fn apply_membership_wake(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
    is_leave: bool,
) {
    if let Err(e) = crate::commands::messages::catch_up_mls_group_interleaved(
        state,
        conversation_id,
        user_id,
    )
    .await
    {
        crate::diag!("[mls] catch_up_mls_group for {conversation_id}: {e}");
    }

    if is_leave {
        if let Err(e) = reconcile_if_tree_has_stale_leaf(state, conversation_id, user_id).await {
            crate::diag!("[mls] leave reconcile for {conversation_id}: {e}");
        }
    }
}

/// Reconcile `conversation_id` only if the local tree actually holds a leaf a
/// reconcile would evict. Two callers, both of which want exactly this shape:
///
/// * the sweep's backstop, retrying a remove commit that was dropped;
/// * [`apply_membership_wake`] on a **leave**, where nobody has staged the remove yet (#1081).
///
/// The precheck keeps it cheap enough for a wake-up path.
async fn reconcile_if_tree_has_stale_leaf(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
) -> Result<()> {
    if local_tree_drift(state, conversation_id, false).await? == TreeDrift::Settled {
        return Ok(());
    }

    crate::diag!(
        "[mls-sweep] {conversation_id}: stale leaf in local tree — staging the remove/eviction reconcile"
    );
    crate::commands::mls::reconcile_group_mls_impl(state, conversation_id, user_id).await?;
    Ok(())
}

/// The sweep's reconcile backstop: everything [`reconcile_if_tree_has_stale_leaf`]
/// retries, plus the ADD half (#1412).
///
/// A device skipped for an empty pool is DERIVED each pass (live, leafless, claimable), never recorded, so it cannot disagree with the tree.
///
/// Several members may race to add it; the DS CAS picks one.
///
/// Not run from the membership wake, where every member would race and burn claims.
///
/// Answers whether it reconciled.
pub(crate) async fn reconcile_if_tree_drifted(
    state: &Arc<AppState>,
    conversation_id: &str,
    user_id: &str,
) -> Result<bool> {
    let drift = local_tree_drift(state, conversation_id, true).await?;
    if drift == TreeDrift::Settled {
        return Ok(false);
    }

    crate::diag!(
        "[mls-sweep] {conversation_id}: {drift:?} — staging a reconcile"
    );
    crate::commands::mls::reconcile_group_mls_impl(state, conversation_id, user_id).await?;
    Ok(true)
}

/// What the cheap pre-check found, in the order it looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TreeDrift {
    /// The tree is what reconcile would make it.
    Settled,
    /// A leaf reconcile would remove ([`has_stale_leaf`]).
    StaleLeaf,
    /// A device reconcile would add ([`has_addable_device`]).
    MissingDevice,
}

/// Would reconcile ADD anyone — is a device reconcile wants in the tree, and
/// could add right now, missing from it (#1412)?
///
/// Derived from [`reconcile::desired_set`], so it predicts exactly reconcile's add set; `claimable` (incl. last-resort packages, #1571) is the KeyPackage half.
fn has_addable_device(
    tree_members: &[(String, String)],
    roster: &HashSet<String>,
    valid_devices: &HashSet<(String, String)>,
    claimable: &[(String, String)],
) -> bool {
    let desired = super::reconcile::desired_set(
        claimable,
        tree_members.iter(),
        roster,
        Some(valid_devices),
    );
    desired.iter().any(|key| !tree_members.contains(key))
}

/// Live devices of roster members that hold no leaf — the candidates
/// [`has_addable_device`] then narrows to the ones with a KeyPackage. Empty in
/// steady state, which is what lets the pre-check skip the KeyPackage read.
fn has_leafless_device(
    tree_members: &[(String, String)],
    roster: &HashSet<String>,
    valid_devices: &HashSet<(String, String)>,
) -> bool {
    valid_devices
        .iter()
        .any(|key| roster.contains(&key.0) && !tree_members.contains(key))
}

/// Does the local tree hold a leaf that reconcile would remove?
///
/// Derived FROM [`reconcile::desired_set`], so the precheck cannot drift from reconcile's rule.
///
/// `kp_keys` is empty: only the retention half matters.
///
/// It adds a DUPLICATE test (#1161 M7/H4): two leaves claiming one real device, which a set-based test misses.
fn has_stale_leaf(
    tree_members: &[(String, String)],
    roster: &HashSet<String>,
    valid_devices: &HashSet<(String, String)>,
) -> bool {
    let desired = super::reconcile::desired_set(
        &[],
        tree_members.iter(),
        roster,
        Some(valid_devices),
    );
    if tree_members.iter().any(|key| !desired.contains(key)) {
        return true;
    }
    let distinct: HashSet<&(String, String)> = tree_members.iter().collect();
    distinct.len() != tree_members.len()
}

/// Cheap pre-check for the reconcile backstop: does the LOCAL MLS ratchet tree
/// differ from what a declarative reconcile would make it?
///
/// * a leaf reconcile would evict — a device whose user has left the roster, or
///   whose `user_device` row is gone ([`has_stale_leaf`]);
/// * with `include_additions`, a device reconcile would ADD — live, on the
///   roster, leafless, and holding a claimable KeyPackage in the group's suite
///   ([`has_addable_device`], #1412).
///
/// Settled in steady state using only a local load and two light reads; the KeyPackage read only when a device lacks a leaf.
async fn local_tree_drift(
    state: &Arc<AppState>,
    conversation_id: &str,
    include_additions: bool,
) -> Result<TreeDrift> {
    // 1. Local tree membership and the group's suite — a local SQLite read, no
    //    network. Scope the !Send provider/group so neither crosses an await.
    let (tree_members, suite): (Vec<(String, String)>, _) = {
        let guard = state.local_db.lock().await;
        let db = match guard.as_ref() {
            Some(db) => db,
            // No local group open (never joined / already forgotten): this
            // device has nothing to evict and cannot commit an add.
            None => return Ok(TreeDrift::Settled),
        };
        // Storage-only read; no crypto backend.
        match load_stored_group(db.conn(), conversation_id) {
            StoredGroup::Loaded(group) => (
                group
                    .members()
                    .map(|m| {
                        let uid = parse_credential_user_id(&m.credential);
                        let did = parse_credential_device_id(&m.credential).unwrap_or_default();
                        (uid, did)
                    })
                    .collect(),
                group.ciphersuite(),
            ),
            // Missing / unreadable local group: nothing this device can commit.
            StoredGroup::Absent | StoredGroup::Unreadable(_) => return Ok(TreeDrift::Settled),
        }
    };
    if tree_members.is_empty() {
        return Ok(TreeDrift::Settled);
    }

    // 2. Desired roster from the same server-side definition reconcile uses (#987), incl. pending invitees.
    let roster: HashSet<String> =
        crate::commands::ds_reads::catch_up_full(state, conversation_id, false, false, true)
            .await?
            .roster
            .into_iter()
            .collect();

    // 3. Registered devices for the roster, as reconcile uses.
    let roster_ids: Vec<String> = roster.iter().cloned().collect();
    let valid_devices = crate::commands::ds_reads::registered_devices(state, &roster_ids, Some(conversation_id)).await?;

    // 4. A leaf is stale iff reconcile would remove it — see [`has_stale_leaf`].
    if has_stale_leaf(&tree_members, &roster, &valid_devices) {
        return Ok(TreeDrift::StaleLeaf);
    }
    if !include_additions || !has_leafless_device(&tree_members, &roster, &valid_devices) {
        return Ok(TreeDrift::Settled);
    }

    // 5. A leafless device is worth a reconcile only with a claimable KeyPackage in this suite.
    let claimable = crate::commands::ds_reads::claimable_devices(
        state,
        &roster_ids,
        Some(i64::from(u16::from(suite))),
        Some(conversation_id),
    )
    .await?;
    if has_addable_device(&tree_members, &roster, &valid_devices, &claimable) {
        return Ok(TreeDrift::MissingDevice);
    }
    Ok(TreeDrift::Settled)
}

#[cfg(test)]
mod tests {
    use super::{has_addable_device, has_leafless_device, has_stale_leaf};
    use std::collections::HashSet;

    fn key(u: &str, d: &str) -> (String, String) {
        (u.to_string(), d.to_string())
    }
    fn roster(users: &[&str]) -> HashSet<String> {
        users.iter().map(|u| u.to_string()).collect()
    }
    fn valid(pairs: &[(&str, &str)]) -> HashSet<(String, String)> {
        pairs.iter().map(|(u, d)| key(u, d)).collect()
    }

    #[test]
    fn a_settled_tree_has_nothing_stale() {
        assert!(!has_stale_leaf(
            &[key("alice", "a1"), key("bob", "b1")],
            &roster(&["alice", "bob"]),
            &valid(&[("alice", "a1"), ("bob", "b1")]),
        ));
    }

    /// The dropped-remove case the sweep exists to retry.
    #[test]
    fn a_leaf_whose_user_left_the_roster_is_stale() {
        assert!(has_stale_leaf(
            &[key("alice", "a1"), key("bob", "b1")],
            &roster(&["alice"]),
            &valid(&[("alice", "a1")]),
        ));
    }

    /// #1083: revoking one device must not drag its live sibling in.
    #[test]
    fn a_revoked_device_is_stale_but_its_live_sibling_is_not() {
        let tree = [key("alice", "a1"), key("alice", "a2")];
        let roster = roster(&["alice"]);

        assert!(
            has_stale_leaf(&tree, &roster, &valid(&[("alice", "a1")])),
            "the revoked a2 must register as stale"
        );
        // And with both live, nothing is stale — the sibling alone is not a reason.
        assert!(!has_stale_leaf(
            &tree,
            &roster,
            &valid(&[("alice", "a1"), ("alice", "a2")])
        ));
    }

    /// #1161 M7: two leaves claiming ONE real device is stale.
    #[test]
    fn two_leaves_claiming_one_device_are_stale() {
        assert!(has_stale_leaf(
            &[key("alice", "a1"), key("bob", "b1"), key("bob", "b1")],
            &roster(&["alice", "bob"]),
            &valid(&[("alice", "a1"), ("bob", "b1")]),
        ));
    }

    /// The committer's own leaf holds no KeyPackage and is not stale.
    #[test]
    fn a_retained_leaf_without_a_key_package_is_not_stale() {
        assert!(!has_stale_leaf(
            &[key("alice", "a1")],
            &roster(&["alice"]),
            &valid(&[("alice", "a1")]),
        ));
    }

    /// #1412: the device whose pool ran dry. It is live and on the roster but
    /// holds no leaf; once it has a KeyPackage again, reconcile would add it.
    #[test]
    fn a_leafless_device_with_a_key_package_is_addable() {
        let tree = [key("alice", "a1"), key("bob", "b1")];
        let roster = roster(&["alice", "bob"]);
        let valid = valid(&[("alice", "a1"), ("alice", "a2"), ("bob", "b1")]);
        assert!(has_leafless_device(&tree, &roster, &valid));
        assert!(has_addable_device(&tree, &roster, &valid, &[key("alice", "a2")]));
    }

    /// Still dry: reconcile could only skip it again.
    #[test]
    fn a_leafless_device_without_a_key_package_is_not_addable() {
        let tree = [key("alice", "a1"), key("bob", "b1")];
        let roster = roster(&["alice", "bob"]);
        let valid = valid(&[("alice", "a1"), ("alice", "a2"), ("bob", "b1")]);
        assert!(!has_addable_device(&tree, &roster, &valid, &[]));
    }

    /// A package from a revoked device, or from a user who is not on the roster,
    /// is not a reason to reconcile — `desired_set` would not add either (#679).
    #[test]
    fn revoked_or_off_roster_packages_are_not_addable() {
        let tree = [key("alice", "a1")];
        let roster = roster(&["alice"]);
        let valid = valid(&[("alice", "a1")]);
        assert!(!has_addable_device(
            &tree,
            &roster,
            &valid,
            &[key("alice", "a2"), key("mallory", "m1")],
        ));
        assert!(!has_leafless_device(&tree, &roster, &valid));
    }

    /// A device already in the tree keeps unclaimed packages; that is the
    /// normal state of every member and must read as settled.
    #[test]
    fn a_member_with_spare_key_packages_is_not_addable() {
        let tree = [key("alice", "a1"), key("bob", "b1")];
        let roster = roster(&["alice", "bob"]);
        let valid = valid(&[("alice", "a1"), ("bob", "b1")]);
        assert!(!has_leafless_device(&tree, &roster, &valid));
        assert!(!has_addable_device(
            &tree,
            &roster,
            &valid,
            &[key("alice", "a1"), key("bob", "b1")],
        ));
    }

    /// #1874: within the interval a burst checks once, but a changed membership
    /// version checks at once; an unknown version (older DS) keeps the interval.
    #[test]
    fn a_changed_membership_version_overrides_the_interval() {
        use super::{pre_seal_check_due, CheckWhen, PRE_SEAL_CHECK_INTERVAL};
        let send = CheckWhen::IntervalOrChange;
        let mut checked = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        let soon = t0 + std::time::Duration::from_secs(5);
        let mut due = |c: &str, v: Option<i64>, at, when| pre_seal_check_due(&mut checked, c, v, at, when);

        assert!(due("c", Some(0), t0, send), "first check");
        assert!(!due("c", Some(0), soon, send), "same version, within interval");
        assert!(!due("c", None, soon, send), "no version, within interval");
        assert!(due("c", Some(1), soon, send), "version changed");
        assert!(!due("c", Some(1), soon, send), "recorded");
        assert!(due("c", Some(1), t0 + PRE_SEAL_CHECK_INTERVAL * 2, send), "interval elapsed");
        assert!(due("other", None, soon, send), "per conversation");
    }

    /// Edits and redactions check only on a change, never on the interval.
    #[test]
    fn an_edit_checks_only_when_the_roster_changed() {
        use super::{pre_seal_check_due, CheckWhen, PRE_SEAL_CHECK_INTERVAL};
        let edit = CheckWhen::ChangeOnly;
        let mut checked = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        let late = t0 + PRE_SEAL_CHECK_INTERVAL * 2;
        let mut due = |c: &str, v: Option<i64>, at, when| pre_seal_check_due(&mut checked, c, v, at, when);

        assert!(!due("c", None, t0, edit), "older DS: nothing to go on");
        assert!(!due("c", Some(0), t0, edit), "nobody ever left");
        assert!(due("c", Some(2), t0, edit), "someone left, never checked");
        assert!(!due("c", Some(2), late, edit), "no interval for edits");
        assert!(due("c", Some(3), late, edit), "left again");
    }
}
