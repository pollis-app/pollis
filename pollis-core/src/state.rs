use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};

#[cfg(feature = "media")]
use crate::commands::camera::CameraState;
use crate::commands::pin::UnlockState;
#[cfg(feature = "media")]
use crate::commands::screenshare::ScreenShareState;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::commands::terminal::PtySession;
#[cfg(feature = "media")]
use crate::commands::voice::VoiceState;
#[cfg(feature = "media")]
use crate::commands::voice_test::VoiceTestState;
use crate::config::Config;
use crate::db::local::LocalDb;
use crate::keystore::{self, Keystore};
use crate::realtime::LiveKitState;

#[derive(Clone)]
pub struct OtpEntry {
    pub hash: String,
    pub expires_at: u64,
}

/// When a conversation's pre-seal check last ran, and the membership version it saw (#1874).
pub type PreSealCheck = (std::time::Instant, Option<i64>);

pub struct AppState {
    pub config: Config,
    /// None until a user logs in. Opened per-user as pollis_{user_id}.db.
    ///
    /// The only database this process opens (#987); remote reads go through the DS.
    pub local_db: Arc<Mutex<Option<LocalDb>>>,
    /// A per-state data dir, set before sign-in: the harness's simulated devices (#1524) and a bot
    /// runtime's installations (#1182), so two states in one process never share a DB. Unset, the
    /// process-wide [`crate::db::local::dirs_path`].
    pub local_dir: std::sync::OnceLock<std::path::PathBuf>,
    /// Pluggable secret store; tests inject an [`InMemoryKeystore`] per simulated client.
    pub keystore: Arc<dyn Keystore>,
    pub otp_store: Arc<Mutex<HashMap<String, OtpEntry>>>,
    pub livekit: Arc<Mutex<LiveKitState>>,
    /// #836 identity translations, keyed `(logical_room, wire_identity)` and
    /// valued `(internal_identity, display_name)`.
    ///
    /// Memo of the DS's `/v1/livekit/identities` answers; pseudonyms only the DS can open.
    /// Its own lock so voice/realtime paths never nest two locks.
    /// Stores the internal identity because the LOCAL participant's entry is pinned at join, not derived.
    /// Never evicted: a pseudonym is deterministic. The name is renamed in place when its user
    /// changes their profile (#2084, `livekit_roster::rename_user`).
    /// Ungated: mobile's room presence resolves through it too (#2059).
    pub livekit_identities: Arc<Mutex<crate::commands::livekit_identity::IdentityCache>>,
    #[cfg(feature = "media")]
    pub voice: Arc<Mutex<VoiceState>>,
    #[cfg(feature = "media")]
    pub voice_test: Arc<Mutex<VoiceTestState>>,
    #[cfg(feature = "media")]
    pub screenshare: Arc<Mutex<ScreenShareState>>,
    #[cfg(feature = "media")]
    pub camera: Arc<Mutex<CameraState>>,
    pub update_required: Arc<AtomicBool>,
    /// The last conversation-list or message read could not reach the Delivery Service and was
    /// served from this device's store (#2469); see `commands::offline`.
    pub ds_unreachable: Arc<AtomicBool>,
    /// The minimum-version policy's last verdict for this build (#1611); a blocked one makes every
    /// DS request fail locally with [`crate::error::Error::UpgradeRequired`].
    pub client_policy: Arc<std::sync::Mutex<crate::client_policy::PolicyRuntime>>,
    /// The device the DS answered `device_revoked` for (#1338), bound to the signing `(user_id, device_id)` so a late response cannot act on another account.
    pub revoked_device: Arc<std::sync::Mutex<Option<RevokedDevice>>>,
    /// Per-device ULID, kept in the OS keystore so it survives local DB wipes.
    pub device_id: Arc<Mutex<Option<String>>>,
    /// Ephemeral X25519 private keys for pending enrollment requests, by request id.
    ///
    /// Memory only; the 10-minute request TTL bounds the exposure.
    pub enrollment_ephemeral_keys: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// QR device links this device created (#1207): link_id → link token. Memory only.
    pub device_link_tokens: Arc<Mutex<HashMap<String, zeroize::Zeroizing<Vec<u8>>>>>,
    /// The QR device link this (new) device claimed (#1207), read by
    /// `start_device_enrollment` to tag its request.
    pub device_link_pending: Arc<Mutex<Option<crate::commands::device_link::PendingDeviceLink>>>,
    /// The code this NEW device is showing (#1361): the poll secret and the
    /// ephemeral private key its QR does not carry. Memory only.
    pub device_offer: Arc<Mutex<Option<crate::commands::device_link::DeviceOfferInProgress>>>,
    /// Codes this device scanned and accepted (#1361): link_id → the QR's ephemeral public key.
    pub device_offer_accepts: Arc<Mutex<HashMap<String, [u8; 32]>>>,
    /// #1735: devices whose QR link this device approved with the PIN, and when;
    /// their history request within minutes may be approved with one tap. Cleared on lock.
    pub history_link_approvals: Arc<Mutex<HashMap<String, std::time::Instant>>>,
    /// #1735: the device that approved this one's enrollment, held from the
    /// approved poll until finalize writes it to the local DB.
    pub enrollment_approver: Arc<Mutex<Option<String>>>,
    /// PIN unlock state. `Some` once a valid PIN was entered or set; dropped by `lock`.
    pub unlock: Arc<Mutex<Option<UnlockState>>>,
    /// Held across the `unlock` write and the local DB open or close (#2225) by lock, unlock,
    /// `set_pin`, logout and the resume reopen, so the two always change together: never
    /// unlock state with the DB closed, or an open DB with no unlock state. Taken before
    /// `unlock` and `local_db`, never while holding either.
    pub unlock_session: Arc<Mutex<()>>,
    /// #1685: who last typed the right PIN to unlock or set it, and when. Spent by turning on
    /// biometric unlock without typing it again; a biometric unlock never sets it. Cleared on lock.
    pub pin_proof: Arc<Mutex<Option<(String, std::time::Instant)>>>,
    /// OTP-session bearer from first-device signup, held until the first cert publish spends it.
    pub bootstrap_session: Arc<Mutex<Option<String>>>,
    /// OTP-session bearer for a subsequent-device sign-in, for pre-credential writes. Separate from [`bootstrap_session`] (§5).
    pub enrollment_session: Arc<Mutex<Option<String>>>,
    /// Bound port of the loopback media server; `None` where it is not started.
    pub media_server_port: Arc<Mutex<Option<u16>>>,
    /// Per-session token for the media server; rotated on unlock, cleared on logout. Other local users must not read media.
    pub media_server_token: Arc<Mutex<Option<String>>>,
    /// Live in-app terminal sessions by id; dropping one kills its shell. Desktop only.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub terminals: Arc<Mutex<HashMap<String, PtySession>>>,
    /// Tells long-lived background tasks (the media server) to shut down; fired by `shutdown()`.
    ///
    /// Without it the accept loop pins the runtime and the process hangs on quit (#335).
    pub shutdown_signal: Arc<Notify>,
    /// Per-conversation locks serializing local MLS mutations, so two callers can't both external-join and fork the group. Cross-device races hit `UNIQUE(conversation_id, epoch)`.
    pub mls_group_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// Per-group single-flight for the ingesting catch-up (#1629), so overlapping triggers never fetch and open the same envelopes twice.
    pub catch_up_flights: crate::commands::messages::ingest_guard::CatchUpFlights,
    /// Which MLS group backs each conversation (#2141): a channel's group, a DM's own id. It
    /// never changes for a conversation; refreshed by every catch-up read, and dropped when
    /// one says this account is not a member (a `membership_changed` wake runs one).
    pub mls_group_memo: Arc<std::sync::Mutex<HashMap<String, String>>>,
    /// The local `(generation, epoch)` at which each group's published GroupInfo was last seen
    /// current (#2141), so the per-pass GroupInfo backstop reads the DS only after the group
    /// moved (or once per process).
    pub group_info_confirmed: Arc<std::sync::Mutex<HashMap<String, (i64, u64)>>>,
    /// The retention high-water the DS last took from each `(device_id, mls_group_id)`, and
    /// when (#2160), so an unmoved one is not posted again until a day later. Cleared with
    /// the user database (lock, logout, re-enrolment).
    #[allow(clippy::type_complexity)]
    pub retention_reported:
        Arc<std::sync::Mutex<HashMap<(String, String), ((i64, u64), std::time::Instant)>>>,
    /// Message ids the user discarded before their send had stored them (#2141): the
    /// delivery that follows removes the row instead of sending it.
    pub discarded_before_stored: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Inbound messages each catch-up pass newly stored, for realtime wakes to announce once (#1628).
    pub inbound_news: crate::commands::messages::news::SharedLedger,
    /// Per-message outbox locks (#1335): never post the same message twice at once.
    pub outbox_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// Sends still writing their outbox row, per conversation (#1636), so an earlier one is never overtaken.
    pub outbox_enqueuing: Arc<crate::commands::messages::Enqueuing>,
    /// Unsent messages whose last attempt stopped on the file key (#1636); later sends pass them.
    pub outbox_awaiting_key: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Unsent messages a send or Retry is retrying in place (#2055); the drain leaves them `pending`.
    pub outbox_retrying: Arc<crate::commands::messages::Retrying>,
    /// Follow-up work a command started and returned without waiting for: an approval's MLS add
    /// (#1960), the unlock's post-join self-update (#1959). [`AppState::settle_background`]
    /// waits for it.
    pub background_work: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// The unlock's device-cert heal when it runs in the background (#2185,
    /// `mls::cert_heal`): every step that can evict or graft a leaf waits for it, and so does
    /// [`AppState::settle_background`]. Its own slot, not [`spawn_background`](Self::spawn_background):
    /// those handles can be awaited only once and are taken by whoever settles first, while this
    /// one is a shared future that any number of MLS steps await, before or after it finished.
    pub unlock_heal: Arc<std::sync::Mutex<Option<crate::commands::mls::HealHandle>>>,
    /// Accounts whose local DB opened with no MLS state in this process (#2185): their
    /// KeyPackage rotation stays on the login path, since the pool's private keys may be gone.
    pub fresh_local_dbs: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Moves every time the local DB is opened or closed, always under the `local_db` lock
    /// (#2185). Work started for one open (the unlock's cert heal, the login's deferred
    /// KeyPackage rotation) is scoped to its value, so it never acts on a later open's DB or
    /// account.
    pub local_db_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Whether this app's debounced read-cursor push is queued (#1628). Per state, not per
    /// process, so one device's queued push can never swallow another's.
    pub read_cursor_push_queued: Arc<std::sync::atomic::AtomicBool>,
    /// Held during a KeyPackage top-up (#1412); `try_lock` so a drain never publishes a second batch.
    pub key_package_refill: Arc<Mutex<()>>,
    /// Last pre-seal missing-device check per conversation (#1571), so a burst of sends checks once,
    /// with the membership version it saw (#1874): a different version re-checks at once.
    pub pre_seal_checked: Arc<Mutex<HashMap<String, PreSealCheck>>>,
    /// Single-flight outbox drain (#1335); a waiting caller answers with the last report.
    pub outbox_drain: Arc<Mutex<Option<crate::commands::messages::OutboxReport>>>,
    /// A `flush_outbox` that found a drain running asks it to go round again (#1335).
    pub outbox_rerun: Arc<AtomicBool>,
    /// The receipt drains running per conversation (`messages::receipts::drain_owed`).
    pub receipt_drains: Arc<crate::commands::messages::ReceiptDrains>,
    /// A Welcome poll is owed: asked for where a drain may not run (inside a catch-up pass, or
    /// a drain already running), so the outermost catch-up runs it once it holds nothing
    /// (`mls::welcomes::drain_owed_welcomes`).
    pub welcome_poll_owed: Arc<AtomicBool>,
    /// One owed Welcome poll at a time (`mls::welcomes::drain_owed_welcomes`): catch-ups that end
    /// together (the launch sweep's, #2161) would otherwise each fetch and apply the same Welcome.
    pub owed_welcome_drain: Arc<Mutex<()>>,
    /// Decoded video frames to the media server's WebSocket route: one latest-frame slot per
    /// track per socket (`media_server::FrameFanout`).
    pub screenshare_frame_tx: Arc<crate::media_server::FrameFanout>,
    /// The running overlay shim, or `None` when off; control-plane HTTP reads it via [`overlay_handle`](AppState::overlay_handle).
    ///
    /// Swapped live by `set_overlay_mode`; a `std::sync::Mutex` so the hot read holds no `.await`.
    pub overlay: std::sync::Mutex<Option<Arc<pollis_relay::OverlayHandle>>>,
    /// The cross-process state lock (#1599), taken by every MLS section alongside its in-process
    /// mutex. A headless fetch's state is built with [`LockPolicy::HeldByCaller`](crate::notify::lock::LockPolicy).
    pub state_lock: Arc<crate::notify::lock::SharedStateLock>,
}

impl AppState {
    /// `async` for its callers; the shell applies the overlay afterwards, via the same path as a settings toggle.
    pub async fn new(config: Config) -> crate::error::Result<Self> {
        Ok(Self::new_with_parts(
            config,
            keystore::default_os_keystore(),
        ))
    }

    /// Build AppState from parts; tests inject an [`InMemoryKeystore`].
    pub fn new_with_parts(config: Config, keystore: Arc<dyn Keystore>) -> Self {
        // Before any client exists: reqwest and LiveKit's websocket build their rustls
        // config from the process-default provider, which must carry the hybrid group (#2310).
        pollis_relay::tls::ensure_crypto_provider();
        Self {
            config,
            local_db: Arc::new(Mutex::new(None)),
            local_dir: std::sync::OnceLock::new(),
            keystore,
            otp_store: Arc::new(Mutex::new(HashMap::new())),
            livekit: Arc::new(Mutex::new(LiveKitState::new())),
            livekit_identities: Arc::new(Mutex::new(Default::default())),
            #[cfg(feature = "media")]
            voice: Arc::new(Mutex::new(VoiceState::new())),
            #[cfg(feature = "media")]
            voice_test: Arc::new(Mutex::new(VoiceTestState::new())),
            #[cfg(feature = "media")]
            screenshare: Arc::new(Mutex::new(ScreenShareState::new())),
            #[cfg(feature = "media")]
            camera: Arc::new(Mutex::new(CameraState::new())),
            update_required: Arc::new(AtomicBool::new(false)),
            ds_unreachable: Arc::new(AtomicBool::new(false)),
            client_policy: Arc::default(),
            revoked_device: Arc::new(std::sync::Mutex::new(None)),
            device_id: Arc::new(Mutex::new(None)),
            enrollment_ephemeral_keys: Arc::new(Mutex::new(HashMap::new())),
            device_link_tokens: Arc::new(Mutex::new(HashMap::new())),
            device_link_pending: Arc::new(Mutex::new(None)),
            device_offer: Arc::new(Mutex::new(None)),
            device_offer_accepts: Arc::new(Mutex::new(HashMap::new())),
            history_link_approvals: Arc::new(Mutex::new(HashMap::new())),
            enrollment_approver: Arc::new(Mutex::new(None)),
            unlock: Arc::new(Mutex::new(None)),
            pin_proof: Arc::new(Mutex::new(None)),
            bootstrap_session: Arc::new(Mutex::new(None)),
            enrollment_session: Arc::new(Mutex::new(None)),
            media_server_port: Arc::new(Mutex::new(None)),
            media_server_token: Arc::new(Mutex::new(None)),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            terminals: Arc::new(Mutex::new(HashMap::new())),
            shutdown_signal: Arc::new(Notify::new()),
            mls_group_locks: Arc::new(Mutex::new(HashMap::new())),
            catch_up_flights: Arc::default(),
            mls_group_memo: Arc::default(),
            group_info_confirmed: Arc::default(),
            retention_reported: Arc::default(),
            discarded_before_stored: Arc::default(),
            inbound_news: Arc::default(),
            outbox_locks: Arc::new(Mutex::new(HashMap::new())),
            outbox_enqueuing: Arc::default(),
            outbox_awaiting_key: Arc::default(),
            outbox_retrying: Arc::default(),
            background_work: Arc::default(),
            unlock_heal: Arc::default(),
            fresh_local_dbs: Arc::default(),
            local_db_epoch: Arc::default(),
            unlock_session: Arc::default(),
            read_cursor_push_queued: Arc::default(),
            key_package_refill: Arc::new(Mutex::new(())),
            pre_seal_checked: Arc::new(Mutex::new(HashMap::new())),
            outbox_drain: Arc::new(Mutex::new(None)),
            outbox_rerun: Arc::new(AtomicBool::new(false)),
            receipt_drains: Arc::default(),
            welcome_poll_owed: Arc::new(AtomicBool::new(false)),
            owed_welcome_drain: Arc::new(Mutex::new(())),
            screenshare_frame_tx: Arc::new(crate::media_server::FrameFanout::new()),
            overlay: std::sync::Mutex::new(None),
            state_lock: crate::notify::lock::SharedStateLock::new(
                crate::notify::lock::LockPolicy::PerSection,
            ),
        }
    }

    /// The overlay shim in force, or `None`. Cheap: no `.await` held.
    pub fn overlay_handle(&self) -> Option<Arc<pollis_relay::OverlayHandle>> {
        self.overlay.lock().unwrap().clone()
    }

    /// Hold for the whole read-modify-write of local MLS state plus its `mls_commit_log` INSERT. Non-reentrant: use the `*_locked` variants.
    ///
    /// Also takes the cross-process [`state lock`](crate::notify::lock) (#1599), after the
    /// in-process mutex; fails only if another process held it past
    /// [`APP_WAIT`](crate::notify::lock::APP_WAIT), so the step is retried later instead of racing it.
    pub async fn mls_group_lock(
        &self,
        conversation_id: &str,
    ) -> crate::error::Result<MlsGroupGuard> {
        let entry = {
            let mut map = self.mls_group_locks.lock().await;
            map.entry(conversation_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let asked = std::time::Instant::now();
        // Test-harness only: a caller about to wait behind another holder parks first, so a
        // test can tell "waiting for the lock" from "never asked for it".
        #[cfg(feature = "test-harness")]
        let mutex = match Arc::clone(&entry).try_lock_owned() {
            Ok(mutex) => mutex,
            Err(_) => {
                crate::commands::mls::rendezvous::park(
                    crate::commands::mls::rendezvous::Point::MlsLockContended,
                )
                .await;
                entry.lock_owned().await
            }
        };
        #[cfg(not(feature = "test-harness"))]
        let mutex = entry.lock_owned().await;
        let cross_process = self.cross_process_lock().await?;
        // A long wait here is a user's action queued behind another MLS step (#1937).
        let waited = asked.elapsed();
        if waited >= MLS_LOCK_SLOW_WAIT {
            crate::diag!(
                "[mls] waited {}ms for the MLS lock on {conversation_id}",
                waited.as_millis()
            );
        }
        Ok(MlsGroupGuard {
            _mutex: mutex,
            _cross_process: cross_process,
            group: conversation_id.to_string(),
        })
    }

    /// A share of the cross-process state lock (#1599) for an MLS-mutating step that has no
    /// per-conversation lock (welcome processing, KeyPackage generation).
    /// Run `work` in the background, kept for [`settle_background`](Self::settle_background).
    pub fn spawn_background<F>(&self, work: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let handle = tokio::spawn(work);
        let mut tasks = self.background_work.lock().unwrap_or_else(|e| e.into_inner());
        tasks.retain(|h| !h.is_finished());
        tasks.push(handle);
    }

    /// Wait for every [`spawn_background`](Self::spawn_background) task, including any they
    /// start. For tests and shutdown; the UI never waits on it.
    pub async fn settle_background(&self) {
        crate::commands::mls::cert_heal::settled(self).await;
        loop {
            let pending: Vec<_> = {
                let mut tasks = self.background_work.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::take(&mut *tasks)
            };
            if pending.is_empty() {
                return;
            }
            for handle in pending {
                let _ = handle.await;
            }
        }
    }

    pub async fn cross_process_lock(
        &self,
    ) -> crate::error::Result<crate::notify::lock::SharedStateGuard> {
        Ok(self
            .state_lock
            .acquire(&self.local_data_dir(), crate::notify::lock::APP_WAIT)
            .await?)
    }

    /// Tear down long-lived tasks so the host process can exit. Idempotent.
    pub async fn shutdown(&self) {
        self.shutdown_signal.notify_waiters();

        #[cfg(feature = "realtime")]
        {
            let mut guard = self.livekit.lock().await;
            let rooms = std::mem::take(&mut guard.rooms);
            drop(guard);
            for (room_id, (room, handle)) in rooms {
                if let Err(e) = room.close().await {
                    crate::diag!("[shutdown] livekit room {room_id} close failed: {e}");
                }
                handle.abort();
            }

            // The voice room lives in `self.voice.room`; close it too or we linger as a "ghost card" until LiveKit times out.
            #[cfg(feature = "media")]
            {
            let room = {
                let mut voice = self.voice.lock().await;
                if let Some(t) = voice.frame_task.take() {
                    t.abort();
                }
                if let Some(t) = voice.room_task.take() {
                    t.abort();
                }
                voice.room.take()
            };
            if let Some(room) = room {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(3), room.close()).await;
            }
            }
        }
    }

    /// This state's per-user DB directory: [`AppState::local_dir`] when set.
    pub fn local_data_dir(&self) -> std::path::PathBuf {
        if let Some(dir) = self.local_dir.get() {
            return dir.clone();
        }
        crate::db::local::dirs_path()
    }

    /// Open the per-user database under a caller-supplied DB key.
    ///
    /// Used by `set_pin` and `unlock`; does not touch the keystore.
    ///
    /// Returns whether `mls_kv` was empty; the caller then runs `reset_welcome_delivery` AFTER `ensure_device_cert`.
    pub async fn load_user_db_with_key(
        &self,
        user_id: &str,
        db_key: &[u8],
    ) -> crate::error::Result<bool> {
        let db = LocalDb::open_for_user_with_lock(
            &self.local_data_dir(),
            user_id,
            db_key,
            &self.state_lock,
        )?;

        let mls_empty: bool = db
            .conn()
            .query_row("SELECT COUNT(*) FROM mls_kv", [], |r| r.get::<_, i64>(0))
            .map(|c| c == 0)
            .unwrap_or(true);
        if mls_empty {
            self.fresh_local_dbs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(user_id.to_string());
        }

        // Best-effort: a failed sweep must never block login.
        if let Err(e) = crate::db::local::evict_old_messages(db.conn()) {
            crate::diag!("[state] startup message eviction failed (non-fatal): {e}");
        }
        crate::commands::messages::loss::prune_known_envelopes(db.conn());
        crate::commands::messages::pending_change::prune(db.conn());
        // #2084: names read in an earlier session are re-checked on first use.
        crate::commands::user_cache::mark_all_stale(db.conn());

        if mls_empty {
            // #2185: the published KeyPackage pool may point at private keys this DB lacks; the
            // next login rotates it inline, whatever process it runs in, until one succeeds.
            crate::commands::mls::mark_key_package_rotation_owed(db.conn());
        }
        {
            let mut slot = self.local_db.lock().await;
            *slot = Some(db);
            self.local_db_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        // Spawned (#850): indexing scales with the corpus and must not delay sign-in.
        spawn_search_index_maintenance(self.local_db.clone());
        // Spawned (#2176): the pages retention freed go back to the disk off the unlock path.
        spawn_free_page_reclaim(self.local_db.clone());
        // Per-user media cache: each client's db_key only decrypts its own entries.
        crate::commands::r2::set_cache_user(Some(user_id));
        Ok(mls_empty)
    }

    /// Close the current user's database (called on logout).
    pub async fn unload_user_db(&self) {
        {
            let mut slot = self.local_db.lock().await;
            *slot = None;
            self.local_db_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        // Reported again after the next unlock or sign-in (#2160).
        self.retention_reported.lock().unwrap_or_else(|e| e.into_inner()).clear();
        crate::commands::r2::set_cache_user(None);
    }

    /// Whether `(user_id, device_id)` is the device the DS called revoked.
    pub fn is_revoked_device(&self, user_id: &str, device_id: &str) -> bool {
        self.revoked_device
            .lock()
            .map(|g| {
                g.as_ref()
                    .is_some_and(|r| r.user_id == user_id && r.device_id == device_id)
            })
            .unwrap_or(false)
    }

    /// Record that the DS refused the device that SIGNED the request, while it is still ours.
    pub fn mark_revoked_device(&self, user_id: &str, device_id: &str) {
        if let Ok(mut g) = self.revoked_device.lock() {
            *g = Some(RevokedDevice {
                user_id: user_id.to_string(),
                device_id: device_id.to_string(),
            });
        }
    }

    /// The account whose device was revoked, if any.
    pub fn revoked_user(&self) -> Option<String> {
        self.revoked_device
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|r| r.user_id.clone()))
    }

    pub fn clear_revoked_device(&self) {
        if let Ok(mut g) = self.revoked_device.lock() {
            *g = None;
        }
    }

    pub fn check_not_outdated(&self) -> crate::error::Result<()> {
        if self
            .update_required
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err(crate::error::Error::ClientOutdated);
        }
        Ok(())
    }
}

/// Proof, at the type level, that its holder has the per-conversation MLS lock.
///
/// #1079: a sealing post must serialize behind any committer on this device, or it picks an undecided epoch.
///
/// Only [`MlsLockHeld::from_guard`] makes one, so a post site that forgets the lock does not compile.
///
/// Borrows the guard so it can't outlive the lock.
pub struct MlsLockHeld<'a> {
    guard: &'a MlsGroupGuard,
}

impl<'a> MlsLockHeld<'a> {
    pub fn from_guard(guard: &'a MlsGroupGuard) -> Self {
        Self { guard }
    }

