//! The plain C ABI (#1599). Declared in `pollis-core/include/pollis_notify.h`.
//!
//! Every function here is callable from any thread, before or without `init_pollis`, and never
//! returns NULL from a string-returning call.

use std::ffi::{c_char, CStr, CString};
use std::time::Duration;

/// Budget used when the host passes 0.
const DEFAULT_BUDGET_MS: u32 = 20_000;

const INTERNAL: &str = r#"{"ok":false,"reason":"internal"}"#;

/// Fetch, decrypt and preview pending messages. Returns an owned JSON string; free it with
/// [`pollis_string_free`].
///
/// # Safety
/// `data_dir` must be NULL or a valid NUL-terminated string; so must `handle`.
#[no_mangle]
pub unsafe extern "C" fn pollis_notify_fetch(
    data_dir: *const c_char,
    handle: *const c_char,
    budget_ms: u32,
) -> *mut c_char {
    let data_dir = opt_str(data_dir);
    let handle = opt_str(handle);
    let started = std::time::Instant::now();
    let json = std::panic::catch_unwind(move || fetch_json(data_dir, handle, budget_ms))
        .unwrap_or_else(|_| INTERNAL.to_string());
    crate::diag!("[notify] push fetch: {} in {}ms", summary(&json), started.elapsed().as_millis());
    to_c(json)
}

/// A line the host adds to the diagnostics log under `[notify]`, e.g. what the OS was doing
/// to the app's network when a fetch failed. Never message content.
///
/// # Safety
/// `line` must be NULL (ignored) or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn pollis_notify_note(line: *const c_char) {
    if let Some(line) = opt_str(line).filter(|l| !l.is_empty()) {
        let _ = std::panic::catch_unwind(|| crate::diag!("[notify] {line}"));
    }
}

