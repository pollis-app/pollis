//! The job loop (#1182): every capability of the runtime plugs in here.
//!
//! ```text
//! 1. a trigger arrives for an installation (a wake-up for new messages, or a webhook call)
//! 2. take the installation's lock (one job per installation at a time)
//! 3. open (unseal) the installation's store, catch MLS up through the normal
//!    ingest path; new messages become message triggers
//! 4. hand each trigger to the installation's handler, which returns actions
//!    (and, for an App, App state writes at the versions it read)
//! 5. claim (installation_id, trigger_key) on the DS; a lost claim discards the actions;
//!    a won one commits the App state writes (once; a conflict re-runs step 4)
//! 6. check each action against the grants and apply what passes; a handler error discards all
//! 7. seal the store and release the lock
//! ```
//!
//! The store is open only for the length of a job, so "unseal → catch up → run
//! → seal" is the only way work happens, and nothing depends on a host having
//! stayed up since the last job.
//!
//! A trigger with no actions and no state writes is not claimed: there is
//! nothing to deduplicate.
//! A message trigger's cursor advances once its outcome is final (applied,
//! claimed elsewhere, refused or handler failed); a transient failure (the
//! claim or the send could not reach the DS) leaves it unadvanced, so the next
//! wake-up retries it under the same claim key and the same message id. A failed
//! send does not stop the trigger's other actions (#2442): the App's state is
//! already committed, so a re-run would not ask for them again. The
//! DS refusing an action as outside the approved grant (#2394) is final, not
//! transient: it is a refusal like the runtime's own, reported and never
//! retried, so it cannot hold up the messages behind it.
//!
//! A forwarded message's id is derived from its source message instead
//! (`forwarded_message_id`, #2432): an App may forward the same source message
//! from two triggers (a schedule slot re-run after its state was committed sees
//! the App's state at a later point), and it must still post once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::action::{CheckedAction, Grants, Refusal};
use crate::core::{CoreError, InstallationCore, ServerRefusal, StateCommit};
use crate::handler::{Handler, HandlerContext};
use crate::trigger::{ScheduleSlot, Trigger, TriggerKey, WebhookCall};

/// What woke a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobInput {
    /// Something may have arrived for the group (a realtime wake-up, a
    /// reconnect, or the start of the runtime). The job's catch-up finds out.
    Wake,
    Webhook(WebhookCall),
    /// Check the bot's approved add-host requests (the `bot_host_approval`
    /// nudge, the start of the runtime, or a deferred request's `retry_at`),
    /// then catch up like a wake-up.
    Approvals { wrap_now: bool },
}

/// How one trigger ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum TriggerOutcome {
    /// The handler asked for nothing.
    NoActions,
    /// This host won the claim. `posted` actions were applied; `refused` were
    /// outside the grants and never applied.
    Applied { posted: usize, refused: Vec<Refusal> },
    /// Another host of the bot claimed it first; this host's actions were discarded.
    ClaimedElsewhere,
    /// The handler failed; every action it would have taken was discarded.
    HandlerFailed { error: String },
}

/// A job that could not finish. Each names one concrete fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobError {
    Open(CoreError),
    CatchUp(CoreError),
    Channels(CoreError),
    Claim(CoreError),
    /// #2004: committing an App's state writes.
    State(CoreError),
    Post(CoreError),
    MarkHandled(CoreError),
    /// #2005: the App's approval could not be checked (nothing was handled).
    Approval(CoreError),
}

/// How often a job re-runs an App whose state another host moved meanwhile.
pub const STATE_CONFLICT_ATTEMPTS: usize = 3;

/// The most missed slots of one schedule a job runs. A host that was asleep
/// through more runs only the newest ones; the older are skipped (counted in
/// [`JobReport::skipped_slots`]), never run late in a burst.
pub const MAX_MISSED_SLOTS: usize = 3;