    /// The group whose lock is held.
    pub fn group(&self) -> &str {
        &self.guard.group
    }
}

/// A wait for [`AppState::mls_group_lock`] at least this long is written to the diagnostics log.
const MLS_LOCK_SLOW_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// The per-conversation MLS mutex together with this process's share of the cross-process
/// state lock (#1599). Both release on drop.
pub struct MlsGroupGuard {
    _mutex: tokio::sync::OwnedMutexGuard<()>,
    _cross_process: crate::notify::lock::SharedStateGuard,
    /// The group (the conversation id `mls_group_lock` was asked for) this guard locks.
    group: String,
}

/// Bring the local full-text search index up to date, off the sign-in path (#850).
///
/// 1. **Upkeep** ([`crate::db::local::search_index_upkeep`], #2175): a changed transform version
///    resets the index; otherwise FTS `integrity-check` runs once per build and a failure rebuilds.
/// 2. **Backfill** in chunks, yielding so the local-DB mutex never blocks a send.
fn spawn_search_index_maintenance(local_db: Arc<Mutex<Option<LocalDb>>>) {
    tokio::spawn(async move {
        let build = crate::db::local::search_build_id();
        let reset = {
            let guard = local_db.lock().await;
            let Some(db) = guard.as_ref() else {
                return;
            };
            let started = std::time::Instant::now();
            let upkeep = crate::db::local::search_index_upkeep(db.conn(), &build);
            if let Ok(done) = &upkeep {
                crate::diag!("[search] index upkeep: {done:?} in {}us", started.elapsed().as_micros());
            }
            match upkeep {
                Ok(crate::db::local::SearchUpkeep::Skipped)
                | Ok(crate::db::local::SearchUpkeep::Checked) => false,
                Ok(crate::db::local::SearchUpkeep::Repaired) => {
                    crate::diag!("[search] FTS index failed integrity-check; rebuilt");
                    return;
                }
                Ok(crate::db::local::SearchUpkeep::Reset) => {
                    crate::diag!("[search] search text version changed; reindexing");
                    true
                }
                Err(e) => {
                    crate::diag!("[search] index upkeep failed (non-fatal): {e}");
                    return;
                }
            }
        };

        loop {
            let indexed = {
                let guard = local_db.lock().await;
                let Some(db) = guard.as_ref() else {
                    return;
                };
                match crate::db::local::search_backfill_pending(db.conn()) {
                    Ok(false) => return,
                    Ok(true) => {}
                    Err(e) => {
                        crate::diag!("[search] backfill state unreadable (non-fatal): {e}");
                        return;
                    }
                }
                match crate::db::local::backfill_search_index_chunk(db.conn()) {
                    Ok(0) => {
                        if let Err(e) = crate::db::local::finish_search_backfill(db.conn()) {
                            crate::diag!("[search] backfill finalisation failed (non-fatal): {e}");
                        } else if reset {
                            if let Err(e) = crate::db::local::record_search_checked(db.conn(), &build) {
                                crate::diag!("[search] recording the reindex failed (non-fatal): {e}");
                            }
                        }
                        return;
                    }
                    Ok(n) => n,
                    Err(e) => {
                        crate::diag!("[search] backfill chunk failed (non-fatal): {e}");
                        return;
                    }
                }
            };
            debug_assert!(indexed > 0);
            tokio::task::yield_now().await;
        }
    });
}

/// Give the local DB's free pages back to the file system in short steps, so the file shrinks
/// after retention deletes messages without delaying unlock or blocking a send (#2176).
///
/// Each step holds the local-DB mutex for one [`crate::db::local::RECLAIM_CHUNK`]; the WAL is
/// truncated once at the end, which is when the file on disk actually gets smaller.
pub(crate) fn spawn_free_page_reclaim(local_db: Arc<Mutex<Option<LocalDb>>>) {
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut freed = 0u64;
        loop {
            let guard = local_db.lock().await;
            let Some(db) = guard.as_ref() else {
                return;
            };
            let pending = match crate::db::local::free_page_count(db.conn()) {
                Ok(n) => n,
                Err(e) => {
                    crate::diag!("[db] free-page count unreadable (non-fatal): {e}");
                    return;
                }
            };
            if pending == 0 {
                if freed > 0 {
                    if let Err(e) = crate::db::local::checkpoint_truncate(db.conn()) {
                        crate::diag!("[db] checkpoint after reclaim failed (non-fatal): {e}");
                    }
                    crate::diag!(
                        "[db] returned {freed} free page(s) to the disk in {}ms",
                        started.elapsed().as_millis()
                    );
                }
                return;
            }
            match crate::db::local::reclaim_free_pages(db.conn(), Some(crate::db::local::RECLAIM_CHUNK)) {
                // Not INCREMENTAL (a conversion that failed): nothing to step.
                Ok(0) => return,
                Ok(n) => freed += n,
                Err(e) => {
                    crate::diag!("[db] free-page reclaim failed (non-fatal): {e}");
                    return;
                }
            }
            drop(guard);
            tokio::task::yield_now().await;
        }
    });
}

