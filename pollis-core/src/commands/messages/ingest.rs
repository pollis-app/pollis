use rusqlite::OptionalExtension;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::error::Result;
use crate::state::AppState;

/// The one batched store both the per-epoch hook and the pre-merge sweep use (#2174).
pub(in crate::commands::messages) mod epoch_store;
use epoch_store::{store_epoch_run, EpochStore, RunEnvelope, RunSite};

/// One row from `message_envelope`:
/// `(id, sender_id, ciphertext, reply_to_id, target_message_id, sent_at, type, seq)`.
///
/// `seq` is the DS delivery position (#1087), the cursor; `sent_at` only fills the legacy `last_fetched_at`.
type EnvelopeRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    i64,
);

/// One catch-up's envelopes bucketed per bound conversation, in listing order.
type PerConversation = Vec<(String, Vec<EnvelopeRow>)>;

/// The DS's group-wide arrival position of each envelope in a
/// [`PerConversation`], same shape: `arrival[ci][ei]` is `per_conv[ci].1[ei]`'s.
type Arrival = Vec<Vec<Option<i64>>>;

/// Whether a tombstone's redaction is done here or must be retried (#693 / #661 WS1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DeleteResolution {
    /// Done: applied now, already applied, or the target will never arrive (pre-join).
    Handled,
    /// Retry later: a transient DB error, or the target is not ingested yet.
    Pending,
}

/// One conversation's pass: its watermark and newly decrypted inbound messages (#857, #1628).
struct ConvIngest {
    conversation_id: String,
    /// The cursor this device may advance to: `(seq, sent_at)` of the highest handled envelope (#1087).
    watermark: Option<(i64, String)>,
    /// Ids of messages persisted for the FIRST time on this pass, authored by
    /// someone else: the receipts a DM owes (#857), and the news a wake may announce (#1628).
    newly_delivered: Vec<String>,
}

/// What one [`open_and_persist`] attempt came to (#1312).
#[derive(Debug, PartialEq, Eq)]
enum Ingested {
    /// Opened — or already held, or nothing to open. Carries the message id
    /// when this persisted a NEW inbound message (DM receipts #857, wake news #1628).
    Opened(Option<String>),
    /// The bytes would not open at the epoch they claim; carries why (#1520).
    Failed(crate::commands::mls::DecryptFailure),
}

/// The last failure reason logged per envelope id (#1520), so each is logged once per reason.
static LOGGED_FAILURES: std::sync::Mutex<
    Option<HashMap<String, crate::commands::mls::DecryptFailureKind>>,
> = std::sync::Mutex::new(None);

/// Past this many remembered envelopes the memory is cleared rather than
/// grown: the worst case is one repeated line per envelope, not a leak.
const LOGGED_FAILURES_CAP: usize = 4096;

/// Test-harness only (#1629): every envelope whose decrypt failure was logged, and why.
#[cfg(feature = "test-harness")]
pub fn logged_decrypt_failures() -> Vec<(String, crate::commands::mls::DecryptFailureKind)> {
    LOGGED_FAILURES
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .map(|m| m.into_iter().collect())
        .unwrap_or_default()
}

/// Whether this failure of envelope `id` is new to this process — never seen,
/// or seen with a different reason. Records it either way.
fn first_sighting(id: &str, kind: crate::commands::mls::DecryptFailureKind) -> bool {
    let Ok(mut guard) = LOGGED_FAILURES.lock() else {
        return true;
    };
    let seen = guard.get_or_insert_with(HashMap::new);
    if seen.get(id) == Some(&kind) {
        return false;
    }
    if seen.len() >= LOGGED_FAILURES_CAP {
        seen.clear();
    }
    seen.insert(id.to_string(), kind);
    true
}

/// Log a decrypt failure as it happens (#1520), once per envelope and reason.
/// Ids, positions and the failing step only — never content or key material.
fn note_decrypt_failure(
    conversation_id: &str,
    env_type: &str,
    id: &str,
    why: &crate::commands::mls::DecryptFailure,
) -> Ingested {
    use crate::commands::mls::DecryptFailureKind;
    // This device's own envelope fanned back (#1629): nothing to open, and nothing lost.
    if why.kind == DecryptFailureKind::OwnEnvelope {
        return Ingested::Opened(None);
    }
    if first_sighting(id, why.kind) {
        // Never opened here (held envelopes are skipped), so a reused key means the sender reused it.
        let fork = if why.kind == DecryptFailureKind::SecretReuse {
            " — an envelope this device never opened: the sender reused a ratchet generation"
        } else {
            ""
        };
        crate::diag!("[decrypt] {conversation_id}: {env_type} {id} would not open — {why}{fork}");
    }
    Ingested::Failed(*why)
}

/// Decide a delete tombstone's fate from its redaction outcome (pure; see `delete_resolution_tests`):
///   * `applied_rows` — `None` if the redaction `UPDATE` errored (transient →
///     retry), else `Some(n)` rows redacted now.
///   * `target_present` — a `message` row with this id exists locally (redacted
///     or not). Only consulted on the zero-row path.
///   * `target_awaiting_ingest` — the target's envelope is still in this
///     conversation's fetch set at an epoch the replay has not reached, i.e.
///     absent *because we have not caught up yet* (retry) rather than absent
///     *because it is a pre-join message we will never receive* (terminal).
///
/// The only silent advance is over a target this device provably never receives (an accepted loss).
fn resolve_delete(
    applied_rows: Option<usize>,
    target_present: bool,
    target_awaiting_ingest: bool,
) -> DeleteResolution {
    match applied_rows {
        // The UPDATE errored: treat as transient and retry rather than drop the redaction.
        None => DeleteResolution::Pending,
        // Rows redacted now — applied.
        Some(n) if n >= 1 => DeleteResolution::Handled,
        // Zero rows: nothing un-redacted matched.
        Some(_) => {
            if target_present {
                // The row exists but was already redacted — idempotent, handled.
                DeleteResolution::Handled
            } else if target_awaiting_ingest {
                // Absent only because we have not decrypted the target yet.
                DeleteResolution::Pending
            } else {
                // Absent for good (pre-join): vacuously satisfied.
                DeleteResolution::Handled
            }
        }
    }
}

/// Pull new envelopes for a channel from remote, decrypt, and persist into the
/// local `message` table (the authoritative history for this device).
///
/// Catches up the whole MLS group, since a group's channels share it (see [`catch_up_mls_group_interleaved`]).
pub async fn ingest_channel_envelopes_inner(
    state: &Arc<AppState>,
    user_id: &str,
    channel_id: &str,
) -> Result<()> {
    // Welcomes are drained by the catch-up itself when its read says one is pending (#2160).
    let mls_group_id = match cached_channel_group(channel_id) {
        // Known: the catch-up below checks membership itself, so no lookup is needed.
        Some(group) => group,
        None => {
            // One round trip resolves the group and membership; unauthorized falls back to local.
            let resolved = crate::commands::ds_reads::catch_up(state, channel_id, false, false).await?;
            if !resolved.authorized {
                return Ok(());
            }
            remember_channel_group(channel_id, &resolved.mls_group_id);
            resolved.mls_group_id
        }
    };

    // Catch up the whole group (all sibling channels) in one epoch-stepped pass.
    catch_up_mls_group_interleaved(state, &mls_group_id, user_id).await?;
    // A moved group's imported records (#1180), when the pass said there are unread ones; a
    // secret channel's are its group's (#2555).
    let ingest_group = owning_group_of(&mls_group_id).unwrap_or(mls_group_id);
    crate::commands::discord_move::ingest::pull_if_behind(state, &ingest_group, user_id).await;
    Ok(())
}

/// The group owning each secret channel this process has caught up (#2555): its MLS group is
/// the channel, but its imported records are the group's. Bounded like [`CHANNEL_GROUPS`].
static OWNING_GROUPS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

fn remember_owning_group(secret_channel: &str, group_id: &str) {
    let mut map = OWNING_GROUPS.lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= CHANNEL_GROUPS_MAX {
        map.clear();
    }
    map.insert(secret_channel.to_string(), group_id.to_string());
}

fn owning_group_of(secret_channel: &str) -> Option<String> {
    OWNING_GROUPS.lock().unwrap_or_else(|p| p.into_inner()).get(secret_channel).cloned()
}

