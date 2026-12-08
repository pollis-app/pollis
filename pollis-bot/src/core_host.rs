//! The real [`BotHost`] and [`InstallationCore`]: one `pollis-core` `AppState`
//! per installation, each with its own data dir (`AppState::local_dir`) and
//! keystore slot, so installations in one process share nothing.
//!
//! A thin adapter: pairing, unattended start and group join are
//! `pollis_core::commands::bots`; catch-up is the normal ingest path; posting is
//! the normal durable send path.
//!
//! A job unseals the installation (`start_unattended` on a fresh `AppState`) at
//! its start and seals it (`stop_unattended`) at its end, so nothing is held
//! open between jobs. The wake source (realtime rooms: the group's room and the
//! bot's inbox, behind the `realtime` feature) is a separate adapter with its
//! own state; it only reports wake-ups and never touches a job's state.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use pollis_core::commands::bots::{self, BotSession, PairingOutcome};
use pollis_core::commands::groups::list_group_channels;
use pollis_core::commands::messages::{
    edit_forwarded_message, find_forwarded_message, get_channel_messages, read_messages_after, send_forward_with_files,
    send_message_with_id, send_message_with_origin, KeptFile, MessageCursor, MessageOrigin, OutgoingAttachment,
};
use pollis_core::config::Config;
use pollis_core::keystore::Keystore;
use pollis_core::state::AppState;

use crate::action::{ChannelInfo, CheckedAction};
use crate::core::{CoreError, InstallationCore, Member, ServerRefusal, StateCommit, StateValue, StateWrite};
use crate::host::{BotHost, OpenedInstallation, PairOutcome, PairTarget, PairingProgress, PairingTicket, Wakes};
use crate::installations::InstallationRecord;
use crate::secrets::SecretSlot;
use crate::trigger::{IncomingMessage, TriggerKey};

/// Each installation's encrypted store lives in `<data dir>/stores/<device id>/`.
/// Keyed by the host's device id because pairing opens the store before the
/// bot's id is known, and the device id is fixed when the request is filed.
pub const STORES_DIR: &str = "stores";
/// How long a new bot's first host waits for the admin's Welcome before joining directly.
const JOIN_WAIT: Duration = Duration::from_secs(60);

pub struct CoreHost {
    config: Config,
    keystore: Arc<dyn Keystore>,
}

impl CoreHost {
    /// A host over `data_dir`. Its keystore entries are namespaced by the data
    /// dir, so two runtimes on one machine (say, two hosts of one bot under one
    /// user) never share a slot.
    pub fn new(data_dir: &Path) -> Result<Self> {
        let config = Config::from_env().context(
            "reading the Delivery Service settings from the environment. Fix: set POLLIS_DELIVERY_URL (and the other variables the `pollis` CLI uses)",
        )?;
        let keystore: Arc<dyn Keystore> = Arc::new(ScopedKeystore::new(
            pollis_core::keystore::default_os_keystore(),
            data_dir,
        ));
        Ok(Self { config, keystore })
    }

    fn state_for(&self, store_dir: PathBuf) -> Result<Arc<AppState>> {
        fresh_state(&self.config, &self.keystore, store_dir).map_err(|e| anyhow!(e.0))
    }
}

/// A new, sealed `AppState` over one installation's store dir.
fn fresh_state(config: &Config, keystore: &Arc<dyn Keystore>, store_dir: PathBuf) -> Result<Arc<AppState>, CoreError> {
    std::fs::create_dir_all(&store_dir).map_err(|e| CoreError(format!("creating {}: {e}", store_dir.display())))?;
    let state = AppState::new_with_parts(config.clone(), keystore.clone());
    state
        .local_dir
        .set(store_dir)
        .map_err(|_| CoreError("an installation's data dir was set twice".into()))?;
    Ok(Arc::new(state))
}

/// The OS keystore, with every entry this runtime writes prefixed by a hash of
/// its data dir. A person's `pin_meta` slot is also read unprefixed, so the
/// core's refusal of a human account on the unattended path still sees it.
pub struct ScopedKeystore {
    inner: Arc<dyn Keystore>,
    prefix: String,
}

impl ScopedKeystore {
    pub fn new(inner: Arc<dyn Keystore>, data_dir: &Path) -> Self {
        use sha2::{Digest, Sha256};
        let canonical = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
        Self { inner, prefix: format!("pollis_bot_{}_", hex::encode(&digest[..8])) }
    }

