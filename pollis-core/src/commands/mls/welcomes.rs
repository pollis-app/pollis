//! Inbound MLS `Welcome` handling.

use openmls::prelude::*;
use openmls_traits::OpenMlsProvider;

use std::sync::Arc;
use tls_codec::Deserialize as TlsDeserialize;

use crate::error::Result;
use crate::state::AppState;

use super::key_packages::replenish_key_packages;
use super::provider::{welcome_ciphersuite, MlsProvider, PollisProvider};

/// Internal: deserialise a TLS-encoded `MlsMessageOut` (welcome wire format)
/// and persist the resulting MLS group state locally.
///
/// Returns the `(conversation_id, generation)` joined, for the post-join self-update (#666).
///
/// The generation comes from the GroupId, since a migrated group's Welcome admits us to the successor (#454).
///
/// Only under the lock of the group it joins: `held` is that witness, and a Welcome for any
/// other group is refused. A catch-up pass replays its group under the same lock, so no pass
/// can be between reading its group's epoch and applying commits to it while a Welcome
/// replaces that group (it would apply the old group's commits to the new one, destroy it,
/// and rejoin later, losing what was sealed in between).
pub async fn apply_welcome(
    state: &Arc<AppState>,
    welcome_bytes: &[u8],
    held: &crate::state::MlsLockHeld<'_>,
) -> Result<(String, i64)> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or_else(|| {
        crate::error::Error::User(crate::error::UserError::NotSignedIn)
    })?;

    let mut reader: &[u8] = welcome_bytes;
    let msg_in = MlsMessageIn::tls_deserialize(&mut reader)
        .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("welcome msg deserialize: {e}")))?;

    let welcome = match msg_in.extract() {
        MlsMessageBodyIn::Welcome(w) => w,
        _ => return Err(crate::error::Error::Other(anyhow::anyhow!(
            "expected Welcome message in mls_welcome"
        ))),
    };

    // Suite from the Welcome itself; an unknown code point is a hard failure, never a fallback.
    welcome_ciphersuite(&welcome).ok_or_else(|| {
        crate::error::Error::Other(anyhow::anyhow!(
            "welcome names a ciphersuite this build does not implement"
        ))
    })?;

    let provider = PollisProvider::new(db.conn());
    let raw_group_id = join_from_welcome(&provider, welcome, Some(held.group()))?;
    Ok(super::generation::split_mls_group_id(&raw_group_id))
}

/// Materialise group state from an already-suite-matched `Welcome`, returning
/// the joined group's RAW GroupId string — the conversation id for generation 0,
/// `"{conversation_id}#g{generation}"` for a successor lineage (see
/// [`super::generation`]).
///
/// openmls rejects duplicate GroupIds in `into_staged_welcome`, so the stale group is deleted first, scoped to the incoming GroupId (a predecessor survives).
///
/// That delete is the dangerous half (#1161 C1): the GroupId is attacker-supplied. Two guards:
///
/// * `expected`, when known, must match the GroupId's conversation.
/// * A local group at or above the Welcome's epoch is never replaced: a genuine re-admit is always above it.
pub(super) fn join_from_welcome<C>(
    provider: &MlsProvider<'_, C>,
    welcome: Welcome,
    expected: Option<&str>,
) -> Result<String>
where
    C: openmls_traits::crypto::OpenMlsCrypto + openmls_traits::random::OpenMlsRand,
{
    let join_config = super::provider::join_config();

    let processed = ProcessedWelcome::new_from_welcome(provider, &join_config, welcome)
        .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("process welcome: {e}")))?;

    let new_group_id = processed.unverified_group_info().group_id().clone();
    let welcome_epoch = processed.unverified_group_info().epoch().as_u64();

    let raw_group_id = String::from_utf8(new_group_id.as_slice().to_vec()).map_err(|_| {
        crate::error::Error::Other(anyhow::anyhow!("welcome carries a non-UTF-8 group id"))
    })?;
    let (conversation_id, generation) = super::generation::split_mls_group_id(&raw_group_id);
    if let Some(expected) = expected {
        if conversation_id != expected {
            return Err(crate::error::Error::Other(anyhow::anyhow!(
                "welcome filed under {expected} carries a group id for {conversation_id} — refusing"
            )));
        }
    }

    // A confirmed group of this lineage replaced here: the device never saw
    // its removal from it (#1772).
    let mut replaced_held = false;
    let held = match super::provider::StoredGroup::read(provider.storage(), &new_group_id) {
        super::provider::StoredGroup::Loaded(group) => Some(group),
        super::provider::StoredGroup::Absent => None,
        // A Welcome never replaces rows this build cannot read (#2158).
        super::provider::StoredGroup::Unreadable(why) => {
            return Err(crate::error::Error::Other(anyhow::anyhow!(
                "welcome for {raw_group_id}: this device holds that group and cannot read it \
                 ({why}) — refusing to replace it"
            )));
        }
    };
    if let Some(mut old_group) = held {
        let local_epoch = old_group.epoch().as_u64();
        // An unconfirmed branch at the Welcome's epoch is doomed, so the Welcome replaces it (#1220).
        let unconfirmed = super::join_branch::is_unconfirmed(
            provider.raw_conn(),
            &conversation_id,
            generation,
        );
        // So is a group a commit removed us from (#1772): it can never advance
        // again, and a commit that removed and re-added us in one go Welcomes
        // us at the very epoch it left the group at.
        let doomed = unconfirmed || !old_group.is_active();
        if !super::join_branch::welcome_may_replace(local_epoch, welcome_epoch, doomed) {
            return Err(crate::error::Error::Other(anyhow::anyhow!(
                "welcome for {raw_group_id} is at epoch {welcome_epoch} but this device already \
                 holds that group at epoch {local_epoch} — refusing to replace a group the commit \
                 log has already carried past it"
            )));
        }
        crate::diag!(
            "[mls] apply_welcome: replacing group {raw_group_id} at epoch {local_epoch} with the \
             Welcome's epoch {welcome_epoch}"
        );
        replaced_held = !unconfirmed;
        let _ = old_group.delete(provider.storage());
        super::join_branch::clear(provider.raw_conn(), &conversation_id, generation);
    }

    let staged = processed.into_staged_welcome(provider, None)
        .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("stage welcome: {e}")))?;

    staged.into_group(provider)
        .map_err(|e| crate::error::Error::Other(anyhow::anyhow!("into group: {e}")))?;
    // Added to the tree here: nothing sealed before this epoch was sent to
    // this device (#1312), unless it held the lineage before. Then only a
    // proven gap passes (#1772).
    super::join_branch::mark_fresh_if_first(provider.raw_conn(), &conversation_id, generation);
    super::join_branch::record_welcome_join(
        provider.raw_conn(),
        &conversation_id,
        generation,
        welcome_epoch,
        replaced_held,
    );

    Ok(raw_group_id)
}

