//! End-to-end integration harness for Pollis.
//!
//! Clients hold no DB handle (#987); [`writable_remote`] / [`writable_log`] are the DS's, for server-side state only.
//!
//! Run with:
//! ```
//! cargo test --features test-harness --test flows
//! ```
//!
//! No shared Turso: an intermittent failure here is a real race, never DB contention (#832).

use std::sync::Arc;

use pollis_lib::commands::auth::UserProfile;
use pollis_lib::config::Config;
use pollis_delivery::db::Db;
use pollis_lib::keystore::{InMemoryKeystore, Keystore};
use pollis_lib::state::AppState;
use pollis_lib::test_harness::{
    bootstrap_log_schema, bootstrap_schema, build_client_app, drop_log_tables_from_main, invoke,
    wipe_remote,
};
use serde_json::json;
use tauri::test::MockRuntime;
use tauri::{App, WebviewWindow};
use tokio::sync::OnceCell;

pub(crate) const DEV_OTP: &str = "000000";
/// Fixed PIN so every harness client has its DB open after signup.
pub(crate) const TEST_PIN: &str = "0000";

/// Process-wide shared backend; tests run serially or the wipe would race.
pub(crate) struct TestWorld {
    /// Main DB, including the `user_device` auth lookups.
    pub(crate) remote: Arc<Db>,
    /// Commit-log DB, a separate file so a misrouted query fails with "no such table" (#420).
    pub(crate) log: Arc<Db>,
    pub(crate) config: Config,
}

static WORLD: OnceCell<TestWorld> = OnceCell::const_new();

pub(crate) async fn world() -> &'static TestWorld {
    WORLD
        .get_or_init(|| async {
            let mut config = Config::for_test().expect("Config::for_test");
            // libsql's sqlite3 serves this process, so client DBs are unencrypted (`linked_sqlite.rs`, #2233).
            pollis_core::db::local::allow_unencrypted_local_db_for_test_harness(true);

            // Process-unique, so stale DB files can't leak between runs.
            let path = data_dir();
            // Not `std::env::set_var`: mutating the env with other threads running is a data race (#923).
            pollis_core::db::local::set_data_dir(path);

            let remote_db_path = path.join("test_turso.db");
            let remote = Arc::new(
                Db::connect_local(remote_db_path.to_str().expect("utf-8 path"))
                    .await
                    .expect("connect local libsql"),
            );

            bootstrap_schema(&remote.conn().await.expect("main conn"))
                .await
                .expect("bootstrap test turso schema");

            // A second file, so a misrouted control-plane query fails loudly.
            let log_db_path = path.join("test_log.db");
            let log = Arc::new(
                Db::connect_local(log_db_path.to_str().expect("utf-8 path"))
                    .await
                    .expect("connect local log libsql"),
            );
            bootstrap_log_schema(&log.conn().await.expect("log conn"))
                .await
                .expect("bootstrap log db schema");
            // Drop the baseline's MLS tables from main so stray access fails loudly.
            drop_log_tables_from_main(&remote.conn().await.expect("main conn"))
                .await
                .expect("drop log tables from main");

            // An in-process R2 (#2109): attachments take their real presign/PUT/GET path.
            let r2_url = crate::fake_r2::spawn();
            config.r2_endpoint = r2_url.clone();
            config.r2_public_url = r2_url.clone();

            // The real DS gets the harness's own handles: two `Database`s on one file don't share WAL writes promptly.
            let delivery_url = spawn_in_process_delivery(remote.clone(), log.clone(), &r2_url).await;
            config.pollis_delivery_url = Some(delivery_url);

            TestWorld { remote, log, config }
        })
        .await
}

/// Names the harness's data dir in TMPDIR, followed by the owning pid (#2215).
const DATA_DIR_PREFIX: &str = "pollis-flows-";

/// The process's data dir, removed by [`remove_data_dir`] when the process exits.
static DATA_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// The process's data dir (a run leaves ~2.6 GB in it, #2215), created on first use.
/// Kept for the process, since dropping it mid-test would delete open DBs, and removed
/// at exit, failed or panicked tests included: libtest catches a test's panic and
/// returns or `exit`s, and both run `atexit` handlers. A run that dies without exiting
/// (SIGKILL, Ctrl-C) leaves its dir, and the next run's [`sweep_dead_runs`] removes it.
pub(crate) fn data_dir() -> &'static std::path::Path {
    DATA_DIR.get_or_init(|| {
        let tmp = std::env::temp_dir();
        sweep_dead_runs(&tmp);
        let path = tempfile::Builder::new()
            .prefix(&format!("{DATA_DIR_PREFIX}{}-", std::process::id()))
            .tempdir_in(&tmp)
            .expect("tempdir")
            .keep();
        // SAFETY: registers a plain `extern "C" fn` that only reads a set `OnceLock`.
        unsafe {
            libc::atexit(remove_data_dir);
        }
        path
    })
}

extern "C" fn remove_data_dir() {
    if let Some(path) = DATA_DIR.get() {
        // A background thread can still be writing a file into it, so retry a few times.
        for _ in 0..5 {
            if std::fs::remove_dir_all(path).is_ok() || !path.exists() {
                return;
            }
        }
        eprintln!("[harness] could not remove {}", path.display());
    }
}

/// Removes every harness data dir in `tmp` whose owning process is gone.
fn sweep_dead_runs(tmp: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(DATA_DIR_PREFIX))
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if !pid_is_alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// `kill(pid, 0)` probes without signalling; EPERM means alive but someone else's.
fn pid_is_alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 performs only the existence and permission check.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// One-shot fault menu for the in-process Delivery Service.
/// SAFETY / SCOPE: every fault lives in the HARNESS layer (this file), NEVER in
/// `pollis-delivery`. Production commit semantics stay untouched — the real
/// client code path runs against a DS that behaves exactly as prod plus the one
/// injected perturbation. `DropWelcome` is realized by clearing the Welcomes off
/// the parsed body *before* `submit_commit` (so they're simply never persisted),
/// not by patching the delivery crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DsFault {
    /// Lands, then the success response becomes a 500 (#411). The client must adopt its commit.
    DropResponse,
    /// Same mechanism as [`DsFault::DropResponse`]; recovery is `our_commit_is_canonical`.
    Fail500PostWrite,
    /// 500 with nothing persisted; a resubmit succeeds.
    Fail500PreWrite,
    /// Commit + GroupInfo land but this add's Welcomes don't; recovery is external-join.
    DropWelcome,

    // Message path (#1524). A "timeout" is a 504: the client sets no timeout of its own.
    /// A send or edit lands, then the answer is lost.
    SendLandsThenTimesOut,
    /// A message send or edit times out before the DS stores anything.
    SendTimesOutUnlanded,
    /// The envelope list arrives, then the commit fetch times out.
    CatchUpTimesOutMidway,
    /// Everything decrypts, then the cursor report times out. Only a pass against a DS that
    /// predates carried cursors (#2160) still posts one.
    WatermarkTimesOut,
    /// A catch-up read (which carries the owed cursors, #2160) lands, then its answer is lost:
    /// the cursors moved on the DS, the client still owes them and sends them again.
    CatchUpLandsThenTimesOut,
    /// #1735: one device-list read fails with a 503 (a transient DS error).
    DevicesReadUnavailable,
    /// #1735: a history-transfer request lands, then its answer is lost (504).
    TransferRequestLandsThenTimesOut,
    /// #1735: a history-transfer acceptance lands, then its answer is lost (504).
    TransferAcceptLandsThenTimesOut,
    /// #1735: a history-transfer request times out before the DS stores it (504).
    TransferRequestTimesOutUnlanded,
    /// #1735: one transfer status answer is a moment old (ack and stored one behind).
    TransferStatusStaleByOne,
    /// #1735: one chunk upload is answered 409 "not contiguous" (the old pre-check race).
    TransferPutNotContiguous,
    /// #2259: sign-out's push-token release fails with a 503 before the DS stores anything.
    PushReleaseUnavailable,
}

impl DsFault {
    pub(crate) const MESSAGE_PATH: [DsFault; 4] = [
        DsFault::SendLandsThenTimesOut,
        DsFault::SendTimesOutUnlanded,
        DsFault::CatchUpTimesOutMidway,
        DsFault::WatermarkTimesOut,
    ];
}

/// The armed one-shot fault; only locked across non-await sections.
pub(crate) static NEXT_DS_FAULT: std::sync::Mutex<Option<DsFault>> =
    std::sync::Mutex::new(None);

/// The next client parked at an armed rendezvous point, or a panic naming `what` after 30 s.
pub(crate) async fn parked_at(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<pollis_core::commands::mls::rendezvous::Release>,
    what: &str,
) -> pollis_core::commands::mls::rendezvous::Release {
    tokio::time::timeout(std::time::Duration::from_secs(30), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("{what}"))
        .expect("rendezvous closed")
}

/// One-shot: consumed the first time it applies.
pub(crate) fn arm_ds_fault(fault: DsFault) {
    *NEXT_DS_FAULT.lock().expect("NEXT_DS_FAULT poisoned") = Some(fault);
}

/// Force-disarm; the fuzzer calls it per case so nothing bleeds across cases.
pub(crate) fn clear_ds_fault() {
    *NEXT_DS_FAULT.lock().expect("NEXT_DS_FAULT poisoned") = None;
}

fn peek_ds_fault() -> Option<DsFault> {
    *NEXT_DS_FAULT.lock().expect("NEXT_DS_FAULT poisoned")
}

fn take_ds_fault() -> Option<DsFault> {
    NEXT_DS_FAULT
        .lock()
        .expect("NEXT_DS_FAULT poisoned")
        .take()
}

/// True iff a fault is still armed, to prove it fired exactly once.
pub(crate) fn ds_fault_armed() -> bool {
    peek_ds_fault().is_some()
}

/// #1851: while set, the in-process DS models one that does NOT run the leaf
/// checks (`pollis_delivery::leaf_cert`): `/v1/commits` stores uncertified
/// leaves and `/v1/key-packages/claim` serves whatever is in the table. Lets
/// the cross-signing flows prove the CLIENT's checks hold on their own, since
/// the DS is outside the trust boundary.
static DS_SKIPS_CLAIM_CHECK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static DS_SKIPS_COMMIT_CHECK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Make the in-process DS skip (`true`) or run (`false`) all its leaf checks.
pub(crate) fn set_ds_skips_leaf_checks(skip: bool) {
    set_ds_skips_claim_check(skip);
    DS_SKIPS_COMMIT_CHECK.store(skip, std::sync::atomic::Ordering::SeqCst);
}

/// Only the claim-time check: the DS serves forgeries but still checks commits.
pub(crate) fn set_ds_skips_claim_check(skip: bool) {
    DS_SKIPS_CLAIM_CHECK.store(skip, std::sync::atomic::Ordering::SeqCst);
}

fn leaf_check(skip: &std::sync::atomic::AtomicBool) -> pollis_delivery::leaf_cert::LeafCheck {
    if skip.load(std::sync::atomic::Ordering::SeqCst) {
        pollis_delivery::leaf_cert::LeafCheck::Skip
    } else {
        pollis_delivery::leaf_cert::LeafCheck::Enforce
    }
}

/// `/v1/key-packages/claim`, mirroring the real handler with the leaf check
/// selectable ([`set_ds_skips_leaf_checks`]).
async fn delivery_claim(
    axum::extract::State(state): axum::extract::State<DsState>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use pollis_delivery::devices::{
        apply_claim_key_package_with, claim_outcome_response, ClaimKeyPackageBody,
    };
    let claimer = match ds_auth(&state.main, &method, &uri, &headers, &body).await {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let parsed: ClaimKeyPackageBody = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(_) => return ds_bad_request(),
    };
    let conn = match state.main.conn().await {
        Ok(c) => c,
        Err(e) => return ds_internal_error(format!("conn: {e}")),
    };
    match apply_claim_key_package_with(&conn, Some(&claimer), &parsed, leaf_check(&DS_SKIPS_CLAIM_CHECK)).await {
        Ok(outcome) => claim_outcome_response::<ClaimKeyPackageBody>(outcome),
        Err(e) => ds_internal_error(format!("claim: {e}")),
    }
}