    fn scoped(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
}

#[async_trait]
impl Keystore for ScopedKeystore {
    async fn store(&self, key: &str, value: &[u8]) -> pollis_core::error::Result<()> {
        Keystore::store(&*self.inner, &self.scoped(key), value).await
    }

    async fn load(&self, key: &str) -> pollis_core::error::Result<Option<Vec<u8>>> {
        if let Some(v) = Keystore::load(&*self.inner, &self.scoped(key)).await? {
            return Ok(Some(v));
        }
        if key.starts_with("pin_meta") {
            return Keystore::load(&*self.inner, key).await;
        }
        Ok(None)
    }

    async fn delete(&self, key: &str) -> pollis_core::error::Result<()> {
        Keystore::delete(&*self.inner, &self.scoped(key)).await
    }
}

fn store_dir(data_dir: &Path, device_id: &str) -> Result<PathBuf> {
    if !crate::installations::valid_device_id(device_id) {
        return Err(anyhow!("`{device_id}` is not a device id"));
    }
    Ok(data_dir.join(STORES_DIR).join(device_id))
}

/// `dir` is `<data dir>/installations/<id>`; the data dir is two levels up.
fn data_dir_of(installation_dir: &Path) -> Result<&Path> {
    installation_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| anyhow!("{} is not inside a data dir", installation_dir.display()))
}

#[async_trait]
impl BotHost for CoreHost {
    async fn pair(
        &self,
        data_dir: &Path,
        target: PairTarget,
        device_name: Option<String>,
        progress: &(dyn Fn(PairingProgress) + Send + Sync),
    ) -> Result<PairOutcome> {
        // The request goes out before any store exists; the store dir is named
        // by the device id the request carries.
        let staging = AppState::new_with_parts(self.config.clone(), self.keystore.clone());
        let staging = Arc::new(staging);
        let handle = match &target {
            PairTarget::NewBot { app } => bots::start_new_bot_pairing(&staging, device_name, app.clone()).await?,
            PairTarget::ExistingBot { bot_user_id } => {
                bots::start_add_host_pairing(&staging, bot_user_id, device_name).await?
            }
        };
        let dir = store_dir(data_dir, &handle.device_id)?;
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        staging
            .local_dir
            .set(dir)
            .map_err(|_| anyhow!("the pairing state's data dir was set twice"))?;
        progress(PairingProgress::WaitingForApproval(PairingTicket {
            code: handle.code.clone(),
            expires_at: handle.expires_at,
        }));
        let session = match bots::await_pairing(&staging, &handle).await? {
            PairingOutcome::Expired => return Ok(PairOutcome::Expired),
            PairingOutcome::Paired(session) => session,
        };
        progress(PairingProgress::JoiningGroup);
        // A new bot's first host is added by the admin's reconcile, so its Welcome is on the way.
        // Another host of an existing bot joins the way a person's new device does: an external
        // join right away (nobody sends it a Welcome).
        let wait = match target {
            PairTarget::NewBot { .. } => JOIN_WAIT,
            PairTarget::ExistingBot { .. } => Duration::ZERO,
        };
        bots::join_bot_group(&staging, &session, wait).await?;
        Ok(PairOutcome::Paired(InstallationRecord {
            installation_id: session.bot_user_id.clone(),
            bot_user_id: session.bot_user_id,
            group_id: session.group_id,
            device_id: session.device_id,
            app: None,
            created_at: chrono::Utc::now().to_rfc3339(),
            removed_at: None,
        }))
    }

    async fn open(&self, record: &InstallationRecord, dir: &Path) -> Result<OpenedInstallation> {
        let store = store_dir(data_dir_of(dir)?, &record.device_id)?;
        let session = BotSession {
            bot_user_id: record.bot_user_id.clone(),
            group_id: record.group_id.clone(),
            device_id: record.device_id.clone(),
        };
        let core = installation_core(self.config.clone(), self.keystore.clone(), store, session);
        // Fail at start, with its fix, rather than at the first job.
        core.open().await.map_err(|e| anyhow!(e.0))?;
        core.close().await;
        Ok(OpenedInstallation {
            core,
            secrets: Arc::new(self.keystore.clone()),
        })
    }