/// What a Welcome would do on this device, read before anything is joined.
struct WelcomePeek {
    /// The lineage (conversation) it joins: the group whose lock its apply takes.
    conversation_id: String,
    /// It re-adds this device into a lineage whose CONFIRMED group it still holds below the
    /// Welcome's epoch (#1772), so that group is replayed first.
    replaces_held: bool,
}

/// [`WelcomePeek`] for one Welcome; `None` when it cannot be opened here (its apply fails the
/// same way).
///
/// Opening a Welcome consumes its KeyPackage, so the peek runs inside a
/// savepoint that is always rolled back. Nothing it reads is trusted: the answer
/// only picks the group whose lock the apply takes (the apply then refuses a
/// Welcome for any other group) and whether to replay a group this device holds.
fn peek_welcome(conn: &rusqlite::Connection, welcome_bytes: &[u8]) -> Option<WelcomePeek> {
    let mut reader: &[u8] = welcome_bytes;
    let MlsMessageBodyIn::Welcome(welcome) = MlsMessageIn::tls_deserialize(&mut reader).ok()?.extract()
    else {
        return None;
    };
    welcome_ciphersuite(&welcome)?;
    conn.execute_batch("SAVEPOINT welcome_peek").ok()?;
    let peek = {
        let provider = PollisProvider::new(conn);
        ProcessedWelcome::new_from_welcome(&provider, &super::provider::join_config(), welcome)
            .ok()
            .and_then(|processed| {
                let group_id = processed.unverified_group_info().group_id().clone();
                let welcome_epoch = processed.unverified_group_info().epoch().as_u64();
                let raw = String::from_utf8(group_id.as_slice().to_vec()).ok()?;
                let (conversation_id, generation) = super::generation::split_mls_group_id(&raw);
                let local_epoch = match super::provider::StoredGroup::read(provider.storage(), &group_id) {
                    super::provider::StoredGroup::Loaded(group) => Some(group.epoch().as_u64()),
                    // Its apply refuses an unreadable group, so nothing is replayed for it.
                    super::provider::StoredGroup::Absent
                    | super::provider::StoredGroup::Unreadable(_) => None,
                };
                let confirmed =
                    !super::join_branch::is_unconfirmed(conn, &conversation_id, generation);
                let replaces_held = confirmed && local_epoch.is_some_and(|e| e < welcome_epoch);
                Some(WelcomePeek {
                    conversation_id,
                    replaces_held,
                })
            })
    };
    let _ = conn.execute_batch("ROLLBACK TO welcome_peek; RELEASE welcome_peek");
    peek
}

/// One leaf of a Welcome's tree: `(user, device, signature key, scheme)`.
type TreeLeaf = (String, String, Vec<u8>, SignatureScheme);