/// State for the harness-served endpoints: the fault-injecting `/v1/commits`
/// override and the `/v1/key-packages/claim` override.
#[derive(Clone)]
struct DsState {
    main: Arc<Db>,
    log: Arc<Db>,
}

/// Verify the device signature over the RAW body against MAIN; auth is always on.
async fn ds_auth(
    remote: &Db,
    method: &axum::http::Method,
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
    body: &axum::body::Bytes,
) -> Result<String, axum::response::Response> {
    use axum::response::IntoResponse;
    let conn = remote.conn().await.map_err(|e| {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            format!("conn: {e}"),
        )
            .into_response()
    })?;
    pollis_delivery::auth::verify_request(
        &conn,
        headers,
        method.as_str(),
        uri.path(),
        body,
        pollis_delivery::util::now_unix() as i64,
    )
    .await
    .map_err(|rej| rej.into_response())
}

fn ds_internal_error(msg: String) -> axum::response::Response {
    use axum::response::IntoResponse;
    (axum::http::StatusCode::INTERNAL_SERVER_ERROR, msg).into_response()
}

fn ds_bad_request() -> axum::response::Response {
    use axum::response::IntoResponse;
    (axum::http::StatusCode::BAD_REQUEST, "invalid body").into_response()
}

/// `/v1/commits`, mirroring the real handler plus harness-only fault injection.
async fn delivery_submit(
    axum::extract::State(state): axum::extract::State<DsState>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use pollis_delivery::commit::{SubmitBody, SubmitResponse};

    let authed = match ds_auth(&state.main, &method, &uri, &headers, &body).await {
        Ok(u) => u,
        Err(resp) => return resp,
    };

    let mut parsed: SubmitBody = match serde_json::from_slice(&body) {
        Ok(b) => b,
        Err(_) => return ds_bad_request(),
    };

    if parsed.sender_id != authed {
        return pollis_delivery::error::AuthRejection::Forbidden.into_response();
    }

    // Pre-write faults: peek, then take only where the fault applies.
    match peek_ds_fault() {
        Some(DsFault::Fail500PreWrite) => {
            take_ds_fault();
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "simulated pre-write failure (test fault injection)",
            )
                .into_response();
        }
        Some(DsFault::DropWelcome) => {
            take_ds_fault();
            // Cleared Welcomes are never written, so the new member must external-join.
            parsed.welcomes.clear();
        }
        _ => {}
    }

    // The log is on LOG; Welcome membership checks are on MAIN.
    let conn = match state.log.conn().await {
        Ok(c) => c,
        Err(e) => return ds_internal_error(format!("conn: {e}")),
    };
    let main_conn = match state.main.conn().await {
        Ok(c) => c,
        Err(e) => return ds_internal_error(format!("conn: {e}")),
    };
    match pollis_delivery::commit::submit_commit_with(&main_conn, &conn, &parsed, leaf_check(&DS_SKIPS_COMMIT_CHECK)).await {
        Ok(pollis_delivery::commit::SubmitVerdict::Forbidden) => {
            pollis_delivery::error::AuthRejection::Forbidden.into_response()
        }
        Ok(pollis_delivery::commit::SubmitVerdict::Invalid(why)) => (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": why })),
        )
            .into_response(),
        Ok(pollis_delivery::commit::SubmitVerdict::Response(outcome)) => {
            // Post-write faults: everything landed; turn success into a 500 so the client must adopt.
            if matches!(outcome, SubmitResponse::Accepted { .. })
                && matches!(
                    peek_ds_fault(),
                    Some(DsFault::DropResponse) | Some(DsFault::Fail500PostWrite)
                )
            {
                take_ds_fault();
                return (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    "simulated lost submit response (test fault injection)",
                )
                    .into_response();
            }
            let code = match &outcome {
                SubmitResponse::Accepted { .. } => axum::http::StatusCode::OK,
                SubmitResponse::Rejected { .. } => axum::http::StatusCode::CONFLICT,
            };
            (code, axum::Json(outcome)).into_response()
        }
        Err(e) => ds_internal_error(format!("submit: {e}")),
    }
}

/// The in-process DS's shared-upload switch (#2109), captured when the DS boots.
static DS_SHARED_ATTACHMENTS: std::sync::OnceLock<std::sync::Arc<std::sync::atomic::AtomicBool>> =
    std::sync::OnceLock::new();

/// Turn the DS's shared attachment uploads (#2109) on or off. Off, as in
/// production until the switch is flipped; `wipe()` turns it off again.
pub(crate) fn set_shared_attachments(on: bool) {
    DS_SHARED_ATTACHMENTS
        .get()
        .expect("the in-process DS has not booted yet")
        .store(on, std::sync::atomic::Ordering::SeqCst);
}

/// The in-process DS's device-key cache, captured when the DS boots.
static DS_DEVICE_KEYS: std::sync::OnceLock<pollis_delivery::auth::DeviceKeyCache> =
    std::sync::OnceLock::new();

/// Evict `user_id`'s cached device keys from the DS instead of sleeping out the TTL.
pub(crate) fn expire_ds_device_keys(user_id: &str) {
    DS_DEVICE_KEYS
        .get()
        .expect("the in-process DS has not booted yet")
        .invalidate_user(user_id);
}

/// Forget the DS's `last_seen` throttle for `user_id`.
pub(crate) fn expire_ds_last_seen_throttle(user_id: &str) {
    DS_DEVICE_KEYS
        .get()
        .expect("the in-process DS has not booted yet")
        .last_seen()
        .forget_user(user_id);
}

async fn spawn_in_process_delivery(main: Arc<Db>, log: Arc<Db>, r2_url: &str) -> String {
    use std::sync::mpsc;

    // The harness's own handles: a second `Database` on one file doesn't see WAL writes promptly.
    let ds_main = Arc::clone(&main);
    let ds_log = Arc::clone(&log);

    // Auth is ENFORCED; no-auth mode is covered by `pollis-delivery` unit tests.
    let real_state = pollis_delivery::AppState::new_with_log_db(ds_main, ds_log, true)
        // Fixed DEV_OTP, no email send, no resend throttle.
        .with_otp_config(pollis_delivery::otp::OtpConfig {
            resend_api_key: None,
            dev_otp: Some(DEV_OTP.to_string()),
            ttl_secs: 600,
            session_ttl_secs: 600,
            resend_throttle_secs: 0,
            max_attempts: 5,
            // A handful of fixed mailboxes; raised, not disabled (OTP unit tests pin it).
            max_sends_per_window: u32::MAX,
            ..pollis_delivery::otp::OtpConfig::default()
        })
        // Everything comes from 127.0.0.1; raised, not disabled (`ratelimit.rs` pins it).
        .with_ratelimit_config(pollis_delivery::ratelimit::RateLimitConfig {
            request_otp_max: 1_000_000,
            request_otp_window_secs: 1,
            verify_otp_max: 1_000_000,
            verify_otp_window_secs: 1,
            write_max: 1_000_000,
            write_window_secs: 1,
            invite_redeem_max: 1_000_000,
            invite_redeem_window_secs: 1,
            read_max: 1_000_000,
            read_window_secs: 1,
            probe_max: 1_000_000,
            probe_window_secs: 1,
            get_max: 1_000_000,
            get_window_secs: 1,
        })
        .with_broker_config(pollis_delivery::broker::BrokerConfig {
            r2_endpoint: Some(r2_url.to_string()),
            r2_region: "auto".to_string(),
            r2_bucket: Some(crate::fake_r2::BUCKET.to_string()),
            r2_access_key_id: Some("flows".to_string()),
            r2_secret_access_key: Some("flows".to_string()),
            ..pollis_delivery::broker::BrokerConfig::default()
        })
        // Discord moves (#1180): the relay under test shares this ticket key; claims are signed
        // with the apps' test key, so dev-environment claim keys count.
        .with_discord_move(pollis_delivery::ingest::MoveConfig {
            ticket_key: Some(MOVE_TICKET_KEY),
            prod_claims: false,
        })
        // Every push goes to an in-process Expo, never the real one (#2531).
        .with_expo_push_url(&crate::fake_expo::spawn());

    // The very map the auth gate consults, for `expire_ds_device_keys`.
    let _ = DS_DEVICE_KEYS.set(real_state.device_keys.clone());
    let _ = DS_SHARED_ATTACHMENTS.set(real_state.shared_attachments.clone());

    let fault_state = DsState { main, log };
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("in-process-delivery".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("delivery: build runtime");
            rt.block_on(async move {
                // The production router with `/v1/commits` overridden; `fallback_service` avoids axum's duplicate-route panic.
                let router = axum::Router::new()
                    .route(
                        <pollis_delivery::commit::SubmitBody as pollis_api::DsRequest>::PATH,
                        axum::routing::post(delivery_submit),
                    )
                    .route(
                        <pollis_delivery::devices::ClaimKeyPackageBody as pollis_api::DsRequest>::PATH,
                        axum::routing::post(delivery_claim),
                    )
                    .with_state(fault_state)
                    .fallback_service(pollis_delivery::build_router_with_state(real_state))
                    .layer(axum::middleware::from_fn(record_send_data))
                    .layer(axum::middleware::from_fn(inject_message_fault))
                    .layer(axum::middleware::from_fn(record_requests));
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .expect("delivery: bind loopback");
                let addr = listener.local_addr().expect("delivery: local_addr");
                tx.send(format!("http://{addr}")).expect("delivery: send url");
                if let Err(e) = axum::serve(listener, router).await {
                    eprintln!("[harness] in-process delivery service exited: {e}");
                }
            });
        })
        .expect("delivery: spawn thread");

    rx.recv().expect("delivery: receive url")
}

/// Every request the in-process DS received, as `(signing device, path)`, in arrival order.
static DS_REQUESTS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// While set, `/v1/push/fetch` answers 404, as a Delivery Service that predates it (#1804).
static PUSH_FETCH_UNROUTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

