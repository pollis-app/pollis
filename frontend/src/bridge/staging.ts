/** Attachment staging (`src-tauri/src/commands/staging.rs`): pasted bytes live in backend memory, never a temp file. */

import { invoke } from "./invoke";

export interface StagedAttachment {
  /** Opaque handle; pass to `send_message` / `send_vault_message` (`stagedId`) or `discardStagedAttachment`. */
  id: string;
  size_bytes: number;
}

/** Stage bytes, sent as the raw IPC body (not a JSON array). */
export async function stageAttachment(
  bytes: Uint8Array,
): Promise<StagedAttachment> {
  return invoke<StagedAttachment>("stage_attachment", bytes);
}

/** Release staged bytes the composer won't send; uploads, lock, logout and wipe also release. */
export async function discardStagedAttachment(id: string): Promise<boolean> {
  return invoke<boolean>("discard_staged_attachment", { stagedId: id });
}

export interface FilePreview {
  id: string;
  /** Loopback URL with Range support, for a `<video>`; dead once closed or locked. */
  url: string;
}

/** Stream a user-chosen file by URL, so the webview never holds the whole file. Close it when done. */
export async function openFilePreview(path: string): Promise<FilePreview> {
  return invoke<FilePreview>("open_file_preview", { path });
}

export async function closeFilePreview(id: string): Promise<boolean> {
  return invoke<boolean>("close_file_preview", { id });
}

/** One diagnostics line for a file refused for its size; the size only, never the name. */
export async function noteAttachmentRefused(sizeBytes: number): Promise<void> {
  return invoke("note_attachment_refused", { sizeBytes });
}
