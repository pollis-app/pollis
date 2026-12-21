//! Generic uniffi-exposed command dispatcher.
//!
//! Lets a non-Tauri host (currently `pollis-native` for mobile, future
//! CLI/TUI) drive the same command surface the desktop hits via Tauri's
//! `invoke()`. JS calls `init_pollis(config_json)` once at startup, then
//! `invoke("cmd_name", args_json)` for everything else — mirroring the
//! `@tauri-apps/api/core` `invoke()` shape so call-sites port 1:1.
//!
//! Lifecycle:
//!   - `init_pollis` constructs `AppState` once, parks it in a process-
//!     global `OnceCell`. Idempotent; subsequent calls are no-ops.
//!   - `invoke` looks up the state and dispatches on the command name,
//!     deserializing args / serializing return values as JSON. Unknown
//!     commands return a clear error string.
//!
//! Adding a command: add a `match` arm. Args are read off `args` via the
//! `arg!` / `arg_opt!` helpers; the body calls into `crate::commands::*`
//! the same way the Tauri shim does, and the return value goes through
//! `ok(...)` so it round-trips as a JSON string on the JS side.

use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tokio::sync::OnceCell;

use crate::config::Config;
use crate::state::AppState;

static APP_STATE: OnceCell<Arc<AppState>> = OnceCell::const_new();

/// A dedicated multi-threaded Tokio runtime whose worker threads carry a
/// large stack, used to run *all* bridge command work off the calling
/// thread.
///
/// Why this exists: uniffi-bindgen-react-native drives exported `async`
/// functions by polling their futures **directly on the JS/Hermes thread**
/// (see the `ffi_*_rust_future_poll` → JSI call path). That thread has a
/// small stack — roughly 1 MB on iOS, often less on Android — while some
/// synchronous work we call into needs far more. The original offender was
/// `libsql`, which parsed every SQL statement client-side through a
/// deeply-recursive lemon parser (`yyParser::yy_reduce`) and blew past the JS
/// thread's guard page, crashing the whole app with SIGBUS
/// (`KERN_PROTECTION_FAILURE` at the stack guard region) on the first query.
/// #987 removed `libsql` from the client, but the rule stands on its own:
/// SQLCipher's parser is the same shape on the local database, and MLS
/// operations are not modest either. Desktop never hits this because Tauri
/// already runs commands on a multi-threaded Tokio runtime with generous
/// worker stacks.
///
/// By spawning the real work onto these big-stack workers and only
/// `await`ing the join handle on the JS thread, the JS thread does nothing
/// stack-hungry and the parser gets the headroom it needs.
pub(crate) fn worker_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_stack_size(8 * 1024 * 1024)
            .thread_name("pollis-bridge")
            .enable_all()
            .build()
            .expect("failed to build pollis bridge worker runtime")
    })
}