/// The MLS group behind each channel this process has resolved (#1610). A channel belongs to
/// one group for its whole life, so the lookup is needed once, not on every ingest. In memory
/// only, and bounded: a full map is dropped, costing one lookup per channel.
static CHANNEL_GROUPS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

const CHANNEL_GROUPS_MAX: usize = 1024;

pub(crate) fn cached_channel_group(channel_id: &str) -> Option<String> {
    CHANNEL_GROUPS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(channel_id)
        .cloned()
}

/// Test-only: what this process remembers as `channel_id`'s group, or set it to `group`, so
/// flows can poison the cache and prove a reader recovers (#2166).
#[cfg(feature = "test-harness")]
pub fn test_channel_group(channel_id: &str, group: Option<&str>) -> Option<String> {
    if let Some(g) = group {
        remember_channel_group(channel_id, g);
    }
    cached_channel_group(channel_id)
}

/// Drop `channel_id`'s remembered group, after it led a reader to a key that did not fit
/// (#2166): the next lookup asks the DS again.
pub(crate) fn forget_channel_group(channel_id: &str) {
    CHANNEL_GROUPS.lock().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
}

pub(crate) fn remember_channel_group(channel_id: &str, mls_group_id: &str) {
    // An empty id is the DS not resolving it; never cache that.
    if mls_group_id.is_empty() {
        return;
    }
    let mut map = CHANNEL_GROUPS.lock().unwrap_or_else(|p| p.into_inner());
    if map.len() >= CHANNEL_GROUPS_MAX {
        map.clear();
    }
    map.insert(channel_id.to_string(), mls_group_id.to_string());
}

/// Group-level interleaved catch-up: advance the SHARED MLS group for
/// `mls_group_id` to head while decrypting EVERY bound conversation's messages
/// at each epoch BEFORE the group advances past it. This is THE catch-up entry
/// point — channel ingest, DM ingest, the cold-launch sweep, and the realtime
/// membership signal all route through it.
///
/// One MLS group backs all of a group's channels, so the replay runs once and decrypts each epoch across all of them:
/// ```text
///   decrypt (any conversation) envelopes whose MLS epoch == initial_epoch
///   for each pending commit in epoch order:
///       apply the commit            (shared group advances to the next epoch)
///       decrypt (any conversation) envelopes whose MLS epoch == the new epoch
/// ```
/// Each envelope's epoch is parsed, not inferred; the replay runs even with zero envelopes (#371).
// Not `async`: it returns the shared body's future (mapped) itself, so this entry point adds no
// async layer to the futures of its many callers (a whole send's future is near the compiler's
// depth limit for proving it `Send` in hosts such as pollis-bot).
pub fn catch_up_mls_group_interleaved<'a>(
    state: &'a Arc<AppState>,
    mls_group_id: &'a str,
    user_id: &'a str,
) -> impl std::future::Future<Output = Result<()>> + 'a {
    use futures_util::FutureExt as _;
    catch_up_interleaved(state, mls_group_id, user_id).map(|r| r.map(|_| ()))
}

/// What a catch-up pass's own read said about its conversation (#2160), for a caller that seals
/// next: the same request as the envelopes, read after this caller asked and after any Welcome
/// drain it needed, so fresh for this seal.
#[derive(Debug, Clone)]
pub struct ConversationMeta {
    pub authorized: bool,
    pub kind: pollis_api::directory::ConversationKind,
    /// The membership version the pre-seal check compares (#1874).
    pub membership_version: Option<i64>,
    pub dm: Option<pollis_api::directory::DmChannelWire>,
    /// A DM's block state (`None` from a DS that predates it: the caller asks separately).
    pub blocked: Option<bool>,
}

impl ConversationMeta {
    pub(crate) fn of(resp: &pollis_api::directory::CatchUpResponse) -> Self {
        Self {
            authorized: resp.authorized,
            kind: resp.kind,
            membership_version: resp.membership_version,
            dm: resp.dm.clone(),
            blocked: resp.blocked,
        }
    }
}

/// [`catch_up_mls_group_interleaved`] for a caller that seals next (send, edit, delete; #2160):
/// the same catch-up, handing back what its pass read about the conversation. `None` when this
/// caller's request was answered by a pass another caller ran (or one that applied a push
/// prefetch, which asks none of it): the caller then reads the metadata itself
/// ([`catch_up_for_seal`](crate::commands::ds_reads::catch_up_for_seal)), as it always did.
///
/// Returned type-erased: it sits inside every send, edit and delete, and hosts that await a
/// whole send (pollis-bot) otherwise hit the compiler's depth limit proving that future `Send`.
pub fn catch_up_mls_group_before_seal<'a>(
    state: &'a Arc<AppState>,
    mls_group_id: &'a str,
    user_id: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<ConversationMeta>>> + Send + 'a>> {
    Box::pin(catch_up_interleaved(state, mls_group_id, user_id))
}

/// What one catch-up pass came to.
enum PassOutcome {
    /// Its read says something is pending for this device (a Welcome, a KeyPackage refill, or
    /// a DS that cannot say): nothing was applied, and the caller drains, then runs a pass that
    /// reads again (#2160).
    DrainFirst,
    /// Replayed and stored; with the metadata its own read carried, if it read for itself.
    Done(Option<ConversationMeta>),
}

/// THE catch-up rule every caller follows (#2160): send, edit, delete, channel and DM ingest,
/// the sweep, the realtime wake and the push fetch all reach a group's replay through here.
///
/// 1. A pass reads once (envelopes, head, metadata, what is pending for this device, carrying
///    the owed cursors).
/// 2. If that read says a Welcome or a KeyPackage refill is pending (or cannot say), the pass
///    applies nothing; the drain runs here, holding nothing, and a second pass reads again.
///    The drain thus always finishes before the replay and before any seal that follows, as
///    when every caller drained first; when nothing is pending it costs no round trip.
/// 3. A pass that started without the group joins only; one more pass shows what it holds
///    (#1571).
async fn catch_up_interleaved(
    state: &Arc<AppState>,
    mls_group_id: &str,
    user_id: &str,
) -> Result<Option<ConversationMeta>> {
    let held = |state: &Arc<AppState>| {
        let state = state.clone();
        let id = mls_group_id.to_string();
        async move {
            let guard = state.local_db.lock().await;
            guard
                .as_ref()
                .is_some_and(|db| crate::commands::mls::has_local_group(db.conn(), &id))
        }
    };
    // Where a drain may not run (inside a pass or a drain), a pass never asks for one: that
    // caller's enclosing catch-up or drain does it, as it always did.
    let may_drain = crate::commands::mls::welcome_drain_may_run_here();
    let mut held_before = held(state).await;
    // Boxed: the largest future on the receive path (#1571 overflowed a test stack).
    // Single-flight per group (#1629): an overlapping pass would open the same envelopes again.
    let flights = &state.catch_up_flights;
    let once = |mark, ask_drain| Box::pin(catch_up_once(state, mls_group_id, user_id, mark, ask_drain));
    let mut meta = None;
    match super::ingest_guard::coalesced(flights, mls_group_id, |m| once(m, may_drain)).await? {
        Some(PassOutcome::DrainFirst) => {
            drain_welcomes_now(state, user_id).await;
            // The drain may have brought the group: the pass below starts with it.
            held_before = held(state).await;
            if let Some(PassOutcome::Done(m)) =
                super::ingest_guard::coalesced(flights, mls_group_id, |m| once(m, false)).await?
            {
                meta = m;
            }
        }
        Some(PassOutcome::Done(m)) => meta = m,
        None => {}
    }
    // A Welcome poll the pass owed (no group, no GroupInfo, #832) runs now that it holds nothing.
    Box::pin(crate::commands::mls::drain_owed_welcomes(state, user_id)).await;
    // A pass that started with no group could only join; run one more pass now (#1571) to show what it holds.
    if !held_before && held(state).await {
        if let Some(PassOutcome::Done(Some(m))) =
            super::ingest_guard::coalesced(flights, mls_group_id, |m| once(m, false)).await?
        {
            meta = Some(m);
        }
        // A just-joined device runs the re-add backstop once (#1571). Boxed: reconcile can re-enter this catch-up.
        if let Err(e) = Box::pin(crate::commands::mls::reconcile_backstop_one(
            state,
            mls_group_id,
            user_id,
        ))
        .await
        {
            crate::diag!("[mls-backstop] after joining {mls_group_id}: {e}");
        }
    }
    Ok(meta)
}

