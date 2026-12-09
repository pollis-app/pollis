// "Verify this build" (#2480): desktop's `useVerifyOwnBuild`, for what a phone runs. The core
// hashes the over-the-air JS bundle expo-updates launched and checks it against the binaries
// transparency log with desktop's own pin and verdict code. The pollis.com APK also checks the
// APK it was installed from (#2470); store builds are re-signed by Apple and Google, unlogged.

import { Platform } from "react-native";
import { useMutation } from "@tanstack/react-query";
import * as FileSystem from "expo-file-system/legacy";
import * as Updates from "expo-updates";
import { invoke } from "../../lib/native";
import { getBuildInfo } from "../../lib/buildInfo";
import { otaBundlePath, type LaunchAssetRef } from "../../lib/otaBundlePath";
import type { CheckReason } from "../../lib/checkReason";

/** Mirrors Rust `BuildVerifyStatus` (`pollis-core/src/commands/transparency.rs`). */
export type BuildVerifyStatus = "verified" | "pending" | "mismatch" | "unavailable";

/** Mirrors Rust `BuildVerifyReport`; the release report is not read here. */
export interface BuildVerifyReport {
  status: BuildVerifyStatus;
  /** One line (English); the reason, worded, is `reason`. */
  detail: string;
  reason?: CheckReason | null;
  version: string;
  commit: string | null;
  my_payload_sha256: string;
}

/** Mirrors Rust `MobileBuild`. */
export interface MobileBuild {
  platform: "ios" | "android";
  appVersion: string;
  update: { id: string; bundlePath: string } | null;
  /** The embedded install channel: `sideload` makes the core also check the APK (#2470). */
  installChannel: string | null;
}

/** What this install is running, for the core. Native values only, so an OTA cannot fake them. */
export function runningMobileBuild(): MobileBuild {
  const info = getBuildInfo();
  const os = Platform.OS === "ios" ? "ios" : "android";
  const launchAsset = (Updates.manifest as { launchAsset?: LaunchAssetRef } | null | undefined)
    ?.launchAsset;
  return {
    platform: os,
    appVersion: info.version ?? "",
    update: info.ota
      ? {
          id: info.ota.id,
          // An unknown path is sent empty: the core then reports the build unreadable.
          bundlePath: otaBundlePath(os, FileSystem.documentDirectory, launchAsset) ?? "",
        }
      : null,
    installChannel: info.channel,
  };
}

/** On demand (a mutation), never on mount: the check fetches the whole binaries tree. */
export function useVerifyOwnBuild() {
  return useMutation({
    // Tactile feedback (#1286), a tick on asking: the verdict is advisory, never a "success".
    meta: { haptic: { mutate: "toggle" } },
    mutationFn: async (): Promise<BuildVerifyReport> => {
      return await invoke<BuildVerifyReport>("verify_own_build", { build: runningMobileBuild() });
    },
  });
}
