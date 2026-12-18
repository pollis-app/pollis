//! The fake core shared by the job-loop and runtime tests. Several "hosts" of
//! one bot share a [`FakeDs`] (claims + posts), as real hosts share the
//! Delivery Service.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use pollis_bot::action::{Action, ChannelInfo};
use pollis_bot::core::{CoreError, InstallationCore, Member, ServerRefusal, StateCommit, StateValue, StateWrite};
use pollis_bot::handler::{Handler, HandlerContext, HandlerError, HandlerOutput};
use pollis_bot::trigger::{IncomingMessage, Trigger, TriggerKey, WebhookCall};
use pollis_core::commands::bots::app_approval::{
    AppApproval, AppApprovalRecord, AppApprovalRefusal, VerifiedAppApproval, APP_APPROVAL_VERSION,
};

pub const BOT: &str = "01BOTUSER";
pub const CHANNEL: &str = "01ALERTSCHANNEL";

/// The published alerts App (`apps/alerts`), exactly as built: `alerts_app.rs`
/// pins it to `apps/alerts/APP_HASH`.
pub const ALERTS_APP_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/alerts-app");

pub fn alerts_app_component() -> Vec<u8> {
    std::fs::read(format!("{ALERTS_APP_DIR}/app.wasm")).unwrap()
}

pub fn alerts_app_manifest() -> Vec<u8> {
    std::fs::read(format!("{ALERTS_APP_DIR}/pollis-app.json")).unwrap()
}

/// What the real core's verification answers once an admin approved the alerts
/// App with `#alerts` granted.
pub fn alerts_approval() -> VerifiedAppApproval {
    let manifest_json = alerts_app_manifest();
    let hash = pollis_app_manifest::app_hash(&alerts_app_component(), &manifest_json).unwrap();
    let grants = pollis_app_manifest::AdminGrants {
        channels: vec![pollis_app_manifest::ChannelGrant { id: CHANNEL.into(), name: "alerts".into() }],
        events: [pollis_app_manifest::EventKind::Created].into(),
        actions: [pollis_app_manifest::ActionKind::Post].into(),
        ..Default::default()
    };
    let record = AppApprovalRecord::Production(AppApproval {
        app_hash: pollis_app_manifest::hex(&hash),
        approver_device_id: "ADMIN-D".into(),
        approver_user_id: "ADMIN".into(),
        auto_update: false,
        bot_user_id: BOT.into(),
        grants,
        group_id: "GROUP".into(),
        installation_id: BOT.into(),
        issued_at: 1_700_000_000,
        manifest_hash: pollis_app_manifest::hex(&pollis_app_manifest::manifest_hash(&manifest_json).unwrap()),
        seq: 1,
        source: None,
        v: APP_APPROVAL_VERSION,
    });
    VerifiedAppApproval {
        record,
        manifest: pollis_app_manifest::Manifest::from_json(&manifest_json).unwrap(),
        manifest_json: String::from_utf8(manifest_json).unwrap(),
    }
}

/// What the DS holds: who claimed each trigger, and the posted messages (idempotent by id).
#[derive(Default)]
pub struct FakeDs {
    pub claims: Mutex<HashMap<(String, String), String>>,
    pub posts: Mutex<Vec<(String, String, String)>>,
    /// The group's message log every host catches up from.
    pub log: Mutex<Vec<IncomingMessage>>,
    /// #2004: App state, key -> (version, value), and the claims whose state was committed.
    pub state: Mutex<HashMap<String, (i64, Vec<u8>)>>,
    pub state_committed: Mutex<Vec<String>>,
    /// The group's roster.
    pub members: Mutex<Vec<Member>>,
    /// #1180: forwarded posts (message id, channel, text, origin), idempotent by id,
    /// and the edits (message id, text) and deletes (message id) applied to messages.
    pub forwards: Mutex<Vec<(String, String, String, pollis_app_manifest::MessageOrigin)>>,
    pub edits: Mutex<Vec<(String, String)>>,
    pub deletes: Mutex<Vec<String>>,
    /// #2462: each forwarded message's file names, by message id, once delivered.
    pub forward_files: Mutex<HashMap<String, Vec<String>>>,
    /// #2462: the files each edit of a forwarded message kept (`None`: all).
    pub edit_keeps: Mutex<Vec<(String, Option<Vec<String>>)>>,
    /// #2394: channels the DS refuses this bot's writes in, as outside its
    /// approved grant (an admin narrowed it after the job checked it).
    pub refused_channels: Mutex<Vec<String>>,
}