/// Which slots of `spec` a job should run, given the slot this host last
/// finished (`cursor`) and the time now (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DueSlots {
    /// Oldest first, at most [`MAX_MISSED_SLOTS`].
    pub run: Vec<u64>,
    /// Due slots older than those, not run.
    pub skipped: u64,
    /// First sight of the schedule: start the cursor here and run nothing,
    /// so an installation never replays slots from before it existed.
    pub seed: Option<u64>,
}

pub fn due_slots(spec: &pollis_app_manifest::ScheduleSpec, cursor: Option<u64>, now: u64) -> DueSlots {
    let Some(latest) = spec.slot_at_or_before(now) else {
        return DueSlots::default();
    };
    let Some(cursor) = cursor else {
        return DueSlots { seed: Some(latest), ..Default::default() };
    };
    if latest <= cursor {
        return DueSlots::default();
    }
    let due = (latest - cursor) / spec.every;
    let run_n = due.min(MAX_MISSED_SLOTS as u64);
    let run = (0..run_n).rev().map(|k| latest - k * spec.every).collect();
    DueSlots { run, skipped: due - run_n, seed: None }
}

/// What to do about an installation Pollis no longer accepts (#2391).
pub const REMOVED_FIX: &str = "to run it as a bot again, run the App again with no command: it prints a new pairing code (with the plain runtime: `pollis-bot forget --installation <id>`, then pair again)";

/// What the log says when that happens.
pub const REMOVED_WHAT: &str = "this bot was removed: a group admin deleted it or revoked this host, so Pollis no longer accepts this host for it. It has stopped on this host";

impl JobError {
    /// Pollis no longer accepts this host for the bot (#2391): an admin deleted
    /// the bot or revoked this host. Trying again cannot help, so the runtime
    /// stops the installation instead of failing the same way at every wake-up.
    pub fn is_removed(&self) -> bool {
        matches!(self, JobError::Open(e) if e.0.starts_with(pollis_core::commands::bots::UNATTENDED_GONE))
    }

    pub fn fix(&self) -> &'static str {
        match self {
            JobError::Open(_) if self.is_removed() => REMOVED_FIX,
            JobError::Open(_) => {
                "check this host was not revoked and the bot still exists (`pollis-bot status`); if so, `pollis-bot forget` it"
            }
            JobError::CatchUp(_) => {
                "check this host can reach the Delivery Service; the next message or restart retries the catch-up"
            }
            JobError::Channels(_) => {
                "check this host can reach the Delivery Service and the bot is still a member of its group"
            }
            JobError::Claim(_) => {
                "check this host can reach the Delivery Service and has not been revoked (pollis-bot status); the trigger is retried"
            }
            JobError::State(_) => {
                "check this host can reach the Delivery Service; the trigger is retried under the same claim"
            }
            JobError::Post(_) => {
                "check this host can reach the Delivery Service; the message is kept and retried under the same id"
            }
            JobError::MarkHandled(_) => {
                "check the data directory is writable and has free space"
            }
            JobError::Approval(_) => {
                "check this host can reach the Delivery Service and the App's artifact; the next message or restart retries"
            }
        }
    }
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (step, e) = match self {
            JobError::Open(e) => ("opening the installation", e),
            JobError::CatchUp(e) => ("catching up", e),
            JobError::Channels(e) => ("reading the group's channels", e),
            JobError::Claim(e) => ("claiming the trigger", e),
            JobError::State(e) => ("saving the App's state", e),
            JobError::Post(e) => ("posting", e),
            JobError::MarkHandled(e) => ("saving progress", e),
            JobError::Approval(e) => ("checking the App's approval", e),
        };
        write!(f, "{step}: {e}")
    }
}

/// One trigger's result within a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerResult {
    pub key: TriggerKey,
    pub kind: &'static str,
    pub result: Result<TriggerOutcome, JobError>,
}

