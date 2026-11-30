// The one place a mobile session ends (#1256); `sweepStalePlaintext()` is the startup half.

import { router } from "expo-router";
import { appStore } from "../../stores/appStore";
import { queryClient } from "../queryClient";
import { clearMediaCache } from "../media/cache";
import { clearExportArchives } from "../exportDir";
import { clearEmojiCache } from "../emojiCache";
import { clearAvatarCache } from "../avatarCache";
import { clearAllDrafts } from "../drafts";
import { discardAllShares, setShareTargetEnabled } from "../share/native";
import { releaseAllShares } from "../share/pending";
import { forgetPushRegistrations } from "../push";
import { oncePerProcess, sweepPlaintext, tearDownSession } from "./teardown";

export function endSession(): Promise<void> {
  // The core released the push token on the way out (#2259); the next sign-in registers again.
  forgetPushRegistrations();
  return tearDownSession({
    resetStore: appStore.logout,
    leaveSignedInScreens: () => {
      // Pop the whole stack: a replace would leave an open chat mounted under sign-in.
      if (router.canDismiss()) {
        router.dismissAll();
      }
      router.replace("/(auth)/email");
    },
    clearQueryCache: async () => {
      await queryClient.cancelQueries();
      queryClient.clear();
    },
    clearMediaCache,
    clearExportArchives,
    clearEmojiCache,
    clearAvatarCache,
    clearDrafts: clearAllDrafts,
    clearShares: async () => {
      releaseAllShares();
      await setShareTargetEnabled(false);
      await discardAllShares();
    },
  });
}

export const sweepStalePlaintext = oncePerProcess(
  sweepPlaintext({ clearMediaCache, clearExportArchives }),
);