/// #2462: a forward the fake holds until it is delivered.
#[derive(Debug, Clone)]
pub struct UnsentForward {
    pub message_id: String,
    pub channel_id: String,
    pub text: String,
    pub origin: pollis_app_manifest::MessageOrigin,
    pub files: Vec<String>,
}

impl FakeDs {
    pub fn posts(&self) -> Vec<(String, String, String)> {
        self.posts.lock().unwrap().clone()
    }

    /// Deliver a forward, idempotent by message id as the DS is.
    pub fn record_forward(&self, f: UnsentForward) {
        let mut forwards = self.forwards.lock().unwrap();
        if forwards.iter().any(|(id, ..)| *id == f.message_id) {
            return;
        }
        if !f.files.is_empty() {
            self.forward_files.lock().unwrap().insert(f.message_id.clone(), f.files);
        }
        forwards.push((f.message_id, f.channel_id, f.text, f.origin));
    }

    pub fn deliver(&self, envelope_id: &str, sender: &str, text: &str) {
        self.log.lock().unwrap().push(IncomingMessage {
            envelope_id: envelope_id.into(),
            channel_id: CHANNEL.into(),
            sender_id: sender.into(),
            text: Some(text.into()),
            reply_to_id: None,
            thread_id: None,
            sent_at: String::new(),
        });
    }
}

pub struct FakeCore {
    /// The admin's approval this host verified, if any.
    pub approval: Mutex<Option<VerifiedAppApproval>>,
    pub device: String,
    pub ds: Arc<FakeDs>,
    /// How far this host has handled the log.
    pub cursor: Mutex<usize>,
    pub active: AtomicUsize,
    pub max_active: AtomicUsize,
    pub catch_up_delay: Duration,
    pub fail_claim: AtomicBool,
    pub fail_post: AtomicBool,
    /// #2442: posts with this text fail once, as a send whose retries ran out. Like the real
    /// outbox, the failed post stays queued and goes out when the next job opens the store.
    pub fail_post_text: Mutex<Option<String>>,
    pub unsent: Mutex<Vec<(String, String, String)>>,
    /// #2462: the next forward with files fails its upload once. Like the real outbox, the
    /// message is stored first and goes out, files and all, when the next job opens the store.
    pub fail_upload_once: AtomicBool,
    pub unsent_forwards: Mutex<Vec<UnsentForward>>,
    pub claim_calls: AtomicUsize,
    /// #2004: this host's schedule cursors.
    pub schedule_cursors: Mutex<HashMap<String, u64>>,
    /// Unsealed right now; every other call asserts it.
    pub open: AtomicBool,
    pub opens: AtomicUsize,
    pub closes: AtomicUsize,
    pub fail_open: AtomicBool,
    /// #2391: `open` answers as for a bot an admin deleted (or a revoked host).
    pub removed: AtomicBool,
    /// Every `open` attempt, refused or not.
    pub open_attempts: AtomicUsize,
    /// What `host_approvals` answers, and the `wrap_now` flags it was called with.
    pub approvals_retry_at: Mutex<Option<i64>>,
    pub approval_calls: Mutex<Vec<bool>>,
}

