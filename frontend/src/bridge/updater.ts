/**
 * The desktop auto-update (#2315). Rust does all of it: `check_for_update` applies the overlay
 * plan (direct, proxy or skipped) and `install_verified_update` downloads, checks the signature
 * and the binaries transparency log, then installs. The renderer has no updater plugin access.
 */

import { Channel, invoke } from "./invoke";

/** Mirrors `DownloadEvent` in `src-tauri/src/commands/verified_update.rs`. */
export type DownloadEvent =
  | { event: "Started"; data: { contentLength?: number } }
  | {
      event: "Progress";
      data: {
        chunkLength: number;
      };
    }
  | { event: "Finished" };

/** Mirrors `UpdateInfo` in `src-tauri/src/commands/verified_update.rs`. */
interface UpdateInfo {
  version: string;
  currentVersion: string;
}

export interface PollisUpdate {
  version: string;
  downloadAndInstall(progress?: (e: DownloadEvent) => void): Promise<void>;
}

export async function check(): Promise<PollisUpdate | null> {
  const info = await invoke<UpdateInfo | null>("check_for_update");
  if (!info) {
    return null;
  }
  return {
    version: info.version,
    async downloadAndInstall(progress?: (e: DownloadEvent) => void): Promise<void> {
      const onEvent = new Channel<DownloadEvent>();
      onEvent.onmessage = (e) => progress?.(e);
      await invoke("install_verified_update", { onEvent });
    },
  };
}