    async fn watch(&self, record: &InstallationRecord, dir: &Path, wakes: Wakes) -> Result<()> {
        #[cfg(feature = "realtime")]
        {
            let store = store_dir(data_dir_of(dir)?, &record.device_id)?;
            let state = self.state_for(store)?;
            let session = bots::start_unattended(&state, &record.bot_user_id).await?;
            realtime::connect(&state, &session, wakes).await?;
        }
        #[cfg(not(feature = "realtime"))]
        {
            let _ = (record, dir, wakes);
        }
        Ok(())
    }

    async fn forget(&self, record: &InstallationRecord, dir: &Path) -> Result<()> {
        let store = store_dir(data_dir_of(dir)?, &record.device_id)?;
        let state = self.state_for(store.clone())?;
        bots::forget_installation(&state, &record.bot_user_id).await?;
        self.keystore
            .delete_for_user(crate::secrets::WEBHOOK_SECRET_KEY, &record.installation_id)
            .await?;
        drop(state);
        match std::fs::remove_dir_all(&store) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("removing {}", store.display())),
        }
    }

    async fn secrets(&self, _record: &InstallationRecord, _dir: &Path) -> Result<Arc<dyn SecretSlot>> {
        Ok(Arc::new(self.keystore.clone()))
    }
}

/// The job loop's view of one installation. Sealed until a job calls
/// [`InstallationCore::open`], which starts it unattended on a fresh `AppState`
/// over `store_dir`; [`InstallationCore::close`] seals it again. Read cursors
/// live in its encrypted store (`bot_trigger_cursor`). Public so the flows
/// harness can run the real loop over its in-process DS.
pub fn installation_core(
    config: Config,
    keystore: Arc<dyn Keystore>,
    store_dir: PathBuf,
    session: BotSession,
) -> Arc<dyn InstallationCore> {
    Arc::new(CoreInstallation {
        config,
        keystore,
        store_dir,
        session,
        state: tokio::sync::Mutex::new(None),
    })
}

struct CoreInstallation {
    config: Config,
    keystore: Arc<dyn Keystore>,
    store_dir: PathBuf,
    session: BotSession,
    /// `Some` only while a job runs.
    state: tokio::sync::Mutex<Option<Arc<AppState>>>,
}

impl CoreInstallation {
    async fn state(&self) -> Result<Arc<AppState>, CoreError> {
        self.state
            .lock()
            .await
            .clone()
            .ok_or_else(|| CoreError("the installation is sealed: no job is running".into()))
    }

    /// Post (or reply) through the normal durable send path under `message_id`.
    async fn send(
        &self,
        state: &Arc<AppState>,
        channel_id: &str,
        text: &str,
        message_id: &str,
        reply_to: Option<String>,
    ) -> pollis_core::error::Result<()> {
        send_message_with_id(
            Some(message_id.to_string()),
            channel_id.to_string(),
            self.session.bot_user_id.clone(),
            text.to_string(),
            Vec::new(),
            reply_to,
            None,
            None,
            state,
        )
        .await
        .map(|_| ())
    }

    async fn text_channels(&self) -> Result<Vec<String>, CoreError> {
        Ok(self
            .channels()
            .await?
            .into_iter()
            .filter(|c| c.is_text)
            .map(|c| c.id)
            .collect())
    }
}