/// Everything one job did, for logs, status and the webhook's answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JobReport {
    pub triggers: Vec<TriggerResult>,
    /// An approvals job deferred to a peer: check again at this time (Unix s).
    pub approvals_retry_at: Option<i64>,
    /// An approvals job could not check; the job's other work still ran.
    pub approvals_error: Option<String>,
    /// How long unsealing and sealing the store took.
    pub open_close: std::time::Duration,
    /// Missed schedule slots past [`MAX_MISSED_SLOTS`] that were skipped.
    pub skipped_slots: u64,
}

impl JobReport {
    /// The webhook trigger's result, when the job carried one.
    pub fn webhook(&self) -> Option<&TriggerResult> {
        self.triggers.iter().find(|t| t.kind == "webhook")
    }
}

/// One hosted installation: its core, its handler, and its job lock.
pub struct Installation {
    core: Arc<dyn InstallationCore>,
    handler: Arc<dyn Handler>,
    /// Step 2/7: held for a job's whole run.
    lock: Mutex<()>,
    /// A wake job is queued and has not started catching up yet; further
    /// wake-ups fold into it.
    wake_queued: AtomicBool,
    /// The schedule slot the runtime's one timer for this installation is set for.
    pub(crate) armed_for: std::sync::Mutex<Option<u64>>,
}

impl Installation {
    pub fn new(core: Arc<dyn InstallationCore>, handler: Arc<dyn Handler>) -> Self {
        Self {
            core,
            handler,
            lock: Mutex::new(()),
            wake_queued: AtomicBool::new(false),
            armed_for: std::sync::Mutex::new(None),
        }
    }

    pub fn id(&self) -> &str {
        self.core.installation_id()
    }