impl FakeCore {
    pub fn new(device: &str, ds: Arc<FakeDs>) -> Arc<Self> {
        Arc::new(Self {
            approval: Mutex::new(None),
            device: device.into(),
            ds,
            cursor: Mutex::new(0),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            catch_up_delay: Duration::from_millis(0),
            fail_claim: AtomicBool::new(false),
            fail_post: AtomicBool::new(false),
            fail_post_text: Mutex::new(None),
            unsent: Mutex::new(Vec::new()),
            fail_upload_once: AtomicBool::new(false),
            unsent_forwards: Mutex::new(Vec::new()),
            claim_calls: AtomicUsize::new(0),
            schedule_cursors: Mutex::new(HashMap::new()),
            open: AtomicBool::new(false),
            opens: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
            fail_open: AtomicBool::new(false),
            removed: AtomicBool::new(false),
            open_attempts: AtomicUsize::new(0),
            approvals_retry_at: Mutex::new(None),
            approval_calls: Mutex::new(Vec::new()),
        })
    }

    fn assert_open(&self) {
        assert!(self.open.load(Ordering::SeqCst), "the store was used while sealed");
    }

    pub fn slow(device: &str, ds: Arc<FakeDs>) -> Arc<Self> {
        let mut core = Arc::try_unwrap(Self::new(device, ds)).ok().unwrap();
        core.catch_up_delay = Duration::from_millis(20);
        Arc::new(core)
    }
}

#[async_trait]
impl InstallationCore for FakeCore {
    fn installation_id(&self) -> &str {
        BOT
    }

    async fn app_approval(&self) -> Result<Result<VerifiedAppApproval, AppApprovalRefusal>, CoreError> {
        Ok(self.approval.lock().unwrap().clone().ok_or(AppApprovalRefusal::NotApproved))
    }

    fn bot_user_id(&self) -> &str {
        BOT
    }

    async fn open(&self) -> Result<(), CoreError> {
        self.open_attempts.fetch_add(1, Ordering::SeqCst);
        if self.removed.load(Ordering::SeqCst) {
            return Err(CoreError(format!(
                "{}: Pollis no longer accepts this host for this bot",
                pollis_core::commands::bots::UNATTENDED_GONE
            )));
        }
        if self.fail_open.load(Ordering::SeqCst) {
            return Err(CoreError("unattended_refused: the account no longer exists".into()));
        }
        assert!(!self.open.swap(true, Ordering::SeqCst), "opened twice");
        self.opens.fetch_add(1, Ordering::SeqCst);
        // The real core flushes its outbox when it opens the store.
        let unsent: Vec<_> = self.unsent.lock().unwrap().drain(..).collect();
        let mut posts = self.ds.posts.lock().unwrap();
        for post in unsent {
            if !posts.iter().any(|(id, _, _)| *id == post.0) {
                posts.push(post);
            }
        }
        let unsent: Vec<_> = self.unsent_forwards.lock().unwrap().drain(..).collect();
        for f in unsent {
            self.ds.record_forward(f);
        }
        Ok(())
    }

    async fn close(&self) {
        assert!(self.open.swap(false, Ordering::SeqCst), "closed while not open");
        self.closes.fetch_add(1, Ordering::SeqCst);
    }

    async fn host_approvals(&self, wrap_now: bool) -> Result<Option<i64>, CoreError> {
        self.assert_open();
        self.approval_calls.lock().unwrap().push(wrap_now);
        Ok(*self.approvals_retry_at.lock().unwrap())
    }

    async fn catch_up(&self) -> Result<Vec<IncomingMessage>, CoreError> {
        self.assert_open();
        let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(self.catch_up_delay).await;
        self.active.fetch_sub(1, Ordering::SeqCst);
        let cursor = *self.cursor.lock().unwrap();
        Ok(self.ds.log.lock().unwrap()[cursor..].to_vec())
    }