/// The drain a pass asked for ([`PassOutcome::DrainFirst`]): the poll is owed, and the one
/// owed-poll drain runs it (`mls::drain_owed_welcomes`, single-flight per process), so passes
/// that ask at once (the sweep's concurrent catch-ups) share one drain whose fetch was made
/// after each of them asked, instead of each draining. Failures are logged there; the catch-up
/// goes ahead, as it always did after a failed drain.
///
/// Type-erased: a drain replays the groups its Welcomes replace through this same catch-up.
fn drain_welcomes_now<'a>(
    state: &'a Arc<AppState>,
    user_id: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
        state
            .welcome_poll_owed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        crate::commands::mls::drain_owed_welcomes(state, user_id).await;
    })
}

/// One catch-up pass. `mark` is what a read this pass sends itself answers for; the pass returns
/// the mark of the read it applied, which is older when it applied one made before it began,
/// and [`ReadMark::NONE`](super::ingest_guard::ReadMark::NONE) when it applied none.
async fn catch_up_once(
    state: &Arc<AppState>,
    mls_group_id: &str,
    user_id: &str,
    mark: super::ingest_guard::ReadMark,
    ask_drain: bool,
) -> Result<(super::ingest_guard::ReadMark, PassOutcome)> {
    // One request lists the bound conversations and their envelopes past each watermark (#875,
    // #987), with everything else the pass and a seal after it need (#2160). A push fetch's
    // prefetch answers only for what was asked before it was sent; its own mark says so.
    let crate::commands::ds_reads::PassRead { response: resolved, mark: read, fresh } =
        crate::commands::ds_reads::catch_up_envelopes(state, mls_group_id, mark).await?;
    let meta = fresh.then(|| ConversationMeta::of(&resolved));
    if !resolved.authorized {
        // Not a member (any more): nothing to do.
        return Ok((read, PassOutcome::Done(meta)));
    }
    // Something pending for this device (#2160): drain first, then read again.
    if ask_drain && crate::commands::mls::welcome_drain_wanted(resolved.pending.as_ref()) {
        return Ok((super::ingest_guard::ReadMark::NONE, PassOutcome::DrainFirst));
    }
    let is_dm = resolved.kind == pollis_api::directory::ConversationKind::Dm;
    if !is_dm {
        // A secret channel's imported records are its group's (#2555).
        let group = resolved.group_id.as_deref().unwrap_or(mls_group_id);
        if group != mls_group_id {
            remember_owning_group(mls_group_id, group);
        }
        crate::commands::discord_move::ingest::note_head(group, resolved.ingest);
    }
    // The log head the DS read BEFORE it scanned the envelopes (#1041): the
    // replay below must not apply a commit at or beyond it. See `ReplayBound`.
    let bound = resolved
        .head
        .map(|h| crate::commands::mls::ReplayBound {
            generation: h.generation,
            epoch: h.epoch.max(0) as u64,
        });
    // The GroupInfo's position, read with the head (#2160).
    let group_info_head = resolved
        .group_info_head
        .map(|h| (h.generation, h.epoch.max(0) as u64));
    // A DS that predates carried cursors (#2160): this pass posts what is owed itself, as before.
    let post_cursors = resolved.advanced.is_none();

    let device_id = state.device_id.lock().await.clone();

    let (per_conv, arrival) = partition_envelopes(resolved.conversation_ids, resolved.envelopes);

    // Drive the replay once; returns each conversation's watermark and newly decrypted messages.
    let results: Vec<ConvIngest> = ingest_group_envelopes_interleaved(
        state,
        user_id,
        mls_group_id,
        &per_conv,
        &arrival,
        is_dm,
        bound,
        group_info_head,
    )
    .await?;

    // Whichever caller runs the pass records what it stored (#1628), so a wake that joined
    // this pass instead of running its own still finds its news in the ledger.
    super::news::record(
        state,
        mls_group_id,
        results.iter().map(|r| (r.conversation_id.as_str(), r.newly_delivered.as_slice())),
    );

    // Each cursor is owed to the DS (#2160), in the database the rows it covers went into; the
    // next request carries it (`owed_cursor`). Envelope GC runs server-side (#689).
    let cursors: Vec<(String, i64, String)> = results
        .iter()
        .filter_map(|res| {
            let (seq, sent_at) = res.watermark.as_ref()?;
            // `last_fetched_at` rides along for the legacy column only; delivery and retention
            // read `last_seq` (#1087).
            Some((res.conversation_id.clone(), *seq, sent_at.clone()))
        })
        .collect();
    if let (Some(did), false) = (device_id.as_ref(), cursors.is_empty()) {
        let guard = state.local_db.lock().await;
        if let Some(db) = guard.as_ref() {
            if let Err(e) = super::owed_cursor::owe(db.conn(), did, &cursors) {
                crate::diag!("[watermark] catch_up_group: cursors for {mls_group_id} not owed (refetched, then owed): {e}");
            }
        }
    }
    // Delivery receipts (#857): what each conversation owes, this pass's and any earlier, through
    // the one receipt drain, which re-checks the gates.
    let delivered: Vec<(String, Vec<String>)> = if is_dm {
        results
            .iter()
            .map(|r| (r.conversation_id.clone(), r.newly_delivered.clone()))
            .collect()
    } else {
        Vec::new()
    };
    if delivered.is_empty() && (!post_cursors || cursors.is_empty()) {
        return Ok((read, PassOutcome::Done(meta)));
    }
    let tail_state = Arc::clone(state);
    let tail_user = user_id.to_string();
    let tail = async move {
        let state = &tail_state;
        let cursors = async {
            if post_cursors {
                super::owed_cursor::post_unacknowledged(state, &tail_user).await;
            }
        };
        let receipts = super::receipts::send_owed(state, &tail_user, &delivered);
        tokio::join!(cursors, receipts);
    };
    // Everything above is stored; a push fetch posts its notification without waiting for
    // this (#1804). Anywhere else it runs inline, as before.
    crate::notify::scope::defer_or_run(tail).await;

    Ok((read, PassOutcome::Done(meta)))
}

/// Bucket one catch-up's envelopes per bound conversation, in the order the
/// conversations were listed.
///
/// The DS's `ORDER BY conversation_id, seq` keeps each conversation's order.
///
/// Also returns each envelope's group-wide arrival position, for [`into_sealing_order`].
pub(super) fn partition_envelopes(
    conversation_ids: Vec<String>,
    envelopes: Vec<pollis_api::directory::EnvelopeWire>,
) -> (PerConversation, Arrival) {
    let mut per_conv: Vec<(String, Vec<EnvelopeRow>)> = conversation_ids
        .iter()
        .map(|cid| (cid.clone(), Vec::new()))
        .collect();
    let mut arrival: Vec<Vec<Option<i64>>> = vec![Vec::new(); conversation_ids.len()];
    // Index by conversation id so a row lands in the right bucket regardless
    // of the order the ids were listed in.
    let slot: HashMap<&str, usize> = conversation_ids
        .iter()
        .enumerate()
        .map(|(i, cid)| (cid.as_str(), i))
        .collect();
    for env in envelopes {
        let Some(&i) = slot.get(env.conversation_id.as_str()) else {
            continue;
        };
        arrival[i].push(env.arrival);
        per_conv[i].1.push((
            env.id,
            env.sender_id,
            env.ciphertext,
            env.reply_to_id,
            env.target_message_id,
            env.sent_at,
            env.kind,
            // 0 is the fail-safe: the cursor then never advances past the row.
            env.seq.unwrap_or(0),
        ));
    }
    (per_conv, arrival)
}

/// Put one epoch's run of envelopes — drawn from EVERY conversation of the
/// group — into the order the DS accepted them, which is the order their
/// senders sealed them in.
///
/// One sender's generations span all channels and openmls keeps only 5 skipped, so decrypt in arrival order.
///
/// Stable sort on the DS position; an older DS sends none and the run is unchanged.
pub(super) fn into_sealing_order(run: &mut [(usize, usize)], arrival: &[Vec<Option<i64>>]) {
    run.sort_by_key(|&(ci, ei)| arrival.get(ci).and_then(|a| a.get(ei)).copied().flatten());
}