#[cfg(test)]
mod guard_lifetime_tests {
    use std::path::{Path, PathBuf};

    /// The edition-2021 temporary-lifetime footgun, made unrepresentable.
    ///
    /// In edition 2021 a temporary in an `if let`/`match`/`while let` scrutinee lives to the end of the statement, so
    ///
    /// ```ignore
    /// if let Some(id) = state.device_id.lock().await.clone() {
    ///     some_network_round_trip(id).await;   // <- lock STILL HELD
    /// }
    /// ```
    ///
    /// holds the mutex across the await (#875); with a signed `ds_post` that is a self-deadlock.
    ///
    /// Use a `let` statement, whose guard drops at the `;`.
    #[test]
    fn no_lock_guard_in_a_scrutinee_spans_an_await() {
        let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&src_root, &mut files);
        assert!(
            files.len() > 50,
            "walked only {} files under {} — the walk is broken, not clean",
            files.len(),
            src_root.display()
        );

        let mut offenders = Vec::new();
        for file in &files {
            let Ok(src) = std::fs::read_to_string(file) else {
                continue;
            };
            let lines: Vec<&str> = src.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                if t.starts_with("//") || !line.contains(".lock().await") {
                    continue;
                }
                if !is_scrutinee(t) {
                    continue;
                }
                if body_awaits(&lines, i) {
                    offenders.push(format!(
                        "{}:{}\n      {}",
                        file.strip_prefix(&src_root).unwrap_or(file).display(),
                        i + 1,
                        t
                    ));
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "a lock guard taken in a `if let`/`match`/`while let` scrutinee lives until the end \
             of the statement in edition 2021, so these hold it across an await. Bind it to a \
             `let` statement first:\n  {}",
            offenders.join("\n  ")
        );
    }