    pub fn handler_kind(&self) -> &'static str {
        self.handler.kind()
    }

    /// The next schedule slot after `now` (Unix seconds), if the handler has schedules.
    pub fn next_slot(&self, now: u64) -> Option<u64> {
        self.handler.schedules().iter().map(|s| s.next_after(now)).min()
    }

    /// Marks a wake job queued. `false` when one already is, and the caller
    /// should not start another (its catch-up has not begun, so it will see
    /// whatever caused this wake-up).
    pub fn queue_wake(&self) -> bool {
        !self.wake_queued.swap(true, Ordering::AcqRel)
    }

    /// Run one job to completion (steps 2–7).
    pub async fn run_job(&self, input: JobInput) -> Result<JobReport, JobError> {
        // Step 2. Dropped at return: step 7.
        let _guard = self.lock.lock().await;
        if input == JobInput::Wake {
            // Wake-ups from here on need a new job: this catch-up may already be past them.
            self.wake_queued.store(false, Ordering::Release);
        }
        // Step 3: unseal. Sealed again below on every path.
        let started = std::time::Instant::now();
        self.core.open().await.map_err(JobError::Open)?;
        let opened_in = started.elapsed();
        let result = self.run_open(input).await;
        let sealing = std::time::Instant::now();
        self.core.close().await;
        let open_close = opened_in + sealing.elapsed();
        result.map(|mut report| {
            report.open_close = open_close;
            report
        })
    }

    /// Steps 3–6 with the store open.
    async fn run_open(&self, input: JobInput) -> Result<JobReport, JobError> {
        let mut report = JobReport::default();
        if let JobInput::Approvals { wrap_now } = input {
            match self.core.host_approvals(wrap_now).await {
                Ok(retry_at) => report.approvals_retry_at = retry_at,
                Err(e) => report.approvals_error = Some(e.0),
            }
        }

        let messages = self.core.catch_up().await.map_err(JobError::CatchUp)?;

        // #2005: an App re-checks its approval and artifact before every job.
        let ctx = HandlerContext { core: self.core.clone() };
        self.handler.prepare(&ctx).await.map_err(JobError::Approval)?;

        let mut triggers: Vec<Trigger> = Vec::new();
        // A webhook goes first: its sender is waiting on the answer.
        if let JobInput::Webhook(call) = input {
            triggers.push(Trigger::Webhook(call));
        }
        let own_id = self.core.bot_user_id().to_string();
        triggers.extend(
            messages
                .into_iter()
                .filter(|m| m.sender_id != own_id)
                .map(Trigger::Message),
        );
        // Schedules: the slots due since this host last ran each one, so a
        // host that slept through a slot runs it when it next wakes, and the
        // claim lets one host of the bot run each slot.
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        for spec in self.handler.schedules() {
            let cursor = self.core.schedule_cursor(&spec.name).await.map_err(JobError::CatchUp)?;
            let due = due_slots(&spec, cursor, now);
            if let Some(seed) = due.seed {
                self.core.mark_schedule(&spec.name, seed).await.map_err(JobError::MarkHandled)?;
            }
            report.skipped_slots += due.skipped;
            triggers.extend(
                due.run
                    .into_iter()
                    .map(|slot| Trigger::Schedule(ScheduleSlot { name: spec.name.clone(), slot })),
            );
        }

        let mut grants: Option<Grants> = None;
        for trigger in triggers {
            let key = trigger.key();
            let kind = trigger.kind();
            let result = self.run_trigger(&trigger, &mut grants).await;
            let failed = result.is_err();
            match (&trigger, &result) {
                (Trigger::Message(m), Ok(_)) => {
                    self.core.mark_handled(m).await.map_err(JobError::MarkHandled)?;
                }
                (Trigger::Schedule(s), Ok(_)) => {
                    self.core.mark_schedule(&s.name, s.slot).await.map_err(JobError::MarkHandled)?;
                }
                _ => {}
            }
            report.triggers.push(TriggerResult { key, kind, result });
            // Messages are handled in order: stop at a transient failure so the
            // cursor never skips past one that still needs another attempt.
            if failed && (kind == "message" || kind == "schedule") {
                break;
            }
        }
        Ok(report)
    }

    /// Steps 4–6 for one trigger.
    async fn run_trigger(
        &self,
        trigger: &Trigger,
        grants: &mut Option<Grants>,
    ) -> Result<TriggerOutcome, JobError> {
        let key = trigger.key();
        let ctx = HandlerContext { core: self.core.clone() };
        let mut claimed = false;
        let mut attempt = 0;
        let actions = loop {
            attempt += 1;
            // Step 4.
            let output = match self.handler.handle_job(trigger, &ctx).await {
                Ok(output) => output,
                Err(e) => return Ok(TriggerOutcome::HandlerFailed { error: e.0 }),
            };
            if output.actions.is_empty() && output.state.is_empty() {
                return Ok(TriggerOutcome::NoActions);
            }

            // Step 5.
            if !claimed {
                if !self.core.claim(&key).await.map_err(JobError::Claim)? {
                    return Ok(TriggerOutcome::ClaimedElsewhere);
                }
                claimed = true;
            }
            if output.state.is_empty() {
                break output.actions;
            }
            match self.core.state_commit(&key, &output.state).await.map_err(JobError::State)? {
                StateCommit::Committed | StateCommit::AlreadyCommitted => break output.actions,
                StateCommit::Conflict if attempt < STATE_CONFLICT_ATTEMPTS => continue,
                StateCommit::Conflict => {
                    return Ok(TriggerOutcome::HandlerFailed {
                        error: format!(
                            "the App's state kept changing under it ({STATE_CONFLICT_ATTEMPTS} attempts); nothing was applied"
                        ),
                    })
                }
                StateCommit::OverQuota { max_bytes } => {
                    return Ok(TriggerOutcome::HandlerFailed {
                        error: format!("the App's state would pass the {max_bytes}-byte ceiling; nothing was applied"),
                    })
                }
            }
        };
        if actions.is_empty() {
            return Ok(TriggerOutcome::Applied { posted: 0, refused: Vec::new() });
        }

        // Step 6. The channel list is read once per job, and only when needed.
        if grants.is_none() {
            let channels = self.core.channels().await.map_err(JobError::Channels)?;
            *grants = Some(Grants::own_group(channels));
        }
        let grants = grants.as_ref().expect("set just above");
        let mut posted = 0;
        let mut refused = Vec::new();
        // #2442: a send that fails is already in the outbox and goes out at the next job, but the
        // App's state is committed, so a re-run will not ask for the rest again. Apply every
        // action, then report the first failure so the trigger is still retried.
        let mut failed = None;
        for (index, action) in actions.iter().enumerate() {
            let checked = match grants.check(action) {
                Ok(checked) => self.resolve_forwarded(checked).await?,
                Err(refusal) => Err(refusal),
            };
            match checked {
                Ok(checked) => {
                    let message_id = match &checked {
                        // #2432: a forward's id comes from its source message, so the same
                        // message forwarded under another trigger is the same message.
                        CheckedAction::Forward { channel_id, origin, .. } => {
                            pollis_core::commands::messages::forwarded_message_id(
                                self.core.bot_user_id(),
                                channel_id,
                                origin,
                            )
                        }
                        _ => action_message_id(self.id(), trigger, index),
                    };
                    match self.core.act(&checked, &message_id).await {
                        Ok(Ok(())) => posted += 1,
                        Ok(Err(ServerRefusal(why))) => {
                            let (action, channel) = checked.describe();
                            refused.push(Refusal::ServerRefused { action, channel: channel.to_string(), why });
                        }
                        Err(e) => {
                            failed.get_or_insert(JobError::Post(e));
                        }
                    }
                }
                Err(refusal) => refused.push(refusal),
            }
        }
        if let Some(e) = failed {
            return Err(e);
        }
        Ok(TriggerOutcome::Applied { posted, refused })
    }
}

