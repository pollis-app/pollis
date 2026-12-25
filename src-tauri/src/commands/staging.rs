// Shim over pollis_core::commands::staging. Edit pollis-core, not here.

#![allow(unused_imports)]
use std::sync::Arc;
use tauri::State;

use crate::error::{Error, Result};
use crate::state::AppState;
pub use pollis_core::commands::staging::*;

/// Take custody of raw IPC body bytes (no JSON number-array round trip) and return the staged handle.
#[tauri::command]
pub async fn stage_attachment(request: tauri::ipc::Request<'_>) -> Result<StagedAttachment> {
    let bytes: Vec<u8> = match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => bytes.clone(),
        tauri::ipc::InvokeBody::Json(_) => {
            return Err(Error::Other(anyhow::anyhow!(
                "stage_attachment: expected raw body, got json — the frontend must invoke \
                 with a Uint8Array"
            )));
        }
    };
    pollis_core::commands::staging::stage_attachment(bytes)
}

/// Release one staged attachment.
#[tauri::command]
pub fn discard_staged_attachment(staged_id: String) -> bool {
    pollis_core::commands::staging::discard_staged(&staged_id)
}

/// Let the renderer stream a file the user chose, by URL, instead of reading it into the webview.
#[tauri::command]
pub async fn open_file_preview(path: String, scope: State<'_, crate::pathscope::PathScope>, state: State<'_, Arc<AppState>>) -> Result<FilePreview> {
    let path = std::path::Path::new(&path);
    scope.require(path, "open_file_preview")?;
    pollis_core::commands::staging::open_file_preview(path, &state).await
}

/// Stop serving a file opened with `open_file_preview`.
#[tauri::command]
pub fn close_file_preview(id: String) -> bool {
    pollis_core::commands::staging::close_file_preview(&id)
}

/// The composer refused a file for its size: one diagnostics line, never the file's name.
#[tauri::command]
pub fn note_attachment_refused(size_bytes: u64) {
    pollis_core::diag!("[composer] refused an attachment of {size_bytes} bytes: over the size limit");
}