/// #2462: forward a message with files through a member's attachment send. The bytes are
/// staged in memory only until the outbox has stored them (in the encrypted local store),
/// then released whether or not the send went through: the outbox's copy is the one a retry
/// uploads.
async fn forward_with_files(
    state: &Arc<AppState>,
    message_id: &str,
    channel_id: &str,
    user: String,
    text: String,
    origin: MessageOrigin,
    files: Vec<pollis_app_host::FileUpload>,
) -> pollis_core::error::Result<()> {
    use pollis_core::commands::staging;
    let mut staged = Vec::with_capacity(files.len());
    let mut attachments = Vec::with_capacity(files.len());
    let mut failed = None;
    for file in files {
        let content_type = if file.mime_type.is_empty() {
            pollis_core::commands::r2::content_type_for_name(&file.name).to_string()
        } else {
            file.mime_type
        };
        let bytes = Arc::try_unwrap(file.bytes).unwrap_or_else(|shared| (*shared).clone());
        match staging::stage_attachment(bytes) {
            Ok(s) => {
                staged.push(s.id.clone());
                attachments.push(OutgoingAttachment {
                    path: None,
                    staged_id: Some(s.id),
                    filename: file.name,
                    content_type,
                    blurhash: None,
                    width: None,
                    height: None,
                    sensitive: false,
                    poster: None,
                });
            }
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    let result = match failed {
        Some(e) => Err(e),
        None => send_forward_with_files(
            message_id.to_string(),
            channel_id.to_string(),
            user,
            text,
            attachments,
            origin,
            state,
        )
        .await
        .map(|_| ()),
    };
    for id in staged {
        staging::discard_staged(&id);
    }
    result
}

fn core_err(e: impl std::fmt::Display) -> CoreError {
    CoreError(e.to_string())
}

#[async_trait]
impl InstallationCore for CoreInstallation {
    fn installation_id(&self) -> &str {
        &self.session.bot_user_id
    }

    fn bot_user_id(&self) -> &str {
        &self.session.bot_user_id
    }

    async fn open(&self) -> Result<(), CoreError> {
        let state = fresh_state(&self.config, &self.keystore, self.store_dir.clone())?;
        let session = bots::start_unattended(&state, &self.session.bot_user_id)
            .await
            .map_err(core_err)?;
        if session != self.session {
            bots::stop_unattended(&state).await;
            return Err(CoreError(format!(
                "installation.json disagrees with the keystore about this bot's group or device; run `pollis-bot forget --installation {}` and pair again",
                self.session.bot_user_id
            )));
        }
        // A send a previous job could not finish goes out under its own id now.
        if let Err(e) = pollis_core::commands::messages::flush_outbox(&state).await {
            crate::log::failure(
                &crate::log::scope(&self.session.bot_user_id),
                format!("delivering an earlier post: {e}"),
                "nothing to do; it is retried at the next job",
            );
        }
        // #2462: a forward whose file was refused for good (at that flush or earlier) goes out
        // without the file, a line naming it in its place: the message itself is never lost.
        if let Err(e) = pollis_core::commands::messages::resend_rejected_forwards(&state).await {
            crate::log::failure(
                &crate::log::scope(&self.session.bot_user_id),
                format!("sending a forward without its refused files: {e}"),
                "nothing to do; it is retried at the next job",
            );
        }
        *self.state.lock().await = Some(state);
        Ok(())
    }

    async fn close(&self) {
        if let Some(state) = self.state.lock().await.take() {
            bots::stop_unattended(&state).await;
        }
    }

    async fn app_approval(
        &self,
    ) -> Result<
        Result<bots::app_approval::VerifiedAppApproval, bots::app_approval::AppApprovalRefusal>,
        CoreError,
    > {
        let state = self.state().await?;
        bots::apps::verify_installation_approval(&state, &self.session, &bots::TransparencyLogAudit)
            .await
            .map_err(core_err)
    }

    async fn app_accept_hash(
        &self,
        seq: i64,
        approved_hash: &str,
        hash: &str,
    ) -> Result<Result<(), bots::app_approval::AppApprovalRefusal>, CoreError> {
        let state = self.state().await?;
        bots::apps::accept_app_hash(&state, &self.session.bot_user_id, seq, approved_hash, hash)
            .await
            .map_err(core_err)
    }

    async fn app_report(&self, report: &bots::apps::AppRunReport) -> Result<(), CoreError> {
        let state = self.state().await?;
        bots::apps::report_app(&state, &self.session, report).await.map_err(core_err)
    }

    async fn host_approvals(&self, wrap_now: bool) -> Result<Option<i64>, CoreError> {
        let state = self.state().await?;
        let timing = if wrap_now { bots::WrapTiming::Now } else { bots::WrapTiming::Staggered };
        let outcomes = bots::handle_host_approvals_with(&state, &self.session, &bots::TransparencyLogAudit, timing)
            .await
            .map_err(core_err)?;
        let scope = crate::log::scope(&self.session.bot_user_id);
        let mut retry_at: Option<i64> = None;
        for o in outcomes {
            if let bots::HostApprovalOutcome::Deferred { retry_at: at, .. } = &o {
                retry_at = Some(retry_at.map_or(*at, |r| r.min(*at)));
            }
            crate::log::info(&scope, format!("host approval: {o:?}"));
        }
        Ok(retry_at)
    }

    async fn catch_up(&self) -> Result<Vec<IncomingMessage>, CoreError> {
        let state = self.state().await?;
        let user = self.session.bot_user_id.clone();
        pollis_core::commands::mls::catch_up_all_mls_groups(&state, &user)
            .await
            .map_err(core_err)?;
        let mut fresh = Vec::new();
        for channel_id in self.text_channels().await? {
            // Ingest + decrypt through the normal read path; the newest page seeds a new channel's cursor.
            let newest = get_channel_messages(user.clone(), channel_id.clone(), Some(1), None, &state)
                .await
                .map_err(core_err)?;
            let stored = bots::trigger_cursor(&state, &channel_id).await.map_err(core_err)?;
            let Some((sent_at, id)) = stored else {
                // First sight of this channel: start from now, never replay history.
                let (sent_at, id) = newest
                    .messages
                    .first()
                    .map(|m| (m.sent_at.clone(), m.id.clone()))
                    .unwrap_or_default();
                bots::set_trigger_cursor(&state, &channel_id, &sent_at, &id)
                    .await
                    .map_err(core_err)?;
                continue;
            };
            let mut after = MessageCursor { sent_at, id };
            loop {
                let page = read_messages_after(
                    channel_id.clone(),
                    MessageCursor {
                        sent_at: after.sent_at.clone(),
                        id: after.id.clone(),
                    },
                    Some(200),
                    &state,
                )
                .await
                .map_err(core_err)?;
                // Pages are newest-first.
                for m in page.messages.iter().rev() {
                    if m.deleted_at.is_some() {
                        continue;
                    }
                    fresh.push(IncomingMessage {
                        envelope_id: m.id.clone(),
                        channel_id: channel_id.clone(),
                        sender_id: m.sender_id.clone(),
                        text: if m.undecryptable { None } else { m.content.clone() },
                        reply_to_id: m.reply_to_id.clone(),
                        thread_id: m.thread_id.clone(),
                        sent_at: m.sent_at.clone(),
                    });
                }
                match page.next_cursor {
                    Some(next) => after = next,
                    None => break,
                }
            }
        }
        fresh.sort_by(|a, b| {
            (a.sent_at.as_str(), a.envelope_id.as_str()).cmp(&(b.sent_at.as_str(), b.envelope_id.as_str()))
        });
        Ok(fresh)
    }

    async fn mark_handled(&self, message: &IncomingMessage) -> Result<(), CoreError> {
        let state = self.state().await?;
        bots::set_trigger_cursor(&state, &message.channel_id, &message.sent_at, &message.envelope_id)
            .await
            .map_err(core_err)
    }

    async fn channels(&self) -> Result<Vec<ChannelInfo>, CoreError> {
        let state = self.state().await?;
        let channels = list_group_channels(
            self.session.group_id.clone(),
            self.session.bot_user_id.clone(),
            &state,
        )
        .await
        .map_err(core_err)?;
        Ok(channels
            .into_iter()
            .map(|c| ChannelInfo {
                is_text: c.channel_type == "text",
                id: c.id,
                name: c.name,
            })
            .collect())
    }

    async fn claim(&self, key: &TriggerKey) -> Result<bool, CoreError> {
        let state = self.state().await?;
        bots::claim_trigger(&state, &self.session.bot_user_id, key.as_str())
            .await
            .map_err(core_err)
    }

    async fn act(&self, action: &CheckedAction, message_id: &str) -> Result<Result<(), ServerRefusal>, CoreError> {
        let state = self.state().await?;
        let user = self.session.bot_user_id.clone();
        use pollis_core::commands::livekit_signalling as wake;
        let (result, payload) = match action.clone() {
            CheckedAction::Post { channel_id, text } => (
                self.send(&state, &channel_id, &text, message_id, None).await,
                wake::new_message_payload(Some(&channel_id), None),
            ),
            CheckedAction::Reply {
                channel_id,
                message_id: target,
                text,
            } => (
                self.send(&state, &channel_id, &text, message_id, Some(target)).await,
                wake::new_message_payload(Some(&channel_id), None),
            ),
            CheckedAction::React {
                channel_id,
                message_id: target,
                emoji,
            } => (
                pollis_core::commands::messages::add_reaction(target, user, emoji, &state).await,
                wake::new_message_payload(Some(&channel_id), None),
            ),
            CheckedAction::EditOwn {
                channel_id,
                message_id: target,
                text,
            } => (
                pollis_core::commands::messages::edit_message(channel_id.clone(), target.clone(), user, text, &state)
                    .await
                    .map(|_| ()),
                wake::edited_message_payload(Some(&channel_id), None, &target),
            ),
            CheckedAction::DeleteOwn {
                channel_id,
                message_id: target,
            } => (
                pollis_core::commands::messages::delete_message(target.clone(), user, &state).await,
                wake::deleted_message_payload(Some(&channel_id), None, &target),
            ),
            // #1180: the same durable send as a post, under the same deterministic id.
            CheckedAction::Forward { channel_id, text, origin, files } if files.is_empty() => (
                send_message_with_origin(Some(message_id.to_string()), channel_id.clone(), user, text, origin, &state)
                    .await
                    .map(|_| ()),
                wake::new_message_payload(Some(&channel_id), None),
            ),
            // #2462: with files, a member's attachment send: the outbox stores the bytes before
            // any network work, then uploads them encrypted and deduplicated. A failed upload
            // leaves the message queued under the same id, and the next job's flush retries it.
            CheckedAction::Forward { channel_id, text, origin, files } => (
                forward_with_files(&state, message_id, &channel_id, user, text, origin, files).await,
                wake::new_message_payload(Some(&channel_id), None),
            ),
            // #2462: an edit of a forwarded message keeps its files (all, or the ones named).
            CheckedAction::EditOwnForward {
                channel_id,
                message_id: target,
                text,
                keep_files,
            } => (
                edit_forwarded_message(
                    channel_id.clone(),
                    target.clone(),
                    user,
                    text,
                    keep_files.map(|kept| {
                        kept.into_iter().map(|k| KeptFile { name: k.name, size: k.size }).collect()
                    }),
                    &state,
                )
                .await,
                wake::edited_message_payload(Some(&channel_id), None, &target),
            ),
            // The job loop resolves these to EditOwnForward / DeleteOwn first (`job::resolve_forwarded`).
            other @ (CheckedAction::EditForwarded { .. } | CheckedAction::DeleteForwarded { .. }) => {
                return Err(CoreError(format!("{other:?} reached the core unresolved")));
            }
        };
        if let Err(e) = result {
            // #2394: the DS holds the bot to its approved grant too. Its refusal is final.
            return match bots::outside_app_grant(&e) {
                Some(why) => Ok(Err(ServerRefusal(why))),
                None => Err(core_err(e)),
            };
        }
        // A job's store is not joined to the group's realtime room, so the core's own wake-up
        // after a send reaches no one; tell the room through the DS, as any member's client would
        // (#1182). Content-free, best-effort: members also see it on their next catch-up.
        if let Err(e) = bots::wake_group_room(&state, &self.session.group_id, payload).await {
            crate::log::info(&crate::log::scope(&self.session.bot_user_id), format!("could not wake the group's members: {e}"));
        }
        Ok(Ok(()))
    }

    async fn find_forwarded(&self, channel_id: &str, source_message_id: &str) -> Result<Option<String>, CoreError> {
        let state = self.state().await?;
        find_forwarded_message(
            channel_id.to_string(),
            source_message_id.to_string(),
            self.session.bot_user_id.clone(),
            &state,
        )
        .await
        .map_err(core_err)
    }

    async fn state_read(&self, key: &str) -> Result<(StateValue, u64), CoreError> {
        let state = self.state().await?;
        let keys = bots::app_state::app_state_keys(&state, &self.session.bot_user_id)
            .await
            .map_err(core_err)?;
        let (v, usage) = bots::app_state::read_app_state(&state, &keys, key)
            .await
            .map_err(core_err)?;
        Ok((
            StateValue {
                version: v.version,
                value: v.value,
            },
            usage,
        ))
    }

    async fn state_commit(
        &self,
        key: &TriggerKey,
        writes: &[StateWrite],
    ) -> Result<StateCommit, CoreError> {
        use pollis_api::bots::AppStateCommitResponse as R;
        let state = self.state().await?;
        let keys = bots::app_state::app_state_keys(&state, &self.session.bot_user_id)
            .await
            .map_err(core_err)?;
        let writes: Vec<bots::app_state::AppStateWriteIn> = writes
            .iter()
            .map(|w| bots::app_state::AppStateWriteIn {
                key: w.key.clone(),
                expected_version: w.expected_version,
                value: w.value.clone(),
            })
            .collect();
        Ok(
            match bots::app_state::commit_app_state(&state, &keys, key.as_str(), &writes)
                .await
                .map_err(core_err)?
            {
                R::Committed => StateCommit::Committed,
                R::AlreadyCommitted => StateCommit::AlreadyCommitted,
                R::Conflict { .. } => StateCommit::Conflict,
                R::OverQuota { max_bytes } => StateCommit::OverQuota { max_bytes },
            },
        )
    }

    async fn members(&self) -> Result<Vec<Member>, CoreError> {
        let state = self.state().await?;
        let members = pollis_core::commands::groups::get_group_members(
            self.session.group_id.clone(),
            self.session.bot_user_id.clone(),
            &state,
        )
        .await
        .map_err(core_err)?;
        Ok(members
            .into_iter()
            .map(|m| Member { user_id: m.user_id, username: m.username, is_bot: m.is_bot })
            .collect())
    }

    async fn schedule_cursor(&self, name: &str) -> Result<Option<u64>, CoreError> {
        let state = self.state().await?;
        bots::schedule_cursor(&state, name).await.map_err(core_err)
    }

    async fn mark_schedule(&self, name: &str, slot: u64) -> Result<(), CoreError> {
        let state = self.state().await?;
        bots::set_schedule_cursor(&state, name, slot).await.map_err(core_err)
    }

    async fn message_meta(&self, message_id: &str) -> Result<Option<(String, String)>, CoreError> {
        let state = self.state().await?;
        bots::message_meta(&state, message_id)
            .await
            .map_err(core_err)
    }

    async fn post(&self, channel_id: &str, text: &str, message_id: &str) -> Result<(), CoreError> {
        let state = self.state().await?;
        self.send(&state, channel_id, text, message_id, None).await.map_err(core_err)
    }
}

#[cfg(feature = "realtime")]
mod realtime {
    use std::sync::Arc;

    use anyhow::Result;
    use pollis_core::commands::bots::BotSession;
    use pollis_core::commands::livekit::{connect_rooms, subscribe_realtime};
    use pollis_core::realtime::RealtimeEvent;
    use pollis_core::sink::EventSink;
    use pollis_core::state::AppState;

    use crate::host::Wakes;

    /// Turns the installation's realtime events into wake-ups. A wake-up is
    /// only a hint: the job's catch-up decides what is new.
    struct WakeSink {
        wakes: Wakes,
    }

    impl EventSink<RealtimeEvent> for WakeSink {
        fn send(&self, event: RealtimeEvent) -> Result<(), String> {
            match event {
                RealtimeEvent::NewMessage { .. }
                | RealtimeEvent::EditedMessage { .. }
                | RealtimeEvent::DeletedMessage { .. }
                | RealtimeEvent::MembershipChanged { .. }
                | RealtimeEvent::RosterChanged { .. }
                // #2005: the job re-reads and verifies the approval itself.
                | RealtimeEvent::BotAppApproval { .. } => (self.wakes.wake)(),
                // Missed events are not replayed: catch up, and look for approvals too.
                RealtimeEvent::BotHostApproval { .. } | RealtimeEvent::RealtimeReconnected { .. } => {
                    (self.wakes.approval)()
                }
                _ => {}
            }
            Ok(())
        }
    }

    /// The wake source's own state stays signed in for as long as the process
    /// runs, because its rooms re-mint their LiveKit tokens with the device's
    /// signature. It never runs a job and never touches a job's state.
    pub(super) async fn connect(state: &Arc<AppState>, session: &BotSession, wakes: Wakes) -> Result<()> {
        // Events only: MLS state changes inside a job, never here.
        state.livekit.lock().await.wake_only = true;
        let sink = Arc::new(WakeSink { wakes });
        subscribe_realtime(sink, state).await?;
        let rooms = vec![session.group_id.clone(), format!("inbox-{}", session.bot_user_id)];
        connect_rooms(rooms, session.bot_user_id.clone(), session.bot_user_id.clone(), state).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #2365: an added host's store is named by its `<ULID>-PQ1-<commitment>` device id (#2334).
    #[test]
    fn an_added_hosts_tagged_device_id_names_its_store() {
        let data = Path::new("/data");
        let tagged = "01M9089XXJC2QZGGE26K5P7X98-PQ1-8T3M71HY5T3RXAFMZ5ZCM12Y";
        assert_eq!(store_dir(data, tagged).unwrap(), data.join(STORES_DIR).join(tagged));
        assert!(store_dir(data, "../elsewhere").is_err());
    }
}