async fn record_requests(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let path = req.uri().path().to_string();
    let device = req
        .headers()
        .get("X-Pollis-Device")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    DS_REQUESTS.lock().expect("request log").push((device.clone(), path.clone()));
    if !device.is_empty() && DS_CUT_DEVICES.lock().expect("cut devices").contains(&device) {
        // The DS is out of reach for this device (#2469): what its front door answers when the
        // origin is down. Nothing reaches the real router.
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let fetch_path = <pollis_api::devices::PushFetchBody as pollis_api::DsRequest>::PATH;
    if path == fetch_path && PUSH_FETCH_UNROUTED.load(std::sync::atomic::Ordering::SeqCst) {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    }
    let delay = DS_DELAY_MS.load(std::sync::atomic::Ordering::SeqCst);
    if delay == 0 {
        return next.run(req).await;
    }
    let started = std::time::Instant::now();
    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    let response = next.run(req).await;
    DS_SPANS
        .lock()
        .expect("span log")
        .push((device, started, std::time::Instant::now()));
    response
}

/// Devices the in-process DS is out of reach for, while a [`DsCut`] is held (#2469).
static DS_CUT_DEVICES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Cut one device off from the DS until dropped (#2469): every signed request it makes is
/// answered 503, as the front door answers when the origin is down. Other devices are untouched.
pub(crate) struct DsCut(String);

impl DsCut {
    pub(crate) async fn device(client: &TestClient) -> Self {
        let device = client.state.device_id.lock().await.clone().expect("client device_id set");
        DS_CUT_DEVICES.lock().expect("cut devices").push(device.clone());
        Self(device)
    }
}

impl Drop for DsCut {
    fn drop(&mut self) {
        DS_CUT_DEVICES.lock().expect("cut devices").retain(|d| d != &self.0);
    }
}

/// Benches only: a round trip added to every DS request while a [`DsLatency`] is held (#2161).
static DS_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// While a [`DsLatency`] is held: each request's `(signing device, start, end)`.
static DS_SPANS: std::sync::Mutex<Vec<(String, std::time::Instant, std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());

/// Adds `ms` to every DS request until dropped, recording when each one was in flight.
pub(crate) struct DsLatency;

impl DsLatency {
    pub(crate) fn set(ms: u64) -> Self {
        DS_SPANS.lock().expect("span log").clear();
        DS_DELAY_MS.store(ms, std::sync::atomic::Ordering::SeqCst);
        DsLatency
    }

    /// How long `device` had at least one request in flight since `since`: with a fixed delay
    /// per request, that over the delay is the number of round trips it waited on in series.
    pub(crate) fn in_flight(&self, device: &str, since: std::time::Instant) -> std::time::Duration {
        let mut spans: Vec<(std::time::Instant, std::time::Instant)> = DS_SPANS
            .lock()
            .expect("span log")
            .iter()
            .filter(|(d, start, _)| d == device && *start >= since)
            .map(|(_, start, end)| (*start, *end))
            .collect();
        spans.sort();
        let mut total = std::time::Duration::ZERO;
        let mut open: Option<(std::time::Instant, std::time::Instant)> = None;
        for (start, end) in spans {
            match open {
                Some((s, e)) if start <= e => open = Some((s, e.max(end))),
                Some((s, e)) => {
                    total += e - s;
                    open = Some((start, end));
                }
                None => open = Some((start, end)),
            }
        }
        if let Some((s, e)) = open {
            total += e - s;
        }
        total
    }
}

impl Drop for DsLatency {
    fn drop(&mut self) {
        DS_DELAY_MS.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How many requests the in-process DS has received so far; pass it to [`ds_requests_since`].
pub(crate) fn ds_request_mark() -> usize {
    DS_REQUESTS.lock().expect("request log").len()
}

/// The paths `device` requested since `mark`, in order.
pub(crate) fn ds_requests_since(mark: usize, device: &str) -> Vec<String> {
    DS_REQUESTS.lock().expect("request log")[mark..]
        .iter()
        .filter(|(d, _)| d == device)
        .map(|(_, p)| p.clone())
        .collect()
}

/// Every path requested since `mark`, signed or not, in order.
pub(crate) fn all_ds_requests_since(mark: usize) -> Vec<String> {
    DS_REQUESTS.lock().expect("request log")[mark..]
        .iter()
        .map(|(_, p)| p.clone())
        .collect()
}

/// Make `/v1/push/fetch` answer 404 (an older DS) until the guard drops.
pub(crate) struct OldDeliveryService;

impl OldDeliveryService {
    pub(crate) fn on() -> Self {
        PUSH_FETCH_UNROUTED.store(true, std::sync::atomic::Ordering::SeqCst);
        // A DS that old predates #2160's catch-up answers too.
        DS_PREDATES_2160.store(true, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for OldDeliveryService {
    fn drop(&mut self) {
        PUSH_FETCH_UNROUTED.store(false, std::sync::atomic::Ordering::SeqCst);
        DS_PREDATES_2160.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Answer catch-up reads (and push fetches' catch-ups) as a DS from before #2160 does, without
/// `pending`, `group_info_head`, `blocked` or `advanced`, until the guard drops. The requests
/// are left as they are (they are signed), so the DS still applies carried cursors; the client
/// sees no acknowledgement and must post them itself, as before.
pub(crate) struct DsPredates2160;

static DS_PREDATES_2160: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl DsPredates2160 {
    pub(crate) fn on() -> Self {
        DS_PREDATES_2160.store(true, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for DsPredates2160 {
    fn drop(&mut self) {
        DS_PREDATES_2160.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Strip what a DS from before #2160 never sends from a catch-up answer.
fn strip_2160_fields(v: &mut serde_json::Value) {
    if let Some(obj) = v.as_object_mut() {
        for k in ["pending", "group_info_head", "blocked", "advanced"] {
            obj.remove(k);
        }
    }
}

/// One `POST /v1/livekit/send-data` wake-up as the in-process DS saw it.
#[derive(Clone, Debug)]
pub(crate) struct SentWakeUp {
    pub(crate) room: String,
    pub(crate) payload: serde_json::Value,
    /// No LiveKit here: accepted = 503 "not configured", refused = 4xx.
    pub(crate) status: u16,
}

static SENT_WAKE_UPS: std::sync::Mutex<Vec<SentWakeUp>> = std::sync::Mutex::new(Vec::new());

/// Log every `send-data` request; the real handler still decides it.
async fn record_send_data(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = <pollis_api::broker::LivekitSendDataBody as pollis_api::DsRequest>::PATH;
    let send_path = <pollis_api::messages::SendMessageBody as pollis_api::DsRequest>::PATH;
    if req.uri().path() == send_path {
        return record_push_audience(req, next).await;
    }
    if req.uri().path() != path {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(b) => b,
        Err(e) => return ds_internal_error(format!("send-data body: {e}")),
    };
    let parsed: Option<pollis_api::broker::LivekitSendDataBody> = serde_json::from_slice(&bytes).ok();
    let resp = next
        .run(axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes)))
        .await;
    if let Some(p) = parsed {
        SENT_WAKE_UPS.lock().expect("wake-up log").push(SentWakeUp {
            room: p.room,
            payload: p.payload,
            status: resp.status().as_u16(),
        });
    }
    resp
}

/// #1735 chaos: while set, each history-transfer data-path call (status,
/// chunk put/get/ack, accept, complete) fails at `rate_pct` percent with a 503,
/// half of them BEFORE the DS acts (never landed) and half AFTER (landed, answer
/// lost) — the shape of a locked libsql under load. Seeded xorshift, so a seed
/// replays.
static TRANSFER_CHAOS: std::sync::Mutex<Option<(u64, u64)>> = std::sync::Mutex::new(None);

pub(crate) fn set_transfer_chaos(seed_and_rate: Option<(u64, u64)>) {
    *TRANSFER_CHAOS.lock().expect("chaos") = seed_and_rate.map(|(seed, rate)| (seed.max(1), rate));
}

/// `None` = pass; `Some(true)` = fail before; `Some(false)` = fail after.
fn transfer_chaos_draw(path: &str) -> Option<bool> {
    use pollis_api::DsRequest;
    use pollis_api::history_transfer as h;
    let chaotic = [
        h::TransferStatusBody::PATH,
        h::PutChunkBody::PATH,
        h::GetChunkBody::PATH,
        h::AckChunkBody::PATH,
        h::AcceptTransferBody::PATH,
        h::CompleteTransferBody::PATH,
    ];
    if !chaotic.contains(&path) {
        return None;
    }
    let mut guard = TRANSFER_CHAOS.lock().expect("chaos");
    let (state, rate) = guard.as_mut()?;
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    let roll = x % 100;
    if roll < *rate / 2 {
        Some(true)
    } else if roll < *rate {
        Some(false)
    } else {
        None
    }
}

/// Apply an armed message-path fault (#1524), consumed only when it applies.
async fn inject_message_fault(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use pollis_api::DsRequest;
    let path = req.uri().path();
    let busy = || {
        (axum::http::StatusCode::SERVICE_UNAVAILABLE, "simulated busy database (test chaos)").into_response()
    };
    match transfer_chaos_draw(path) {
        Some(true) => return busy(),
        Some(false) => {
            let _ = next.run(req).await;
            return busy();
        }
        None => {}
    }
    let catch_up = path == pollis_api::directory::CatchUpBody::PATH;
    let push_fetch = path == pollis_api::devices::PushFetchBody::PATH;
    if (catch_up || push_fetch) && DS_PREDATES_2160.load(std::sync::atomic::Ordering::SeqCst) {
        let resp = next.run(req).await;
        if !resp.status().is_success() {
            return resp;
        }
        let (mut parts, body) = resp.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
        let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if catch_up {
            strip_2160_fields(&mut v);
        } else if let Some(inner) = v.get_mut("catch_up") {
            strip_2160_fields(inner);
        }
        parts.headers.remove(axum::http::header::CONTENT_LENGTH);
        return axum::response::Response::from_parts(parts, axum::body::Body::from(serde_json::to_vec(&v).unwrap_or_default()));
    }
    let is_post = path == pollis_api::messages::SendMessageBody::PATH
        || path == pollis_api::messages::EditMessageBody::PATH;
    let timeout = || {
        (
            axum::http::StatusCode::GATEWAY_TIMEOUT,
            "simulated timeout (test fault injection)",
        )
            .into_response()
    };
    match peek_ds_fault() {
        Some(DsFault::SendLandsThenTimesOut) if is_post => {
            let resp = next.run(req).await;
            if resp.status().is_success() && take_ds_fault().is_some() {
                return timeout();
            }
            resp
        }
        Some(DsFault::SendTimesOutUnlanded) if is_post => {
            take_ds_fault();
            timeout()
        }
        Some(DsFault::CatchUpTimesOutMidway)
            if path == pollis_api::reads::ConversationStateBody::PATH =>
        {
            take_ds_fault();
            timeout()
        }
        Some(DsFault::WatermarkTimesOut) if path == pollis_api::messages::WatermarkBody::PATH => {
            take_ds_fault();
            timeout()
        }
        Some(DsFault::CatchUpLandsThenTimesOut) if path == pollis_api::directory::CatchUpBody::PATH => {
            let resp = next.run(req).await;
            if take_ds_fault().is_some() {
                return timeout();
            }
            resp
        }
        Some(DsFault::TransferRequestLandsThenTimesOut)
            if path == pollis_api::history_transfer::RequestTransferBody::PATH =>
        {
            let resp = next.run(req).await;
            if resp.status().is_success() && take_ds_fault().is_some() {
                return timeout();
            }
            resp
        }
        Some(DsFault::TransferRequestTimesOutUnlanded)
            if path == pollis_api::history_transfer::RequestTransferBody::PATH =>
        {
            take_ds_fault();
            timeout()
        }
        Some(DsFault::TransferPutNotContiguous)
            if path == pollis_api::history_transfer::PutChunkBody::PATH =>
        {
            take_ds_fault();
            (
                axum::http::StatusCode::CONFLICT,
                axum::Json(serde_json::json!({ "error": "chunk index not contiguous" })),
            )
                .into_response()
        }
        Some(DsFault::TransferStatusStaleByOne)
            if path == pollis_api::history_transfer::TransferStatusBody::PATH =>
        {
            let resp = next.run(req).await;
            if !resp.status().is_success() || take_ds_fault().is_none() {
                return resp;
            }
            let (parts, body) = resp.into_parts();
            let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap_or_default();
            let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            for k in ["acked_through", "stored_through"] {
                if let Some(n) = v.get(k).and_then(|x| x.as_i64()) {
                    v[k] = serde_json::json!((n - 1).max(-1));
                }
            }
            let out = serde_json::to_vec(&v).unwrap_or_default();
            let mut parts = parts;
            parts.headers.remove(axum::http::header::CONTENT_LENGTH);
            axum::response::Response::from_parts(parts, axum::body::Body::from(out))
        }
        Some(DsFault::TransferAcceptLandsThenTimesOut)
            if path == pollis_api::history_transfer::AcceptTransferBody::PATH =>
        {
            let resp = next.run(req).await;
            if resp.status().is_success() && take_ds_fault().is_some() {
                return timeout();
            }
            resp
        }
        Some(DsFault::DevicesReadUnavailable) if path == pollis_api::account_reads::DevicesBody::PATH => {
            take_ds_fault();
            (axum::http::StatusCode::SERVICE_UNAVAILABLE, "simulated outage (test fault injection)").into_response()
        }
        Some(DsFault::PushReleaseUnavailable) if path == pollis_api::devices::ReleasePushTokenBody::PATH => {
            take_ds_fault();
            (axum::http::StatusCode::SERVICE_UNAVAILABLE, "simulated outage (test fault injection)").into_response()
        }
        _ => next.run(req).await,
    }
}

/// The push audience one send asked for (#1431), as sent.
#[derive(Clone, Debug)]
pub(crate) struct SentPushAudience {
    pub(crate) message_id: String,
    pub(crate) conversation_id: String,
    pub(crate) push_to: Option<Vec<String>>,
    pub(crate) push_mentions: Option<Vec<String>>,
}

static SENT_PUSH_AUDIENCES: std::sync::Mutex<Vec<SentPushAudience>> =
    std::sync::Mutex::new(Vec::new());

async fn record_push_audience(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(b) => b,
        Err(e) => return ds_internal_error(format!("send body: {e}")),
    };
    if let Ok(p) = serde_json::from_slice::<pollis_api::messages::SendMessageBody>(&bytes) {
        SENT_PUSH_AUDIENCES.lock().expect("push log").push(SentPushAudience {
            message_id: p.id,
            conversation_id: p.conversation_id,
            push_to: p.push_to,
            push_mentions: p.push_mentions,
        });
    }
    next.run(axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes)))
        .await
}

pub(crate) fn sent_push_audience(message_id: &str) -> Option<SentPushAudience> {
    SENT_PUSH_AUDIENCES
        .lock()
        .expect("push log")
        .iter()
        .rev()
        .find(|a| a.message_id == message_id)
        .cloned()
}

/// Bounded wait for a matching wake-up; publishes are spawned.
pub(crate) async fn await_wake_up(
    room: &str,
    pred: impl Fn(&serde_json::Value) -> bool,
) -> Option<SentWakeUp> {
    await_nth_wake_up(room, pred, 1).await
}

/// Bounded wait for the `n`th matching wake-up (1-based).
pub(crate) async fn await_nth_wake_up(
    room: &str,
    pred: impl Fn(&serde_json::Value) -> bool,
    n: usize,
) -> Option<SentWakeUp> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let hit = SENT_WAKE_UPS
            .lock()
            .expect("wake-up log")
            .iter()
            .filter(|w| w.room == room && pred(&w.payload))
            .nth(n - 1)
            .cloned();
        if hit.is_some() || std::time::Instant::now() >= deadline {
            return hit;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

pub(crate) fn wake_up_count(room: &str, pred: impl Fn(&serde_json::Value) -> bool) -> usize {
    SENT_WAKE_UPS
        .lock()
        .expect("wake-up log")
        .iter()
        .filter(|w| w.room == room && pred(&w.payload))
        .count()
}

// Zero-loss invariant (#1524): unless [`expect_losses`], a dropped client must hold no placeholder and log no `[loss]`.

static LOSSES_EXPECTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Opt out of the zero-loss check. Reset by [`wipe`].
pub(crate) fn expect_losses() {
    LOSSES_EXPECTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn losses_expected() -> bool {
    LOSSES_EXPECTED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Placeholders in the local DB, or `None` when it is closed or stayed busy.
fn placeholder_rows(client: &TestClient) -> Option<Vec<(String, String, String)>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let guard = loop {
        if let Ok(g) = client.state.local_db.try_lock() {
            break g;
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let db = guard.as_ref()?;
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT conversation_id, id, undecryptable FROM message
             WHERE undecryptable IS NOT NULL",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok()?
        .filter_map(|r| r.ok())
        .collect();
    Some(rows)
}

fn assert_no_unexpected_loss(client: &TestClient) {
    if std::thread::panicking() || losses_expected() {
        return;
    }
    let lines = pollis_core::diag::loss_tap::take();
    let placeholders = placeholder_rows(client).unwrap_or_default();
    if lines.is_empty() && placeholders.is_empty() {
        return;
    }
    let who = client
        .profile
        .as_ref()
        .map(|p| p.id.clone())
        .unwrap_or_else(|| "<not signed in>".into());
    panic!(
        "zero-loss invariant (#1524): a message was lost without the test setting out to \
         lose one (call `harness::expect_losses()` in a test that does).\n\
         placeholders on {who}: {placeholders:#?}\n[loss] lines: {lines:#?}"
    );
}

pub(crate) async fn wipe() {
    set_transfer_chaos(None);
    LOSSES_EXPECTED.store(false, std::sync::atomic::Ordering::SeqCst);
    pollis_core::diag::loss_tap::take();
    pollis_core::commands::messages::test_hooks::disarm_crash();
    clear_ds_fault();
    SENT_WAKE_UPS.lock().expect("wake-up log").clear();
    SENT_PUSH_AUDIENCES.lock().expect("push log").clear();
    crate::fake_r2::clear();
    let w = world().await;
    set_shared_attachments(false);
    wipe_remote(
        &w.remote.conn().await.expect("main conn"),
        &w.log.conn().await.expect("log conn"),
    )
    .await
    .expect("wipe test turso");
    // The suite pin is process-global; reset it here so no test can forget.
    set_current_suite(None);
}

/// The DS's main-DB handle, for server-side effects only.
pub(crate) async fn writable_remote() -> Arc<Db> {
    world().await.remote.clone()
}

/// The DS's commit-log handle; the MLS control-plane tables live only here.
pub(crate) async fn writable_log() -> Arc<Db> {
    world().await.log.clone()
}

/// Seed a custom emoji server-side (#917 / #848), with a deliberately wrong `r2_key` so rendering stops before any network call.
pub(crate) async fn seed_group_emoji(
    group_id: &str,
    shortcode: &str,
    content_hash: &str,
    created_by: &str,
) {
    let remote = writable_remote().await;
    let conn = remote.conn().await.expect("writable conn for seed_group_emoji");
    conn.execute(
        "INSERT OR IGNORE INTO custom_emoji_object \
             (content_hash, r2_key, content_type, size_bytes, animated) \
         VALUES (?1, ?2, 'image/webp', 1024, 0)",
        libsql::params![
            content_hash.to_string(),
            format!("emoji/{content_hash}-deliberately-not-the-derived-key.webp"),
        ],
    )
    .await
    .expect("insert custom_emoji_object");
    conn.execute(
        "INSERT OR REPLACE INTO group_emoji (group_id, shortcode, content_hash, created_by) \
         VALUES (?1, ?2, ?3, ?4)",
        libsql::params![
            group_id.to_string(),
            shortcode.to_string(),
            content_hash.to_string(),
            created_by.to_string(),
        ],
    )
    .await
    .expect("insert group_emoji");
}

/// Delete one interior commit row post-hoc to make a durable F1 gap; asserts exactly one row went.
pub(crate) async fn drop_commit_row(conversation_id: &str, epoch: i64) {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for drop_commit_row");
    let affected = conn
        .execute(
            "DELETE FROM mls_commit_log \
             WHERE conversation_id = ?1 AND epoch = ?2 \
               AND generation = (SELECT COALESCE(MAX(generation), 0) FROM mls_commit_log \
                                  WHERE conversation_id = ?1)",
            libsql::params![conversation_id.to_string(), epoch],
        )
        .await
        .expect("delete commit row");
    assert_eq!(
        affected, 1,
        "drop_commit_row: expected exactly ONE commit at epoch {epoch} for \
         {conversation_id} to delete, deleted {affected} — the gap scenario's \
         setup is wrong (no such epoch, or a duplicate row)"
    );
}

/// Truncate one interior commit's bytes (epoch intact) for the #680 deserialize wedge.
///
/// DELETE+INSERT, not UPDATE: `trg_mls_commit_log_immutable` (#691) aborts payload updates. Don't "simplify" it.
pub(crate) async fn corrupt_commit_row(conversation_id: &str, epoch: i64) {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for corrupt_commit_row");
    // Re-insert byte-for-byte except the payload, keeping `seq` (the replay order key).
    let mut rows = conn
        .query(
            "SELECT seq, generation, sender_id, created_at, added_user_id, added_device_ids \
             FROM mls_commit_log \
             WHERE conversation_id = ?1 AND epoch = ?2 \
               AND generation = (SELECT COALESCE(MAX(generation), 0) FROM mls_commit_log \
                                  WHERE conversation_id = ?1)",
            libsql::params![conversation_id.to_string(), epoch],
        )
        .await
        .expect("select commit row to corrupt");
    let row = rows
        .next()
        .await
        .expect("read commit row")
        .unwrap_or_else(|| {
            panic!(
                "corrupt_commit_row: no commit at epoch {epoch} for {conversation_id} — \
                 the scenario's setup is wrong (no such epoch)"
            )
        });
    // Read every column BEFORE the duplicate check: stepping the cursor invalidates `row`.
    let seq: i64 = row.get(0).expect("seq");
    let generation: i64 = row.get(1).expect("generation");
    let sender_id: String = row.get(2).expect("sender_id");
    let created_at: String = row.get(3).expect("created_at");
    let added_user_id: Option<String> = row.get(4).expect("added_user_id");
    let added_device_ids: Option<String> = row.get(5).expect("added_device_ids");
    // Only now is it safe to step the cursor.
    assert!(
        rows.next().await.expect("second row check").is_none(),
        "corrupt_commit_row: more than one commit at epoch {epoch} for {conversation_id} — \
         the scenario's setup is wrong (a duplicate row)"
    );

    // Too short to deserialize; interior, so neither DELETE nor INSERT guard trips.
    let deleted = conn
        .execute(
            "DELETE FROM mls_commit_log WHERE seq = ?1",
            libsql::params![seq],
        )
        .await
        .expect("delete commit row to corrupt");
    assert_eq!(
        deleted, 1,
        "corrupt_commit_row: expected to delete exactly ONE row at seq {seq} for \
         {conversation_id}, deleted {deleted}"
    );
    let inserted = conn
        .execute(
            "INSERT INTO mls_commit_log \
               (seq, conversation_id, generation, epoch, sender_id, commit_data, \
                created_at, added_user_id, added_device_ids) \
             VALUES (?1, ?2, ?3, ?4, ?5, X'0001', ?6, ?7, ?8)",
            libsql::params![
                seq,
                conversation_id.to_string(),
                generation,
                epoch,
                sender_id,
                created_at,
                added_user_id,
                added_device_ids,
            ],
        )
        .await
        .expect("re-insert corrupted commit row");
    assert_eq!(
        inserted, 1,
        "corrupt_commit_row: expected to re-insert exactly ONE row at epoch {epoch} for \
         {conversation_id}, inserted {inserted} — the scenario's setup is wrong"
    );
}

/// Prune below `floor` (exclusive) via the real retention DELETE (#539). Asserts it pruned something.
pub(crate) async fn prune_commits_below(conversation_id: &str, floor: i64) -> u64 {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for prune_commits_below");
    let generation = pollis_delivery::commit::head_generation(&conn, conversation_id)
        .await
        .expect("head_generation");
    let pruned =
        pollis_delivery::commit::delete_commits_below(&conn, conversation_id, generation, floor)
            .await
            .expect("delete_commits_below");
    assert!(
        pruned > 0,
        "prune_commits_below: expected to prune at least one commit below epoch \
         {floor} for {conversation_id}, pruned 0 — the scenario's setup is wrong"
    );
    pruned
}

/// Retire every lineage below `floor` via the real retention DELETE (#539). Asserts it deleted something.
pub(crate) async fn retire_generations_below(conversation_id: &str, floor: i64) -> u64 {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for retire_generations_below");
    let deleted = pollis_delivery::commit::delete_generations_below(&conn, conversation_id, floor)
        .await
        .expect("delete_generations_below");
    assert!(
        deleted > 0,
        "retire_generations_below: nothing below generation {floor} for {conversation_id} — the \
         scenario's setup is wrong"
    );
    deleted
}

/// Record a forged high-water for every current member device (#681's effect).
pub(crate) async fn force_high_water_for_all_members(conversation_id: &str, since: i64) {
    let w = world().await;
    let main_conn = w.remote.conn().await.expect("main conn for force_high_water");
    let log_conn = w.log.conn().await.expect("log conn for force_high_water");
    let generation = pollis_delivery::commit::head_generation(&log_conn, conversation_id)
        .await
        .expect("head_generation");
    let mut rows = main_conn
        .query(
            "SELECT DISTINCT ud.device_id, ud.user_id FROM user_device ud \
             WHERE ud.revoked_at IS NULL AND ud.user_id IN ( \
                 SELECT user_id FROM dm_channel_member WHERE dm_channel_id = ?1 \
                 UNION SELECT user_id FROM group_member WHERE group_id = ?1 \
                 UNION SELECT gm.user_id FROM channels c \
                     JOIN group_member gm ON gm.group_id = c.group_id WHERE c.id = ?1 )",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("member devices");
    let mut devices = Vec::new();
    while let Some(r) = rows.next().await.expect("member device row") {
        devices.push((r.get::<String>(0).unwrap(), r.get::<String>(1).unwrap()));
    }
    assert!(
        !devices.is_empty(),
        "force_high_water_for_all_members: no member devices for {conversation_id}"
    );
    for (device_id, user_id) in devices {
        pollis_delivery::commit::record_commit_since(
            &log_conn,
            conversation_id,
            &user_id,
            &device_id,
            generation,
            since,
        )
        .await
        .expect("record forced high-water");
    }
}

/// Run the real event-driven retention prune and return its report.
pub(crate) async fn ds_prune_commit_log(
    conversation_id: &str,
) -> pollis_delivery::commit::PruneReport {
    let w = world().await;
    let main_conn = w.remote.conn().await.expect("main conn for ds_prune_commit_log");
    let log_conn = w.log.conn().await.expect("log conn for ds_prune_commit_log");
    pollis_delivery::commit::prune_commit_log(&main_conn, &log_conn, conversation_id)
        .await
        .expect("prune_commit_log")
}

/// The DS head epoch (`MAX(epoch) + 1`), read from the LOG DB.
pub(crate) async fn ds_head_epoch(conversation_id: &str) -> i64 {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for ds_head_epoch");
    pollis_delivery::commit::head_epoch(&conn, conversation_id)
        .await
        .expect("head_epoch")
}

/// The DS head suite generation (#454 P4); 0 until a migration.
pub(crate) async fn ds_head_generation(conversation_id: &str) -> i64 {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for ds_head_generation");
    pollis_delivery::commit::head_generation(&conn, conversation_id)
        .await
        .expect("head_generation")
}

/// The move ticket key the in-process DS and the relay under test share (#1180).
pub(crate) const MOVE_TICKET_KEY: [u8; 32] = [9u8; 32];

pub(crate) async fn delivery_url() -> String {
    world()
        .await
        .config
        .pollis_delivery_url
        .clone()
        .expect("in-process delivery URL configured")
}

/// Raw-`TcpStream` HTTP POST returning the status, to prove the DS rejects unsigned writes.
pub(crate) async fn raw_post_status(
    base: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to in-process DS");
    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.expect("write head");
    stream.write_all(body).await.expect("write body");
    stream.flush().await.expect("flush request");
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).await.expect("read response");
    let text = String::from_utf8_lossy(&resp);
    let status_line = text.lines().next().expect("HTTP status line");
    status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("could not parse status from: {status_line:?}"))
}

/// POST signed as `client`'s device key, byte-for-byte as `ds_client::ds_post` does.
pub(crate) async fn signed_post_status(client: &TestClient, path: &str, body: &[u8]) -> u16 {
    use openmls_traits::signatures::Signer;

    let base = delivery_url().await;
    let user_id = client.user_id().to_string();
    let device_id = client
        .state
        .device_id
        .lock()
        .await
        .clone()
        .expect("client device_id set");
    let timestamp = pollis_delivery::util::now_unix() as i64;
    let message = pollis_delivery::auth::canonical_message("POST", path, timestamp, body);

    let signature_b64 = {
        let guard = client.state.local_db.lock().await;
        let db = guard.as_ref().expect("client local db open");
        let provider = pollis_lib::commands::mls::PollisProvider::new(db.conn());
        // ML-DSA-44 half of the device identity (#668 P5).
        let (signer, _pub) = pollis_lib::commands::mls::load_or_create_device_signer(
            &provider,
            &user_id,
            &device_id,
            openmls::prelude::SignatureScheme::MLDSA44,
        )
        .expect("load device signer");
        let sig = signer.sign(&message).expect("sign request");
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(sig)
    };

    let ts_str = timestamp.to_string();
    let headers = [
        ("X-Pollis-User", user_id.as_str()),
        ("X-Pollis-Device", device_id.as_str()),
        ("X-Pollis-Timestamp", ts_str.as_str()),
        ("X-Pollis-Signature", signature_b64.as_str()),
    ];
    raw_post_status(&base, path, &headers, body).await
}

/// One simulated device: its own `MockRuntime` app, keystore and `AppState`.
pub(crate) struct TestClient {
    /// Must outlive the webview.
    pub(crate) _app: App<MockRuntime>,
    pub(crate) webview: WebviewWindow<MockRuntime>,
    pub(crate) state: Arc<AppState>,
    pub(crate) profile: Option<UserProfile>,
}

impl TestClient {
    /// Does NOT sign in; call [`sign_up`].
    pub(crate) async fn new() -> Self {
        Self::new_with_config(world().await.config.clone()).await
    }

    /// A client that has LiveKit configured but no connection to any room: realtime is down for it.
    pub(crate) async fn new_with_realtime_down() -> Self {
        let mut config = world().await.config.clone();
        config.livekit_url = "ws://127.0.0.1:9".to_string();
        Self::new_with_config(config).await
    }

    /// Sealed sender is unconditional (#607); there is no toggle.
    async fn new_with_config(config: Config) -> Self {
        let keystore: Arc<dyn Keystore> = Arc::new(InMemoryKeystore::new());
        // No database handle (#987); `pollis-core/tests/no_client_side_remote_reads.rs` pins it.
        let state = Arc::new(AppState::new_with_parts(config, keystore));
        // Each device gets its own local DB (#1524); `accounts.json` stays shared.
        static NEXT_DEVICE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT_DEVICE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = pollis_core::db::local::dirs_path().join(format!("device-{n}"));
        state.local_dir.set(dir).expect("a fresh state has no local dir");
        let (app, webview) = build_client_app(state.clone()).expect("build client app");
        Self {
            _app: app,
            webview,
            state,
            profile: None,
        }
    }

    /// Signup via the real OTP flow, then `set_pin` (required post-#194 to open the DB).
    pub(crate) async fn sign_up(&mut self, email: &str) -> UserProfile {
        invoke::<()>(&self.webview, "request_otp", json!({ "email": email }))
            .await
            .unwrap_or_else(|e| panic!("request_otp({email}): {e}"));

        let profile: UserProfile = invoke(
            &self.webview,
            "verify_otp",
            json!({ "email": email, "code": DEV_OTP }),
        )
        .await
        .unwrap_or_else(|e| panic!("verify_otp({email}): {e}"));

        invoke::<()>(
            &self.webview,
            "set_pin",
            json!({ "newPin": TEST_PIN, "oldPin": null }),
        )
        .await
        .unwrap_or_else(|e| panic!("set_pin({TEST_PIN}): {e}"));

        invoke::<serde_json::Value>(
            &self.webview,
            "initialize_identity",
            json!({ "userId": profile.id }),
        )
        .await
        .unwrap_or_else(|e| panic!("initialize_identity: {e}"));
        // Its Welcome follow-ups run on behind it (#1959); tests start from where they land.
        self.state.settle_background().await;

        self.profile = Some(profile.clone());
        profile
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.profile.as_ref().expect("not signed in").id
    }

    /// The app relaunched: lock, then unlock with the PIN, so the local database is closed and
    /// reopened through the app's own open.
    pub(crate) async fn relaunch(&self) {
        let uid = self.user_id().to_string();
        self.invoke_json("lock", serde_json::json!({})).await;
        self.invoke_json("unlock", serde_json::json!({ "userId": uid, "pin": TEST_PIN }))
            .await;
    }

    /// Point `accounts.json`'s active user at this client: `ds_post` signs as that global user.
    pub(crate) fn activate(&self) {
        if let Some(p) = &self.profile {
            let _ = pollis_lib::accounts::upsert_account(&p.id, &p.username, None);
        }
    }

    pub(crate) async fn invoke_json(&self, cmd: &str, args: serde_json::Value) -> serde_json::Value {
        self.activate();
        invoke(&self.webview, cmd, args)
            .await
            .unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }

    /// Like [`invoke_json`] but returns the `Result`, for expected failures.
    pub(crate) async fn invoke_try(
        &self,
        cmd: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.activate();
        invoke(&self.webview, cmd, args).await
    }
}

impl Drop for TestClient {
    fn drop(&mut self) {
        assert_no_unexpected_loss(self);
    }
}

impl TestClient {
    /// Drain pending MLS welcomes; commits are per-channel ([`process_commits_for`]).
    pub(crate) async fn poll(&self) {
        self.activate();
        let _: serde_json::Value = invoke(
            &self.webview,
            "poll_mls_welcomes",
            json!({ "userId": self.user_id() }),
        )
        .await
        .unwrap_or_else(|e| panic!("poll_mls_welcomes: {e}"));
    }

    /// Turn biometric unlock on (#1685) the way the app does: begin with the PIN, "store" the key,
    /// confirm it. Returns the device key the app would keep behind Face ID / fingerprint.
    pub(crate) async fn enable_biometric_unlock(&self) -> String {
        let key = self
            .invoke_json("device_unlock_begin", json!({ "pin": TEST_PIN }))
            .await
            .as_str()
            .expect("device key")
            .to_string();
        self.invoke_json("device_unlock_confirm", json!({ "deviceKey": key })).await;
        key
    }

    /// Lock, then unlock with the device key instead of the PIN.
    pub(crate) async fn lock_then_biometric_unlock(&self, device_key: &str) {
        self.invoke_json("lock", json!({})).await;
        self.invoke_json(
            "unlock_with_device_key",
            json!({ "userId": self.user_id(), "deviceKey": device_key }),
        )
        .await;
    }

    /// The cold-launch / reconnect MLS sweep, including the reconcile backstop (#430 P1).
    pub(crate) async fn sweep(&self) {
        self.activate();
        let _: serde_json::Value = invoke(
            &self.webview,
            "catch_up_all_mls_groups",
            json!({ "userId": self.user_id() }),
        )
        .await
        .unwrap_or_else(|e| panic!("catch_up_all_mls_groups: {e}"));
    }

    /// Drain pending commits for one conversation's MLS group.
    pub(crate) async fn process_commits_for(&self, channel_id: &str) {
        self.activate();
        let _: serde_json::Value = invoke(
            &self.webview,
            "process_pending_commits",
            json!({ "conversationId": channel_id, "userId": self.user_id() }),
        )
        .await
        .unwrap_or_else(|e| panic!("process_pending_commits({channel_id}): {e}"));
    }

    pub(crate) async fn create_group(&self, name: &str) -> String {
        // Opt in to #General: the frontend now defaults to off.
        let g: serde_json::Value = self
            .invoke_json(
                "create_group",
                json!({
                    "name": name,
                    "description": null,
                    "ownerId": self.user_id(),
                    "createDefaultTextChannel": true,
                }),
            )
            .await;
        g["id"].as_str().expect("group id").to_string()
    }

    pub(crate) async fn invite(&self, group_id: &str, invitee_identifier: &str) {
        let _: serde_json::Value = self
            .invoke_json(
                "send_group_invite",
                json!({
                    "groupId": group_id,
                    "inviterId": self.user_id(),
                    "inviteeIdentifier": invitee_identifier,
                }),
            )
            .await;
    }

    pub(crate) async fn first_pending_invite(&self) -> Option<serde_json::Value> {
        let invites: serde_json::Value = self
            .invoke_json("get_pending_invites", json!({ "userId": self.user_id() }))
            .await;
        invites
            .as_array()
            .and_then(|arr| arr.first().cloned())
    }

    pub(crate) async fn accept_invite(&self, invite_id: &str) {
        self.invoke_json(
            "accept_group_invite",
            json!({ "inviteId": invite_id, "userId": self.user_id() }),
        )
        .await;
    }

    pub(crate) async fn decline_invite(&self, invite_id: &str) {
        self.invoke_json(
            "decline_group_invite",
            json!({ "inviteId": invite_id, "userId": self.user_id() }),
        )
        .await;
    }

    pub(crate) async fn list_group_invites(&self, group_id: &str) -> Vec<serde_json::Value> {
        let invites: serde_json::Value = self
            .invoke_json(
                "list_group_invites",
                json!({ "groupId": group_id, "userId": self.user_id() }),
            )
            .await;
        invites.as_array().expect("invites array").clone()
    }

    pub(crate) async fn try_revoke_invite(
        &self,
        group_id: &str,
        invite_id: &str,
    ) -> Result<serde_json::Value, String> {
        self.invoke_try(
            "revoke_group_invite",
            json!({
                "inviteId": invite_id,
                "groupId": group_id,
                "userId": self.user_id(),
            }),
        )
        .await
    }

    pub(crate) async fn list_group_ids(&self) -> Vec<String> {
        let groups: serde_json::Value = self
            .invoke_json("list_user_groups", json!({ "userId": self.user_id() }))
            .await;
        groups
            .as_array()
            .expect("groups array")
            .iter()
            .map(|g| g["id"].as_str().expect("group id").to_string())
            .collect()
    }

    pub(crate) async fn group_member_ids(&self, group_id: &str) -> Vec<String> {
        let members: serde_json::Value = self
            .invoke_json(
                "get_group_members",
                json!({ "groupId": group_id, "requesterId": self.user_id() }),
            )
            .await;
        members
            .as_array()
            .expect("members array")
            .iter()
            .map(|m| m["user_id"].as_str().expect("user_id").to_string())
            .collect()
    }

    pub(crate) async fn list_group_channels(&self, group_id: &str) -> Vec<serde_json::Value> {
        let channels: serde_json::Value = self
            .invoke_json(
                "list_group_channels",
                json!({ "groupId": group_id, "requesterId": self.user_id() }),
            )
            .await;
        channels.as_array().expect("channels array").clone()
    }

    /// Another text channel; all channels share the group's one MLS group.
    pub(crate) async fn create_channel(&self, group_id: &str, name: &str) -> String {
        let ch: serde_json::Value = self
            .invoke_json(
                "create_channel",
                json!({
                    "groupId": group_id,
                    "name": name,
                    "description": null,
                    "creatorId": self.user_id(),
                }),
            )
            .await;
        ch["id"].as_str().expect("channel id").to_string()
    }

    pub(crate) async fn general_channel_id(&self, group_id: &str) -> String {
        self.list_group_channels(group_id)
            .await
            .into_iter()
            .next()
            .expect("a channel")["id"]
            .as_str()
            .expect("channel id")
            .to_string()
    }

    pub(crate) async fn request_group_access(&self, group_id: &str) {
        self.invoke_json(
            "request_group_access",
            json!({ "groupId": group_id, "requesterId": self.user_id() }),
        )
        .await;
    }

    pub(crate) async fn list_join_requests(&self, group_id: &str) -> Vec<serde_json::Value> {
        let reqs: serde_json::Value = self
            .invoke_json(
                "get_group_join_requests",
                json!({ "groupId": group_id, "requesterId": self.user_id() }),
            )
            .await;
        reqs.as_array().expect("requests array").clone()
    }

    /// Approves, then waits for the requester's MLS add, which runs on after the approve
    /// returns (#1960), so the next step meets the group as the requester will.
    pub(crate) async fn approve_join_request(&self, request_id: &str) {
        self.invoke_json(
            "approve_join_request",
            json!({ "requestId": request_id, "approverId": self.user_id() }),
        )
        .await;
        self.state.settle_background().await;
    }

    pub(crate) async fn reject_join_request(&self, request_id: &str) {
        self.invoke_json(
            "reject_join_request",
            json!({ "requestId": request_id, "approverId": self.user_id() }),
        )
        .await;
    }

    /// Voluntarily leave, signalling remaining members to reconcile.
    pub(crate) async fn leave_group(&self, group_id: &str) {
        self.invoke_json(
            "leave_group",
            json!({ "groupId": group_id, "userId": self.user_id() }),
        )
        .await;
    }

    pub(crate) async fn remove_member(&self, group_id: &str, target_user_id: &str) {
        self.invoke_json(
            "remove_member_from_group",
            json!({
                "groupId": group_id,
                "userId": target_user_id,
                "requesterId": self.user_id(),
            }),
        )
        .await;
    }

    pub(crate) async fn create_dm(&self, other_user_ids: &[&str]) -> String {
        let members: Vec<&str> = other_user_ids.to_vec();
        let dm: serde_json::Value = self
            .invoke_json(
                "create_dm_channel",
                json!({ "creatorId": self.user_id(), "memberIds": members }),
            )
            .await;
        dm["id"].as_str().expect("dm id").to_string()
    }

    pub(crate) async fn list_dm_requests(&self) -> Vec<serde_json::Value> {
        let dms: serde_json::Value = self
            .invoke_json("list_dm_requests", json!({ "userId": self.user_id() }))
            .await;
        dms.as_array().expect("dm requests array").clone()
    }

    pub(crate) async fn list_dms(&self) -> Vec<serde_json::Value> {
        let dms: serde_json::Value = self
            .invoke_json("list_dm_channels", json!({ "userId": self.user_id() }))
            .await;
        dms.as_array().expect("dm channels array").clone()
    }

    pub(crate) async fn accept_dm_request(&self, dm_channel_id: &str) {
        self.invoke_json(
            "accept_dm_request",
            json!({ "dmChannelId": dm_channel_id, "userId": self.user_id() }),
        )
        .await;
    }

    pub(crate) async fn block(&self, blocked_user_id: &str) {
        self.invoke_json(
            "block_user",
            json!({ "blockerId": self.user_id(), "blockedId": blocked_user_id }),
        )
        .await;
    }

    pub(crate) async fn try_send_message(
        &self,
        conversation_id: &str,
        content: &str,
    ) -> Result<serde_json::Value, String> {
        self.activate();
        invoke(
            &self.webview,
            "send_message",
            json!({
                "conversationId": conversation_id,
                "senderId": self.user_id(),
                "content": content,
                "replyToId": null,
                "senderUsername": self.profile.as_ref().map(|p| p.username.clone()),
            }),
        )
        .await
    }

    /// Reply in a thread (#825); `thread_id` is the root's ULID.
    pub(crate) async fn send_thread_reply(
        &self,
        conversation_id: &str,
        thread_id: &str,
        content: &str,
    ) -> serde_json::Value {
        self.activate();
        invoke(
            &self.webview,
            "send_message",
            json!({
                "conversationId": conversation_id,
                "senderId": self.user_id(),
                "content": content,
                "replyToId": null,
                "threadId": thread_id,
                "senderUsername": self.profile.as_ref().map(|p| p.username.clone()),
            }),
        )
        .await
        .unwrap_or_else(|e| panic!("send_thread_reply({conversation_id}, {thread_id}): {e}"))
    }

    pub(crate) async fn read_thread(&self, thread_id: &str) -> Vec<serde_json::Value> {
        self.activate();
        invoke::<Vec<serde_json::Value>>(
            &self.webview,
            "read_thread_messages",
            json!({ "threadId": thread_id }),
        )
        .await
        .unwrap_or_else(|e| panic!("read_thread_messages({thread_id}): {e}"))
    }

    pub(crate) async fn thread_summaries(&self, conversation_id: &str) -> Vec<serde_json::Value> {
        self.activate();
        invoke::<Vec<serde_json::Value>>(
            &self.webview,
            "list_thread_summaries",
            json!({ "conversationId": conversation_id }),
        )
        .await
        .unwrap_or_else(|e| panic!("list_thread_summaries({conversation_id}): {e}"))
    }

    pub(crate) async fn send_channel_message(&self, conversation_id: &str, content: &str) {
        self.try_send_message(conversation_id, content)
            .await
            .unwrap_or_else(|e| panic!("send_message({conversation_id}): {e}"));
    }

    pub(crate) async fn send_channel_message_id(&self, conversation_id: &str, content: &str) -> String {
        let msg = self
            .try_send_message(conversation_id, content)
            .await
            .unwrap_or_else(|e| panic!("send_message({conversation_id}): {e}"));
        msg["id"].as_str().expect("message id").to_string()
    }

    /// Re-seals at the current epoch and replaces any prior edit envelope.
    pub(crate) async fn edit_message(&self, conversation_id: &str, message_id: &str, new_content: &str) {
        self.invoke_json(
            "edit_message",
            json!({
                "conversationId": conversation_id,
                "messageId": message_id,
                "userId": self.user_id(),
                "newContent": new_content,
            }),
        )
        .await;
    }

    /// Delete for everyone.
    pub(crate) async fn delete_message(&self, message_id: &str) {
        self.invoke_json(
            "delete_message",
            json!({
                "messageId": message_id,
                "userId": self.user_id(),
            }),
        )
        .await;
    }

    /// The FULL history across every page; one page would fake losses in long runs.
    pub(crate) async fn fetch_channel_messages(&self, channel_id: &str) -> Vec<serde_json::Value> {
        let mut all: Vec<serde_json::Value> = Vec::new();
        let mut cursor: Option<serde_json::Value> = None;
        loop {
            let mut args = json!({ "userId": self.user_id(), "channelId": channel_id, "limit": 50 });
            if let Some(c) = &cursor {
                args["cursor"] = c.clone();
            }
            let page: serde_json::Value = self.invoke_json("get_channel_messages", args).await;
            let msgs = page["messages"].as_array().expect("messages array");
            all.extend(msgs.iter().cloned());
            match page.get("next_cursor") {
                Some(nc) if !nc.is_null() => cursor = Some(nc.clone()),
                _ => break,
            }
        }
        all
    }

    /// Group-level catch-up without reading a page.
    pub(crate) async fn ingest_channel(&self, channel_id: &str) {
        self.invoke_json(
            "ingest_channel_envelopes",
            json!({ "userId": self.user_id(), "channelId": channel_id }),
        )
        .await;
    }

    /// Drain the outbox, returning its report.
    pub(crate) async fn flush_outbox(&self) -> serde_json::Value {
        self.invoke_json("flush_outbox", json!({})).await
    }

    pub(crate) async fn set_member_role(&self, group_id: &str, target_user_id: &str, role: &str) {
        self.invoke_json(
            "set_member_role",
            json!({
                "groupId": group_id,
                "userId": target_user_id,
                "role": role,
                "requesterId": self.user_id(),
            }),
        )
        .await;
    }

    /// Fake media-server values (#917), so `get_emoji_url` reaches the object lookup.
    pub(crate) async fn arm_media_server(&self) {
        *self.state.media_server_port.lock().await = Some(1);
        *self.state.media_server_token.lock().await = Some("test-token".to_string());
    }

    pub(crate) async fn group_member_roles(&self, group_id: &str) -> Vec<(String, String)> {
        let members: serde_json::Value = self
            .invoke_json(
                "get_group_members",
                json!({ "groupId": group_id, "requesterId": self.user_id() }),
            )
            .await;
        members
            .as_array()
            .expect("members array")
            .iter()
            .map(|m| (
                m["user_id"].as_str().expect("user_id").to_string(),
                m["role"].as_str().expect("role").to_string(),
            ))
            .collect()
    }

}

impl TestClient {
    /// `(message_id, reader_id, kind)` of every receipt this client holds in `conversation`,
    /// in that order.
    pub(crate) async fn receipts(&self, conversation: &str) -> Vec<(String, String, String)> {
        let guard = self.state.local_db.lock().await;
        let conn = guard.as_ref().expect("db").conn();
        let mut st = conn
            .prepare(
                "SELECT r.message_id, r.reader_id, r.kind FROM message_receipt r \
                 JOIN message m ON m.id = r.message_id WHERE m.conversation_id = ?1 \
                 ORDER BY 1, 2, 3",
            )
            .unwrap();
        st.query_map([conversation], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// `get_dm_messages`, which polls welcomes and processes commits first.
    pub(crate) async fn fetch_dm_messages(&self, dm_channel_id: &str) -> Vec<serde_json::Value> {
        let page: serde_json::Value = self
            .invoke_json(
                "get_dm_messages",
                json!({ "userId": self.user_id(), "dmChannelId": dm_channel_id, "limit": 50 }),
            )
            .await;
        page["messages"]
            .as_array()
            .expect("messages array")
            .clone()
    }

    /// Leave a DM; also how a pending request is rejected.
    pub(crate) async fn leave_dm(&self, dm_channel_id: &str) {
        self.invoke_json(
            "leave_dm_channel",
            json!({ "dmChannelId": dm_channel_id, "userId": self.user_id() }),
        )
        .await;
    }

    pub(crate) async fn unblock(&self, blocked_user_id: &str) {
        self.invoke_json(
            "unblock_user",
            json!({ "blockerId": self.user_id(), "blockedId": blocked_user_id }),
        )
        .await;
    }
}

/// Enroll a second device for `primary`'s user through the real enrollment commands.
pub(crate) async fn enroll_second_device(primary: &TestClient, email: &str) -> TestClient {
    enroll_another_device(primary, email, 2).await
}

/// [`enroll_second_device`] for an account that will then hold `expected_devices`.
pub(crate) async fn enroll_another_device(primary: &TestClient, email: &str, expected_devices: usize) -> TestClient {
    // 1. Sign in as an existing user, so enrollment is required.
    let mut new_client = TestClient::new().await;

    invoke::<()>(
        &new_client.webview,
        "request_otp",
        json!({ "email": email }),
    )
    .await
    .unwrap_or_else(|e| panic!("request_otp({email}) on new device: {e}"));

    let profile: UserProfile = invoke(
        &new_client.webview,
        "verify_otp",
        json!({ "email": email, "code": DEV_OTP }),
    )
    .await
    .unwrap_or_else(|e| panic!("verify_otp({email}) on new device: {e}"));

    assert_eq!(
        profile.id,
        primary.user_id(),
        "second device verify_otp should resolve to the primary's user_id"
    );
    assert!(
        profile.enrollment_required,
        "second device must see enrollment_required=true"
    );

    new_client.profile = Some(profile.clone());

    let handle: serde_json::Value = new_client
        .invoke_json(
            "start_device_enrollment",
            json!({ "userId": profile.id }),
        )
        .await;
    let request_id = handle["request_id"]
        .as_str()
        .expect("request_id")
        .to_string();
    let verification_code = handle["verification_code"]
        .as_str()
        .expect("verification_code")
        .to_string();

    // 3. The approver wraps account_id_key under the requester's ephemeral key.
    let pending: serde_json::Value = primary
        .invoke_json(
            "list_pending_enrollment_requests",
            json!({ "userId": profile.id }),
        )
        .await;
    let pending_arr = pending.as_array().expect("pending array");
    let matching = pending_arr
        .iter()
        .find(|r| r["request_id"].as_str() == Some(request_id.as_str()))
        .unwrap_or_else(|| {
            panic!(
                "primary did not see pending enrollment request {request_id}; \
                 got {pending_arr:#?}"
            )
        });
    // The approver's list carries NO verification code (#1096); it must be typed.
    assert!(
        matching.get("verification_code").is_none(),
        "the approver's list must not carry a verification code: {matching:#?}"
    );

    // The new device's own code, as a human would type it.
    primary
        .invoke_json(
            "approve_device_enrollment",
            json!({
                "requestId": request_id,
                "verificationCode": verification_code,
            }),
        )
        .await;

    // 4. Bounded poll; the approve has already committed.
    let mut status: String = String::new();
    for attempt in 0..20 {
        let resp: serde_json::Value = new_client
            .invoke_json(
                "poll_enrollment_status",
                json!({ "requestId": request_id }),
            )
            .await;
        status = resp["status"]
            .as_str()
            .unwrap_or("(missing status)")
            .to_string();
        if status == "approved" {
            break;
        }
        if status == "rejected" || status == "expired" {
            panic!("enrollment terminal status before approval: {status}");
        }
        if attempt == 19 {
            panic!("enrollment never approved; last status={status}");
        }
    }
    assert_eq!(status, "approved", "enrollment should end in 'approved'");

    // 5. Mirror App.tsx after pin-create: set_pin → finalize_device_enrollment → initialize_identity.
    invoke::<()>(
        &new_client.webview,
        "set_pin",
        json!({ "newPin": TEST_PIN, "oldPin": null }),
    )
    .await
    .unwrap_or_else(|e| panic!("set_pin on enrolled device: {e}"));

    invoke::<()>(
        &new_client.webview,
        "finalize_device_enrollment",
        json!({ "userId": profile.id }),
    )
    .await
    .unwrap_or_else(|e| panic!("finalize_device_enrollment: {e}"));

    invoke::<serde_json::Value>(
        &new_client.webview,
        "initialize_identity",
        json!({ "userId": profile.id }),
    )
    .await
    .unwrap_or_else(|e| panic!("initialize_identity on enrolled device: {e}"));
    new_client.state.settle_background().await;

    let devices: serde_json::Value = new_client
        .invoke_json(
            "list_user_devices",
            json!({ "userId": profile.id }),
        )
        .await;
    assert_eq!(
        devices.as_array().map(|a| a.len()).unwrap_or(0),
        expected_devices,
        "user should have exactly two registered devices after enrollment, got {devices:?}"
    );

    new_client
}

/// A passive adversary with a copy of one device's `mls_kv`, riding the commit chain until the victim commits (#666).
pub(crate) struct StolenLeaf {
    /// The attacker's own client; only the MLS key material is the victim's.
    client: TestClient,
    victim: String,
}

/// Copy `victim`'s `mls_kv` onto a fresh attacker device, replacing its own rows.
pub(crate) async fn steal_leaf(victim: &TestClient) -> StolenLeaf {
    let mut client = TestClient::new().await;
    client.sign_up("attacker@test.local").await;

    // As `Value`s: `scope` is stored as blob or text depending on the writer.
    type Row = (
        rusqlite::types::Value,
        rusqlite::types::Value,
        rusqlite::types::Value,
    );
    let rows: Vec<Row> = {
        let guard = victim.state.local_db.lock().await;
        let db = guard.as_ref().expect("victim local db open");
        let mut stmt = db
            .conn()
            .prepare("SELECT scope, key, value FROM mls_kv")
            .expect("read victim mls_kv");
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .expect("query victim mls_kv")
            .map(|r| r.expect("victim mls_kv row"))
            .collect::<Vec<Row>>();
        rows
    };
    assert!(!rows.is_empty(), "stealing an empty MLS state proves nothing");

    {
        let guard = client.state.local_db.lock().await;
        let db = guard.as_ref().expect("attacker local db open");
        db.conn()
            .execute("DELETE FROM mls_kv", [])
            .expect("clear attacker mls_kv");
        for (scope, key, value) in &rows {
            db.conn()
                .execute(
                    "INSERT INTO mls_kv (scope, key, value) VALUES (?1, ?2, ?3)",
                    rusqlite::params![scope, key, value],
                )
                .expect("seed attacker mls_kv");
        }
    }

    // Sign as the victim: the stolen `mls_kv` holds its signing key, and the DS only answers the verified signer (#987).
    *client.state.device_id.lock().await = victim.state.device_id.lock().await.clone();
    if let Some(u) = victim.state.unlock.lock().await.as_ref() {
        *client.state.unlock.lock().await = Some(pollis_lib::commands::pin::UnlockState {
            user_id: u.user_id.clone(),
            db_key: u.db_key.clone(),
            account_id_key: u.account_id_key.clone(),
        });
    }

    StolenLeaf {
        client,
        victim: victim.user_id().to_string(),
    }
}

impl StolenLeaf {
    /// Ride the commit chain as far as the stolen keys allow; stalls at the victim's own commit.
    pub(crate) async fn catch_up(&self, mls_group_id: &str) {
        if let Err(e) = pollis_lib::commands::mls::process_pending_commits_inner(
            &self.client.state,
            mls_group_id,
            &self.victim,
        )
        .await
        {
            eprintln!("[attacker] replay stalled for {mls_group_id}: {e}");
        }
    }

    /// Catch up, then try the real decrypt over every stored envelope (channel id vs group id).
    pub(crate) async fn can_read(
        &self,
        conversation_id: &str,
        mls_group_id: &str,
        body: &str,
    ) -> bool {
        self.catch_up(mls_group_id).await;
        let ciphertexts = envelope_ciphertexts(conversation_id).await;
        let guard = self.client.state.local_db.lock().await;
        let db = guard.as_ref().expect("attacker local db open");
        for ciphertext in ciphertexts {
            let Some((plain, _sender)) = pollis_lib::commands::mls::try_mls_decrypt(
                db.conn(),
                mls_group_id,
                &ciphertext,
            ) else {
                continue;
            };
            // Plaintext is padded, so the body is a substring.
            if plain
                .windows(body.len())
                .any(|w| w == body.as_bytes())
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn victim(&self) -> &str {
        &self.victim
    }
}

/// Every MLS ciphertext the DS holds for `conversation_id`.
pub(crate) async fn envelope_ciphertexts(conversation_id: &str) -> Vec<Vec<u8>> {
    let remote = world().await.remote.clone();
    let conn = remote.conn().await.expect("remote conn for envelopes");
    let mut rows = conn
        .query(
            "SELECT ciphertext FROM message_envelope WHERE conversation_id = ?1 ORDER BY sent_at ASC",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("query message_envelope");

    let mut out = Vec::new();
    while let Some(row) = rows.next().await.expect("envelope row") {
        let ciphertext: String = row.get(0).expect("ciphertext column");
        if let Some(bytes) = ciphertext.strip_prefix("mls:").and_then(|h| hex::decode(h).ok()) {
            out.push(bytes);
        }
    }
    out
}

/// The pre-#454 suite, retired by #669; the only other suite the provider implements.
pub(crate) const SUITE_LEGACY: u16 = 0x0001;

/// Pin the process's current suite (`None` = `CS_PQ`) to simulate a code-point renumber; [`wipe`] clears it.
pub(crate) fn set_current_suite(code_point: Option<u16>) {
    pollis_lib::commands::mls::set_current_suite_override(code_point);
}

/// Production's `ensure_mls_key_package`, as at login.
pub(crate) async fn republish_key_packages(client: &TestClient) {
    let user_id = client.user_id().to_string();
    let device_id = client
        .state
        .device_id
        .lock()
        .await
        .clone()
        .expect("client device_id set");
    pollis_lib::commands::mls::ensure_mls_key_package(&client.state, &user_id, &device_id)
        .await
        .expect("republish key package pool");
}

/// Set (or clear, with `None`) this device's last own-leaf rotation in `conversation_id`.
pub(crate) async fn set_last_self_update(client: &TestClient, conversation_id: &str, days_ago: Option<i64>) {
    let guard = client.state.local_db.lock().await;
    let conn = guard.as_ref().expect("local db open").conn();
    match days_ago {
        Some(days) => {
            let at = (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339();
            conn.execute(
                "INSERT INTO mls_self_update (conversation_id, last_epoch, last_at) VALUES (?1, 0, ?2) \
                 ON CONFLICT(conversation_id) DO UPDATE SET last_at = excluded.last_at",
                rusqlite::params![conversation_id, at],
            )
            .expect("set last self-update");
        }
        None => {
            conn.execute(
                "DELETE FROM mls_self_update WHERE conversation_id = ?1",
                rusqlite::params![conversation_id],
            )
            .expect("clear last self-update");
        }
    }
}

/// Local suite generation for `conversation_id` (#454 P4).
pub(crate) async fn local_generation_of(client: &TestClient, conversation_id: &str) -> i64 {
    let guard = client.state.local_db.lock().await;
    let db = guard.as_ref().expect("client local db open");
    db.conn()
        .query_row(
            "SELECT generation FROM mls_generation WHERE conversation_id = ?1",
            rusqlite::params![conversation_id],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
}

/// The published GroupInfo's ciphersuite code point, read off the server blob.
pub(crate) async fn ds_group_info_suite(conversation_id: &str) -> u16 {
    use openmls::prelude::*;
    use tls_codec::Deserialize as _;

    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for group_info");
    let mut rows = conn
        .query(
            "SELECT group_info FROM mls_group_info WHERE conversation_id = ?1",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("query mls_group_info");
    let blob: Vec<u8> = rows
        .next()
        .await
        .expect("group_info row")
        .expect("a published GroupInfo")
        .get(0)
        .expect("group_info column");

    let mut reader: &[u8] = &blob;
    let msg = MlsMessageIn::tls_deserialize(&mut reader).expect("deserialize GroupInfo envelope");
    match msg.extract() {
        MlsMessageBodyIn::GroupInfo(gi) => u16::from(gi.ciphersuite()),
        _ => panic!("mls_group_info holds something that is not a GroupInfo"),
    }
}

/// Every Welcome blob the DS holds for `conversation_id`, oldest first.
pub(crate) async fn welcome_blobs(conversation_id: &str) -> Vec<Vec<u8>> {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for welcomes");
    let mut rows = conn
        .query(
            "SELECT welcome_data FROM mls_welcome WHERE conversation_id = ?1 \
             ORDER BY created_at ASC, id ASC",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("query mls_welcome");
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.expect("welcome row") {
        out.push(row.get::<Vec<u8>>(0).expect("welcome column"));
    }
    out
}

/// Ceiling for a commit that adds nobody: must stay logarithmic in the roster (#666).
pub(crate) const COMMIT_CEILING_NO_ADDS: usize = 20_480;

/// Ceiling per inlined KeyPackage (~8.7 KiB measured today).
pub(crate) const COMMIT_CEILING_PER_ADD: usize = 12_288;

/// Check each commit against its own budget: no-add commits are logarithmic, k-add commits linear in k.
pub(crate) async fn commit_budget_violation(conversation_id: &str) -> Option<String> {
    let log = world().await.log.clone();
    let conn = log.conn().await.expect("log conn for commit budgets");
    let mut rows = conn
        .query(
            "SELECT generation, epoch, LENGTH(commit_data), added_device_ids \
             FROM mls_commit_log WHERE conversation_id = ?1",
            libsql::params![conversation_id.to_string()],
        )
        .await
        .expect("query commit budgets");

    let mut worst: Option<(i64, String)> = None;
    while let Some(row) = rows.next().await.expect("commit budget row") {
        let generation: i64 = row.get(0).expect("generation");
        let epoch: i64 = row.get(1).expect("epoch");
        let size = row.get::<i64>(2).expect("commit length") as usize;
        // Comma-separated added device ids, NULL for none.
        let added = row
            .get::<Option<String>>(3)
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .map_or(0, |s| s.split(',').count());

        let allowed = COMMIT_CEILING_NO_ADDS + COMMIT_CEILING_PER_ADD * added;
        if size > allowed {
            let overage = size as i64 - allowed as i64;
            let detail = format!(
                "generation {generation} epoch {epoch}: {size} B against a {allowed} B budget \
                 ({COMMIT_CEILING_NO_ADDS} B + {added} added × {COMMIT_CEILING_PER_ADD} B) \
                 — {overage} B over"
            );
            if worst.as_ref().is_none_or(|(w, _)| overage > *w) {
                worst = Some((overage, detail));
            }
        }
    }
    worst.map(|(_, detail)| detail)
}

impl TestClient {
    /// Rotate this device's leaf (#666); `false` means another member won the epoch.
    pub(crate) async fn self_update(&self, conversation_id: &str) -> bool {
        self.try_self_update(conversation_id)
            .await
            .unwrap_or_else(|e| panic!("self_update_group({conversation_id}): {e}"))
    }

    /// Fallible [`self_update`](Self::self_update): an `Err` is a fuzzer finding.
    pub(crate) async fn try_self_update(&self, conversation_id: &str) -> Result<bool, String> {
        let user_id = self.user_id().to_string();
        pollis_lib::commands::mls::self_update_group(&self.state, conversation_id, &user_id)
            .await
            .map_err(|e| e.to_string())
    }
}

/// One bot host (#1182): its own `AppState`, keystore and data dir, like a
/// `pollis-bot` installation. No webview: hosts call the `pollis_core::commands::bots`
/// library API, not bridge commands. Lane C's runtime tests build on this.
pub(crate) struct BotHostClient {
    pub(crate) state: Arc<AppState>,
    pub(crate) keystore: Arc<dyn Keystore>,
    pub(crate) dir: std::path::PathBuf,
    pub(crate) session: Option<pollis_core::commands::bots::BotSession>,
}

impl BotHostClient {
    pub(crate) async fn new() -> Self {
        static NEXT_HOST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT_HOST.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = pollis_core::db::local::dirs_path().join(format!("bot-host-{n}"));
        Self::with_parts(Arc::new(InMemoryKeystore::new()), dir).await
    }

    /// The same keystore and data dir in a fresh state: a host process restarted.
    pub(crate) async fn restarted(&self) -> Self {
        Self::with_parts(self.keystore.clone(), self.dir.clone()).await
    }

    async fn with_parts(keystore: Arc<dyn Keystore>, dir: std::path::PathBuf) -> Self {
        let state = Arc::new(AppState::new_with_parts(world().await.config.clone(), keystore.clone()));
        state.local_dir.set(dir.clone()).expect("a fresh state has no local dir");
        Self { state, keystore, dir, session: None }
    }

    pub(crate) fn session(&self) -> &pollis_core::commands::bots::BotSession {
        self.session.as_ref().expect("bot host not paired")
    }

    pub(crate) fn bot_user_id(&self) -> &str {
        &self.session().bot_user_id
    }

    pub(crate) fn device_id(&self) -> &str {
        &self.session().device_id
    }

    /// Await the pairing, keep the session, and join the bot's group (waiting
    /// up to `wait` for a Welcome before external-joining).
    pub(crate) async fn finish_pairing(
        &mut self,
        handle: &pollis_core::commands::bots::PairingHandle,
        wait: std::time::Duration,
    ) {
        match pollis_core::commands::bots::await_pairing(&self.state, handle)
            .await
            .expect("await_pairing")
        {
            pollis_core::commands::bots::PairingOutcome::Paired(session) => self.session = Some(session),
            other => panic!("pairing did not complete: {other:?}"),
        }
        self.join(wait).await;
    }

    pub(crate) async fn join(&self, wait: std::time::Duration) {
        pollis_core::commands::bots::join_bot_group(&self.state, self.session(), wait)
            .await
            .expect("join_bot_group");
    }

    /// Ingest a channel and return the decrypted bodies this host holds for it.
    pub(crate) async fn read_channel(&self, channel_id: &str) -> Result<Vec<String>, String> {
        let user = self.bot_user_id().to_string();
        pollis_core::commands::messages::ingest_channel_envelopes(user.clone(), channel_id.to_string(), &self.state)
            .await
            .map_err(|e| e.to_string())?;
        let page = pollis_core::commands::messages::get_channel_messages(
            user,
            channel_id.to_string(),
            Some(200),
            None,
            &self.state,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(page.messages.into_iter().filter_map(|m| m.content).collect())
    }

    /// Handle the bot's approved add-host requests with no transparency log.
    pub(crate) async fn handle_approvals(&self) -> Vec<pollis_core::commands::bots::HostApprovalOutcome> {
        self.handle_approvals_with(pollis_lib::commands::transparency::AuditStatus::Unavailable).await
    }

    pub(crate) async fn handle_approvals_with(
        &self,
        log_says: pollis_lib::commands::transparency::AuditStatus,
    ) -> Vec<pollis_core::commands::bots::HostApprovalOutcome> {
        pollis_core::commands::bots::handle_host_approvals(
            &self.state,
            self.session(),
            &pollis_core::commands::bots::FixedAudit(log_says),
        )
        .await
        .expect("handle_host_approvals")
    }
}

/// The App a bot pairs with unless a test names another (#2383: there is no
/// bot without an App): the alerts App fixture, its real component and manifest.
pub(crate) fn fixture_pairing_app() -> pollis_api::bots::PairingApp {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../pollis-bot/tests/fixtures/alerts-app");
    let component = std::fs::read(format!("{dir}/app.wasm")).expect("alerts fixture component");
    let manifest = std::fs::read_to_string(format!("{dir}/pollis-app.json")).expect("alerts fixture manifest");
    let hash = pollis_app_manifest::app_hash(&component, manifest.as_bytes()).expect("app hash");
    pollis_api::bots::PairingApp {
        app_hash: pollis_app_manifest::hex(&hash),
        manifest,
        source: Some("embedded:app.wasm".into()),
        developer_key: None,
    }
}

/// Pair a new bot into `group_id` running the fixture App: the host files a
/// request naming it, `admin` types its code (the Add a bot page's preview,
/// then `create_bot` with everything the App asks for, which also approves it)
/// while the host awaits, and the host joins the group.
pub(crate) async fn pair_new_bot(admin: &TestClient, group_id: &str, name: &str) -> (BotHostClient, serde_json::Value) {
    pair_new_bot_with(admin, group_id, name, fixture_pairing_app()).await
}

/// [`pair_new_bot`] with the App the test names.
pub(crate) async fn pair_new_bot_with(
    admin: &TestClient,
    group_id: &str,
    name: &str,
    app: pollis_api::bots::PairingApp,
) -> (BotHostClient, serde_json::Value) {
    let mut host = BotHostClient::new().await;
    let handle = pollis_core::commands::bots::start_new_bot_pairing(&host.state, Some("host-1".to_string()), app)
        .await
        .expect("start_new_bot_pairing");
    let preview = admin
        .invoke_try("preview_bot_pairing", json!({ "groupId": group_id, "code": handle.code }))
        .await
        .unwrap_or_else(|e| panic!("preview_bot_pairing: {e}"));
    let input = json!({
        "groupId": group_id,
        "code": handle.code,
        "displayName": name,
        "appHash": preview["app"]["appHash"],
        "manifestHash": preview["app"]["manifestHash"],
        "grants": preview["app"]["suggestedGrants"],
    });
    let (created, outcome) = tokio::join!(
        admin.invoke_try("create_bot", json!({ "input": input })),
        pollis_core::commands::bots::await_pairing(&host.state, &handle),
    );
    let created = created.unwrap_or_else(|e| panic!("create_bot: {e}"));
    match outcome.expect("await_pairing") {
        pollis_core::commands::bots::PairingOutcome::Paired(session) => host.session = Some(session),
        other => panic!("pairing did not complete: {other:?}"),
    }
    host.join(std::time::Duration::from_secs(5)).await;
    (host, created)
}

/// The DS row of a pairing request: `(status, has_wrap, ephemeral_pub)`.
pub(crate) async fn pairing_row(request_id: &str) -> (String, bool, Vec<u8>) {
    let conn = world().await.remote.conn().await.expect("remote conn");
    let mut rows = conn
        .query(
            "SELECT status, wrapped_account_key IS NOT NULL, ephemeral_pub FROM bot_pairing_request WHERE id = ?1",
            libsql::params![request_id.to_string()],
        )
        .await
        .expect("query pairing row");
    let row = rows.next().await.expect("pairing row").expect("pairing row exists");
    (row.get(0).unwrap(), row.get::<i64>(1).unwrap() != 0, row.get(2).unwrap())
}

/// Server-side: store `host_approval` on an add-host request as if `approver`
/// had approved it — the model of a DS relaying whatever it was given.
pub(crate) async fn plant_host_approval(request_id: &str, host_approval: &str, approver_user: &str, approver_device: &str) {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(host_approval).expect("approval b64");
    let conn = world().await.remote.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE bot_pairing_request SET host_approval = ?1, reviewed_by = ?2, approver_device_id = ?3, \
         status = 'pending', wrapped_account_key = NULL, wrapped_by_device_id = NULL WHERE id = ?4",
        libsql::params![bytes, approver_user.to_string(), approver_device.to_string(), request_id.to_string()],
    )
    .await
    .expect("plant host approval");
}

/// Server-side: swap a pairing request's ephemeral key (a tampering DS).
pub(crate) async fn swap_pairing_ephemeral(request_id: &str, key: [u8; 32]) {
    let conn = world().await.remote.conn().await.expect("remote conn");
    conn.execute(
        "UPDATE bot_pairing_request SET ephemeral_pub = ?1 WHERE id = ?2",
        libsql::params![key.to_vec(), request_id.to_string()],
    )
    .await
    .expect("swap ephemeral key");
}