/// Every leaf of the tree a Welcome would admit this device into, as
/// `(user, device, signature key, scheme)`, read before anything is joined.
///
/// Opening a Welcome consumes its KeyPackage, so, like
/// [`welcome_replaces_held_group`], the peek runs in a savepoint that is always
/// rolled back. The tree is the GroupInfo's, unverified: staging the Welcome
/// later verifies exactly this tree, so a tree that fails here never joins and
/// one that passes joins with the same leaves.
fn welcome_tree_leaves(
    conn: &rusqlite::Connection,
    welcome_bytes: &[u8],
) -> Option<Vec<TreeLeaf>> {
    let mut reader: &[u8] = welcome_bytes;
    let MlsMessageBodyIn::Welcome(welcome) = MlsMessageIn::tls_deserialize(&mut reader).ok()?.extract()
    else {
        return None;
    };
    let scheme = welcome_ciphersuite(&welcome)?.signature_algorithm();
    conn.execute_batch("SAVEPOINT welcome_tree_peek").ok()?;
    let leaves = {
        let provider = PollisProvider::new(conn);
        ProcessedWelcome::new_from_welcome(&provider, &super::provider::join_config(), welcome)
            .ok()
            .and_then(|processed| {
                let tree = processed.unverified_group_info().extensions().ratchet_tree()?;
                Some(
                    tree.ratchet_tree()
                        .leaves()
                        .map(|leaf| {
                            (
                                super::provider::parse_credential_user_id(leaf.credential()),
                                super::provider::parse_credential_device_id(leaf.credential())
                                    .unwrap_or_default(),
                                leaf.signature_key().as_slice().to_vec(),
                                scheme,
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
    };
    let _ = conn.execute_batch("ROLLBACK TO welcome_tree_peek; RELEASE welcome_tree_peek");
    leaves
}

/// #1851: refuse a Welcome whose tree holds a leaf its claimed account never
/// certified, BEFORE joining, so this device never enters an epoch shared with
/// it. `Some((user, device, reason))` names the leaf and refuses.
///
/// Revoked devices and unverifiable leaves do not refuse
/// ([`super::IdentityDirectory::never_certified`]). The cert material is the
/// DS's, pinned to local trust like the replay's, so a DS that withholds it
/// can only make a leaf unverifiable, never certify one.
async fn welcome_admits_never_certified_leaf(
    state: &Arc<AppState>,
    welcome_bytes: &[u8],
    user_id: &str,
) -> Option<(String, String, String)> {
    // #2185: taken BEFORE the cross-signing material is read. If the unlock's cert heal was
    // running then, a refusal is decided again after it, on material read after it.
    let heal = super::cert_heal::pending(state);
    let refusal = never_certified_leaf_in(state, welcome_bytes, user_id).await?;
    if let Some(heal) = heal {
        heal.await;
        return never_certified_leaf_in(state, welcome_bytes, user_id).await;
    }
    Some(refusal)
}

async fn never_certified_leaf_in(
    state: &Arc<AppState>,
    welcome_bytes: &[u8],
    user_id: &str,
) -> Option<(String, String, String)> {
    let leaves = {
        let guard = state.local_db.lock().await;
        let db = guard.as_ref()?;
        welcome_tree_leaves(db.conn(), welcome_bytes)?
    };
    let mut users: Vec<String> = leaves.iter().map(|(u, _, _, _)| u.clone()).collect();
    users.sort();
    users.dedup();
    let directory = match super::reconcile::load_pinned_identities(state, &users, user_id).await {
        Ok(dir) => dir,
        Err(e) => {
            crate::diag!(
                "[mls] poll_mls_welcomes: cross-signing material for a Welcome's tree could not \
                 be loaded ({e}) — its leaves stay unverifiable"
            );
            return None;
        }
    };
    #[cfg(feature = "test-harness")]
    super::group_state::rendezvous::park(super::group_state::rendezvous::Point::LeafDirectoryLoaded)
        .await;
    leaves.iter().find_map(|(user, device, key, scheme)| {
        directory
            .never_certified(user, device, key, *scheme)
            .map(|why| (user.clone(), device.clone(), why))
    })
}

tokio::task_local! {
    /// Set while this task runs a Welcome drain, so a poll it causes (a replay that found a
    /// group missing) is owed to it instead of starting a second drain inside the first.
    static DRAINING: ();
}

/// Whether a Welcome drain may start in this task now; when not, the poll is owed.
///
/// A drain waits on other groups' catch-ups (it replays the groups its Welcomes replace) and
/// takes each joined group's MLS lock. Inside a catch-up pass, which holds its own group's
/// catch-up and, while replaying, its MLS lock, that wait could close a cycle with another
/// task doing the same the other way round. So it never runs there: the poll is owed and the
/// outermost catch-up runs it once it holds nothing ([`drain_owed_welcomes`]). A drain never
/// waits while holding anything but the cross-process share, which every MLS section shares.
fn may_drain_now(state: &AppState) -> bool {
    let nested = crate::commands::messages::ingest_guard::in_catch_up_pass()
        || DRAINING.try_with(|_| ()).is_ok();
    if nested {
        state
            .welcome_poll_owed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    !nested
}

/// Whether a Welcome drain could run in this task now, without owing one (#2160): a catch-up
/// pass asks for a drain only where one can run, and elsewhere reads as before.
pub(crate) fn welcome_drain_may_run_here() -> bool {
    !crate::commands::messages::ingest_guard::in_catch_up_pass() && DRAINING.try_with(|_| ()).is_err()
}

/// Whether a catch-up pass must drain this device's Welcomes before it replays (#2160), from what
/// its own read says is pending ([`invariants::may_skip_welcome_drain`]): a Welcome addressed to
/// this device, a KeyPackage pool the drain would refill (the last-resort package included), or
/// a DS that does not say.
///
/// [`invariants::may_skip_welcome_drain`]: super::invariants::may_skip_welcome_drain
pub(crate) fn welcome_drain_wanted(pending: Option<&pollis_api::directory::DevicePending>) -> bool {
    let Some(p) = pending else {
        return true;
    };
    !super::invariants::may_skip_welcome_drain(
        Some(p.welcome_pending),
        p.unclaimed_key_packages,
        p.has_last_resort_key_package,
        super::key_packages::POOL_TARGET,
    )
}

/// Run a Welcome poll [`may_drain_now`] owed, if this task now may: what the outermost
/// catch-up does once its pass is done and its locks are released.
///
/// One at a time (`AppState::owed_welcome_drain`): a caller that finds one running waits for
/// it, then drains only if a poll is still owed. The running drain cleared the flag before its
/// fetch and drains once more for a poll owed while it ran, so a cleared flag means a fetch
/// made after this caller's poll was owed has answered it. Waiting is safe: a caller here holds
/// nothing (no pass, no drain, no MLS lock), so the drain it waits for never waits on it.
pub(crate) async fn drain_owed_welcomes(state: &Arc<AppState>, user_id: &str) {
    let owed = || state.welcome_poll_owed.load(std::sync::atomic::Ordering::SeqCst);
    if crate::commands::messages::ingest_guard::in_catch_up_pass()
        || DRAINING.try_with(|_| ()).is_ok()
        || !owed()
    {
        return;
    }
    // Test-harness only: park callers that found the poll owed, so a test lets several through.
    #[cfg(feature = "test-harness")]
    super::rendezvous::park(super::rendezvous::Point::OwedDrainChecked).await;
    let _one = state.owed_welcome_drain.lock().await;
    if !owed() {
        return;
    }
    let device_id = state.device_id.lock().await.clone();
    if let Some(device_id) = device_id {
        if let Err(e) = poll_mls_welcomes_inner(state, user_id, &device_id).await {
            crate::diag!("[mls] owed welcome poll: {e}");
        }
    }
}

/// Poll the remote `mls_welcome` table for undelivered Welcome messages
/// addressed to `user_id`.  Each one is applied locally and then marked
/// `delivered = 1` so it is not processed again.
///
/// Inside a catch-up pass it drains nothing and the poll is owed instead ([`may_drain_now`]).
pub async fn poll_mls_welcomes_inner(state: &Arc<AppState>, user_id: &str, device_id: &str) -> Result<()> {
    if !may_drain_now(state) {
        crate::diag!("[mls] poll_mls_welcomes: inside a catch-up pass; owed until it ends");
        return Ok(());
    }
    // At most one more drain for a poll owed while this one ran: bounded, never a loop.
    for _ in 0..2 {
        // This drain's own fetch answers any poll owed before it.
        state
            .welcome_poll_owed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        DRAINING
            .scope((), async {
                // Fetch-to-ack under the cross-process lock (#1599): a second process draining
                // the same Welcome would join the group a second time over the first's state.
                let _cross_process = state.cross_process_lock().await?;
                let follow_up = drain_welcomes(state, user_id, device_id).await?;
                follow_up.run(state, user_id, device_id).await;
                Ok::<(), crate::error::Error>(())
            })
            .await?;
        if !state
            .welcome_poll_owed
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            break;
        }
    }
    Ok(())
}

/// Test-harness only: apply and acknowledge this device's Welcomes and skip the follow-ups
/// (the post-join catch-up and self-update), so a test can hold a joined lineage stored but
/// not yet adopted (#2158).
#[cfg(feature = "test-harness")]
pub async fn drain_welcomes_without_follow_up(state: &Arc<AppState>, user_id: &str) -> Result<()> {
    let device_id = state.device_id.lock().await.clone().unwrap_or_default();
    DRAINING
        .scope((), async {
            let _cross_process = state.cross_process_lock().await?;
            drain_welcomes(state, user_id, &device_id).await.map(|_| ())
        })
        .await
}

/// [`poll_mls_welcomes_inner`] for the unlock (#1959): returns once every Welcome is applied,
/// acknowledged and its keys adopted, and runs the follow-ups (the post-join self-update, the
/// KeyPackage top-up, re-joins) in the background. The screen after the unlock needs the groups,
/// not those, and on a phone they took most of 25 s.
///
/// `rotation` (#2185) is the login's full KeyPackage rotation when the caller deferred it: it is
/// scheduled on EVERY call, whatever the drain found or whether it ran at all, and it replaces
/// the count-driven top-up.
pub async fn poll_mls_welcomes_deferring(
    state: &Arc<AppState>,
    user_id: &str,
    device_id: &str,
    rotation: KeyPackageRotation,
) -> Result<()> {
    // Scoped to the DB open this login runs against (#2185): never rotated from a later one.
    let rotate = (rotation == KeyPackageRotation::Deferred)
        .then(|| super::cert_heal::HealScope::current(state));
    let only_rotation = || WelcomeFollowUp { refill: false, rotate, joined: Vec::new(), failed: Vec::new() };
    if !may_drain_now(state) {
        crate::diag!("[mls] poll_mls_welcomes: inside a catch-up pass; owed until it ends");
        spawn_follow_up(state, user_id, device_id, only_rotation());
        return Ok(());
    }
    state
        .welcome_poll_owed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let drained = DRAINING
        .scope((), async {
            let _cross_process = state.cross_process_lock().await?;
            drain_welcomes(state, user_id, device_id).await
        })
        .await;
    match drained {
        Ok(mut follow_up) => {
            follow_up.rotate = rotate;
            spawn_follow_up(state, user_id, device_id, follow_up);
            Ok(())
        }
        Err(e) => {
            spawn_follow_up(state, user_id, device_id, only_rotation());
            Err(e)
        }
    }
}

/// Where the login's full KeyPackage rotation runs (#2185).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPackageRotation {
    /// Already done, before the Welcome drain.
    Inline,
    /// After the drain, in its background follow-up.
    Deferred,
}

impl KeyPackageRotation {
    /// Deferred only for an account whose local DB is open, held MLS state at every open in
    /// this process, and owes no rotation from an earlier fresh open (a persistent flag, so a
    /// relaunch before it succeeded still rotates inline): a fresh or wiped DB lost the private
    /// keys behind the published pool, so it is replaced before anything can claim from it. Pure.
    pub fn for_login(db_open_for_user: bool, fresh_this_session: bool, rotation_owed: bool) -> Self {
        if db_open_for_user && !fresh_this_session && !rotation_owed {
            Self::Deferred
        } else {
            Self::Inline
        }
    }
}

/// Run `follow_up` behind the caller, kept for `settle_background`. Nothing to do, no task.
fn spawn_follow_up(state: &Arc<AppState>, user_id: &str, device_id: &str, follow_up: WelcomeFollowUp) {
    if follow_up.is_empty() {
        return;
    }
    let task_state = Arc::clone(state);
    let (user_id, device_id) = (user_id.to_string(), device_id.to_string());
    state.spawn_background(async move {
        // Under the cross-process lock again, as when they ran inline.
        let _cross_process = match task_state.cross_process_lock().await {
            Ok(guard) => guard,
            Err(e) => {
                crate::diag!("[mls] poll_mls_welcomes: follow-ups skipped, no state lock: {e}");
                return;
            }
        };
        follow_up.run(&task_state, &user_id, &device_id).await;
    });
}

/// What a drain leaves to do once its Welcomes are applied and acknowledged.
struct WelcomeFollowUp {
    refill: bool,
    /// The login's full KeyPackage rotation (#2185), in place of the top-up, scoped to the DB
    /// open it was scheduled for.
    rotate: Option<super::cert_heal::HealScope>,
    joined: Vec<(String, i64)>,
    failed: Vec<String>,
}

impl WelcomeFollowUp {
    fn is_empty(&self) -> bool {
        !self.refill && self.rotate.is_none() && self.joined.is_empty() && self.failed.is_empty()
    }

    async fn run(self, state: &Arc<AppState>, user_id: &str, device_id: &str) {
        // Top the pool up when low (#1412); the drain carries the pool size. A login's full
        // rotation replaces it, and runs last.
        if self.refill && self.rotate.is_none() {
            if let Err(e) = replenish_key_packages(state, user_id, device_id).await {
                crate::diag!("[mls] KP replenishment failed (non-fatal): {e}");
            }
        }
        self_update_joined_groups(state, user_id, &self.joined).await;
        rejoin_after_failed_welcomes(state, user_id, &self.failed, &self.joined).await;
        // After the self-updates and re-joins (#2185), so a device is never kept out of a group
        // it could not join while the whole pool is rebuilt and posted.
        if let Some(scope) = self.rotate {
            if let Err(e) =
                super::key_packages::rotate_key_packages(state, user_id, device_id, scope).await
            {
                crate::diag!("[mls] KeyPackage rotation failed (non-fatal): {e}");
            }
        }
    }
}

/// Fetch, apply and acknowledge this device's Welcomes, and adopt the joined groups' keys.
/// The caller holds the cross-process lock (#1599).
async fn drain_welcomes(
    state: &Arc<AppState>,
    user_id: &str,
    device_id: &str,
) -> Result<WelcomeFollowUp> {
    // The DS scopes the drain to the verified signing device (#987).
    let super::ds_reads::FetchedWelcomes {
        items,
        unclaimed_key_packages,
        has_last_resort_key_package,
    } = super::ds_reads::fetch_welcomes(state, user_id, device_id).await?;

    let had_welcomes = !items.is_empty();

    // A re-add Welcome replaces the group this device still holds for that
    // lineage. Replay that group first, as far as the log goes (#1772): what
    // was sealed to it before its removal opens now instead of being lost, and
    // the replay reaches the commit that removed it, which proves exactly
    // where the time out of the tree began.
    let peeks: Vec<Option<WelcomePeek>> = {
        let guard = state.local_db.lock().await;
        match guard.as_ref() {
            Some(db) => items.iter().map(|item| peek_welcome(db.conn(), &item.bytes)).collect(),
            None => items.iter().map(|_| None).collect(),
        }
    };
    let mut held_below: Vec<String> = Vec::new();
    for peek in peeks.iter().flatten() {
        if peek.replaces_held && !held_below.contains(&peek.conversation_id) {
            held_below.push(peek.conversation_id.clone());
        }
    }
    for conversation_id in &held_below {
        crate::diag!(
            "[mls] poll_mls_welcomes: a Welcome re-adds this device to {conversation_id}, whose \
             group it still holds — replaying that group to its removal first"
        );
        // Boxed: the catch-up can poll Welcomes again (its no-GroupInfo branch).
        if let Err(e) = Box::pin(crate::commands::messages::catch_up_mls_group_interleaved(
            state,
            conversation_id,
            user_id,
        ))
        .await
        {
            crate::diag!(
                "[mls] poll_mls_welcomes: replay of {conversation_id} before its Welcome failed: {e}"
            );
        }
    }
    // Ack even apply failures (they would loop forever), but re-join those conversations after the ack (#1571).
    let mut processed_ids: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    // Joined lineages, deduped per conversation, highest generation wins (#666, #454).
    let mut joined: Vec<(String, i64)> = Vec::new();
    for (
        super::ds_reads::FetchedWelcome {
            id,
            bytes,
            conversation_id: filed_under,
        },
        peek,
    ) in items.into_iter().zip(peeks)
    {
        // #1851: never join a tree holding a leaf its account never certified.
        // Acked and re-joined like any failed Welcome; the external join
        // applies the same refusal, so this device stays out until members
        // have evicted the leaf.
        if let Some((leaf_user, leaf_device, why)) =
            welcome_admits_never_certified_leaf(state, &bytes, user_id).await
        {
            crate::diag!(
                "[mls] poll_mls_welcomes: refusing welcome {id} (filed under {filed_under:?}): \
                 its tree holds a leaf for {leaf_user}:{leaf_device} not certified by that \
                 account ({why})"
            );
            super::group_state::record_uncertified_leaf_event(
                state,
                user_id,
                filed_under.as_deref().unwrap_or_default(),
                &leaf_user,
                &leaf_device,
                &why,
            )
            .await;
            if let Some(conversation_id) = filed_under {
                if !failed.contains(&conversation_id) {
                    failed.push(conversation_id);
                }
            }
            processed_ids.push(id);
            continue;
        }
        // Test-harness only: park a drain with its replays done and this Welcome not applied.
        #[cfg(feature = "test-harness")]
        super::rendezvous::park(super::rendezvous::Point::WelcomeBeforeApply).await;
        // Applied under the lock of the group it joins, taken now that the replays above are
        // done (the lock is not re-entrant): a pass that started on the held group finishes
        // first, and `join_from_welcome` re-checks `welcome_may_replace` against whatever it
        // left. The corroboration below stands in for the filed-under check.
        let applied = match peek {
            Some(peek) => {
                let guard = match state.mls_group_lock(&peek.conversation_id).await {
                    Ok(guard) => guard,
                    Err(e) => {
                        // Not acknowledged: the next drain applies it.
                        crate::diag!(
                            "[mls] poll_mls_welcomes: welcome {id} left for the next drain, its \
                             group's lock is unavailable: {e}"
                        );
                        continue;
                    }
                };
                let held = crate::state::MlsLockHeld::from_guard(&guard);
                apply_welcome(state, &bytes, &held).await
            }
            None => Err(crate::error::Error::Other(anyhow::anyhow!(
                "welcome cannot be opened on this device"
            ))),
        };
        match applied {
            Ok((conversation_id, generation)) => {
                crate::diag!("[mls] poll_mls_welcomes: applied welcome {id}");
                if welcome_is_corroborated(state, &conversation_id, generation).await {
                    match joined.iter_mut().find(|(c, _)| c == &conversation_id) {
                        Some(entry) => entry.1 = entry.1.max(generation),
                        None => joined.push((conversation_id, generation)),
                    }
                }
            }
            Err(e) => {
                crate::diag!(
                    "[mls] poll_mls_welcomes: failed to apply welcome {id} (filed under \
                     {filed_under:?}): {e} — acknowledging it and re-joining that \
                     conversation now (#1571)"
                );
                if let Some(conversation_id) = filed_under {
                    if !failed.contains(&conversation_id) {
                        failed.push(conversation_id);
                    }
                }
            }
        }
        processed_ids.push(id);
    }

    // W5 seam: mark delivered=1 through the Delivery Service (sole writer).
    if !processed_ids.is_empty() {
        let body = pollis_api::writes::AckBody {
            welcome_ids: processed_ids,
            // No-auth fallback for the acting user; never widens what the caller may do.
            user_id: Some(user_id.to_string()),
        };
        match super::ds_client::ds_post(state, &body).await {
            Ok(resp) if resp.status().is_success() => {}
            Ok(resp) => {
                let s = resp.status();
                let txt = resp.text().await.unwrap_or_default();
                crate::diag!("[mls] poll_mls_welcomes: DS ack {s}: {txt}");
            }
            Err(e) => {
                crate::diag!("[mls] poll_mls_welcomes: DS ack failed: {e}");
            }
        }
    }

    let refill = super::key_packages::drain_wants_refill(
        had_welcomes,
        unclaimed_key_packages,
        has_last_resort_key_package,
    );

    adopt_undrainable_joins(state, &joined).await;

    // Adopt pin keys (#99) BEFORE the self-update moves the epoch past the adder's re-wrap.
    for (conversation_id, _) in &joined {
        crate::commands::pinned_messages::try_adopt_pin_key(state, conversation_id).await;
        crate::commands::file_keys::try_adopt_file_keys(state, conversation_id).await;
    }

    Ok(WelcomeFollowUp { refill, rotate: None, joined, failed })
}

/// Re-join each conversation whose Welcome this pass could not apply (#1571).
///
/// The ack lets the I6 gate admit an external join now, so the gap since the failed add is shown as a loss.
///
/// No loop: one attempt per failed Welcome; skipped if this pass joined it or a group is held.
async fn rejoin_after_failed_welcomes(
    state: &Arc<AppState>,
    user_id: &str,
    failed: &[String],
    joined: &[(String, i64)],
) {
    for conversation_id in failed {
        if joined.iter().any(|(c, _)| c == conversation_id) {
            continue;
        }
        let held = {
            let guard = state.local_db.lock().await;
            guard
                .as_ref()
                .is_some_and(|db| super::group_state::has_local_group(db.conn(), conversation_id))
        };
        if held {
            continue;
        }
        crate::diag!(
            "[mls] poll_mls_welcomes: {conversation_id}: Welcome unusable and no group held — \
             re-joining now"
        );
        // Boxed: the catch-up can poll Welcomes again (its no-GroupInfo branch),
        // which makes this future recursive.
        if let Err(e) = Box::pin(crate::commands::messages::catch_up_mls_group_interleaved(
            state,
            conversation_id,
            user_id,
        ))
        .await
        {
            crate::diag!(
                "[mls] poll_mls_welcomes: re-join of {conversation_id} after a failed Welcome \
                 failed: {e}"
            );
        }
    }
}

/// Does the conversation a just-applied Welcome claims actually list us as a
/// member? If not, drop the group it materialised (#1161 C1).
///
/// The Welcome's GroupId is chosen by whoever wrote the row, so it could point us at any conversation.
///
/// It also checks the lineage: the genuine commit is logged with its Welcome, so a log head below our epoch means a fabrication.
///
/// Fails OPEN on anything short of a definite "no".
async fn welcome_is_corroborated(
    state: &Arc<AppState>,
    conversation_id: &str,
    generation: i64,
) -> bool {
    // Consumed up front, whatever the verdict, so a marker can never outlive
    // the join that wrote it (#1571).
    let fresh = {
        let guard = state.local_db.lock().await;
        guard
            .as_ref()
            .is_some_and(|db| super::join_branch::take_fresh(db.conn(), conversation_id, generation))
    };
    let snap = match super::ds_reads::conversation_snapshot(
        state,
        super::ds_reads::state_query(conversation_id, Some(generation)),
    )
    .await
    {
        Ok(snap) => snap,
        Err(e) => {
            crate::diag!(
                "[mls] poll_mls_welcomes: cannot corroborate the welcome for {conversation_id} \
                 ({e}) — keeping the join"
            );
            return true;
        }
    };
    let joined_epoch = {
        let guard = state.local_db.lock().await;
        guard.as_ref().and_then(|db| {
            match super::provider::load_stored_group_at(db.conn(), conversation_id, generation) {
                super::provider::StoredGroup::Loaded(g) => Some(g.epoch().as_u64()),
                // Unreadable: nothing to judge, and nothing is deleted (#2158).
                super::provider::StoredGroup::Absent
                | super::provider::StoredGroup::Unreadable(_) => None,
            }
        })
    };
    let epoch_is_in_the_log = match joined_epoch {
        Some(epoch) => u64::try_from(snap.head).is_ok_and(|head| head >= epoch),
        // Nothing stored — nothing to corroborate or discard.
        None => true,
    };
    if snap.authorized && snap.is_member != Some(false) && epoch_is_in_the_log {
        // #1571: a late Welcome records the same entitlement marker as an external join.
        let guard = state.local_db.lock().await;
        if let Some(db) = guard.as_ref() {
            super::join_branch::record_entitlement(
                db.conn(),
                conversation_id,
                generation,
                fresh,
                snap.device_registered_at.as_deref(),
                snap.member_since.as_deref(),
            );
        }
        return true;
    }
    crate::diag!(
        "[mls] poll_mls_welcomes: a welcome admitted this device to {conversation_id} generation \
         {generation} at epoch {joined_epoch:?}, but the conversation does not corroborate it \
         (authorized={}, is_member={:?}, log head={}) — discarding the group it created",
        snap.authorized, snap.is_member, snap.head
    );
    if let Err(e) =
        super::group_state::forget_local_mls_group_at(state, conversation_id, generation).await
    {
        crate::diag!(
            "[mls] poll_mls_welcomes: could not discard the uncorroborated group for \
             {conversation_id}: {e}"
        );
    }
    false
}

/// Adopt a newly-joined lineage in the one case the catch-up backstop cannot
/// reach: we hold **no group at all** on our recorded generation (#454 P4).
///
/// Otherwise `process_pending_commits` drains the predecessor first, since adoption deletes its keys.
///
/// A member added after migration has no predecessor and would never hop, so it adopts here.
///
/// Not capped: a deferred adoption would never be fixed.
async fn adopt_undrainable_joins(state: &Arc<AppState>, joined: &[(String, i64)]) {
    for (conversation_id, generation) in joined {
        let predecessor = {
            let guard = state.local_db.lock().await;
            guard.as_ref().and_then(|db| adoptable(db.conn(), conversation_id, *generation))
        };
        if let Some(predecessor) = predecessor {
            crate::diag!(
                "[mls] poll_mls_welcomes: {conversation_id} joined at generation {generation} \
                 with no group on {predecessor} — adopting immediately"
            );
            super::group_state::adopt_generation_locked(
                state,
                conversation_id,
                predecessor,
                *generation,
            )
            .await;
        }
    }
}

/// The predecessor to adopt `generation` over at once, if [`adopt_undrainable_joins`] may: the
/// device holds no group on its recorded generation, and no lineage from there through
/// `generation` is unreadable (#2158). An unreadable one, predecessor or in between, is never
/// left behind; the next pass recovers through the join gate, whose external join holds too.
pub(super) fn adoptable(
    conn: &rusqlite::Connection,
    conversation_id: &str,
    generation: i64,
) -> Option<i64> {
    let local = super::generation::local_generation(conn, conversation_id);
    if generation <= local {
        return None;
    }
    let drainable = !matches!(
        super::provider::load_stored_group_at(conn, conversation_id, local),
        super::provider::StoredGroup::Absent
    );
    if drainable || super::provider::StoredGroup::first_unreadable(conn, conversation_id, generation).is_some() {
        return None;
    }
    Some(local)
}

/// Post-join self-update (issue #666): rotate our own leaf in each group we just
/// joined, so it stops being an *unmerged* leaf.
///
/// Unmerged leaves make commits grow with N, not log N.
///
/// Best-effort, after the DS ack and KP replenish, so it cannot strand a Welcome.
async fn self_update_joined_groups(state: &Arc<AppState>, user_id: &str, joined: &[(String, i64)]) {
    // Cap the burst: a wiped device re-processes every Welcome.
    for (conversation_id, _) in joined.iter().take(super::self_update::MAX_SELF_UPDATES_PER_SWEEP) {
        // Catch up first (interleaved) so the commit is not from a stale epoch.
        if let Err(e) =
            crate::commands::messages::catch_up_mls_group_interleaved(state, conversation_id, user_id)
                .await
        {
            crate::diag!("[mls] post-join self-update: catch-up for {conversation_id} failed: {e}");
            continue;
        }
        match super::self_update::self_update_if_due(state, conversation_id, user_id).await {
            Ok(true) => {
                crate::diag!("[mls] post-join self-update: merged own leaf in {conversation_id}");
            }
            Ok(false) => {}
            Err(e) => {
                crate::diag!("[mls] post-join self-update for {conversation_id} failed: {e}");
            }
        }
    }
    if joined.len() > super::self_update::MAX_SELF_UPDATES_PER_SWEEP {
        crate::diag!(
            "[mls] post-join self-update: {} of {} groups deferred to the next sweep",
            joined.len() - super::self_update::MAX_SELF_UPDATES_PER_SWEEP,
            joined.len()
        );
    }
}

/// Re-arm welcome delivery so `poll_mls_welcomes` re-processes Welcomes and a
/// freshly-created/wiped local DB recovers all MLS group memberships.
///
/// Called on an empty `mls_kv`, AFTER `ensure_device_cert`, so the signed reset authenticates.
///
/// Scoped to THIS device when one exists, so siblings keep their MLS state.
pub async fn reset_welcome_delivery(state: &Arc<AppState>, user_id: &str) -> Result<()> {
    let maybe_device_id = state
        .keystore
        .load_for_user("device_id", user_id)
        .await
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok());

    // The DS derives the recipient from the authenticated user; the body
    // only carries the device scope (null ⇒ all of this user's welcomes).
    let body = pollis_api::writes::ResetBody {
        device_id: maybe_device_id,
        // No-auth fallback for the acting user; never widens what the caller may do.
        user_id: Some(user_id.to_string()),
    };
    match super::ds_client::ds_post(state, &body).await {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => {
            let s = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            crate::diag!("[mls] reset_welcome_delivery: DS reset {s}: {txt}");
        }
        Err(e) => {
            crate::diag!("[mls] reset_welcome_delivery: DS reset failed: {e}");
        }
    }

    Ok(())
}

pub async fn poll_mls_welcomes(
    state: &Arc<AppState>,
    user_id: String,
) -> Result<()> {
    let device_id = state.device_id.lock().await.clone()
        .ok_or_else(|| crate::error::Error::Other(anyhow::anyhow!("device_id not set")))?;
    poll_mls_welcomes_inner(state, &user_id, &device_id).await
}

#[cfg(test)]
mod rotation_tests {
    use super::KeyPackageRotation;

    /// #2185: the rotation leaves the login path only for a DB that held MLS state at every open.
    #[test]
    fn the_rotation_stays_inline_unless_the_db_is_established() {
        assert_eq!(KeyPackageRotation::for_login(true, false, false), KeyPackageRotation::Deferred);
        for (open, fresh, owed) in [
            (true, true, false),
            (true, false, true),
            (false, false, false),
            (false, true, true),
        ] {
            assert_eq!(KeyPackageRotation::for_login(open, fresh, owed), KeyPackageRotation::Inline);
        }
    }
}