    /// Does this line open a scrutinee (or `let x = match …`) on the locking expression?
    fn is_scrutinee(trimmed: &str) -> bool {
        let rest = trimmed
            .strip_prefix('}')
            .map(str::trim_start)
            .unwrap_or(trimmed);
        let rest = match rest.find('=') {
            Some(eq) if rest.starts_with("let ") => rest[eq + 1..].trim_start(),
            _ => rest,
        };
        rest.starts_with("if let ") || rest.starts_with("match ") || rest.starts_with("while let ")
    }

    /// Whether the braced body from `start` contains an `.await`. Brace-counted.
    fn body_awaits(lines: &[&str], start: usize) -> bool {
        let mut depth: i32 = 0;
        let mut opened = false;
        for (n, line) in lines.iter().enumerate().skip(start).take(400) {
            for ch in line.chars() {
                match ch {
                    '{' => {
                        depth += 1;
                        opened = true;
                    }
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            if opened && n > start && line.contains(".await") {
                return true;
            }
            if opened && depth <= 0 {
                return false;
            }
        }
        false
    }

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
}

/// The device the DS answered `device_revoked` for (#1338).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokedDevice {
    pub user_id: String,
    pub device_id: String,
}

#[cfg(test)]
mod free_page_reclaim_tests {
    use super::*;

    /// #2176: the background drain hands every free page back, in chunks, and leaves the
    /// local-DB mutex free between them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_background_drain_empties_the_freelist() {
        let db = LocalDb::open_in_memory().expect("db");
        for i in 0..800 {
            db.conn()
                .execute(
                    "INSERT INTO message (id, conversation_id, sender_id, ciphertext, sent_at)
                     VALUES (?1, 'c', 's', zeroblob(3000), '2024-01-01T00:00:00Z')",
                    rusqlite::params![format!("m{i}")],
                )
                .expect("insert");
        }
        db.conn().execute("DELETE FROM message", []).expect("delete");
        let free = crate::db::local::free_page_count(db.conn()).expect("count");
        assert!(free > crate::db::local::RECLAIM_CHUNK as i64, "premise: more than one chunk ({free})");

        let local_db = Arc::new(Mutex::new(Some(db)));
        spawn_free_page_reclaim(local_db.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let left = {
                let guard = local_db.lock().await;
                crate::db::local::free_page_count(guard.as_ref().expect("db").conn()).expect("count")
            };
            if left == 0 {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "drain stalled with {left} free pages");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}