    async fn mark_handled(&self, message: &IncomingMessage) -> Result<(), CoreError> {
        self.assert_open();
        let log = self.ds.log.lock().unwrap();
        let pos = log.iter().position(|m| m.envelope_id == message.envelope_id).expect("in log");
        *self.cursor.lock().unwrap() = pos + 1;
        Ok(())
    }

    async fn channels(&self) -> Result<Vec<ChannelInfo>, CoreError> {
        self.assert_open();
        Ok(vec![
            ChannelInfo { id: CHANNEL.into(), name: "alerts".into() },
            // A former voice channel (#2557): an ordinary channel of the group now.
            ChannelInfo { id: "01VOICE".into(), name: "standup".into() },
        ])
    }

    async fn claim(&self, key: &TriggerKey) -> Result<bool, CoreError> {
        self.assert_open();
        self.claim_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_claim.load(Ordering::SeqCst) {
            return Err(CoreError("DS unreachable".into()));
        }
        let mut claims = self.ds.claims.lock().unwrap();
        let winner = claims
            .entry((BOT.to_string(), key.as_str().to_string()))
            .or_insert_with(|| self.device.clone());
        Ok(*winner == self.device)
    }

    async fn post(&self, channel_id: &str, text: &str, message_id: &str) -> Result<(), CoreError> {
        self.assert_open();
        if self.fail_post.load(Ordering::SeqCst) {
            return Err(CoreError("DS unreachable".into()));
        }
        if self.fail_post_text.lock().unwrap().as_deref() == Some(text) {
            *self.fail_post_text.lock().unwrap() = None;
            self.unsent.lock().unwrap().push((message_id.into(), channel_id.into(), text.into()));
            return Err(CoreError("DS unreachable".into()));
        }
        let mut posts = self.ds.posts.lock().unwrap();
        if !posts.iter().any(|(id, _, _)| id == message_id) {
            posts.push((message_id.into(), channel_id.into(), text.into()));
        }
        Ok(())
    }

    async fn schedule_cursor(&self, name: &str) -> Result<Option<u64>, CoreError> {
        self.assert_open();
        Ok(self.schedule_cursors.lock().unwrap().get(name).copied())
    }

    async fn mark_schedule(&self, name: &str, slot: u64) -> Result<(), CoreError> {
        self.assert_open();
        self.schedule_cursors.lock().unwrap().insert(name.to_string(), slot);
        Ok(())
    }

    async fn members(&self) -> Result<Vec<Member>, CoreError> {
        self.assert_open();
        Ok(self.ds.members.lock().unwrap().clone())
    }

    async fn state_read(&self, key: &str) -> Result<(StateValue, u64), CoreError> {
        self.assert_open();
        let state = self.ds.state.lock().unwrap();
        let usage = state
            .iter()
            .map(|(k, (_, v))| (k.len() + v.len()) as u64)
            .sum();
        let value = match state.get(key) {
            Some((version, v)) => StateValue {
                version: *version,
                value: Some(v.clone()),
            },
            None => StateValue {
                version: 0,
                value: None,
            },
        };
        Ok((value, usage))
    }

    async fn state_commit(
        &self,
        key: &TriggerKey,
        writes: &[StateWrite],
    ) -> Result<StateCommit, CoreError> {
        self.assert_open();
        let claims = self.ds.claims.lock().unwrap();
        let winner = claims.get(&(BOT.to_string(), key.as_str().to_string()));
        assert_eq!(
            winner,
            Some(&self.device),
            "state committed without this host winning the claim"
        );
        let mut committed = self.ds.state_committed.lock().unwrap();
        if committed.contains(&key.as_str().to_string()) {
            return Ok(StateCommit::AlreadyCommitted);
        }
        let mut state = self.ds.state.lock().unwrap();
        for w in writes {
            let current = state.get(&w.key).map_or(0, |(v, _)| *v);
            if current != w.expected_version {
                return Ok(StateCommit::Conflict);
            }
        }
        for w in writes {
            match &w.value {
                Some(v) => {
                    let next = state.get(&w.key).map_or(1, |(ver, _)| ver + 1);
                    state.insert(w.key.clone(), (next, v.clone()));
                }
                None => {
                    state.remove(&w.key);
                }
            }
        }
        committed.push(key.as_str().to_string());
        Ok(StateCommit::Committed)
    }