/// Run a command future on the big-stack [`worker_runtime`] and await its
/// result from the (small-stack) calling thread. The closure builds the
/// future on the worker so nothing stack-hungry runs on the JS thread.
async fn run_on_worker<F, T>(fut: F) -> Result<T, BridgeError>
where
    F: std::future::Future<Output = Result<T, BridgeError>> + Send + 'static,
    T: Send + 'static,
{
    worker_runtime()
        .spawn(fut)
        .await
        .map_err(|e| BridgeError::Bridge(format!("bridge worker task failed: {e}")))?
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum BridgeError {
    #[error("{0}")]
    Bridge(String),
}

impl From<crate::error::Error> for BridgeError {
    fn from(e: crate::error::Error) -> Self {
        // `wire`, not `to_string`: a coded failure keeps its code for the app (#2340).
        BridgeError::Bridge(e.wire())
    }
}
impl From<serde_json::Error> for BridgeError {
    fn from(e: serde_json::Error) -> Self {
        BridgeError::Bridge(format!("json: {e}"))
    }
}
impl From<anyhow::Error> for BridgeError {
    fn from(e: anyhow::Error) -> Self {
        BridgeError::Bridge(e.to_string())
    }
}

/// The JSON the mobile host hands `init_pollis`.
///
/// `turso_url` / `turso_token` / `log_db_url` / `log_db_token` are gone (#987) —
/// the client holds no database credential, so the host has none to pass. Extra
/// keys are IGNORED rather than rejected (serde's default), so a mobile build
/// still sending the old `EXPO_PUBLIC_TURSO_*` values starts cleanly instead of
/// failing at init; they simply do nothing.
#[derive(serde::Deserialize)]
struct InitConfig {
    /// Absolute path of a writable directory the bridge can park per-app
    /// state in. Required on Android (we drop the CA bundle there and
    /// scope `POLLIS_DATA_DIR` to it); optional everywhere else, where
    /// the platform already gives the binary a sensible default via
    /// `db::dirs_path()`.
    #[serde(default)]
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    data_dir: Option<String>,
    #[serde(default)]
    r2_endpoint: String,
    #[serde(default)]
    r2_public_url: String,
    #[serde(default)]
    livekit_url: String,
    /// Optional Delivery Service base URL. Absent → direct Turso writes.
    #[serde(default)]
    pollis_delivery_url: Option<String>,
    /// The dev DS gate key (#1242, `Config::dev_access_key`). Dev builds only;
    /// sent only to a non-prod DS whatever is passed here.
    #[serde(default)]
    dev_access_key: Option<String>,
    /// This build's [`pollis_api::client_policy::ClientPlatform`] key (`ios`, `android-play`,
    /// `android-sideload`), from the binary's install channel (#1611). Absent on builds before it.
    #[serde(default)]
    client_platform: Option<String>,
    /// The store build's native version (`nativeApplicationVersion`), never the OTA bundle's.
    #[serde(default)]
    client_version: Option<String>,
    /// `[perf]` lines for the chat commands (#2141); only a build made to measure sets it.
    #[serde(default)]
    perf_marks: bool,
}

/// Initialize the process-global `AppState`. Safe to call multiple times —
/// only the first call does any work. `config_json` is a JSON object whose
/// fields mirror [`Config`]. `r2_endpoint` and `r2_public_url` are required —
/// they are the only origins a presigned media URL may point at, so a build
/// without them is refused here rather than failing every attachment later.
/// The rest default; `pollis_delivery_url` is the one that matters: since #987
/// it is the only backend there is.
#[uniffi::export(async_runtime = "tokio")]
pub async fn init_pollis(config_json: String) -> Result<(), BridgeError> {
    run_on_worker(init_pollis_inner(config_json)).await
}

async fn init_pollis_inner(config_json: String) -> Result<(), BridgeError> {
    APP_STATE
        .get_or_try_init(|| async {
            let parsed: InitConfig = serde_json::from_str(&config_json)?;
            if parsed.perf_marks {
                crate::perf::enable();
            }
            #[cfg(target_os = "android")]
            android_bootstrap(parsed.data_dir.as_deref())?;
            #[cfg(target_os = "ios")]
            ios_bootstrap()?;
            let mut config = Config {
                r2_endpoint: parsed.r2_endpoint.clone(),
                r2_public_url: parsed.r2_public_url.clone(),
                livekit_url: parsed.livekit_url,
                pollis_delivery_url: parsed.pollis_delivery_url.filter(|s| !s.is_empty()),
                // Overlay is desktop-first; mobile opt-in waits for the relay pool.
                overlay_mode: pollis_relay::OverlayMode::Off,
                overlay_relay_url: None,
                overlay_relay_cert: None,
                overlay_directory_url: None,
                overlay_directory_key: None,
                dev_access_key: parsed.dev_access_key.filter(|s| !s.trim().is_empty()),
                client: crate::client_policy::ClientIdentity::from_parts(
                    parsed.client_platform.as_deref(),
                    parsed.client_version.as_deref(),
                ),
                client_policy_url: None,
            };
            // #2399: before any data path is read. Pollis cloud changes nothing.
            let server = crate::server::activate(&mut config);
            // A failure leaves logging on stderr only (#1305).
            let log_dir = crate::diag::log_dir(&crate::db::local::dirs_path());
            if let Err(e) = crate::diag::init(&log_dir) {
                crate::diag!("[diag] could not open the diagnostics log: {e}");
            }
            // The encrypted media cache (#2166), as desktop keeps it: per user, sealed under the
            // PIN-sealed DB key, inside the data dir (excluded from backup on iOS).
            crate::commands::r2::set_media_cache_dir(crate::db::local::dirs_path().join("media-cache"));
            // #2233: a build whose sqlite3 is not SQLCipher would keep an unencrypted database.
            crate::db::local::require_sqlcipher()?;
            // Without both R2 origins every attachment is unavailable; refuse by name. Pollis cloud
            // only: a self-hosted server names its own storage, or none (#2399).
            let r2_problem = match server {
                crate::server::ActiveServer::Cloud => {
                    crate::commands::r2::r2_config_problem(&parsed.r2_endpoint, &parsed.r2_public_url)
                }
                crate::server::ActiveServer::SelfHosted { .. } => None,
            };
            if let Some(problem) = r2_problem {
                crate::diag!("[init] {problem}");
                return Err(BridgeError::Bridge(problem));
            }
            // What a notification extension needs to reach the DS (#1599).
            crate::notify::host::save_config(&crate::db::local::dirs_path(), &config);
            let state = AppState::new(config).await?;
            // #2399: keep a self-hosted server's deployment document current for next start.
            tokio::spawn(crate::server::refresh_deployment_cache());
            Ok::<Arc<AppState>, BridgeError>(Arc::new(state))
        })
        .await?;
    Ok(())
}

#[cfg(target_os = "android")]
fn android_bootstrap(data_dir: Option<&str>) -> Result<(), BridgeError> {
    let dir = data_dir.ok_or_else(|| {
        BridgeError::Bridge(
            "init_pollis on Android needs `data_dir` set to a writable sandbox \
             path (Expo's FileSystem.documentDirectory)"
                .into(),
        )
    })?;
    let path = std::path::PathBuf::from(dir);
    crate::android_tls::install(&path).map_err(|e| {
        BridgeError::Bridge(format!("android_tls install at {}: {e}", path.display()))
    })?;
    // SAFETY: see `android_tls::set_env`.
    unsafe {
        std::env::set_var("POLLIS_DATA_DIR", &path);
    }
    Ok(())
}

/// Create the data directory and exclude it from backup before anything writes
/// there. Failing hard beats starting on a directory iCloud would copy.
#[cfg(target_os = "ios")]
fn ios_bootstrap() -> Result<(), BridgeError> {
    let dir = crate::db::local::dirs_path();
    // #1599: with an App Group override, the first launch moves the old directory into it.
    let prepared = if crate::db::local::data_dir_override().as_deref() == Some(dir.as_path()) {
        crate::ios_storage::migrate_into_override(&dir)
    } else {
        crate::ios_storage::prepare(&dir)
    };
    prepared.map_err(|e| BridgeError::Bridge(format!("ios data dir at {}: {e}", dir.display())))
}

/// The user whose database [`quiesce_for_suspend`] closed, to reopen on resume. Its mutex also
/// serializes suspend against the reopen.
static PARKED_DB: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Close the app's database within `budget`, never blocking past it: the connection is taken
/// only when no command is using it (a `try_lock` loop, not an `.await`). Marks the sends still
/// out unsent and checkpoints the WAL first. Returns the user it was open for, or `Err(())` if
/// it could not be taken in time.
pub(crate) fn close_db_bounded(state: &AppState, budget: std::time::Duration) -> Result<Option<String>, ()> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        if let Ok(mut slot) = state.local_db.try_lock() {
            let Some(db) = slot.take() else {
                return Ok(None);
            };
            // A send iOS did not leave time for waits, frozen, for the foreground; until a
            // drain delivers it the row says "Not sent" rather than looking sent.
            let unfinished = crate::notify::lock::suspend::unfinished_sends();
            if !unfinished.is_empty() {
                match crate::commands::messages::mark_suspended_sends_on(db.conn(), &unfinished) {
                    Ok(n) => crate::diag!("[suspend] {n} send(s) left unsent for the foreground"),
                    Err(e) => crate::diag!("[suspend] could not mark unfinished sends: {e}"),
                }
            }
            // Its outbox claims go back (#2100): the other process need not wait out the leases.
            if let Err(e) = crate::commands::messages::release_outbox_claims_on(db.conn()) {
                crate::diag!("[suspend] could not release outbox claims: {e}");
            }
            if let Err(e) = db.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
                crate::diag!("[suspend] wal checkpoint before suspension failed (non-fatal): {e}");
            }
            drop(db);
            let user = state
                .unlock
                .try_lock()
                .ok()
                .and_then(|u| u.as_ref().map(|u| u.user_id.clone()));
            return Ok(user);
        }
        if std::time::Instant::now() >= deadline {
            return Err(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The app is entering the background (`pollis_app_will_suspend`), with `timeout` of iOS
/// background time to use: let the sends in flight finish, close the state-lock gate and drain
/// the holds ([`crate::notify::lock::suspend::enter`]), then close the database
/// ([`quiesce_for_suspend`]). True when nothing is held afterwards.
pub(crate) fn prepare_for_suspend(ticket: u64, timeout: std::time::Duration) -> bool {
    let entered = crate::notify::lock::suspend::enter(ticket, timeout);
    let closed = quiesce_for_suspend(ticket);
    entered.drained && closed
}

/// #1599, iOS `0xdead10cc`: once the state-lock gate for `ticket` is closed and drained, close
/// the app's SQLCipher connection too. In WAL mode an open connection keeps `fcntl` locks on
/// the `-shm` file, and the database lives in the App Group container, where iOS kills a
/// suspended app holding one. Returns true when no connection is open afterwards.
pub(crate) fn quiesce_for_suspend(ticket: u64) -> bool {
    let Some(state) = APP_STATE.get().cloned() else {
        return true;
    };
    let mut parked = PARKED_DB.lock().unwrap_or_else(|p| p.into_inner());
    if !crate::notify::lock::suspend::is_current(ticket) {
        return false;
    }
    match close_db_bounded(&state, std::time::Duration::from_secs(3)) {
        Ok(Some(user)) => {
            *parked = Some(user);
            true
        }
        Ok(None) => true,
        Err(()) => {
            crate::diag!("[suspend] the database stayed busy; not closed before suspension");
            false
        }
    }
}

/// The background task is about to expire (#1599): whatever is still in flight, release the
/// state lock and close the database NOW, within about a second, so the app is never suspended
/// holding either. Sections still running lose the lock (they are frozen with the app) and
/// fail their next database step; on resume a new hold retakes the file lock.
pub(crate) fn force_release_for_suspend(ticket: u64) {
    let Some(state) = APP_STATE.get().cloned() else {
        return;
    };
    // Sends may still be finishing with the gate open: close it now, so nothing retakes the
    // lock or reopens the database before the suspension.
    if !crate::notify::lock::suspend::close(ticket) {
        return;
    }
    state.state_lock.force_release();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut parked = loop {
        if let Ok(g) = PARKED_DB.try_lock() {
            break Some(g);
        }
        if std::time::Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    match close_db_bounded(&state, std::time::Duration::from_millis(500)) {
        Ok(Some(user)) => {
            if let Some(p) = parked.as_mut() {
                **p = Some(user);
            }
        }
        Ok(None) => {}
        Err(()) => crate::diag!("[suspend] background time expired with the database in use"),
    }
}

/// Back in the foreground: open the state-lock gate at once and reopen the database off the
/// calling thread. Never blocks (the host calls it on the main thread). A command that arrives
/// before the reopen finishes reopens it itself ([`reopen_parked_db`] from `invoke`).
pub(crate) fn resume_after_suspend() {
    crate::notify::lock::suspend::end();
    worker_runtime().spawn_blocking(reopen_parked_db);
}

/// Reopen the database [`quiesce_for_suspend`] closed, if the session is still unlocked for
/// that user. Cheap when nothing is parked.
pub(crate) fn reopen_parked_db() {
    let Some(state) = APP_STATE.get().cloned() else {
        return;
    };
    let mut parked = PARKED_DB.lock().unwrap_or_else(|p| p.into_inner());
    // Still in the background (a command the JS ran after the database closed, or a resume
    // overtaken by the next background): reopening now would leave the app suspended with
    // the connection open. The resume reopens it.
    if crate::notify::lock::suspend::is_suspending() {
        return;
    }
    let Some(user) = parked.take() else {
        return;
    };
    // #2225: held to the end, so a lock can't close the session between the key read and
    // the open and leave this open DB behind it. Busy: retried on the next command.
    let Ok(_session) = state.unlock_session.try_lock() else {
        *parked = Some(user);
        return;
    };
    let key = match state.unlock.try_lock() {
        Ok(unlock) => match unlock.as_ref() {
            Some(u) if u.user_id == user => u.db_key.clone(),
            // Locked or signed out meanwhile: the next unlock opens it the normal way.
            _ => return,
        },
        Err(_) => {
            // Someone is changing the unlock state: try again on the next command.
            *parked = Some(user);
            return;
        }
    };
    let Ok(mut slot) = state.local_db.try_lock() else {
        *parked = Some(user);
        return;
    };
    if slot.is_some() {
        return;
    }
    match crate::db::local::LocalDb::open_existing_for_user_in(&state.local_data_dir(), &user, &key, &state.state_lock) {
        Ok(db) => {
            // #2084: a rename made while this app was in the background shows on return.
            crate::commands::user_cache::mark_all_stale(db.conn());
            *slot = Some(db);
        }
        Err(e) => crate::diag!("[suspend] local database not reopened after resume: {e}"),
    }
}

/// Whether a closed database is waiting to be reopened. Lock-free fast path for `invoke`.
fn db_parked() -> bool {
    PARKED_DB.try_lock().map(|p| p.is_some()).unwrap_or(true)
}

/// Whether the app's `init_pollis` has run in this process (#1599: Android may run a headless
/// fetch inside the running app).
pub(crate) fn is_initialized() -> bool {
    APP_STATE.get().is_some()
}

/// The app's state, if `init_pollis` has run in this process (#1610: Android's in-process fetch).
pub(crate) fn app_state() -> Option<Arc<AppState>> {
    APP_STATE.get().cloned()
}

fn state() -> Result<Arc<AppState>, BridgeError> {
    APP_STATE.get().cloned().ok_or_else(|| {
        BridgeError::Bridge(
            "pollis-core not initialized — call init_pollis() first".into(),
        )
    })
}

fn arg<T: serde::de::DeserializeOwned>(v: &Value, key: &str) -> Result<T, BridgeError> {
    let field = v
        .get(key)
        .ok_or_else(|| BridgeError::Bridge(format!("missing arg: {key}")))?;
    serde_json::from_value(field.clone())
        .map_err(|e| BridgeError::Bridge(format!("arg {key}: {e}")))
}

fn arg_opt<T: serde::de::DeserializeOwned>(
    v: &Value,
    key: &str,
) -> Result<Option<T>, BridgeError> {
    let Some(field) = v.get(key) else {
        return Ok(None);
    };
    if field.is_null() {
        return Ok(None);
    }
    Ok(Some(
        serde_json::from_value(field.clone())
            .map_err(|e| BridgeError::Bridge(format!("arg {key}: {e}")))?,
    ))
}

fn ok<T: serde::Serialize>(v: T) -> Result<String, BridgeError> {
    serde_json::to_string(&v).map_err(BridgeError::from)
}

/// #1335: Expo hands out `file://` URIs; the core reads bare paths.
fn bare_paths(
    attachments: Option<Vec<crate::commands::messages::OutgoingAttachment>>,
) -> Vec<crate::commands::messages::OutgoingAttachment> {
    attachments
        .unwrap_or_default()
        .into_iter()
        .map(|mut a| {
            a.path = a.path.map(|p| p.strip_prefix("file://").unwrap_or(&p).to_string());
            a
        })
        .collect()
}

/// Dispatch a command by name. `args_json` must be a JSON object; pass
/// `"{}"` (or `""`) for nullary commands. Returns the command's result
/// re-serialized as a JSON string (the JS side `JSON.parse`s it inside
/// `mobile/lib/native/bridge.ts`).
///
/// The initial command set is deliberately small — enough to wire auth
/// + the static screens. Add commands here as the mobile UI needs them.
#[uniffi::export(async_runtime = "tokio")]
pub async fn invoke(cmd: String, args_json: String) -> Result<String, BridgeError> {
    let asked = std::time::Instant::now();
    run_on_worker(async move {
        let queued = asked.elapsed();
        let name = cmd.clone();
        let result = crate::perf::measured(&name, invoke_inner(cmd, args_json)).await;
        note_slow_command(&name, queued, asked.elapsed() - queued);
        result
    })
    .await
}

/// A command that waited this long for a bridge worker, or ran this long, is written to the
/// diagnostics log (#1959), so a screen stuck loading says which of the two it was.
const SLOW_COMMAND: std::time::Duration = std::time::Duration::from_secs(2);

/// Commands that park on purpose until something happens; how long they ran says nothing.
const PARKING_COMMANDS: &[&str] = &[
    "wait_persisted",
    "await_enrollment_approval",
    "await_history_transfer",
    "await_device_offer",
];

fn note_slow_command(name: &str, queued: std::time::Duration, ran: std::time::Duration) {
    let ran_long = ran >= SLOW_COMMAND && !PARKING_COMMANDS.contains(&name);
    if queued >= SLOW_COMMAND || ran_long {
        crate::diag!(
            "[bridge] {name}: waited {}ms for a worker, ran {}ms",
            queued.as_millis(),
            ran.as_millis()
        );
    }
}

async fn invoke_inner(cmd: String, args_json: String) -> Result<String, BridgeError> {
    // Back from the background before the off-thread reopen ran (#1599): reopen here, on this
    // worker, so the command sees its database.
    if db_parked() && !crate::notify::lock::suspend::is_suspending() {
        tokio::task::spawn_blocking(reopen_parked_db).await.ok();
    }
    let args: Value = if args_json.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        serde_json::from_str(&args_json)?
    };

    use crate::commands::{
        auth, blocks, bookmarks, device_enrollment, dm, emoji, groups, messages, pin,
        pinned_messages, safety, user, vault,
    };

    match cmd.as_str() {
        "get_diagnostics" => {
            let app_version: Option<String> = arg_opt(&args, "appVersion")?;
            ok(crate::commands::diagnostics::get_diagnostics(app_version))
        }

        // The minimum-version check (#1611); runs before the unlock screen.
        "check_client_policy" => {
            let force: Option<bool> = arg_opt(&args, "force")?;
            ok(crate::commands::client_policy::check_client_policy(&state()?, force.unwrap_or(false)).await?)
        }
        "peek_client_policy" => {
            ok(crate::commands::client_policy::peek_client_policy(&state()?).await?)
        }
        "get_server" => ok(crate::commands::server::get_server(&state()?).await?),
        "choose_server" => {
            let url: String = arg(&args, "url")?;
            let cert_sha256: Option<String> = arg_opt(&args, "certSha256")?;
            ok(crate::commands::server::choose_server(&state()?, &url, cert_sha256.as_deref()).await?)
        }
        "use_pollis_cloud" => ok(crate::commands::server::use_pollis_cloud(&state()?).await?),
        "parse_join_link" => {
            let link: String = arg(&args, "link")?;
            ok(crate::commands::server::parse_join_link(&link)?)
        }
        "join_server" => {
            let link: String = arg(&args, "link")?;
            ok(crate::commands::server::join_server(&state()?, &link).await?)
        }
        "get_client_policy_status" => {
            ok(crate::commands::client_policy::get_client_policy_status(&state()?).await?)
        }
        // #2469: whether the last list or message read reached the DS.
        "ds_status" => ok(crate::commands::offline::ds_status(&state()?).await?),
        "set_client_policy_override" => {
            let url: Option<String> = arg_opt(&args, "url")?;
            let policy: Option<String> = arg_opt(&args, "policy")?;
            crate::commands::client_policy::set_client_policy_override(&state()?, url, policy).await?;
            ok(())
        }

        // #1610: parks until the ingest stores rows, then names the conversations (no polling).
        "wait_persisted" => {
            let after: Option<u64> = arg_opt(&args, "after")?;
            ok(messages::persisted::wait(after.unwrap_or(0)).await)
        }

        "get_session" => ok(auth::get_session(&state()?).await?),
        // Rich notifications (#1599): what a notification may show; also writes or drops the key escrow.
        "get_notification_content" => ok(
            crate::notify::escrow::get_notification_content(&state()?).await?.as_str()
        ),
        "set_notification_content" => {
            let mode: String = arg(&args, "mode")?;
            crate::notify::escrow::set_notification_content(&state()?, &mode).await?;
            ok(())
        }
        "request_otp" => {
            let email: String = arg(&args, "email")?;
            let lang: Option<String> = arg_opt(&args, "lang")?;
            auth::request_otp(&state()?, email, lang).await?;
            ok(())
        }
        "verify_otp" => {
            let email: String = arg(&args, "email")?;
            let code: String = arg(&args, "code")?;
            ok(auth::verify_otp(&state()?, email, code).await?)
        }
        "initialize_identity" => {
            let user_id: String = arg(&args, "userId")?;
            ok(auth::initialize_identity(&state()?, user_id).await?)
        }
        "poll_mls_welcomes" => {
            let user_id: String = arg(&args, "userId")?;
            crate::commands::mls::poll_mls_welcomes(&state()?, user_id).await?;
            ok(())
        }
        // #1571: re-add a device missing from a tree (or evict a stale leaf).
        "reconcile_backstop_all" => {
            let user_id: String = arg(&args, "userId")?;
            ok(crate::commands::mls::reconcile_backstop_all(&state()?, &user_id).await?)
        }
        "logout" => {
            let delete: bool = arg_opt(&args, "deleteData")?.unwrap_or(false);
            auth::logout(&state()?, delete).await?;
            ok(())
        }
        "list_known_accounts" => ok(auth::list_known_accounts(&state()?).await?),
        "request_email_change_otp" => {
            let user_id: String = arg(&args, "userId")?;
            let new_email: String = arg(&args, "newEmail")?;
            let lang: Option<String> = arg_opt(&args, "lang")?;
            auth::request_email_change_otp(&state()?, user_id, new_email, lang).await?;
            ok(())
        }
        "verify_email_change" => {
            let user_id: String = arg(&args, "userId")?;
            let new_email: String = arg(&args, "newEmail")?;
            let code: String = arg(&args, "code")?;
            let current_code: String = arg(&args, "currentCode")?;
            let lang: Option<String> = arg_opt(&args, "lang")?;
            auth::verify_email_change(&state()?, user_id, new_email, code, current_code, lang).await?;
            ok(())
        }
        "start_device_enrollment" => {
            let user_id: String = arg(&args, "userId")?;
            ok(device_enrollment::start_device_enrollment(&state()?, user_id).await?)
        }
        // One awaited call (#1809): the core backs off and stops at the request's TTL, so the
        // app never polls. Args camelCase, as desktop's.
        "await_enrollment_approval" => {
            let request_id: String = arg(&args, "requestId")?;
            ok(device_enrollment::await_enrollment_approval(&state()?, request_id).await?)
        }
        // History transfer (#1735). Args camelCase, as desktop's.
        "list_history_transfer_sources" => {
            ok(crate::commands::history_transfer::list_history_transfer_sources(&state()?).await?)
        }
        "request_history_transfer" => {
            let source_device_id: String = arg(&args, "sourceDeviceId")?;
            let via: String = arg(&args, "via")?;
            ok(crate::commands::history_transfer::request_history_transfer(&state()?, source_device_id, via).await?)
        }
        "list_pending_history_transfer_requests" => {
            ok(crate::commands::history_transfer::list_pending_history_transfer_requests(&state()?).await?)
        }
        "approve_history_transfer" => {
            let transfer_id: String = arg(&args, "transferId")?;
            let pin: Option<String> = arg_opt(&args, "pin")?;
            ok(crate::commands::history_transfer::approve_history_transfer(&state()?, transfer_id, pin).await?)
        }
        "decline_history_transfer" => {
            let transfer_id: String = arg(&args, "transferId")?;
            crate::commands::history_transfer::decline_history_transfer(&state()?, transfer_id).await?;
            ok(())
        }
        "list_history_transfers" => {
            ok(crate::commands::history_transfer::list_history_transfers(&state()?).await?)
        }
        // uniffi has no event channel: the host awaits this to the end (or a
        // pause) and, alongside, loops `await_history_transfer` for progress.
        "run_history_transfer" => {
            let transfer_id: String = arg(&args, "transferId")?;
            let sink: std::sync::Arc<dyn crate::sink::EventSink<crate::commands::history_transfer::HistoryTransfer>> =
                std::sync::Arc::new(crate::sink::NoopSink);
            ok(crate::commands::history_transfer::run_history_transfer(&state()?, transfer_id, sink).await?)
        }
        "await_history_transfer" => {
            let transfer_id: String = arg(&args, "transferId")?;
            let since: Option<String> = arg_opt(&args, "since")?;
            ok(crate::commands::history_transfer::await_history_transfer(&state()?, transfer_id, since).await?)
        }
        "cancel_history_transfer" => {
            let transfer_id: String = arg(&args, "transferId")?;
            crate::commands::history_transfer::cancel_history_transfer(&state()?, transfer_id).await?;
            ok(())
        }
        // QR device link (#1207). Only a signed-in desktop shows a v1 code (create, await,
        // approve); a phone claims one, and approves a new device by scanning its v2 code.
        "cancel_device_link" => {
            let link_id: String = arg(&args, "linkId")?;
            crate::commands::device_link::cancel_device_link(&state()?, link_id).await?;
            ok(())
        }
        // QR sign-in shown by the NEW device (#1361).
        "create_device_offer" => {
            let device_name: Option<String> = arg_opt(&args, "deviceName")?;
            ok(crate::commands::device_link::create_device_offer(&state()?, device_name).await?)
        }
        "await_device_offer" => {
            let link_id: String = arg(&args, "linkId")?;
            ok(crate::commands::device_link::await_device_offer(&state()?, link_id).await?)
        }
        "cancel_device_offer" => {
            crate::commands::device_link::cancel_device_offer(&state()?).await?;
            ok(())
        }
        "accept_device_offer" => {
            let user_id: String = arg(&args, "userId")?;
            let pin: String = arg(&args, "pin")?;
            let payload: String = arg(&args, "payload")?;
            ok(crate::commands::device_link::accept_device_offer(&state()?, user_id, pin, payload).await?)
        }
        "finish_device_offer" => {
            let user_id: String = arg(&args, "userId")?;
            let link_id: String = arg(&args, "linkId")?;
            ok(crate::commands::device_link::finish_device_offer(&state()?, user_id, link_id).await?)
        }
        "claim_device_link" => {
            let payload: String = arg(&args, "payload")?;
            let device_name: Option<String> = arg_opt(&args, "deviceName")?;
            ok(crate::commands::device_link::claim_device_link(&state()?, payload, device_name).await?)
        }
        "finalize_device_enrollment" => {
            let user_id: String = arg(&args, "userId")?;
            device_enrollment::finalize_device_enrollment(&state()?, user_id).await?;
            ok(())
        }
        "recover_with_secret_key" => {
            let user_id: String = arg(&args, "userId")?;
            let secret_key: String = arg(&args, "secretKey")?;
            device_enrollment::recover_with_secret_key(&state()?, user_id, secret_key).await?;
            ok(())
        }
        "reset_identity_and_recover" => {
            let user_id: String = arg(&args, "userId")?;
            let confirm_email: String = arg(&args, "confirmEmail")?;
            ok(device_enrollment::reset_identity_and_recover(&state()?, user_id, confirm_email).await?)
        }
        "list_pending_enrollment_requests" => {
            let user_id: String = arg(&args, "userId")?;
            ok(device_enrollment::list_pending_enrollment_requests(&state()?, user_id).await?)
        }
        "approve_device_enrollment" => {
            let request_id: String = arg(&args, "requestId")?;
            let verification_code: String = arg(&args, "verificationCode")?;
            device_enrollment::approve_device_enrollment(
                &state()?,
                request_id,
                verification_code,
            )
            .await?;
            ok(())
        }
        "reject_device_enrollment" => {
            let request_id: String = arg(&args, "requestId")?;
            device_enrollment::reject_device_enrollment(&state()?, request_id).await?;
            ok(())
        }
        "list_user_devices" => {
            let user_id: String = arg(&args, "userId")?;
            ok(auth::list_user_devices(&state()?, user_id).await?)
        }
        "revoke_device" => {
            let user_id: String = arg(&args, "userId")?;
            let device_id: String = arg(&args, "deviceId")?;
            auth::revoke_device(&state()?, user_id, device_id).await?;
            ok(())
        }
        // Spoof-resistant registration check, run on a `device_revoked` nudge before self-sign-out.
        "is_current_device_registered" => {
            let user_id: String = arg(&args, "userId")?;
            ok(auth::is_current_device_registered(&state()?, user_id).await?)
        }
        // #1338: whether THIS device is the one the DS answered `device_revoked`
        // for. The app asks before acting on a `device_revoked` error.
        "is_current_device_revoked" => ok(auth::is_current_device_revoked(&state()?).await?),
        "list_security_events" => {
            let user_id: String = arg(&args, "userId")?;
            let limit: Option<i64> = arg_opt(&args, "limit")?;
            let before: Option<device_enrollment::SecurityEventCursor> =
                arg_opt(&args, "before")?;
            let kinds: Option<Vec<String>> = arg_opt(&args, "kinds")?;
            ok(device_enrollment::list_security_events(&state()?, user_id, limit, before, kinds)
                .await?)
        }
        "delete_account" => {
            let user_id: String = arg(&args, "userId")?;
            auth::delete_account(&state()?, user_id).await?;
            ok(())
        }
        "wipe_local_data" => {
            auth::wipe_local_data(&state()?).await?;
            ok(())
        }

        "set_pin" => {
            let old_pin: Option<String> = arg_opt(&args, "oldPin")?;
            let new_pin: String = arg(&args, "newPin")?;
            pin::set_pin(&state()?, old_pin, new_pin).await?;
            ok(())
        }
        "unlock" => {
            let user_id: String = arg(&args, "userId")?;
            let p: String = arg(&args, "pin")?;
            ok(pin::unlock(&state()?, user_id, p).await?)
        }
        "lock" => {
            pin::lock(&state()?).await?;
            ok(())
        }
        "get_unlock_state" => ok(pin::get_unlock_state(&state()?).await?),
        // Biometric unlock (#1685). Mobile only: desktop's keyring backend cannot bind an item
        // to biometrics, so desktop never calls these (scripts/feature-parity.json).
        "device_unlock_begin" => {
            let p: Option<String> = arg_opt(&args, "pin")?;
            ok(crate::commands::device_unlock::device_unlock_begin(&state()?, p).await?)
        }
        "device_unlock_confirm" => {
            let device_key: String = arg(&args, "deviceKey")?;
            crate::commands::device_unlock::device_unlock_confirm(&state()?, device_key).await?;
            ok(())
        }
        "unlock_with_device_key" => {
            let user_id: String = arg(&args, "userId")?;
            let device_key: String = arg(&args, "deviceKey")?;
            ok(crate::commands::device_unlock::unlock_with_device_key(&state()?, user_id, device_key)
                .await?)
        }
        "disable_device_unlock" => {
            crate::commands::device_unlock::disable_device_unlock(&state()?).await?;
            ok(())
        }

        "get_user_profile" => {
            let user_id: String = arg(&args, "userId")?;
            ok(user::get_user_profile(user_id, &state()?).await?)
        }
        "get_user_profiles" => {
            let user_ids: Vec<String> = arg(&args, "userIds")?;
            ok(user::get_user_profiles(user_ids, &state()?).await?)
        }
        // No loopback server on mobile: a hash-checked square rendition on disk.
        "get_avatar_path" => {
            let user_id: String = arg(&args, "userId")?;
            let key: String = arg(&args, "key")?;
            let px: u32 = arg(&args, "px")?;
            let dest_dir: String = arg(&args, "destDir")?;
            ok(crate::commands::avatar::get_avatar_path(user_id, key, px, dest_dir, &state()?)
                .await?)
        }
        // `upload_avatar_image` (#2003): an alias picture, uploaded the same way but
        // not saved on the profile.
        "upload_avatar" | "upload_avatar_image" => {
            let user_id: String = arg(&args, "userId")?;
            let path: String = arg(&args, "path")?;
            let px: u32 = arg(&args, "px")?;
            let dest_dir: Option<String> = arg_opt(&args, "destDir")?;
            let state = state()?;
            ok(if cmd == "upload_avatar" {
                crate::commands::avatar::upload_avatar(user_id, path, px, dest_dir, &state).await?
            } else {
                crate::commands::avatar::upload_avatar_image(user_id, path, px, dest_dir, &state)
                    .await?
            })
        }
        "remove_avatar" => {
            let user_id: String = arg(&args, "userId")?;
            crate::commands::avatar::remove_avatar(user_id, &state()?).await?;
            ok(())
        }
        "update_user_profile" => {
            let user_id: String = arg(&args, "userId")?;
            let username: Option<String> = arg_opt(&args, "username")?;
            let preferred_name: Option<String> = arg_opt(&args, "preferredName")?;
            let phone: Option<String> = arg_opt(&args, "phone")?;
            let avatar_url: Option<String> = arg_opt(&args, "avatarUrl")?;
            user::update_user_profile(
                user_id,
                username,
                preferred_name,
                phone,
                avatar_url,
                &state()?,
            )
            .await?;
            ok(())
        }
        "search_user_by_username" => {
            let username: String = arg(&args, "username")?;
            ok(user::search_user_by_username(username, &state()?).await?)
        }
        "get_preferences" => {
            let user_id: String = arg(&args, "userId")?;
            // Returns a JSON string; the TS hook unwraps the outer layer.
            ok(user::get_preferences(user_id, &state()?).await?)
        }
        "save_preferences" => {
            let user_id: String = arg(&args, "userId")?;
            let preferences_json: String = arg(&args, "preferencesJson")?;
            user::save_preferences(user_id, preferences_json, &state()?).await?;
            ok(())
        }

        "list_user_groups" => {
            let user_id: String = arg(&args, "userId")?;
            ok(groups::list_user_groups(user_id, &state()?).await?)
        }
        "list_user_groups_with_channels" => {
            let user_id: String = arg(&args, "userId")?;
            ok(groups::list_user_groups_with_channels(user_id, &state()?).await?)
        }
        "list_group_channels" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::list_group_channels(group_id, requester_id, &state()?).await?)
        }
        // Per-channel mute (#1431), stored on the DS for the whole account.
        "list_muted_channels" => {
            let user_id: String = arg(&args, "userId")?;
            ok(groups::list_muted_channels(user_id, &state()?).await?)
        }
        "set_channel_muted" => {
            let user_id: String = arg(&args, "userId")?;
            let channel_id: String = arg(&args, "channelId")?;
            let muted: bool = arg(&args, "muted")?;
            groups::set_channel_muted(user_id, channel_id, muted, &state()?).await?;
            ok(())
        }
        // Per-group aliases (#2003).
        "list_group_aliases" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::list_group_aliases(group_id, requester_id, &state()?).await?)
        }
        "list_my_aliases" => {
            let user_id: String = arg(&args, "userId")?;
            ok(groups::list_my_aliases(user_id, &state()?).await?)
        }
        "set_group_alias" => {
            let user_id: String = arg(&args, "userId")?;
            let group_id: Option<String> = arg_opt(&args, "groupId")?;
            let display_name: Option<String> = arg_opt(&args, "displayName")?;
            let avatar_url: Option<String> = arg_opt(&args, "avatarUrl")?;
            groups::set_group_alias(user_id, group_id, display_name, avatar_url, &state()?).await?;
            ok(())
        }
        "reset_group_alias" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::reset_group_alias(group_id, user_id, requester_id, &state()?).await?;
            ok(())
        }
        // Group roles (#294).
        "list_group_roles" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(groups::list_group_roles(&state()?, group_id).await?)
        }
        "create_group_role" => {
            let group_id: String = arg(&args, "groupId")?;
            let name: String = arg(&args, "name")?;
            let mentionable: bool = arg(&args, "mentionable")?;
            let member_ids: Vec<String> = arg_opt(&args, "memberIds")?.unwrap_or_default();
            ok(groups::create_group_role(&state()?, group_id, name, mentionable, member_ids).await?)
        }
        "update_group_role" => {
            let group_id: String = arg(&args, "groupId")?;
            let role_id: String = arg(&args, "roleId")?;
            let name: Option<String> = arg_opt(&args, "name")?;
            let mentionable: Option<bool> = arg_opt(&args, "mentionable")?;
            groups::update_group_role(&state()?, group_id, role_id, name, mentionable).await?;
            ok(())
        }
        "delete_group_role" => {
            let group_id: String = arg(&args, "groupId")?;
            let role_id: String = arg(&args, "roleId")?;
            groups::delete_group_role(&state()?, group_id, role_id).await?;
            ok(())
        }
        "set_group_role_members" => {
            let group_id: String = arg(&args, "groupId")?;
            let role_id: String = arg(&args, "roleId")?;
            let add: Vec<String> = arg_opt(&args, "add")?.unwrap_or_default();
            let remove: Vec<String> = arg_opt(&args, "remove")?.unwrap_or_default();
            groups::set_group_role_members(&state()?, group_id, role_id, add, remove).await?;
            ok(())
        }
        "create_group" => {
            let name: String = arg(&args, "name")?;
            let description: Option<String> = arg_opt(&args, "description")?;
            let owner_id: String = arg(&args, "ownerId")?;
            let create_default_text_channel: Option<bool> =
                arg_opt(&args, "createDefaultTextChannel")?;
            ok(groups::create_group(
                name,
                description,
                owner_id,
                create_default_text_channel,
                &state()?,
            )
            .await?)
        }
        "update_group" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            let name: Option<String> = arg_opt(&args, "name")?;
            let description: Option<String> = arg_opt(&args, "description")?;
            let icon_url: Option<String> = arg_opt(&args, "iconUrl")?;
            ok(groups::update_group(
                group_id,
                requester_id,
                name,
                description,
                icon_url,
                &state()?,
            )
            .await?)
        }
        "delete_group" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::delete_group(group_id, requester_id, &state()?).await?;
            ok(())
        }
        "update_channel" => {
            let channel_id: String = arg(&args, "channelId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            let name: Option<String> = arg_opt(&args, "name")?;
            let description: Option<String> = arg_opt(&args, "description")?;
            ok(groups::update_channel(
                channel_id,
                requester_id,
                name,
                description,
                &state()?,
            )
            .await?)
        }
        "delete_channel" => {
            let channel_id: String = arg(&args, "channelId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::delete_channel(channel_id, requester_id, &state()?).await?;
            ok(())
        }
        "remove_member_from_group" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::remove_member_from_group(group_id, user_id, requester_id, &state()?).await?;
            ok(())
        }
        "search_group_by_slug" => {
            let slug: String = arg(&args, "slug")?;
            ok(groups::search_group_by_slug(slug, &state()?).await?)
        }
        "request_group_access" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::request_group_access(group_id, requester_id, &state()?).await?;
            ok(())
        }
        "get_group_join_requests" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::get_group_join_requests(group_id, requester_id, &state()?).await?)
        }
        "get_my_join_request" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::get_my_join_request(group_id, requester_id, &state()?).await?)
        }
        "approve_join_request" => {
            let request_id: String = arg(&args, "requestId")?;
            let approver_id: String = arg(&args, "approverId")?;
            groups::approve_join_request(request_id, approver_id, &state()?).await?;
            ok(())
        }
        "reject_join_request" => {
            let request_id: String = arg(&args, "requestId")?;
            let approver_id: String = arg(&args, "approverId")?;
            groups::reject_join_request(request_id, approver_id, &state()?).await?;
            ok(())
        }
        "set_member_role" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            let role: String = arg(&args, "role")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::set_member_role(group_id, user_id, role, requester_id, &state()?).await?;
            ok(())
        }
        // Bots (#1182): the same commands and camelCase args as desktop's.
        "list_group_bots" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::bots::list_group_bots(&state()?, group_id).await?)
        }
        // #2018: slash commands in the composer.
        "list_group_commands" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::bots::app_commands::list_group_commands(&state()?, group_id).await?)
        }
        "send_command_request" => {
            let group_id: String = arg(&args, "groupId")?;
            let channel_id: String = arg(&args, "channelId")?;
            let bot_user_id: String = arg(&args, "botUserId")?;
            let command: String = arg(&args, "command")?;
            let cmd_args: String = arg(&args, "args")?;
            crate::commands::bots::app_commands::send_command_request(
                &state()?,
                group_id,
                channel_id,
                bot_user_id,
                command,
                cmd_args,
            )
            .await?;
            ok(())
        }
        "get_bot" => {
            let bot_user_id: String = arg(&args, "botUserId")?;
            ok(crate::commands::bots::get_bot(&state()?, bot_user_id).await?)
        }
        "preview_bot_pairing" => {
            let group_id: String = arg(&args, "groupId")?;
            let code: String = arg(&args, "code")?;
            ok(crate::commands::bots::preview_bot_pairing(&state()?, group_id, code).await?)
        }
        "create_bot" => {
            let input: crate::commands::bots::CreateBotInput = arg(&args, "input")?;
            ok(crate::commands::bots::create_bot(&state()?, input).await?)
        }
        "add_bot_host" => {
            let bot_user_id: String = arg(&args, "botUserId")?;
            let code: String = arg(&args, "code")?;
            ok(crate::commands::bots::add_bot_host(&state()?, bot_user_id, code).await?)
        }
        "revoke_bot_host" => {
            let bot_user_id: String = arg(&args, "botUserId")?;
            let device_id: String = arg(&args, "deviceId")?;
            crate::commands::bots::revoke_bot_host(&state()?, bot_user_id, device_id).await?;
            ok(())
        }
        "delete_bot" => {
            let bot_user_id: String = arg(&args, "botUserId")?;
            crate::commands::bots::delete_bot(&state()?, bot_user_id).await?;
            ok(())
        }
        // #2005: App approvals.
        "get_bot_app" => {
            let group_id: String = arg(&args, "groupId")?;
            let bot_user_id: String = arg(&args, "botUserId")?;
            ok(crate::commands::bots::get_bot_app(&state()?, group_id, bot_user_id).await?)
        }
        "approve_bot_app" => {
            let input: crate::commands::bots::ApproveBotAppInput = arg(&args, "input")?;
            ok(crate::commands::bots::approve_bot_app(&state()?, input).await?)
        }
        "list_group_apps" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::bots::list_group_apps(&state()?, group_id).await?)
        }
        // #1180: moving a group from Discord (docs/discord-move.md).
        "move_sources" => ok(crate::commands::discord_move::move_sources(&state()?).await),
        "discord_move_begin" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_move::discord_move_begin(&state()?, group_id).await?)
        }
        "discord_move_begin_new_group" => {
            let provisional_name: String = arg(&args, "provisionalName")?;
            ok(crate::commands::discord_move::discord_move_begin_new_group(&state()?, provisional_name).await?)
        }
        "discord_move_complete" => {
            let group_id: String = arg(&args, "groupId")?;
            let params: std::collections::HashMap<String, String> = arg(&args, "params")?;
            ok(crate::commands::discord_move::discord_move_complete(&state()?, group_id, params).await?)
        }
        "discord_move_preview" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_move::discord_move_preview(&state()?, group_id).await?)
        }
        "discord_move_configure" => {
            let group_id: String = arg(&args, "groupId")?;
            let mapping: Vec<crate::commands::discord_move::MappingEntry> = arg(&args, "mapping")?;
            ok(crate::commands::discord_move::discord_move_configure(&state()?, group_id, mapping).await?)
        }
        "discord_move_status" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_move::discord_move_status(&state()?, group_id).await?)
        }
        "discord_move_remind" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_move::discord_move_remind(&state()?, group_id).await?)
        }
        "discord_move_undo" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_move::discord_move_undo(&state()?, group_id).await?)
        }
        "discord_move_finish" => {
            let group_id: String = arg(&args, "groupId")?;
            let lock_channels: bool = arg(&args, "lockChannels")?;
            ok(crate::commands::discord_move::discord_move_finish(&state()?, group_id, lock_channels).await?)
        }
        "imported_authors" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_move::authors::imported_authors(&state()?, group_id).await?)
        }
        "assign_imported_author" => {
            let group_id: String = arg(&args, "groupId")?;
            let source: String = arg(&args, "source")?;
            let external_id: String = arg(&args, "externalId")?;
            let user_id: Option<String> = arg_opt(&args, "userId")?;
            ok(crate::commands::discord_move::authors::assign_imported_author(&state()?, group_id, source, external_id, user_id).await?)
        }
        // #2465: claiming forwarded Discord messages. Discord's step ends on the relay's page
        // (#2545), opened with the OS; `discord_claim_pickup` collects it.
        "discord_claim_begin" => {
            let group_id: String = arg(&args, "groupId")?;
            let conversation_id: Option<String> = arg_opt(&args, "conversationId")?;
            let invite_token: Option<String> = arg_opt(&args, "inviteToken")?;
            ok(crate::commands::discord_claim::discord_claim_begin(
                &state()?,
                group_id,
                conversation_id,
                invite_token,
                crate::commands::discord_claim::DiscordClaimReturn::Page,
            )
            .await?)
        }
        "discord_claim_pickup" => {
            let nonce: String = arg(&args, "nonce")?;
            ok(crate::commands::discord_claim::discord_claim_pickup(&state()?, nonce).await?)
        }
        "discord_claim_cancel" => {
            let nonce: String = arg(&args, "nonce")?;
            ok(crate::commands::discord_claim::discord_claim_cancel(nonce).await?)
        }
        "discord_claims" => {
            let group_id: String = arg(&args, "groupId")?;
            ok(crate::commands::discord_claim::discord_claims(&state()?, group_id).await?)
        }
        "discord_claim_withdraw" => {
            let group_id: String = arg(&args, "groupId")?;
            let conversation_id: String = arg(&args, "conversationId")?;
            let claim_id: String = arg(&args, "claimId")?;
            ok(crate::commands::discord_claim::discord_claim_withdraw(&state()?, group_id, conversation_id, claim_id).await?)
        }
        "get_group_members" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::get_group_members(group_id, requester_id, &state()?).await?)
        }
        "leave_group" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::leave_group(group_id, user_id, &state()?).await?;
            ok(())
        }
        "send_group_invite" => {
            let group_id: String = arg(&args, "groupId")?;
            let inviter_id: String = arg(&args, "inviterId")?;
            let invitee_identifier: String = arg(&args, "inviteeIdentifier")?;
            groups::send_group_invite(
                group_id,
                inviter_id,
                invitee_identifier,
                &state()?,
            )
            .await?;
            ok(())
        }
        "get_pending_invites" => {
            let user_id: String = arg(&args, "userId")?;
            ok(groups::get_pending_invites(user_id, &state()?).await?)
        }
        "accept_group_invite" => {
            let invite_id: String = arg(&args, "inviteId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::accept_group_invite(invite_id, user_id, &state()?).await?;
            ok(())
        }
        "decline_group_invite" => {
            let invite_id: String = arg(&args, "inviteId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::decline_group_invite(invite_id, user_id, &state()?).await?;
            ok(())
        }
        "list_group_invites" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            ok(groups::list_group_invites(group_id, user_id, &state()?).await?)
        }
        "revoke_group_invite" => {
            let invite_id: String = arg(&args, "inviteId")?;
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::revoke_group_invite(invite_id, group_id, user_id, &state()?).await?;
            ok(())
        }
        "create_channel" => {
            let group_id: String = arg(&args, "groupId")?;
            let name: String = arg(&args, "name")?;
            let description: Option<String> = arg_opt(&args, "description")?;
            let creator_id: String = arg(&args, "creatorId")?;
            let category_id: Option<String> = arg_opt(&args, "categoryId")?;
            let visibility: Option<String> = arg_opt(&args, "visibility")?;
            let member_ids: Option<Vec<String>> = arg_opt(&args, "memberIds")?;
            let role_ids: Option<Vec<String>> = arg_opt(&args, "roleIds")?;
            ok(groups::create_channel(
                group_id,
                name,
                description,
                creator_id,
                category_id,
                visibility,
                member_ids,
                role_ids,
                &state()?,
            )
            .await?)
        }
        "add_secret_channel_members" => {
            let channel_id: String = arg(&args, "channelId")?;
            let user_ids: Vec<String> = arg(&args, "userIds")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::add_secret_channel_members(channel_id, user_ids, requester_id, &state()?).await?;
            ok(())
        }
        "leave_secret_channel" => {
            let channel_id: String = arg(&args, "channelId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::leave_secret_channel(channel_id, user_id, &state()?).await?;
            ok(())
        }
        "list_secret_channel_members" => {
            let channel_id: String = arg(&args, "channelId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::list_secret_channel_members(channel_id, requester_id, &state()?).await?)
        }
        "set_secret_channel_roles" => {
            let channel_id: String = arg(&args, "channelId")?;
            let role_ids: Vec<String> = arg(&args, "roleIds")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::set_secret_channel_roles(channel_id, role_ids, requester_id, &state()?).await?;
            ok(())
        }
        "join_new_secret_channels" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::join_new_secret_channels(group_id, user_id, &state()?).await;
            ok(())
        }
        "create_channel_category" => {
            let group_id: String = arg(&args, "groupId")?;
            let name: String = arg(&args, "name")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(groups::create_channel_category(group_id, name, requester_id, &state()?).await?)
        }
        "rename_channel_category" => {
            let group_id: String = arg(&args, "groupId")?;
            let category_id: String = arg(&args, "categoryId")?;
            let name: String = arg(&args, "name")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::rename_channel_category(group_id, category_id, name, requester_id, &state()?)
                .await?;
            ok(())
        }
        "delete_channel_category" => {
            let group_id: String = arg(&args, "groupId")?;
            let category_id: String = arg(&args, "categoryId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::delete_channel_category(group_id, category_id, requester_id, &state()?).await?;
            ok(())
        }
        "move_channel_category" => {
            let group_id: String = arg(&args, "groupId")?;
            let category_id: String = arg(&args, "categoryId")?;
            let position: u32 = arg(&args, "position")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::move_channel_category(group_id, category_id, position, requester_id, &state()?)
                .await?;
            ok(())
        }
        "move_channel" => {
            let group_id: String = arg(&args, "groupId")?;
            let channel_id: String = arg(&args, "channelId")?;
            let category_id: Option<String> = arg_opt(&args, "categoryId")?;
            let position: u32 = arg(&args, "position")?;
            let requester_id: String = arg(&args, "requesterId")?;
            groups::move_channel(group_id, channel_id, category_id, position, requester_id, &state()?)
                .await?;
            ok(())
        }
        "create_group_invite_link" => {
            let group_id: String = arg(&args, "groupId")?;
            let creator_id: String = arg(&args, "creatorId")?;
            let expires_in_hours: Option<i64> = arg_opt(&args, "expiresInHours")?;
            let max_uses: Option<i64> = arg_opt(&args, "maxUses")?;
            ok(groups::create_group_invite_link(
                group_id,
                creator_id,
                expires_in_hours,
                max_uses,
                &state()?,
            )
            .await?)
        }
        "list_group_invite_links" => {
            let group_id: String = arg(&args, "groupId")?;
            let user_id: String = arg(&args, "userId")?;
            ok(groups::list_group_invite_links(group_id, user_id, &state()?).await?)
        }
        "revoke_group_invite_link" => {
            let link_id: String = arg(&args, "linkId")?;
            let user_id: String = arg(&args, "userId")?;
            groups::revoke_group_invite_link(link_id, user_id, &state()?).await?;
            ok(())
        }
        "preview_group_invite_link" => {
            let token: String = arg(&args, "token")?;
            let user_id: String = arg(&args, "userId")?;
            ok(groups::preview_group_invite_link(token, user_id, &state()?).await?)
        }
        "redeem_group_invite_link" => {
            let token: String = arg(&args, "token")?;
            let user_id: String = arg(&args, "userId")?;
            ok(groups::redeem_group_invite_link(token, user_id, &state()?).await?)
        }

        "send_message" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let sender_id: String = arg(&args, "senderId")?;
            let content: String = arg(&args, "content")?;
            let reply_to_id: Option<String> = arg_opt(&args, "replyToId")?;
            let thread_id: Option<String> = arg_opt(&args, "threadId")?;
            let sender_username: Option<String> = arg_opt(&args, "senderUsername")?;
            let message_id: Option<String> = arg_opt(&args, "messageId")?;
            // #1335: Expo hands out `file://` URIs; the core reads bare paths.
            let attachments: Vec<messages::OutgoingAttachment> =
                bare_paths(arg_opt::<Vec<messages::OutgoingAttachment>>(&args, "attachments")?);
            // #1987: the composer's link preview, checked against `content` in core.
            let link_preview: Option<crate::commands::link_preview::LinkPreviewDraft> =
                arg_opt(&args, "linkPreview")?;
            ok(messages::send_message_with_preview(
                message_id,
                conversation_id,
                sender_id,
                content,
                attachments,
                link_preview,
                reply_to_id,
                thread_id,
                sender_username,
                &state()?,
            )
            .await?)
        }
        // Durable outbox (#1335).
        "new_message_id" => ok(messages::new_message_id()),
        "retry_message" => {
            let message_id: String = arg(&args, "messageId")?;
            ok(messages::retry_message(message_id, &state()?).await?)
        }
        "discard_unsent_message" => {
            let message_id: String = arg(&args, "messageId")?;
            ok(messages::discard_unsent_message(message_id, &state()?).await?)
        }
        "flush_outbox" => ok(messages::flush_outbox(&state()?).await?),
        // Share into Pollis from another app (#2100): the picker's rows, then the share stored
        // for every target, then delivered (the picker leaves while it delivers).
        "share_targets" => {
            let query: Option<String> = arg_opt(&args, "query")?;
            let limit: Option<u32> = arg_opt(&args, "limit")?;
            ok(crate::share::targets::share_targets(&state()?, query, limit).await?)
        }
        "share_enqueue" => {
            let request: crate::share::send::ShareRequest = arg(&args, "request")?;
            ok(crate::share::send::enqueue_share(&state()?, &request).await?)
        }
        "share_deliver" => {
            let queued: Vec<crate::share::send::QueuedShare> = arg(&args, "queued")?;
            ok(crate::share::send::deliver_share(&state()?, &queued, |_| {}).await)
        }
        // Local-first batched reads (#936): pages come straight from the local
        // DB; the caller fires ingest separately, exactly as desktop does.
        "read_channel_messages" => {
            let channel_id: String = arg(&args, "channelId")?;
            let limit: Option<i64> = arg_opt(&args, "limit")?;
            let cursor: Option<messages::MessageCursor> = arg_opt(&args, "cursor")?;
            ok(messages::read_channel_messages(channel_id, limit, cursor, &state()?).await?)
        }
        "read_dm_messages" => {
            let dm_channel_id: String = arg(&args, "dmChannelId")?;
            let limit: Option<i64> = arg_opt(&args, "limit")?;
            let cursor: Option<messages::MessageCursor> = arg_opt(&args, "cursor")?;
            ok(messages::read_dm_messages(dm_channel_id, limit, cursor, &state()?).await?)
        }
        "read_last_messages" => {
            let conversation_ids: Vec<String> = arg(&args, "conversationIds")?;
            ok(messages::read_last_messages(conversation_ids, &state()?).await?)
        }
        // Persisted per-conversation read cursors, so a message that arrived
        // while the app was backgrounded or closed still badges.
        "get_unread_counts" => {
            let user_id: String = arg(&args, "userId")?;
            ok(messages::get_unread_counts(user_id, &state()?).await?)
        }
        "mark_conversation_read" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let user_id: String = arg(&args, "userId")?;
            ok(messages::mark_conversation_read(conversation_id, user_id, &state()?).await?)
        }
        "refresh_read_cursors" => {
            let user_id: String = arg(&args, "userId")?;
            ok(messages::refresh_read_cursors(user_id, &state()?).await?)
        }
        "read_thread_messages" => {
            let thread_id: String = arg(&args, "threadId")?;
            ok(messages::read_thread_messages(thread_id, &state()?).await?)
        }
        "list_thread_summaries" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            ok(messages::list_thread_summaries(conversation_id, &state()?).await?)
        }
        "get_conversation_receipts" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            ok(messages::get_conversation_receipts(conversation_id, &state()?).await?)
        }
        "mark_messages_read" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let user_id: String = arg(&args, "userId")?;
            let message_ids: Vec<String> = arg(&args, "messageIds")?;
            messages::mark_messages_read(conversation_id, user_id, message_ids, &state()?)
                .await?;
            ok(())
        }
        "ingest_channel_envelopes" => {
            let user_id: String = arg(&args, "userId")?;
            let channel_id: String = arg(&args, "channelId")?;
            ok(messages::ingest_channel_envelopes(user_id, channel_id, &state()?).await?)
        }
        "add_reaction" => {
            let message_id: String = arg(&args, "messageId")?;
            let user_id: String = arg(&args, "userId")?;
            let emoji: String = arg(&args, "emoji")?;
            messages::add_reaction(message_id, user_id, emoji, &state()?).await?;
            ok(())
        }
        "remove_reaction" => {
            let message_id: String = arg(&args, "messageId")?;
            let user_id: String = arg(&args, "userId")?;
            let emoji: String = arg(&args, "emoji")?;
            messages::remove_reaction(message_id, user_id, emoji, &state()?).await?;
            ok(())
        }
        "get_reactions_for_messages" => {
            let message_ids: Vec<String> = arg(&args, "messageIds")?;
            ok(messages::get_reactions_for_messages(message_ids, &state()?).await?)
        }
        "edit_message" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let message_id: String = arg(&args, "messageId")?;
            let user_id: String = arg(&args, "userId")?;
            let new_content: String = arg(&args, "newContent")?;
            let link_preview: Option<crate::commands::link_preview::LinkPreviewDraft> =
                arg_opt(&args, "linkPreview")?;
            messages::edit_message_with_preview(
                conversation_id,
                message_id,
                user_id,
                new_content,
                link_preview,
                &state()?,
            )
            .await?;
            ok(())
        }
        // Sender-generated link previews (#1987).
        "fetch_link_preview" => {
            let url: String = arg(&args, "url")?;
            ok(crate::commands::link_preview::fetch_link_preview(url, &state()?).await?)
        }
        // Device-local message retention (#2292): stored in this device's DB only, never synced.
        "get_message_retention" => {
            ok(crate::commands::messages::get_message_retention(&state()?).await?)
        }
        "set_message_retention" => {
            let days: i64 = arg(&args, "days")?;
            crate::commands::messages::set_message_retention(days, &state()?).await?;
            ok(())
        }
        "get_link_previews_enabled" => {
            ok(crate::commands::link_preview::get_link_previews_enabled(&state()?).await?)
        }
        "set_link_previews_enabled" => {
            let enabled: bool = arg(&args, "enabled")?;
            crate::commands::link_preview::set_link_previews_enabled(enabled, &state()?).await?;
            ok(())
        }
        // Release a staged thumbnail the composer no longer needs (#1987).
        "discard_staged_attachment" => {
            let staged_id: String = arg(&args, "stagedId")?;
            ok(crate::commands::staging::discard_staged(&staged_id))
        }
        "delete_message" => {
            let message_id: String = arg(&args, "messageId")?;
            let user_id: String = arg(&args, "userId")?;
            messages::delete_message(message_id, user_id, &state()?).await?;
            ok(())
        }
        "ingest_dm_envelopes" => {
            let user_id: String = arg(&args, "userId")?;
            let dm_channel_id: String = arg(&args, "dmChannelId")?;
            ok(messages::ingest_dm_envelopes(user_id, dm_channel_id, &state()?).await?)
        }

        // Device-local (#854); no DS endpoint backs these.
        "list_saved_messages" => ok(bookmarks::list_saved_messages(&state()?).await?),
        "toggle_saved_message" => {
            let message_id: String = arg(&args, "messageId")?;
            ok(bookmarks::toggle_saved_message(message_id, &state()?).await?)
        }
        "unsave_message" => {
            let message_id: String = arg(&args, "messageId")?;
            ok(bookmarks::unsave_message(message_id, &state()?).await?)
        }
        "resolve_message_permalink" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let message_id: String = arg(&args, "messageId")?;
            ok(bookmarks::resolve_message_permalink(conversation_id, message_id, &state()?)
                .await?)
        }

        // Device-local (#1894): the poster decoded for a video whose sender sent no `pv`.
        "get_local_video_poster" => {
            let content_hash: String = arg(&args, "contentHash")?;
            ok(crate::commands::poster::get_local_video_poster(content_hash, &state()?).await?)
        }
        "save_local_video_poster" => {
            let content_hash: String = arg(&args, "contentHash")?;
            let frame: String = arg(&args, "frame")?;
            ok(
                crate::commands::poster::save_local_video_poster(content_hash, frame, &state()?)
                    .await?,
            )
        }

        // #856: no "save as" in a sandbox, so the archive is zipped for the share sheet.
        "export_archive" => {
            let path: String = arg(&args, "path")?;
            let conversation_id: Option<String> = arg_opt(&args, "conversationId")?;
            let path = path.strip_prefix("file://").unwrap_or(&path).to_string();
            ok(crate::commands::export::export_archive(path, conversation_id, &state()?).await?)
        }
        "fetch_export_attachments" => {
            let files_dir: String = arg(&args, "filesDir")?;
            let attachments: Vec<crate::commands::export::MissingAttachment> =
                arg(&args, "attachments")?;
            let files_dir = files_dir.strip_prefix("file://").unwrap_or(&files_dir).to_string();
            ok(crate::commands::export_fetch::fetch_export_attachments(
                files_dir,
                attachments,
                &state()?,
            )
            .await?)
        }
        "bundle_export" => {
            let path: String = arg(&args, "path")?;
            let path = path.strip_prefix("file://").unwrap_or(&path);
            let zip = crate::commands::export::bundle_archive(std::path::Path::new(path))?;
            ok(format!("file://{}", zip.display()))
        }

        "pin_message" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let message_id: String = arg(&args, "messageId")?;
            let user_id: String = arg(&args, "userId")?;
            pinned_messages::pin_message(conversation_id, message_id, user_id, &state()?).await?;
            ok(())
        }
        "unpin_message" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let message_id: String = arg(&args, "messageId")?;
            let user_id: String = arg(&args, "userId")?;
            pinned_messages::unpin_message(conversation_id, message_id, user_id, &state()?)
                .await?;
            ok(())
        }
        "list_pinned_messages" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let user_id: String = arg(&args, "userId")?;
            ok(pinned_messages::list_pinned_messages(conversation_id, user_id, &state()?).await?)
        }

        "get_vault_messages" => {
            let user_id: String = arg(&args, "userId")?;
            ok(vault::get_vault_messages(user_id, &state()?).await?)
        }
        // Durable (#2100): `messageId` makes a repeat save once; files go through the queue.
        "send_vault_message" => {
            let user_id: String = arg(&args, "userId")?;
            let content: String = arg(&args, "content")?;
            let message_id: Option<String> = arg_opt(&args, "messageId")?;
            // Expo hands out `file://` URIs; the core reads bare paths.
            let attachments: Vec<messages::OutgoingAttachment> =
                bare_paths(arg_opt::<Vec<messages::OutgoingAttachment>>(&args, "attachments")?);
            ok(vault::send_vault_message_with(user_id, message_id, content, attachments, &state()?).await?)
        }
        "retry_vault_message" => {
            let id: String = arg(&args, "id")?;
            let user_id: String = arg(&args, "userId")?;
            ok(messages::vault_queue::retry_vault_message(id, user_id, &state()?).await?)
        }
        "discard_unsent_vault_message" => {
            let id: String = arg(&args, "id")?;
            ok(messages::vault_queue::discard_unsent_vault_message(id, &state()?).await?)
        }
        "edit_vault_message" => {
            let id: String = arg(&args, "id")?;
            let new_content: String = arg(&args, "newContent")?;
            let user_id: String = arg(&args, "userId")?;
            ok(vault::edit_vault_message(id, new_content, user_id, &state()?).await?)
        }
        "set_vault_message_pinned" => {
            let id: String = arg(&args, "id")?;
            let pinned: bool = arg(&args, "pinned")?;
            let user_id: String = arg(&args, "userId")?;
            ok(vault::set_vault_message_pinned(id, pinned, user_id, &state()?).await?)
        }
        "delete_vault_message" => {
            let id: String = arg(&args, "id")?;
            let user_id: String = arg(&args, "userId")?;
            vault::delete_vault_message(id, user_id, &state()?).await?;
            ok(())
        }

        "list_dm_channels" => {
            let user_id: String = arg(&args, "userId")?;
            ok(dm::list_dm_channels(user_id, &state()?).await?)
        }
        "search_messages" => {
            let q: String = arg(&args, "query")?;
            let conversation_id: Option<String> = arg_opt(&args, "conversationId")?;
            let group_id: Option<String> = arg_opt(&args, "groupId")?;
            let sort: Option<messages::SearchSort> = arg_opt(&args, "sort")?;
            let limit: Option<i64> = arg_opt(&args, "limit")?;
            let cursor: Option<messages::SearchCursor> = arg_opt(&args, "cursor")?;
            ok(messages::search_messages(q, conversation_id, group_id, sort, limit, cursor, &state()?).await?)
        }
        "rebuild_search_index" => {
            messages::rebuild_search_index(&state()?).await?;
            ok(())
        }
        "read_messages_around" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let message_id: String = arg(&args, "messageId")?;
            let limit: Option<i64> = arg_opt(&args, "limit")?;
            ok(messages::read_messages_around(conversation_id, message_id, limit, &state()?).await?)
        }
        "read_messages_after" => {
            let conversation_id: String = arg(&args, "conversationId")?;
            let cursor: messages::MessageCursor = arg(&args, "cursor")?;
            let limit: Option<i64> = arg_opt(&args, "limit")?;
            ok(messages::read_messages_after(conversation_id, cursor, limit, &state()?).await?)
        }

        "block_user" => {
            let blocker_id: String = arg(&args, "blockerId")?;
            let blocked_id: String = arg(&args, "blockedId")?;
            blocks::block_user(blocker_id, blocked_id, &state()?).await?;
            ok(())
        }
        "report_user" => {
            let reported_id: String = arg(&args, "reportedId")?;
            let reason: String = arg(&args, "reason")?;
            let conversation_id: Option<String> = arg_opt(&args, "conversationId")?;
            let message_id: Option<String> = arg_opt(&args, "messageId")?;
            let also_block: bool = arg_opt(&args, "alsoBlock")?.unwrap_or(false);
            blocks::report_user(reported_id, reason, conversation_id, message_id, also_block, &state()?).await?;
            ok(())
        }
        "unblock_user" => {
            let blocker_id: String = arg(&args, "blockerId")?;
            let blocked_id: String = arg(&args, "blockedId")?;
            blocks::unblock_user(blocker_id, blocked_id, &state()?).await?;
            ok(())
        }
        "list_blocked_users" => {
            let user_id: String = arg(&args, "userId")?;
            ok(blocks::list_blocked_users(user_id, &state()?).await?)
        }

        "get_safety_number" => {
            let my_user_id: String = arg(&args, "myUserId")?;
            let peer_user_id: String = arg(&args, "peerUserId")?;
            ok(safety::get_safety_number(my_user_id, peer_user_id, &state()?).await?)
        }
        "set_contact_verified" => {
            let peer_user_id: String = arg(&args, "peerUserId")?;
            let verified: bool = arg(&args, "verified")?;
            safety::set_contact_verified(peer_user_id, verified, &state()?).await?;
            ok(())
        }
        "list_peer_verifications" => ok(safety::list_peer_verifications(&state()?).await?),
        // The account-key line on a peer's profile (#330, #2114): advisory, never blocking.
        "audit_peer_account_key" => {
            let peer_user_id: String = arg(&args, "peerUserId")?;
            ok(crate::commands::transparency::audit_peer_account_key(&state()?, peer_user_id)
                .await?)
        }
        // Security -> This build (#2480): desktop's check, for what a phone runs (its OTA bundle).
        "verify_own_build" => {
            let build: crate::commands::transparency::MobileBuild = arg(&args, "build")?;
            ok(crate::commands::transparency::verify_mobile_build(&state()?, build).await?)
        }
        // The own-key line on Security (#330, #2476): advisory, never blocking.
        "self_audit_account_key" => {
            let my_user_id: String = arg(&args, "myUserId")?;
            ok(crate::commands::transparency::self_audit_account_key(&state()?, my_user_id)
                .await?)
        }
        "list_key_change_notices" => {
            let peer_user_ids: Vec<String> = arg(&args, "peerUserIds")?;
            ok(safety::list_key_change_notices(peer_user_ids, &state()?).await?)
        }
        "refresh_verifications" => {
            let user_id: String = arg(&args, "userId")?;
            ok(crate::commands::verification_sync::refresh_verifications(user_id, &state()?)
                .await?)
        }

        "list_dm_requests" => {
            let user_id: String = arg(&args, "userId")?;
            ok(dm::list_dm_requests(user_id, &state()?).await?)
        }
        "get_dm_channel" => {
            let dm_channel_id: String = arg(&args, "dmChannelId")?;
            ok(dm::get_dm_channel(dm_channel_id, &state()?).await?)
        }
        "leave_dm_channel" => {
            let dm_channel_id: String = arg(&args, "dmChannelId")?;
            let user_id: String = arg(&args, "userId")?;
            dm::leave_dm_channel(dm_channel_id, user_id, &state()?).await?;
            ok(())
        }
        "accept_dm_request" => {
            let dm_channel_id: String = arg(&args, "dmChannelId")?;
            let user_id: String = arg(&args, "userId")?;
            dm::accept_dm_request(dm_channel_id, user_id, &state()?).await?;
            ok(())
        }
        "create_dm_channel" => {
            let creator_id: String = arg(&args, "creatorId")?;
            let member_ids: Vec<String> = arg(&args, "memberIds")?;
            ok(dm::create_dm_channel(creator_id, member_ids, &state()?).await?)
        }

        // Expo push token, so senders can wake the app with a content-free push.
        "register_push_token" => {
            let user_id: String = arg(&args, "userId")?;
            let token: String = arg(&args, "token")?;
            let platform: String = arg(&args, "platform")?;
            // #1599: optional, so an older JS bundle (OTA) keeps registering with none.
            let caps: Vec<String> = arg_opt(&args, "caps")?.unwrap_or_default();
            // #2219: optional for the same reason; without it the DS keeps #1090's device rule.
            let install_secret: Option<String> = arg_opt(&args, "installSecret")?;
            crate::commands::push::register_push_token(
                user_id,
                token,
                platform,
                caps,
                install_secret,
                &state()?,
            )
            .await?;
            ok(())
        }

        // #2219: a fresh install secret; the app keeps it beside its push token.
        "new_push_install_secret" => ok(crate::commands::push::new_push_install_secret()),

        // #1122: resolve the opaque push handle. Null when unknown, expired or not ours.
        "resolve_push_handle" => {
            let handle: String = arg(&args, "handle")?;
            // #2531: `messageId` for a reaction, `isDm` whenever the DS says.
            let resolved = crate::commands::push::resolve_push_handle_full(handle, &state()?).await?;
            ok(resolved.as_ref().map(crate::commands::push::resolved_json))
        }

        // #1508: which of the tray's notifications were read since on any
        // device. Asked on foreground/unlock, so a phone that missed the
        // silent dismissal push clears them anyway.
        "dismissed_push_handles" => {
            let user_id: String = arg(&args, "userId")?;
            let handles: Vec<String> = arg(&args, "handles")?;
            ok(crate::commands::push::dismissed_push_handles(user_id, handles, &state()?).await?)
        }

        // Returns `{token, url}`; the DS mints both, so the SFU URL is not baked into the bundle (#393).
        "get_livekit_token" => {
            let room: String = arg(&args, "room")?;
            let st = state()?;
            let (token, url) =
                crate::commands::mls::ds_livekit_token(&st, &room, "realtime").await?;
            ok(serde_json::json!({ "token": token, "url": url }))
        }

        // #1635: who published a data packet. Participants are per-room DS
        // pseudonyms (#836), so the JS data channel resolves them here, the
        // way desktop's realtime loop does. Unresolvable ones are left out.
        "resolve_livekit_identities" => {
            let room: String = arg(&args, "room")?;
            let identities: Vec<String> = arg(&args, "identities")?;
            let st = state()?;
            let resolved =
                crate::commands::mls::ds_livekit_identities(&st, &room, identities).await?;
            ok(resolved
                .into_iter()
                .map(|r| {
                    serde_json::json!({
                        "identity": r.identity,
                        "userId": r.user_id,
                        "username": if r.name.is_empty() { None } else { Some(r.name) },
                    })
                })
                .collect::<Vec<_>>())
        }

        // #2059: the users a room's participants show, for mobile's presence dots. #2110:
        // `inactive` lists the identities whose `active` attribute is "0"; missing = none.
        "livekit_room_presence" => {
            let room: String = arg(&args, "room")?;
            let identities: Vec<String> = arg(&args, "identities")?;
            let inactive: Vec<String> = arg_opt(&args, "inactive")?.unwrap_or_default();
            let st = state()?;
            ok(crate::commands::livekit_roster::room_presence(&st, &room, &identities, &inactive)
                .await?)
        }

        "list_usable_emoji" => {
            let user_id: String = arg(&args, "userId")?;
            ok(emoji::list_usable_emoji(user_id, &state()?).await?)
        }
        "list_group_emoji" => {
            let group_id: String = arg(&args, "groupId")?;
            let requester_id: String = arg(&args, "requesterId")?;
            ok(emoji::list_group_emoji(group_id, requester_id, &state()?).await?)
        }
        "upload_group_emoji" => {
            let group_id: String = arg(&args, "groupId")?;
            let shortcode: String = arg(&args, "shortcode")?;
            let path: String = arg(&args, "path")?;
            // Strip `file://` to a bare path.
            let path = path.strip_prefix("file://").unwrap_or(&path).to_string();
            ok(emoji::upload_group_emoji(group_id, shortcode, path, &state()?).await?)
        }
        "remove_group_emoji" => {
            let group_id: String = arg(&args, "groupId")?;
            let shortcode: String = arg(&args, "shortcode")?;
            emoji::remove_group_emoji(group_id, shortcode, &state()?).await?;
            ok(())
        }
        // No loopback server on mobile: write the hash-verified emoji to a sandbox file and return `file://`.
        "get_emoji_path" => {
            let content_hash: String = arg(&args, "contentHash")?;
            let dest_dir: String = arg(&args, "destDir")?;
            let dir = dest_dir.strip_prefix("file://").unwrap_or(&dest_dir);
            let (bytes, _content_type) =
                emoji::download_verified_emoji(&content_hash, &state()?).await?;
            crate::private_fs::create_dir_all(std::path::Path::new(dir))
                .map_err(|e| BridgeError::Bridge(format!("create emoji dir: {e}")))?;
            let path = std::path::Path::new(dir).join(&content_hash);
            crate::private_fs::write_async(&path, bytes)
                .await
                .map_err(|e| BridgeError::Bridge(format!("write emoji file: {e}")))?;
            ok(format!("file://{}", path.display()))
        }

        // No loopback server on mobile: decrypt to a sandbox file; the JS side unlinks it on last
        // release. From the encrypted on-disk cache when it holds the file (#2166).
        "get_media_path" => {
            let r2_key: String = arg(&args, "r2Key")?;
            let content_hash: String = arg(&args, "contentHash")?;
            let sha256: String = arg(&args, "sha256")?;
            let key_scope: crate::commands::r2::AttachmentKeyScope = arg(&args, "keyScope")?;
            let content_type: String = arg(&args, "contentType").unwrap_or_default();
            let dest_dir: String = arg(&args, "destDir")?;
            let dir = dest_dir.strip_prefix("file://").unwrap_or(&dest_dir);
            crate::private_fs::create_dir_all(std::path::Path::new(dir))
                .map_err(|e| BridgeError::Bridge(format!("create media dir: {e}")))?;
            let path = std::path::Path::new(dir).join(&content_hash);
            // This failure renders as "Image unavailable", so log the reason to diagnostics.
            match crate::commands::r2::media_to_file(
                r2_key,
                content_hash.clone(),
                &content_type,
                sha256,
                key_scope,
                &path,
                &state()?,
            )
            .await
            {
                Ok(from_cache) => {
                    crate::diag!("[media] get_media_path: {}", if from_cache { "from the cache" } else { "downloaded" });
                    ok(format!("file://{}", path.display()))
                }
                Err(e) => {
                    crate::diag!("[media] get_media_path {content_hash} failed: {e}");
                    Err(e.into())
                }
            }
        }

        _ => Err(BridgeError::Bridge(format!(
            "unknown command: {cmd} (add it to pollis-core/src/bridge.rs)"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Distinguishes "the dispatcher has an arm for this name" from "it fell
    /// through to the unknown-command default". These tests never call
    /// `init_pollis`, so a registered arm fails with the not-initialized
    /// error (or an arg error for arms that parse args first) — anything but
    /// the unknown-command message — which pins arm registration without
    /// needing a live AppState.
    async fn is_registered(cmd: &str) -> bool {
        match invoke(cmd.to_string(), "{}".to_string()).await {
            Ok(_) => true,
            Err(BridgeError::Bridge(msg)) => !msg.starts_with("unknown command:"),
        }
    }

    #[tokio::test]
    async fn new_parity_arms_are_registered() {
        for cmd in [
            "create_group_invite_link",
            "list_group_invite_links",
            // #2100
            "share_targets",
            "share_enqueue",
            "share_deliver",
            // #1611
            "check_client_policy",
            "get_client_policy_status",
            // #2469
            "ds_status",
            "peek_client_policy",
            "set_client_policy_override",
            // #2399
            "get_server",
            "choose_server",
            "use_pollis_cloud",
            // #2401
            "parse_join_link",
            "join_server",
            "revoke_group_invite_link",
            "redeem_group_invite_link",
            // #1972
            "preview_group_invite_link",
            "list_saved_messages",
            "toggle_saved_message",
            "unsave_message",
            "resolve_message_permalink",
            // #1894
            "get_local_video_poster",
            "save_local_video_poster",
            "list_usable_emoji",
            "list_group_emoji",
            "upload_group_emoji",
            "remove_group_emoji",
            "get_emoji_path",
            "get_conversation_receipts",
            "mark_messages_read",
            "read_thread_messages",
            "list_thread_summaries",
            "read_channel_messages",
            "read_dm_messages",
            "read_last_messages",
            "get_unread_counts",
            "mark_conversation_read",
            "refresh_read_cursors",
            // #2482
            "refresh_verifications",
            "list_security_events",
            "delete_account",
            "wipe_local_data",
            "new_message_id",
            "retry_message",
            "discard_unsent_message",
            "flush_outbox",
            "pin_message",
            "unpin_message",
            "list_pinned_messages",
            "get_vault_messages",
            "send_vault_message",
            "retry_vault_message",
            "discard_unsent_vault_message",
            "edit_vault_message",
            "set_vault_message_pinned",
            "delete_vault_message",
            "export_archive",
            "fetch_export_attachments",
            "bundle_export",
            "dismissed_push_handles",
            // #1735
            "list_history_transfer_sources",
            "request_history_transfer",
            "list_pending_history_transfer_requests",
            "approve_history_transfer",
            "decline_history_transfer",
            "list_history_transfers",
            "run_history_transfer",
            "await_history_transfer",
            "cancel_history_transfer",
            // #1635
            "resolve_livekit_identities",
            // #2059
            "livekit_room_presence",
            "get_user_profiles",
            "get_avatar_path",
            "upload_avatar",
            "remove_avatar",
            // #2003
            "upload_avatar_image",
            "list_group_aliases",
            "list_my_aliases",
            "set_group_alias",
            "reset_group_alias",
            // #294
            "list_group_roles",
            "create_group_role",
            "update_group_role",
            "delete_group_role",
            "set_group_role_members",
            // #2031
            "create_channel_category",
            "rename_channel_category",
            "delete_channel_category",
            "move_channel_category",
            "move_channel",
            // #1809
            "await_enrollment_approval",
            // #1182
            "list_group_bots",
            "get_bot",
            "preview_bot_pairing",
            "create_bot",
            "add_bot_host",
            "revoke_bot_host",
            "delete_bot",
            // #2005
            "get_bot_app",
            "approve_bot_app",
            "list_group_apps",
            // #1180
            "move_sources",
            "discord_move_begin",
            "discord_move_begin_new_group",
            "discord_move_complete",
            "discord_move_preview",
            "discord_move_configure",
            "discord_move_status",
            "discord_move_remind",
            "discord_move_undo",
            "discord_move_finish",
            "imported_authors",
            "assign_imported_author",
            // #2465
            "discord_claim_begin",
            "discord_claim_pickup",
            "discord_claim_cancel",
            "discord_claims",
            "discord_claim_withdraw",
            // #2018
            "list_group_commands",
            "send_command_request",
        ] {
            assert!(is_registered(cmd).await, "no bridge arm for {cmd}");
        }
    }

    /// The unread arms (#1422) take the same camelCase args as the Tauri
    /// commands desktop calls, so mobile's `useUnread` sends what desktop's
    /// does. Args parse before `state()`, so a missing one names itself.
    #[tokio::test]
    async fn unread_arms_take_the_desktop_arg_names() {
        async fn missing(cmd: &str, args: &str) -> String {
            match invoke(cmd.to_string(), args.to_string()).await {
                Ok(_) => panic!("{cmd} should fail without its args"),
                Err(BridgeError::Bridge(msg)) => msg,
            }
        }
        assert_eq!(missing("get_unread_counts", "{}").await, "missing arg: userId");
        assert_eq!(missing("refresh_read_cursors", "{}").await, "missing arg: userId");
        assert_eq!(missing("refresh_verifications", "{}").await, "missing arg: userId");
        assert_eq!(
            missing("mark_conversation_read", "{}").await,
            "missing arg: conversationId"
        );
        assert_eq!(
            missing("mark_conversation_read", r#"{"conversationId":"c1"}"#).await,
            "missing arg: userId"
        );
    }

    /// The bot arms (#1182) take desktop's camelCase arg names.
    #[tokio::test]
    async fn bot_arms_take_the_desktop_arg_names() {
        async fn missing(cmd: &str, args: &str) -> String {
            match invoke(cmd.to_string(), args.to_string()).await {
                Ok(_) => panic!("{cmd} should fail without its args"),
                Err(BridgeError::Bridge(msg)) => msg,
            }
        }
        assert_eq!(missing("list_group_bots", "{}").await, "missing arg: groupId");
        assert_eq!(missing("get_bot", "{}").await, "missing arg: botUserId");
        assert_eq!(missing("preview_bot_pairing", r#"{"groupId":"g"}"#).await, "missing arg: code");
        assert_eq!(missing("create_bot", r#"{"groupId":"g","code":"c"}"#).await, "missing arg: input");
        assert_eq!(missing("add_bot_host", r#"{"botUserId":"b"}"#).await, "missing arg: code");
        assert_eq!(missing("revoke_bot_host", r#"{"botUserId":"b"}"#).await, "missing arg: deviceId");
        assert_eq!(missing("delete_bot", "{}").await, "missing arg: botUserId");
        assert_eq!(missing("list_group_commands", "{}").await, "missing arg: groupId");
        assert_eq!(
            missing("send_command_request", r#"{"groupId":"g","channelId":"c","botUserId":"b","command":"x"}"#).await,
            "missing arg: args"
        );
    }

    #[tokio::test]
    async fn unknown_command_still_falls_through() {
        assert!(!is_registered("definitely_not_a_command").await);
    }
}