/// An epoch's run, in its order, as [`store_epoch_run`] takes it. An index without decoded bytes
/// (none by construction) is left out.
fn run_envelopes<'a>(
    run: &[(usize, usize)],
    per_conv: &'a [(String, Vec<EnvelopeRow>)],
    decoded: &'a HashMap<(usize, usize), Vec<u8>>,
) -> Vec<RunEnvelope<'a>> {
    run.iter()
        .filter_map(|&(ci, ei)| {
            decoded.get(&(ci, ei)).map(|bytes| RunEnvelope {
                at: (ci, ei),
                conversation_id: per_conv[ci].0.as_str(),
                env: &per_conv[ci].1[ei],
                bytes,
            })
        })
        .collect()
}

/// What the committer's sweep ([`sweep_current_epoch`]) persisted, handed back
/// so the receipts it owes are sent only once the won commit is merged.
pub(crate) struct SweptEnvelopes {
    is_dm: bool,
    user_id: String,
    newly_delivered: Vec<(String, Vec<String>)>,
}

impl SweptEnvelopes {
    /// Send the delivery receipts the sweep's messages owe (they are owed already, with the
    /// rows). The committer still holds the group's MLS lock, and a receipt is sealed under it,
    /// so the drain runs in its own task and seals once the committer lets go; a drain that
    /// never runs (the process ends first) leaves them owed for the next one.
    pub(crate) fn send_receipts(self, state: &Arc<AppState>) {
        if !self.is_dm {
            return;
        }
        let task_state = Arc::clone(state);
        state.spawn_background(async move {
            super::receipts::send_owed(&task_state, &self.user_id, &self.newly_delivered).await;
        });
    }
}

/// The committer's sweep (#1041): after a staged commit has WON its epoch on
/// the log and BEFORE it is merged locally, decrypt every envelope sealed at the
/// epoch the commit is about to leave.
///
/// A merge discards the leaving epoch's keys, so envelopes posted after this device's catch-up need this second read.
///
/// Must run under the MLS lock with the won commit still staged. Advances no watermark.
pub(crate) async fn sweep_current_epoch(
    state: &Arc<AppState>,
    mls_group_id: &str,
    user_id: &str,
) -> Result<SweptEnvelopes> {
    let resolved =
        crate::commands::ds_reads::catch_up(state, mls_group_id, true, false).await?;
    let is_dm = resolved.kind == pollis_api::directory::ConversationKind::Dm;
    let mut swept = SweptEnvelopes {
        is_dm,
        user_id: user_id.to_string(),
        newly_delivered: Vec::new(),
    };
    if !resolved.authorized {
        return Ok(swept);
    }
    let (per_conv, arrival) = partition_envelopes(resolved.conversation_ids, resolved.envelopes);

    let guard = state.local_db.lock().await;
    let db = guard
        .as_ref()
        .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
    let conn = db.conn();
    // The epoch the staged commit leaves. The run's own load (inside its transaction) decrypts.
    let Ok(at) = crate::commands::mls::MlsDecryptor::open(conn, mls_group_id).map(|d| d.lineage())
    else {
        return Ok(swept);
    };
    // Every conversation's envelopes sealed at `at`, decrypted as ONE run in the
    // order they were sealed — the catch-up hook's rule (`into_sealing_order`).
    let mut run: Vec<(usize, usize)> = Vec::new();
    let mut decoded: HashMap<(usize, usize), Vec<u8>> = HashMap::new();
    for (ci, (_cid, envs)) in per_conv.iter().enumerate() {
        for (ei, env) in envs.iter().enumerate() {
            let (_, _, ciphertext, _, _, _, env_type, _) = env;
            if env_type != "message" && env_type != "edit" {
                continue;
            }
            let Some(bytes) = ciphertext
                .strip_prefix("mls:")
                .and_then(|h| hex::decode(h).ok())
            else {
                continue;
            };
            if crate::commands::mls::envelope_lineage(&bytes) != Some(at) {
                continue;
            }
            run.push((ci, ei));
            decoded.insert((ci, ei), bytes);
        }
    }
    into_sealing_order(&mut run, &arrival);
    let items = run_envelopes(&run, &per_conv, &decoded);
    let stored = match store_epoch_run(conn, mls_group_id, &items, user_id, is_dm, RunSite::PreMergeSweep)
    {
        EpochStore::Stored(stored) => stored,
        // As before #2174: nothing to sweep with.
        EpochStore::Unreadable | EpochStore::NoGroup => return Ok(swept),
        // The commit stays staged (`sweep_before_merge`), so its epoch's keys stay until a pass
        // has stored every envelope sealed at it.
        EpochStore::Held(_) => {
            return Err(crate::error::Error::Other(anyhow::anyhow!(
                "pre-merge sweep of {mls_group_id}: envelopes sealed at ({}, {}) could not be stored",
                at.0,
                at.1
            )))
        }
    };
    let mut delivered_per_conv: Vec<Vec<String>> = vec![Vec::new(); per_conv.len()];
    for ((ci, _), id) in stored.into_parts().0 {
        delivered_per_conv[ci].push(id);
    }
    for ((cid, _), delivered) in per_conv.iter().zip(delivered_per_conv) {
        if !delivered.is_empty() {
            crate::diag!(
                "[mls] pre-merge sweep of {cid} decrypted {} envelope(s) sealed at ({}, {}) — \
                 the epoch this commit closes (#1041)",
                delivered.len(),
                at.0,
                at.1
            );
            swept.newly_delivered.push((cid.clone(), delivered));
        }
    }
    Ok(swept)
}