impl Installation {
    /// #1180: an `edit-forwarded` or `delete-forwarded` names the source's
    /// message; find the message this bot forwarded from it, in its own store.
    /// Not found is a refusal, final like every refusal: a retry would find
    /// nothing either. Every other action passes through.
    async fn resolve_forwarded(&self, checked: CheckedAction) -> Result<Result<CheckedAction, Refusal>, JobError> {
        let (channel_id, source_message_id, edit, action) = match checked {
            CheckedAction::EditForwarded { channel_id, source_message_id, text, keep_files } => {
                (channel_id, source_message_id, Some((text, keep_files)), "edit-forwarded")
            }
            CheckedAction::DeleteForwarded { channel_id, source_message_id } => {
                (channel_id, source_message_id, None, "delete-forwarded")
            }
            other => return Ok(Ok(other)),
        };
        let found = self
            .core
            .find_forwarded(&channel_id, &source_message_id)
            .await
            .map_err(JobError::Post)?;
        let Some(message_id) = found else {
            return Ok(Err(Refusal::ForwardNotFound { action, channel: channel_id, source_message_id }));
        };
        Ok(Ok(match edit {
            Some((text, keep_files)) => CheckedAction::EditOwnForward { channel_id, message_id, text, keep_files },
            None => CheckedAction::DeleteOwn { channel_id, message_id },
        }))
    }
}

/// The id of the `index`-th message a trigger's job posts: the same on every
/// run of that trigger, so a retry re-sends the same message rather than a
/// second one. A ULID, as message ids are; its time is the trigger's own ULID
/// time when it has one, else the start of the current UTC day, so a sender
/// retrying a non-ULID delivery id the same day still gets the same id. (The
/// id's time is not the message's `sent_at`; nothing orders by it.)
pub fn action_message_id(installation_id: &str, trigger: &Trigger, index: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"pollis-bot-action-v1\0");
    hasher.update(installation_id.as_bytes());
    hasher.update([0]);
    hasher.update(trigger.key().as_str().as_bytes());
    hasher.update([0]);
    hasher.update((index as u64).to_be_bytes());
    let digest = hasher.finalize();
    let mut random = [0u8; 16];
    random[6..].copy_from_slice(&digest[..10]);
    let ms = match trigger.ulid_hint() {
        Some(u) => u.timestamp_ms(),
        None => {
            const DAY_MS: u64 = 86_400_000;
            let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
            now - now % DAY_MS
        }
    };
    ulid::Ulid::from_parts(ms, u128::from_be_bytes(random)).to_string()
}