    async fn act(
        &self,
        action: &pollis_bot::action::CheckedAction,
        message_id: &str,
    ) -> Result<Result<(), ServerRefusal>, CoreError> {
        use pollis_bot::action::CheckedAction as C;
        let (_, channel) = action.describe();
        if self.ds.refused_channels.lock().unwrap().iter().any(|c| c == channel) {
            return Ok(Err(ServerRefusal("outside the bot's approved App grant: the channel is not granted".into())));
        }
        match action {
            C::Post { channel_id, text } => self.post(channel_id, text, message_id).await.map(Ok),
            C::Reply {
                channel_id,
                message_id: target,
                text,
            } => {
                self.post(
                    channel_id,
                    &format!("reply to {target}: {text}"),
                    message_id,
                )
                .await
                .map(Ok)
            }
            C::Forward { channel_id, text, origin, files } => {
                let forward = UnsentForward {
                    message_id: message_id.into(),
                    channel_id: channel_id.clone(),
                    text: text.clone(),
                    origin: origin.clone(),
                    files: files.iter().map(|f| f.name.clone()).collect(),
                };
                if !files.is_empty() && self.fail_upload_once.swap(false, Ordering::SeqCst) {
                    // Stored, not sent: a second store of the same id is the same row.
                    let mut unsent = self.unsent_forwards.lock().unwrap();
                    if !unsent.iter().any(|u| u.message_id == message_id) {
                        unsent.push(forward);
                    }
                    return Err(CoreError("uploading an attachment: the R2 PUT failed".into()));
                }
                self.ds.record_forward(forward);
                Ok(Ok(()))
            }
            C::EditOwn { message_id: target, text, .. } => {
                self.ds.edits.lock().unwrap().push((target.clone(), text.clone()));
                Ok(Ok(()))
            }
            C::EditOwnForward { message_id: target, text, keep_files, .. } => {
                self.ds.edits.lock().unwrap().push((target.clone(), text.clone()));
                self.ds.edit_keeps.lock().unwrap().push((
                    target.clone(),
                    keep_files.as_ref().map(|k| k.iter().map(|f| f.name.clone()).collect()),
                ));
                Ok(Ok(()))
            }
            C::DeleteOwn { message_id: target, .. } => {
                self.ds.deletes.lock().unwrap().push(target.clone());
                Ok(Ok(()))
            }
            other => Err(CoreError(format!("fake cannot apply {other:?}"))),
        }
    }

    async fn find_forwarded(&self, channel_id: &str, source_message_id: &str) -> Result<Option<String>, CoreError> {
        self.assert_open();
        let deleted = self.ds.deletes.lock().unwrap().clone();
        Ok(self
            .ds
            .forwards
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(id, channel, _, origin)| {
                channel == channel_id && origin.message_id == source_message_id && !deleted.contains(id)
            })
            .map(|(id, ..)| id.clone()))
    }
}

/// Replies to every message in its channel: a handler whose actions come from
/// message triggers, which every host sees.
pub struct EchoHandler;

/// A webhook call as a test sender makes it: `{"channel", "text"}`.
pub fn hook_call(delivery: &str, channel: &str, text: &str) -> WebhookCall {
    WebhookCall {
        delivery_id: delivery.into(),
        content_type: Some("application/json".into()),
        headers: Vec::new(),
        body: serde_json::to_vec(&serde_json::json!({ "channel": channel, "text": text })).unwrap(),
    }
}

/// #2442: an App that keeps a cursor in its state. Its first run posts five messages and
/// advances the cursor; once the cursor has moved, it asks for nothing.
pub struct CursorHandler;