/// Core of [`catch_up_mls_group_interleaved`]: drive the shared MLS group's
/// commit replay ONCE, decrypting the envelopes (from ANY bound conversation)
/// sealed at each epoch while the group is still AT that epoch, and compute the
/// watermark each conversation may independently advance to.
///
/// Each watermark stops strictly before the first envelope needing a retry (epoch beyond `max_fired_epoch`).
// The pass's read and the replay's two bounds, each its own input.
#[allow(clippy::too_many_arguments)]
async fn ingest_group_envelopes_interleaved(
    state: &Arc<AppState>,
    user_id: &str,
    mls_group_id: &str,
    per_conv: &[(String, Vec<EnvelopeRow>)],
    // `arrival[ci][ei]`: the DS's group-wide position of `per_conv[ci].1[ei]`
    // (see `partition_envelopes`), which orders each epoch's decrypt run.
    arrival: &[Vec<Option<i64>>],
    // Whether this MLS group backs a DM (receipts are DMs-only, #857).
    is_dm: bool,
    // The log head read before the envelope fetch (#1041); the replay stops
    // short of it. `None` replays to head.
    bound: Option<crate::commands::mls::ReplayBound>,
    // The published GroupInfo's position, read with `bound` (#2160).
    group_info_head: Option<(i64, u64)>,
) -> Result<Vec<ConvIngest>> {
    // Index message/edit envelopes by `(generation, epoch)` (not epoch alone, #454 P4) for the per-epoch hook.
    let mut by_epoch: HashMap<(i64, u64), Vec<(usize, usize)>> = HashMap::new();
    // epoch_of[ci][ei] mirrors per_conv[ci].1[ei]'s parsed position.
    let mut epoch_of: Vec<Vec<Option<(i64, u64)>>> = Vec::with_capacity(per_conv.len());
    // Hex-decoded once here and reused in the hook (#875).
    let mut decoded: HashMap<(usize, usize), Vec<u8>> = HashMap::new();
    for (ci, (_cid, envs)) in per_conv.iter().enumerate() {
        let mut this: Vec<Option<(i64, u64)>> = Vec::with_capacity(envs.len());
        for (ei, env) in envs.iter().enumerate() {
            let (_, _, ciphertext, _, _, _, env_type, _) = env;
            let bytes = match env_type.as_str() {
                "message" | "edit" => ciphertext
                    .strip_prefix("mls:")
                    .and_then(|h| hex::decode(h).ok()),
                _ => None,
            };
            let epoch = bytes
                .as_deref()
                .and_then(crate::commands::mls::envelope_lineage);
            this.push(epoch);
            if let Some(e) = epoch {
                by_epoch.entry(e).or_default().push((ci, ei));
                // Only reachable when `bytes` is `Some` — `envelope_lineage`
                // parses those very bytes.
                if let Some(b) = bytes {
                    decoded.insert((ci, ei), b);
                }
            }
        }
        epoch_of.push(this);
    }
    // Each epoch's run is decrypted in the order its envelopes were sealed, not
    // conversation by conversation — the loss `into_sealing_order` describes.
    for run in by_epoch.values_mut() {
        into_sealing_order(run, arrival);
    }

    // Drive the replay; `max_fired_epoch` is the highest epoch reached. Runs even with zero envelopes.
    let mut max_fired_epoch: Option<(i64, u64)> = None;
    // Where the replay started, to tell never-attempted envelopes from failed ones (#1312).
    let mut first_fired_epoch: Option<(i64, u64)> = None;
    let mut fired: HashSet<(i64, u64)> = HashSet::new();
    let mut failed: HashMap<(usize, usize), crate::commands::mls::DecryptFailure> =
        HashMap::new();
    // Per-conversation batch of messages newly persisted on this pass — the
    // delivery receipts (#857) this device owes once the replay is done.
    let mut newly_delivered: Vec<Vec<String>> = vec![Vec::new(); per_conv.len()];
    {
        let mut on_epoch = |conn: &rusqlite::Connection, generation: i64, epoch: u64| {
            use crate::commands::mls::EpochFlow;
            // Lexicographic on `(generation, epoch)`: a successor lineage restarts
            // at epoch 0, numerically BELOW the retired lineage's last epoch, so a
            // scalar max would run backwards across a migration.
            let key = (generation, epoch);
            let mut reached = |key: (i64, u64)| {
                max_fired_epoch = Some(max_fired_epoch.map_or(key, |m| m.max(key)));
                first_fired_epoch.get_or_insert(key);
                fired.insert(key);
            };
            let Some(indices) = by_epoch.get(&key) else {
                reached(key);
                return EpochFlow::Continue;
            };
            // One group load per chunk of the epoch's run (#875, #2174), valid because every
            // envelope here shares the epoch's key schedule.
            let items = run_envelopes(indices, per_conv, &decoded);
            match store_epoch_run(conn, mls_group_id, &items, user_id, is_dm, RunSite::Replay) {
                // Rows that cannot be read (#2158): the epoch is not reached, so no cursor passes
                // these envelopes and no placeholder is written for them.
                EpochStore::Unreadable => {
                    crate::diag!(
                        "[ingest] {mls_group_id}: the group at ({generation}, {epoch}) cannot be read \
                         — holding its envelopes"
                    );
                    EpochFlow::Continue
                }
                // No local group: the epoch counts as reached and these record as failed (#1312).
                EpochStore::NoGroup => {
                    reached(key);
                    let why = crate::commands::mls::DecryptFailure::no_local_group();
                    failed.extend(indices.iter().map(|&at| (at, why)));
                    EpochFlow::Continue
                }
                EpochStore::Stored(stored) => {
                    reached(key);
                    let (delivered, failures) = stored.into_parts();
                    for ((ci, _), id) in delivered {
                        newly_delivered[ci].push(id);
                    }
                    failed.extend(failures);
                    EpochFlow::Continue
                }
                // #2174: some envelope is neither stored nor recorded. The epoch is NOT reached,
                // so no cursor passes any envelope sealed at it, and the replay stays here.
                EpochStore::Held(stored) => {
                    let (delivered, failures) = stored.into_parts();
                    for ((ci, _), id) in delivered {
                        newly_delivered[ci].push(id);
                    }
                    failed.extend(failures);
                    EpochFlow::Hold
                }
            }
        };
        if let Err(e) = crate::commands::mls::process_pending_commits_inner_with_hook(
            state,
            mls_group_id,
            user_id,
            &mut on_epoch,
            bound,
            group_info_head,
        )
        .await
        {
            crate::diag!("[ingest] process_pending_commits for {mls_group_id}: {e}");
        }
    }

    // Apply tombstones after decryption; an unapplied-but-applicable one becomes `DeletePending` (#693, see `resolve_delete`).
    let mut pending_deletes: HashSet<(usize, usize)> = HashSet::new();
    {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        for (ci, (cid, envs)) in per_conv.iter().enumerate() {
            for (ei, (env_id, _, _, _, target_id, _, env_type, env_seq)) in envs.iter().enumerate() {
                if env_type != "delete" {
                    continue;
                }
                // No target: nothing to apply or retry, so handled.
                let Some(tid) = target_id.as_ref() else {
                    continue;
                };
                let now = chrono::Utc::now().to_rfc3339();
                // `None` = the redaction UPDATE errored (treated as transient →
                // retry). `Some(n)` = n rows redacted now.
                let applied_rows: Option<usize> = db
                    .conn()
                    .execute(super::outbox::SOFT_DELETE_SQL, rusqlite::params![now, tid])
                    .ok();
                // Only needed on the zero-row path: does a row with this id exist at all?
                let target_present = if applied_rows == Some(0) {
                    db.conn()
                        .query_row(
                            "SELECT 1 FROM message WHERE id = ?1",
                            rusqlite::params![tid],
                            |_| Ok(true),
                        )
                        .optional()
                        .ok()
                        .flatten()
                        .unwrap_or(false)
                } else {
                    true
                };
                // #1735: no row at all — remember the tombstone, so a copy of the
                // target that arrives later (a history transfer) arrives deleted.
                if applied_rows == Some(0) && !target_present {
                    super::pending_change::record(
                        db.conn(),
                        env_id,
                        tid,
                        cid,
                        &super::pending_change::Change::Tombstone,
                        *env_seq,
                    );
                }
                // Is the target still awaiting ingest here (retry) rather than pre-join (terminal)?
                let target_awaiting = envs.iter().enumerate().any(|(ej, e)| {
                    &e.0 == tid
                        && !super::watermark::is_handled(
                            super::watermark::EnvKind::from_type(e.6.as_str()),
                            epoch_of[ci][ej],
                            max_fired_epoch,
                        )
                });
                if let DeleteResolution::Pending =
                    resolve_delete(applied_rows, target_present, target_awaiting)
                {
                    pending_deletes.insert((ci, ei));
                }
            }
        }
    }

    // Each watermark goes through the Kani-proved `next_watermark`; the key `(seq, sent_at)` orders by `seq` (#1087).
    let mut out: Vec<ConvIngest> = Vec::with_capacity(per_conv.len());
    for (ci, (cid, envs)) in per_conv.iter().enumerate() {
        let items: Vec<super::watermark::EnvView<(i64, String), (i64, u64)>> = envs
            .iter()
            .enumerate()
            .map(|(ei, env)| {
                // An unapplied tombstone is held back as `DeletePending` (#693).
                let kind = if env.6 == "delete" && pending_deletes.contains(&(ci, ei)) {
                    super::watermark::EnvKind::DeletePending
                } else {
                    super::watermark::EnvKind::from_type(env.6.as_str())
                };
                ((env.7, env.5.clone()), kind, epoch_of[ci][ei])
            })
            .collect();
        let watermark = super::watermark::next_watermark(&items, max_fired_epoch);
        out.push(ConvIngest {
            conversation_id: cid.clone(),
            watermark,
            newly_delivered: std::mem::take(&mut newly_delivered[ci]),
        });
    }

    // Make every loss the cursor is about to commit to visible (#1312).
    if let (Some(start), Some(reached)) = (first_fired_epoch, max_fired_epoch) {
        let guard = state.local_db.lock().await;
        let db = guard
            .as_ref()
            .ok_or_else(|| crate::error::Error::User(crate::error::UserError::NotSignedIn))?;
        record_losses(
            db.conn(),
            mls_group_id,
            per_conv,
            &epoch_of,
            &out,
            Replay {
                start,
                reached,
                fired: &fired,
                failed: &failed,
            },
        );
    }
    // Tombstones and loss placeholders land after the replay; a pass that touched any
    // envelope of a conversation re-notes it so those show too (#1610).
    super::persisted::note(
        per_conv
            .iter()
            .filter(|(_, envs)| !envs.is_empty())
            .map(|(cid, _)| cid.clone()),
    );
    Ok(out)
}

/// What one pass's commit replay did, as [`record_losses`] needs it.
struct Replay<'a> {
    /// The position the local group was at when the replay began.
    start: (i64, u64),
    /// The highest position it reached.
    reached: (i64, u64),
    /// Every position it reached.
    fired: &'a HashSet<(i64, u64)>,
    /// `(conversation, envelope)` indices attempted and not opened, with why.
    failed: &'a HashMap<(usize, usize), crate::commands::mls::DecryptFailure>,
}

