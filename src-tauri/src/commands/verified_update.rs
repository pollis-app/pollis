//! The desktop auto-update, end to end in Rust (#2315): check, download, verify, install.
//!
//! An update is installed only after two independent checks pass:
//!
//! 1. **The updater's minisign signature** (Ed25519), verified by `tauri-plugin-updater` inside
//!    [`Update::download`]. With `requireSignedVersion` on (`tauri.conf.json`) the signature
//!    must also name the exact version the manifest announces, so a manifest cannot pair a
//!    newer version number with an older, genuinely signed build.
//! 2. **The binaries transparency log** (ML-DSA-44-signed heads, pinned key, inclusion proof):
//!    the downloaded file's sha256 must be a logged artifact of that release for this platform
//!    ([`pollis_core::commands::transparency::verify_update_artifact`]). Fail-closed: an
//!    unreachable log or a missing entry refuses the install.
//!
//! The renderer drives this through [`check_for_update`] and [`install_verified_update`] only;
//! it holds no updater plugin permission (`capabilities/default.json`), so it cannot reach the
//! plugin's own download/install commands, which skip step 2.

use std::future::Future;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::ipc::Channel;
use tauri_plugin_updater::{Update, UpdaterExt};

use pollis_core::commands::update::UpdateCheckPlan;
use pollis_core::state::AppState;

/// The desktop's launch waits for the check, so a server that never answers must not hold it.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The update the last [`check_for_update`] found, waiting for [`install_verified_update`].
#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

/// Mirrors `UpdateInfo` in `frontend/src/bridge/updater.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// The version on offer, without a leading `v`.
    pub version: String,
    /// The running version.
    pub current_version: String,
}

/// Progress of [`install_verified_update`]. Same wire shape as the plugin's `DownloadEvent`,
/// which the renderer already handles; mirrors `DownloadEvent` in `frontend/src/bridge/updater.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum DownloadEvent {
    #[serde(rename_all = "camelCase")]
    Started { content_length: Option<u64> },
    #[serde(rename_all = "camelCase")]
    Progress { chunk_length: usize },
    Finished,
}

/// Download `update`, verify it against the transparency log with `verify_in_log`, and only
/// then install it. Every refusal is an `Err` and nothing is installed.
///
/// `verify_in_log(version, sha256_hex)` is the log check; the app passes
/// [`pollis_core::commands::transparency::verify_update_artifact`], tests a local log.
pub async fn download_verify_install<V, F>(
    update: &Update,
    verify_in_log: V,
    mut on_event: impl FnMut(DownloadEvent),
) -> std::result::Result<(), String>
where
    V: FnOnce(String, String) -> F,
    F: Future<Output = std::result::Result<(), String>>,
{
    let mut started = false;
    // `download` checks the minisign signature and the signed version before returning.
    let bytes = update
        .download(
            |chunk_length, content_length| {
                if !started {
                    started = true;
                    on_event(DownloadEvent::Started { content_length });
                }
                on_event(DownloadEvent::Progress { chunk_length });
            },
            || {},
        )
        .await
        .map_err(|e| format!("the update failed its signature check or download: {e}"))?;
    on_event(DownloadEvent::Finished);

    let digest = hex::encode(Sha256::digest(&bytes));
    verify_in_log(update.version.clone(), digest).await?;

    // `install` verifies the signature again over exactly these bytes before writing them.
    update
        .install(&bytes)
        .map_err(|e| format!("installing the update failed: {e}"))
}

/// Look for a newer release over the overlay plan, remembering it for
/// [`install_verified_update`]. `None` when there is none or the check is blocked.
#[tauri::command]
pub async fn check_for_update<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    state: tauri::State<'_, Arc<AppState>>,
    pending: tauri::State<'_, PendingUpdate>,
) -> std::result::Result<Option<UpdateInfo>, String> {
    let plan = pollis_core::commands::update::get_update_check_plan(&state)
        .await
        .map_err(|e| e.to_string())?;
    // Bounds the check only: the plugin does not carry it over to the download.
    let mut builder = app.updater_builder().timeout(CHECK_TIMEOUT);
    match plan {
        UpdateCheckPlan::Direct => {}
        UpdateCheckPlan::Proxy { url } => {
            builder = builder.proxy(url.parse().map_err(|e| format!("bad proxy url: {e}"))?);
        }
        UpdateCheckPlan::Blocked { reason } => {
            pollis_core::diag!("[update] check skipped: {reason}");
            return Ok(None);
        }
    }
    let updater = builder.build().map_err(|e| e.to_string())?;
    let update = updater.check().await.map_err(|e| {
        pollis_core::diag!("[update] check failed: {e}");
        e.to_string()
    })?;
    let info = update.as_ref().map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
    });
    *pending.0.lock().map_err(|_| "update state poisoned".to_string())? = update;
    Ok(info)
}

/// Download, verify (signature, signed version, transparency log) and install the update
/// the last [`check_for_update`] found. The renderer relaunches afterwards.
#[tauri::command]
pub async fn install_verified_update(
    state: tauri::State<'_, Arc<AppState>>,
    pending: tauri::State<'_, PendingUpdate>,
    on_event: Channel<DownloadEvent>,
) -> std::result::Result<(), String> {
    let update = pending
        .0
        .lock()
        .map_err(|_| "update state poisoned".to_string())?
        .clone()
        .ok_or_else(|| "no update is pending; check for updates first".to_string())?;
    let overlay = state.overlay_handle();
    let result = download_verify_install(
        &update,
        |version, digest| async move {
            pollis_core::commands::transparency::verify_update_artifact(
                overlay.as_deref(),
                &version,
                &digest,
            )
            .await
        },
        |event| {
            let _ = on_event.send(event);
        },
    )
    .await;
    if let Err(e) = &result {
        pollis_core::diag!("[update] not installed: {e}");
    }
    result
}