#[async_trait]
impl Handler for CursorHandler {
    fn kind(&self) -> &'static str {
        "cursor"
    }

    async fn handle(&self, _trigger: &Trigger) -> Result<Vec<Action>, HandlerError> {
        Ok(Vec::new())
    }

    async fn handle_job(&self, trigger: &Trigger, ctx: &HandlerContext) -> Result<HandlerOutput, HandlerError> {
        let Trigger::Message(m) = trigger else {
            return Ok(HandlerOutput::default());
        };
        if ctx.core.state_read("cursor").await.map_err(|e| HandlerError(e.0))?.0.version > 0 {
            return Ok(HandlerOutput::default());
        }
        Ok(HandlerOutput {
            actions: (1..=5)
                .map(|n| Action::Post { channel: m.channel_id.clone(), text: format!("post {n}") })
                .collect(),
            state: vec![StateWrite { key: "cursor".into(), expected_version: 0, value: Some(b"5".to_vec()) }],
        })
    }
}

/// A plain handler for tests of the loop itself: a webhook call's
/// `{"channel", "text"}` becomes one post; anything else does nothing.
pub struct PostHandler;

#[async_trait]
impl Handler for PostHandler {
    fn kind(&self) -> &'static str {
        "post"
    }

    async fn handle(&self, trigger: &Trigger) -> Result<Vec<Action>, HandlerError> {
        let Trigger::Webhook(call) = trigger else {
            return Ok(Vec::new());
        };
        let body: serde_json::Value = serde_json::from_slice(&call.body).map_err(|e| HandlerError(e.to_string()))?;
        Ok(vec![Action::Post {
            channel: body["channel"].as_str().unwrap_or_default().into(),
            text: body["text"].as_str().unwrap_or_default().into(),
        }])
    }
}

#[async_trait]
impl Handler for EchoHandler {
    fn kind(&self) -> &'static str {
        "echo"
    }

    async fn handle(&self, trigger: &Trigger) -> Result<Vec<Action>, HandlerError> {
        match trigger {
            Trigger::Message(m) => Ok(vec![Action::Post {
                channel: m.channel_id.clone(),
                text: format!("echo: {}", m.text.clone().unwrap_or_default()),
            }]),
            Trigger::Webhook(_) | Trigger::Schedule(_) => Ok(Vec::new()),
        }
    }
}

/// Returns actions AND fails, to prove a failure discards them.
pub struct FailingHandler;

#[async_trait]
impl Handler for FailingHandler {
    fn kind(&self) -> &'static str {
        "failing"
    }

    async fn handle(&self, _: &Trigger) -> Result<Vec<Action>, HandlerError> {
        Err(HandlerError("boom".into()))
    }
}

/// Two actions, one inside the grants and one outside.
pub struct MixedHandler;

#[async_trait]
impl Handler for MixedHandler {
    fn kind(&self) -> &'static str {
        "mixed"
    }

    async fn handle(&self, _: &Trigger) -> Result<Vec<Action>, HandlerError> {
        Ok(vec![
            Action::Post { channel: "01OTHERGROUPCHANNEL".into(), text: "leak".into() },
            Action::Post { channel: "alerts".into(), text: "ok".into() },
        ])
    }
}


/// A secret slot in memory, shared by every "process" of one test.
#[derive(Default)]
pub struct MemorySlot(pub Mutex<HashMap<String, Vec<u8>>>);

#[async_trait]
impl pollis_bot::secrets::SecretSlot for MemorySlot {
    async fn load(&self, id: &str) -> anyhow::Result<Option<zeroize::Zeroizing<Vec<u8>>>> {
        Ok(self.0.lock().unwrap().get(id).cloned().map(zeroize::Zeroizing::new))
    }
    async fn store(&self, id: &str, secret: &[u8]) -> anyhow::Result<()> {
        self.0.lock().unwrap().insert(id.into(), secret.to_vec());
        Ok(())
    }
}