/// Write a placeholder (and a log line) for every message envelope this pass's
/// cursor moves past that this device was entitled to read and did not.
/// See [`super::loss`] for what "entitled" excludes.
fn record_losses(
    conn: &rusqlite::Connection,
    mls_group_id: &str,
    per_conv: &[(String, Vec<EnvelopeRow>)],
    epoch_of: &[Vec<Option<(i64, u64)>>],
    advanced: &[ConvIngest],
    replay: Replay<'_>,
) {
    let lineage = replay.reached.0;
    // A lineage held since before #1312 has no recorded join. Its floor is
    // where this first look at it started (see `loss::fallback_floor`).
    if crate::commands::mls::first_join(conn, mls_group_id, lineage).is_none() {
        let start_epoch = if replay.start.0 == lineage { replay.start.1 } else { 0 };
        crate::commands::mls::record_first_join(
            conn,
            mls_group_id,
            lineage,
            super::loss::fallback_floor(start_epoch),
        );
    }
    let mut pre_join = 0usize;
    let mut removed = 0usize;
    for (ci, (cid, envs)) in per_conv.iter().enumerate() {
        let Some((cursor, _)) = advanced.get(ci).and_then(|a| a.watermark.as_ref()) else {
            continue;
        };
        for (ei, env) in envs.iter().enumerate() {
            let (id, sender_id, _, _, _, sent_at, env_type, seq) = env;
            if seq > cursor || (env_type != "message" && env_type != "edit") {
                continue;
            }
            let Some(sealed_at) = epoch_of[ci][ei] else {
                crate::diag!("[loss] {cid}: envelope {id} is not a readable MLS message — skipped");
                continue;
            };
            let attempted = replay.fired.contains(&sealed_at);
            let why = replay.failed.get(&(ci, ei));
            // Opened (or a control frame, or already held).
            if attempted && why.is_none() {
                continue;
            }
            if super::loss::has_real_row(conn, id) || super::loss::is_known_envelope(conn, id) {
                continue;
            }
            // Sealed at an epoch this device had been removed from: never
            // addressed to it — the "while you were out" half of the accepted
            // pre-join loss, reached before any re-add moves the floor (#1524).
            if why.is_some_and(|w| w.kind == crate::commands::mls::DecryptFailureKind::Evicted) {
                removed += 1;
                continue;
            }
            // Never reached, and sealed inside a recorded gap while this device
            // was out of that lineage's tree: never sent to it (#1765). The gap
            // starts where its own replay saw the removal, or where it left
            // (#1772), so what was sealed while it was in, or that it reached and
            // failed to open, stays a loss.
            if !attempted
                && crate::commands::mls::in_left_gap(conn, mls_group_id, sealed_at.0, sealed_at.1)
            {
                removed += 1;
                continue;
            }
            let floor = crate::commands::mls::first_join(conn, mls_group_id, sealed_at.0);
            let reason = match super::loss::classify(sealed_at, lineage, floor, attempted) {
                Some(reason) => reason,
                // Below the floor: sent before this device held the group. That
                // is the accepted loss for a new device or for anything sent
                // before its user joined — but NOT for a device that was
                // registered all along and was left out of the tree (#1571).
                None => {
                    let entitled = crate::commands::mls::entitled_since(conn, mls_group_id, sealed_at.0);
                    if !super::loss::sealed_while_entitled(floor, entitled, sealed_at.1, sent_at) {
                        pre_join += 1;
                        continue;
                    }
                    crate::diag!(
                        "[loss] {cid}: {env_type} {id} sealed at ({}, {}) while this device was \
                         registered but outside the tree (joined at {floor:?}, entitled since \
                         {entitled:?}) — shown, not passed (#1571)",
                        sealed_at.0,
                        sealed_at.1,
                    );
                    if env_type == "message" {
                        super::loss::write_placeholder(
                            conn,
                            cid,
                            id,
                            sender_id,
                            sent_at,
                            super::loss::Reason::Stranded,
                        );
                    }
                    continue;
                }
            };
            // `failed: secret reuse (...)` — the openmls step that refused it (#1520).
            let label = match why {
                Some(why) => format!("{}: {why}", reason.as_str()),
                None => reason.as_str().to_string(),
            };
            crate::diag!(
                "[loss] {cid}: {env_type} {id} sealed at ({}, {}) lost on this device — {label} \
                 (device went from ({}, {}) to ({}, {}), joined at {floor:?})",
                sealed_at.0,
                sealed_at.1,
                replay.start.0,
                replay.start.1,
                replay.reached.0,
                replay.reached.1,
            );
            // A lost edit or delete has no row of its own to stand in for.
            if env_type == "message" {
                super::loss::write_placeholder(conn, cid, id, sender_id, sent_at, reason);
            }
        }
    }
    if pre_join > 0 {
        crate::diag!(
            "[loss] {mls_group_id}: passed {pre_join} envelope(s) sealed before this device joined"
        );
    }
    if removed > 0 {
        crate::diag!(
            "[ingest] {mls_group_id}: passed {removed} envelope(s) sealed after this device was removed"
        );
    }
}

/// The savepoint one envelope runs in (#1524): the ratchet step and the row commit together.
/// Rolled back unless released — on an unwind, on a failed release, and, the case it exists
/// for, never released at all when the process dies, which SQLite rolls back on the next open.
/// Nested inside the chunk's transaction on the batched path ([`epoch_store`]).
struct OneEnvelope<'c> {
    conn: Option<&'c rusqlite::Connection>,
}

impl<'c> OneEnvelope<'c> {
    const SAVEPOINT: &'static str = "SAVEPOINT ingest_envelope";

    fn begin(conn: &'c rusqlite::Connection) -> rusqlite::Result<Self> {
        conn.execute_batch(Self::SAVEPOINT)?;
        Ok(Self { conn: Some(conn) })
    }

    /// Release the savepoint. A failure leaves it to the drop to roll back, so the caller never
    /// counts an envelope it did not keep (#2174: this used to report it opened).
    fn release(&mut self) -> rusqlite::Result<()> {
        if let Some(conn) = self.conn {
            conn.execute_batch("RELEASE ingest_envelope")?;
            self.conn = None;
        }
        Ok(())
    }
}

impl Drop for OneEnvelope<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.execute_batch("ROLLBACK TO ingest_envelope; RELEASE ingest_envelope");
        }
    }
}