/// Wait up to `timeout_ms` for the follow-up work earlier fetches deferred (#1804): their
/// watermark advance and delivered receipt. True when nothing is left.
#[no_mangle]
pub extern "C" fn pollis_notify_settle(timeout_ms: u32) -> bool {
    std::panic::catch_unwind(|| {
        let rt = crate::bridge::worker_runtime();
        let timeout = Duration::from_millis(u64::from(timeout_ms));
        rt.block_on(rt.spawn(super::scope::settle(timeout)))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// The outcome of a fetch without its content: `ok mode=full items=2` or `failed network`.
fn summary(json: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    if v["ok"].as_bool() == Some(true) {
        format!(
            "ok mode={} items={}",
            v["mode"].as_str().unwrap_or("?"),
            v["items"].as_array().map_or(0, Vec::len)
        )
    } else {
        format!("failed {}", v["reason"].as_str().unwrap_or("internal"))
    }
}

/// Free a string returned by this library. NULL is a no-op.
///
/// # Safety
/// `s` must come from this library and not have been freed already.
#[no_mangle]
pub unsafe extern "C" fn pollis_string_free(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    drop(CString::from_raw(s));
}

/// Relocate the data dir (iOS: the App Group container) without changing the keystore
/// namespace. The app calls it before `init_pollis`; `init_pollis` then migrates once.
///
/// # Safety
/// `dir` must be NULL (ignored) or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn pollis_set_data_dir_override(dir: *const c_char) {
    if let Some(dir) = opt_str(dir).filter(|d| !d.is_empty()) {
        crate::db::local::set_data_dir_override(dir);
    }
}

/// iOS: the keychain access group shared with the extension, e.g.
/// `"<TEAMID>.com.pollis.shared"`. Overrides the `PollisKeychainAccessGroup` Info.plist key.
/// A no-op elsewhere.
///
/// # Safety
/// `group` must be NULL (ignored) or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn pollis_set_keychain_access_group(group: *const c_char) {
    #[cfg(target_os = "ios")]
    if let Some(group) = opt_str(group) {
        crate::keystore::set_ios_keychain_access_group(&group);
    }
    #[cfg(not(target_os = "ios"))]
    let _ = group;
}

/// Whether a send is in flight in this process. Never blocks on the network or the database.
#[no_mangle]
pub extern "C" fn pollis_sends_in_flight() -> bool {
    std::panic::catch_unwind(|| super::lock::suspend::sends_in_flight() > 0).unwrap_or(false)
}

/// Whether the app in this process still has a message to send; false when it is locked or not
/// running. Reads the database: call it off the main thread.
#[no_mangle]
pub extern "C" fn pollis_outbox_has_unsent() -> bool {
    std::panic::catch_unwind(|| {
        let Some(app) = crate::bridge::app_state() else {
            return false;
        };
        let rt = crate::bridge::worker_runtime();
        rt.block_on(rt.spawn(async move { crate::commands::messages::has_unsent(&app).await }))
            .ok()
            .flatten()
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// Block up to `timeout_ms` for the sends in flight. True when none is left.
#[no_mangle]
pub extern "C" fn pollis_sends_wait(timeout_ms: u32) -> bool {
    std::panic::catch_unwind(|| {
        super::lock::suspend::wait_for_sends(Duration::from_millis(u64::from(timeout_ms)))
    })
    .unwrap_or(true)
}

/// Send what is still unsent, with or without the app running ([`super::outbox`]). Blocks for
/// about `budget_ms`. True when something is left and the host should try again.
///
/// # Safety
/// `data_dir` must be NULL or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn pollis_outbox_flush(data_dir: *const c_char, budget_ms: u32) -> bool {
    let data_dir = opt_str(data_dir).filter(|d| !d.is_empty());
    std::panic::catch_unwind(move || {
        let Some(data_dir) = data_dir else {
            return false;
        };
        flush_outbox(std::path::PathBuf::from(data_dir), Duration::from_millis(u64::from(budget_ms)))
            == super::outbox::Flushed::Remaining
    })
    .unwrap_or(false)
}

/// The app is entering the background: call SYNCHRONOUSLY in `applicationDidEnterBackground`,
/// before dispatching anything, and pass the result to [`pollis_app_will_suspend`].
#[no_mangle]
pub extern "C" fn pollis_app_suspend_ticket() -> u64 {
    super::lock::suspend::ticket()
}

/// Off the main thread, inside a `beginBackgroundTask` assertion (it blocks up to
/// `timeout_ms`): let the sends in flight finish, then stop new holds of `state.lock`, wait for
/// the open ones, and checkpoint and close the app's database connection, so the suspended app
/// holds no lock in the App Group container (`0xdead10cc`). Does nothing if
/// [`pollis_app_did_resume`] ran since `ticket`. Returns true when nothing is held.
#[no_mangle]
pub extern "C" fn pollis_app_will_suspend(ticket: u64, timeout_ms: u32) -> bool {
    std::panic::catch_unwind(|| {
        crate::bridge::prepare_for_suspend(ticket, Duration::from_millis(u64::from(timeout_ms)))
    })
    .unwrap_or(false)
}

/// The background task's expiration handler: release `state.lock` and close the database
/// now, whatever is still in flight, within about a second, then the host ends the task.
/// Does nothing if [`pollis_app_did_resume`] ran since `ticket`.
#[no_mangle]
pub extern "C" fn pollis_app_suspend_expired(ticket: u64) {
    let _ = std::panic::catch_unwind(|| crate::bridge::force_release_for_suspend(ticket));
}

/// The app is back in the foreground: holds may start again at once, and the database
/// reopens off the calling thread (or on the next command, whichever is first). Never blocks;
/// call it on the main thread.
#[no_mangle]
pub extern "C" fn pollis_app_did_resume() {
    let _ = std::panic::catch_unwind(crate::bridge::resume_after_suspend);
}

/// Set this process up for headless work in `data_dir`, unless the app already runs here.
/// `None` when the app has never started on this build.
fn headless_config(data_dir: &std::path::Path) -> Option<crate::config::Config> {
    super::host::adopt_data_dir(data_dir);
    crate::diag::ensure_init(&crate::diag::log_dir(data_dir));
    // An extension never mints a keystore key; see `keystore::forbid_key_creation`. Only when
    // the app is not running in this process (Android may call this in-process).
    if !crate::bridge::is_initialized() {
        crate::keystore::forbid_key_creation();
    }
    // #2399: the app's config lives in its server's data dir.
    crate::server::activate_dirs();
    super::host::load_config(&crate::db::local::dirs_path())
}

fn flush_outbox(data_dir: std::path::PathBuf, budget: Duration) -> super::outbox::Flushed {
    use super::outbox::{self, Flushed};
    let rt = crate::bridge::worker_runtime();
    if let Some(app) = crate::bridge::app_state() {
        let in_app = rt.block_on(rt.spawn(async move { outbox::run_in_app(&app, budget).await }));
        if let Ok(Some(flushed)) = in_app {
            return flushed;
        }
    }
    let Some(config) = headless_config(&data_dir) else {
        return Flushed::Done;
    };
    let params = outbox::Params {
        keystore: crate::keystore::default_os_keystore(),
        config,
        budget,
        #[cfg(any(test, feature = "test-harness"))]
        local_dir: None,
    };
    rt.block_on(rt.spawn(outbox::run(params))).unwrap_or(Flushed::Remaining)
}

fn fetch_json(data_dir: Option<String>, handle: Option<String>, budget_ms: u32) -> String {
    let Some(data_dir) = data_dir.filter(|d| !d.is_empty()) else {
        return INTERNAL.to_string();
    };
    let data_dir = std::path::PathBuf::from(data_dir);
    let budget = Duration::from_millis(u64::from(if budget_ms == 0 {
        DEFAULT_BUDGET_MS
    } else {
        budget_ms
    }));

    let rt = crate::bridge::worker_runtime();
    // The app runs in this process and is unlocked (Android): fetch on its own state rather
    // than locking it out of its own ingest (#1610).
    if let Some(app) = crate::bridge::app_state() {
        let h = handle.clone();
        let in_app = rt.block_on(rt.spawn(async move {
            super::fetch::run_in_app(&app, h.as_deref(), budget).await
        }));
        if let Ok(Some(outcome)) = in_app {
            return outcome.to_json();
        }
    }

    let Some(config) = headless_config(&data_dir) else {
        // The app has never started on this build: nothing is set up for a headless fetch.
        return super::fetch::Outcome::Failed(super::fetch::Reason::NotLoggedIn).to_json();
    };
    let params = super::fetch::Params {
        keystore: crate::keystore::default_os_keystore(),
        config,
        handle,
        budget,
        #[cfg(any(test, feature = "test-harness"))]
        local_dir: None,
    };
    // The bridge's big-stack workers: an extension thread's stack is far too small for
    // SQLCipher and MLS, and one shared runtime keeps the HTTP pool consistent in-process.
    match rt.block_on(rt.spawn(super::fetch::run(params))) {
        Ok(outcome) => outcome.to_json(),
        Err(_) => INTERNAL.to_string(),
    }
}

/// A host's C string, or `None` for NULL or invalid UTF-8.
///
/// # Safety
/// `p` must be NULL or a valid NUL-terminated string.
pub(crate) unsafe fn opt_str(p: *const c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    CStr::from_ptr(p).to_str().ok().map(str::to_string)
}

/// An owned C string for the host to free with [`pollis_string_free`]; never NULL.
pub(crate) fn to_c(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| c"{\"ok\":false,\"reason\":\"internal\"}".to_owned())
        .into_raw()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_data_dir_is_internal_not_a_crash() {
        // SAFETY: NULL is allowed for both; the result is freed once.
        unsafe {
            let out = pollis_notify_fetch(std::ptr::null(), std::ptr::null(), 10);
            assert!(!out.is_null());
            assert_eq!(CStr::from_ptr(out).to_str().unwrap(), INTERNAL);
            pollis_string_free(out);
            pollis_string_free(std::ptr::null_mut());
        }
    }

    #[test]
    fn a_summary_names_the_outcome_never_the_content() {
        let ok = r#"{"ok":true,"mode":"full","items":[{"body":"secret","sender_name":"x"}]}"#;
        assert_eq!(summary(ok), "ok mode=full items=1");
        assert_eq!(summary(r#"{"ok":false,"reason":"network"}"#), "failed network");
        assert_eq!(summary("not json"), "failed internal");
    }
}