/// Decrypt one `message` or `edit` envelope at the group's CURRENT epoch and persist it, inside
/// its savepoint ([`OneEnvelope`]). Run by [`epoch_store`] for the per-epoch hook and the
/// pre-merge sweep, so the caller has already positioned the local group at this envelope's
/// epoch. A failure leaves nothing persisted, for a later retry.
///
/// Returns the id of a new inbound message (a DM's receipt batch #857, wake news #1628); `None` otherwise.
fn open_and_persist(
    conn: &rusqlite::Connection,
    // The epoch's already-loaded group (#875).
    decryptor: &mut crate::commands::mls::MlsDecryptor<'_>,
    conversation_id: &str,
    env: &EnvelopeRow,
    // The ciphertext, hex-decoded once by the caller (#875).
    bytes: &[u8],
    user_id: &str,
    is_dm: bool,
) -> Ingested {
    // `sender_id` is not used for attribution; the MLS credential is (sealed sender).
    let (id, _sender_id, _ciphertext, reply_to_id, target_id, sent_at, env_type, seq) = env;
    match env_type.as_str() {
        "message" => {
            // A placeholder (#1312) does not count: if this ever opens after
            // all, the real message replaces it.
            if super::loss::has_real_row(conn, id) {
                return Ingested::Opened(None);
            }
            // Attribute from the MLS credential, never the server-writable `sender_id`.
            let (plain, cred_sender) = match decryptor.decrypt(bytes) {
                Ok(opened) => opened,
                // Whether this is a loss is decided once the cursor's position
                // is known (`record_losses`), not here; why it failed is logged
                // now (#1520).
                Err(why) => return note_decrypt_failure(conversation_id, env_type, id, &why),
            };
            // Test-harness only: the process dies with the key spent and the
            // row not yet written (#1524).
            if super::send::test_hooks::take(super::send::test_hooks::Crash::AfterDecrypt) {
                super::send::test_hooks::die();
            }
            // Whatever it turns out to be, it opened. A control frame leaves no
            // row: remember it opened, and drop any placeholder standing in
            // for it.
            if !matches!(super::framing::classify(&plain), super::framing::Frame::Text { .. }) {
                super::loss::record_opened_envelope(conn, id);
                let _ = conn.execute(
                    "DELETE FROM message WHERE id = ?1 AND undecryptable IS NOT NULL",
                    rusqlite::params![id],
                );
            }
            match super::framing::classify(&plain) {
                // Redaction: honored only when its MLS author matches the target's author; never stored as a row.
                super::framing::Frame::Redaction(target_message_id) => {
                    // #1735: an absent or placeholder target is recorded, to apply
                    // when a real row for it is created; a real row is unchanged.
                    if super::pending_change::target(conn, &target_message_id)
                        != super::pending_change::Target::Real
                    {
                        super::pending_change::record(
                            conn,
                            id,
                            &target_message_id,
                            conversation_id,
                            &super::pending_change::Change::Redact { actor: cred_sender.clone() },
                            *seq,
                        );
                        return Ingested::Opened(None);
                    }
                    let author: Option<String> = conn
                        .query_row(
                            "SELECT sender_id FROM message WHERE id = ?1",
                            rusqlite::params![target_message_id],
                            |row| row.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten();
                    if author.as_deref() == Some(cred_sender.as_str()) {
                        let now = chrono::Utc::now().to_rfc3339();
                        let _ = conn.execute(
                            super::outbox::SOFT_DELETE_SQL,
                            rusqlite::params![now, target_message_id],
                        );
                    }
                }
                // Text: strip padding (no-op for legacy/attachments); `thread_id` (#825) comes only from the ciphertext.
                super::framing::Frame::Text { text, thread_id, link_preview, origin } => {
                    if let Ok(text) = String::from_utf8(text) {
                        // #1987: only a well-formed preview of a link in this text is kept.
                        let link_preview = link_preview
                            .and_then(|bytes| crate::commands::link_preview::wire::decode(&bytes, &text))
                            .map(|p| crate::commands::link_preview::wire::to_stored(&p));
                        // #1180: only a valid origin is kept; a forwarded reply finds the
                        // message it answers by the source's message id.
                        let (forward_origin, origin_source_id) =
                            super::origin::stored_from_trailer(origin.as_deref());
                        let reply_to_id = super::origin::resolve_reply_on(
                            conn,
                            conversation_id,
                            &cred_sender,
                            reply_to_id.clone(),
                            forward_origin.as_deref(),
                        );
                        // Replaces a placeholder for the same id (#1312), never
                        // a real row.
                        // A placeholder's tombstone (an admin delete that reached it) is
                        // kept: the healed row stays deleted (#1735).
                        let inserted = conn.prepare_cached(
                            "INSERT INTO message
                             (id, conversation_id, sender_id, ciphertext, content, reply_to_id, thread_id, sent_at, link_preview, forward_origin, origin_source_id)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                             ON CONFLICT(id) DO UPDATE SET
                               sender_id = excluded.sender_id, ciphertext = excluded.ciphertext,
                               content = CASE WHEN message.deleted_at IS NULL THEN excluded.content ELSE NULL END,
                               reply_to_id = excluded.reply_to_id,
                               thread_id = excluded.thread_id, sent_at = excluded.sent_at,
                               undecryptable = NULL,
                               link_preview = CASE WHEN message.deleted_at IS NULL THEN excluded.link_preview ELSE NULL END,
                               forward_origin = CASE WHEN message.deleted_at IS NULL THEN excluded.forward_origin ELSE NULL END,
                               origin_source_id = excluded.origin_source_id
                             WHERE message.undecryptable IS NOT NULL",
                        )
                        .and_then(|mut stmt| {
                            stmt.execute(rusqlite::params![id, conversation_id, cred_sender, bytes, text, reply_to_id, thread_id, sent_at, link_preview, forward_origin, origin_source_id])
                        });
                        // The key is spent either way; a row that won't store is a loss to record (#1524).
                        let inserted = match inserted {
                            Ok(n) => n,
                            Err(e) => {
                                crate::diag!("[ingest] {conversation_id}: message {id} opened but its row would not store: {e}");
                                return Ingested::Failed(crate::commands::mls::DecryptFailure {
                                    kind: crate::commands::mls::DecryptFailureKind::Storage,
                                    sealed_at: None,
                                    group_at: Some(decryptor.lineage()),
                                });
                            }
                        };
                        // #1735: a change that arrived before this row (or while it was a
                        // placeholder) applies now, in the same savepoint.
                        if inserted > 0 {
                            if let Err(e) = super::pending_change::apply(conn, id, conversation_id) {
                                crate::diag!("[ingest] {conversation_id}: pending changes for {id} not applied: {e}");
                            }
                        }
                        // New inbound: stored for the first time and someone else's. Only a DM
                        // acknowledges it (#857), and the receipt is owed in this savepoint, with
                        // the row; any conversation's wake may announce it (#1628).
                        if inserted > 0 && cred_sender != user_id {
                            if is_dm {
                                super::receipts::owe_delivered_on(conn, conversation_id, id);
                            }
                            return Ingested::Opened(Some(id.clone()));
                        }
                    }
                }
                // A claim record (#2465): kept in its own table only if it verifies, never a
                // message row. Group channels only; a DM has no forwarded Discord messages.
                super::framing::Frame::Claim(record) => {
                    if !is_dm {
                        crate::commands::discord_claim::record_received(
                            conn,
                            id,
                            &decryptor.base_group_id(),
                            &cred_sender,
                            &record,
                        );
                    }
                }
                // A receipt (#857) is a control message: never a row, never acknowledged, so receipts can't ping-pong.
                super::framing::Frame::Receipt { kind, at, message_ids } => {
                    // Our own receipt, echoed back to us from the conversation
                    // we posted it to. Nothing to learn from it.
                    if cred_sender == user_id {
                        return Ingested::Opened(None);
                    }
                    // `receipts_permitted` drops group-channel receipts; `cred_sender` means a member records only in their own name.
                    for target in &message_ids {
                        super::receipts::record_receipt(
                            conn,
                            target,
                            &cred_sender,
                            kind,
                            &at,
                            is_dm,
                        );
                    }
                }
            }
        }
        "edit" => {
            if let Some(tid) = target_id.as_ref() {
                // Edit: honored only when its MLS author matches the target's author (#607), as with redactions.
                let (plain, cred_sender) = match decryptor.decrypt(bytes) {
                    Ok(opened) => opened,
                    Err(why) => {
                        return note_decrypt_failure(conversation_id, env_type, id, &why);
                    }
                };
                // An edit leaves no row under its own id.
                super::loss::record_opened_envelope(conn, id);
                // #1735: an absent or placeholder target is recorded, as for a redaction.
                if super::pending_change::target(conn, tid) != super::pending_change::Target::Real {
                    if let Ok(text) = String::from_utf8(super::framing::strip(&plain)) {
                        super::pending_change::record(
                            conn,
                            id,
                            tid,
                            conversation_id,
                            &super::pending_change::Change::Edit { actor: cred_sender.clone(), content: text },
                            *seq,
                        );
                    }
                    return Ingested::Opened(None);
                }
                let author: Option<String> = conn
                    .query_row(
                        "SELECT sender_id FROM message WHERE id = ?1",
                        rusqlite::params![tid],
                        |row| row.get(0),
                    )
                    .optional()
                    .ok()
                    .flatten();
                if author.as_deref() != Some(cred_sender.as_str()) {
                    return Ingested::Opened(None);
                }
                // Strip size padding (§4.1); no-op for legacy/unpadded edits.
                if let Ok(text) = String::from_utf8(super::framing::strip(&plain)) {
                    // #1987: an edit rebuilds the message, preview included; none means none.
                    let link_preview = super::framing::link_preview_of(&plain)
                        .and_then(|bytes| crate::commands::link_preview::wire::decode(bytes, &text))
                        .map(|p| crate::commands::link_preview::wire::to_stored(&p));
                    let now = chrono::Utc::now().to_rfc3339();
                    // #1180: an edit never touches `forward_origin`: who wrote a
                    // forwarded message does not change when its text does.
                    let _ = conn.execute(
                        "UPDATE message SET content = ?1, edited_at = ?2, link_preview = ?4
                         WHERE id = ?3 AND deleted_at IS NULL",
                        rusqlite::params![text, now, tid, link_preview],
                    );
                }
            }
        }
        _ => {}
    }
    // Only the "persisted a new inbound message" path above returns an id;
    // every other outcome is nothing to acknowledge.
    Ingested::Opened(None)
}

/// Frontend-triggerable ingest for a channel. Used by LiveKit real-time hints
/// and channel-focus pre-warm paths that want to persist new envelopes without
/// reading a page.
///
/// Returns the news a wake may announce (#1628), from [`super::news`]: per conversation of the
/// group, the newest message some pass stored since this call began — this call's own, or the
/// one it joined — that is someone else's, not deleted, past the read cursor, and not already
/// announced. Empty when the wake brought nothing new (a receipt, an edit, a replay).
pub async fn ingest_channel_envelopes(
    user_id: String,
    channel_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<super::types::ChannelMessage>> {
    let mark = super::news::mark(state);
    match ingest_channel_for_news(state, &user_id, &channel_id).await? {
        Some(group) => super::news::take(state, &user_id, &group, mark).await,
        None => Ok(Vec::new()),
    }
}

/// [`ingest_channel_envelopes`] after a realtime outage, whose mention pings were lost: each
/// conversation's news says whether it mentions this user.
pub async fn ingest_missed_channel_envelopes(
    user_id: String,
    channel_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<super::news::MissedNews>> {
    let mark = super::news::mark(state);
    match ingest_channel_for_news(state, &user_id, &channel_id).await? {
        Some(group) => super::news::take_missed(state, &user_id, &group, mark).await,
        None => Ok(Vec::new()),
    }
}

/// Ingest a channel; the MLS group whose news it may report. `None`: not resolved means not a
/// member, and nothing was stored.
async fn ingest_channel_for_news(
    state: &Arc<AppState>,
    user_id: &str,
    channel_id: &str,
) -> Result<Option<String>> {
    let ingested = ingest_channel_envelopes_inner(state, user_id, channel_id).await;
    // Whether the DS answered, for the offline state the UI shows (#2469).
    crate::commands::offline::note(state, &ingested);
    ingested?;
    Ok(cached_channel_group(channel_id))
}

/// Pull new envelopes for a DM from remote, decrypt, and persist into the local
/// `message` table. DM MLS group is keyed by conversation_id directly.
pub async fn ingest_dm_envelopes_inner(
    state: &Arc<AppState>,
    user_id: &str,
    dm_channel_id: &str,
) -> Result<()> {
    // Two independent chains, run side by side (#1610), so the envelopes are fetched and stored
    // without first waiting on the membership lookup and the key check:
    // - membership and peers in one request, then each peer's `account_id_pub` re-verified
    //   against the TOFU pin (a change emits `KeyChanged`);
    // - the catch-up, which checks membership itself and drains this device's Welcomes first
    //   when its read says one is pending (#2160).
    let keys = async {
        let resolved =
            crate::commands::ds_reads::catch_up(state, dm_channel_id, false, true).await?;
        if !resolved.authorized {
            return Ok::<(), crate::error::Error>(());
        }
        let peer_ids: Vec<String> = resolved
            .dm
            .map(|dm| {
                dm.members
                    .into_iter()
                    .map(|m| m.user_id)
                    .filter(|id| id != user_id)
                    .collect()
            })
            .unwrap_or_default();
        // Batched (#875): one query for the whole peer set.
        if let Err(e) =
            crate::commands::safety::batch_check_and_pin_account_keys(state, &peer_ids).await
        {
            crate::diag!("[ingest] batch_check_and_pin_account_keys for {dm_channel_id}: {e}");
        }
        Ok(())
    };
    // A DM's MLS group backs exactly one conversation.
    let fetch = Box::pin(catch_up_mls_group_interleaved(state, dm_channel_id, user_id));
    let (keys, fetched) = tokio::join!(keys, fetch);
    // A non-member's catch-up is a no-op, so only the lookup's own failure is reported.
    keys?;
    fetched
}

/// Frontend-triggerable ingest for a DM channel; returns the news a wake may announce, as
/// [`ingest_channel_envelopes`] does (#1628). A DM's MLS group id is its conversation id.
pub async fn ingest_dm_envelopes(
    user_id: String,
    dm_channel_id: String,
    state: &Arc<AppState>,
) -> Result<Vec<super::types::ChannelMessage>> {
    let mark = super::news::mark(state);
    let ingested = ingest_dm_envelopes_inner(state, &user_id, &dm_channel_id).await;
    // Whether the DS answered, for the offline state the UI shows (#2469).
    crate::commands::offline::note(state, &ingested);
    ingested?;
    super::news::take(state, &user_id, &dm_channel_id, mark).await
}

#[cfg(test)]
mod sealing_order_tests {
    //! An epoch's decrypt run follows the DS's group-wide arrival order, keeps
    //! each conversation's own order, and is untouched by an older DS.
    use super::into_sealing_order;

    #[test]
    fn a_run_interleaves_conversations_in_arrival_order() {
        // Conversation 0 holds arrivals 1 and 8; conversation 1 holds 2..=7.
        let arrival = vec![vec![Some(1), Some(8)], (2..=7).map(Some).collect()];
        let mut run: Vec<(usize, usize)> =
            vec![(0, 0), (0, 1), (1, 0), (1, 1), (1, 2), (1, 3), (1, 4), (1, 5)];
        into_sealing_order(&mut run, &arrival);
        assert_eq!(
            run,
            vec![(0, 0), (1, 0), (1, 1), (1, 2), (1, 3), (1, 4), (1, 5), (0, 1)]
        );
    }

    #[test]
    fn an_older_ds_without_positions_keeps_the_run_as_it_was() {
        let arrival = vec![vec![None, None], vec![None]];
        let mut run = vec![(0, 0), (0, 1), (1, 0)];
        into_sealing_order(&mut run, &arrival);
        assert_eq!(run, vec![(0, 0), (0, 1), (1, 0)]);
    }
}

#[cfg(test)]
mod failure_log_tests {
    //! #1520: a decrypt failure is logged when it first happens, and again only
    //! when its reason changes — not on every retry pass of the same envelope.
    use super::first_sighting;
    use crate::commands::mls::DecryptFailureKind as K;

    #[test]
    fn a_failure_is_logged_once_per_envelope_and_reason() {
        let id = "01JT1520DEDUPEENVELOPE0000";
        assert!(first_sighting(id, K::AeadFailure), "first failure is logged");
        assert!(!first_sighting(id, K::AeadFailure), "the same reason on a retry is not");
        assert!(first_sighting(id, K::SecretReuse), "a changed reason is");
        assert!(!first_sighting(id, K::SecretReuse));
        assert!(first_sighting("01JT1520OTHERENVELOPE00000", K::SecretReuse), "per envelope");
    }
}

#[cfg(test)]
mod delete_resolution_tests {
    //! #693 / #661 (WS1): the full redaction-outcome → tombstone-fate matrix.

    use super::{resolve_delete, DeleteResolution};

    /// The redaction matched a live row this pass — done.
    #[test]
    fn applied_now_is_handled() {
        assert_eq!(
            resolve_delete(Some(1), true, false),
            DeleteResolution::Handled
        );
    }

    /// Zero rows but the row exists (already redacted): handled.
    #[test]
    fn already_redacted_is_handled() {
        assert_eq!(
            resolve_delete(Some(0), true, false),
            DeleteResolution::Handled
        );
    }

    /// Zero rows, no local row, target awaiting ingest: retry.
    #[test]
    fn absent_but_awaiting_ingest_is_pending() {
        assert_eq!(
            resolve_delete(Some(0), false, true),
            DeleteResolution::Pending
        );
    }

    /// Zero rows, no local row, target not awaiting ingest (pre-join): handled.
    #[test]
    fn absent_pre_join_is_handled_terminally() {
        assert_eq!(
            resolve_delete(Some(0), false, false),
            DeleteResolution::Handled
        );
    }

    /// The UPDATE errored: retry, whatever the target state.
    #[test]
    fn transient_db_error_is_pending() {
        assert_eq!(resolve_delete(None, false, false), DeleteResolution::Pending);
        assert_eq!(resolve_delete(None, true, false), DeleteResolution::Pending);
    }
}

