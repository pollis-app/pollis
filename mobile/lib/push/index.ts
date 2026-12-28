// Push client. Payloads are content-free: only an opaque handle `h` (#1122, #1157). Everything degrades without throwing.

import { AppState, Platform, Linking } from "react-native";
import * as Notifications from "expo-notifications";
import Constants from "expo-constants";
import * as Application from "expo-application";
import * as SecureStore from "expo-secure-store";
import { invoke } from "../native";
import i18n from "../../i18n";
import { readPayloadRouting, readRouting, type Routing } from "./routing";
import { takeLaunchTap } from "./launchTap";
import { createPushRegistrar, createTokenEchoFilter, type EnsureOptions } from "./registration";
import { conversationOfPresented, dismissesOnRead, handleOfPresented, postedBy, trayHandles, type Presented } from "./dismiss";
import { dismissHandles } from "./dismissTask";
import { pushCapsFor } from "./caps";
import { createInstallSecret } from "./installSecret";
import { embeddedExtra } from "../buildInfo";
import { isTitleless, nativeOpenConversation, presentInForeground } from "./presentation";
import { appStore } from "../../stores/appStore";

/** Longest the foreground handler waits to learn which conversation a push is for. */
const FOREGROUND_RESOLVE_MS = 1500;

/** The conversation a foreground push is for, only when one is on screen; else null, unresolved. */
async function foregroundConversation(data: unknown): Promise<string | null> {
  if (nativeOpenConversation(appStore.openConversationId, AppState.currentState) === null) {
    return null;
  }
  const timeout = new Promise<null>((resolve) => setTimeout(() => resolve(null), FOREGROUND_RESOLVE_MS));
  const routed = await Promise.race([resolveNotificationRouting(data), timeout]);
  return routed?.conversationId ?? null;
}

// Content-free foreground presentation (no sound, no badge). Safe at module load.
// A title-less push (an Android rich push the native handler already posted, a `{d}` dismissal)
// is never presented, or it would show as a second, blank notification. Nor is one for the chat
// on screen (#2056): the open chat shows the message, as Android's native handler already does.
Notifications.setNotificationHandler({
  handleNotification: async (notification) => {
    const content = notification.request.content;
    const show =
      !isTitleless(content) &&
      presentInForeground(
        content,
        await foregroundConversation(content.data),
        appStore.openConversationId,
        AppState.currentState,
      );
    return {
      shouldShowBanner: show,
      shouldShowList: show,
      shouldPlaySound: false,
      shouldSetBadge: false,
    };
  },
});

/** Android 8+ drops notifications with no channel. Idempotent. */
async function ensureAndroidChannel(): Promise<void> {
  if (Platform.OS !== "android") {
    return;
  }
  await Notifications.setNotificationChannelAsync("default", {
    name: i18n.t("mobile:push.channelMessages"),
    importance: Notifications.AndroidImportance.DEFAULT,
    showBadge: false,
  });
}

/**
 * The iOS simulator's APNs token is a sandbox one, but a simulator build carries no provisioning
 * profile for Expo to read `aps-environment` from, so Expo would register it as production and the
 * push would never reach the simulator (#2231). Compile-time on the native side: a device build
 * never answers SIMULATOR, so devices keep Expo's own detection.
 */
async function isIosSimulator(): Promise<boolean> {
  if (Platform.OS !== "ios") {
    return false;
  }
  try {
    return (
      (await Application.getIosApplicationReleaseTypeAsync()) ===
      Application.ApplicationReleaseType.SIMULATOR
    );
  } catch {
    return false;
  }
}

// #2219: kept where Expo keeps the installation id its token follows (keychain, after first
// unlock, this device only), so the secret outlives exactly what the token outlives.
const INSTALL_SECRET_KEY = "pollis.push.installSecret";
const INSTALL_SECRET_OPTIONS: SecureStore.SecureStoreOptions = {
  keychainAccessible: SecureStore.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY,
};
const installSecret = createInstallSecret({
  read: () => SecureStore.getItemAsync(INSTALL_SECRET_KEY, INSTALL_SECRET_OPTIONS),
  write: (secret) => SecureStore.setItemAsync(INSTALL_SECRET_KEY, secret, INSTALL_SECRET_OPTIONS),
  mint: () => invoke<string>("new_push_install_secret"),
  warn: (message, error) => {
    console.warn(message, error);
  },
});

// Our own token requests, so their echo on the token event is not taken for a rotation (#1610).
const tokenEcho = createTokenEchoFilter();

// Marks a user registered only once register_push_token succeeded (#1423).
const registrar = createPushRegistrar({
  getPermissions: () => Notifications.getPermissionsAsync(),
  requestPermissions: () => Notifications.requestPermissionsAsync(),
  prepare: ensureAndroidChannel,
  getToken: async () => {
    // No EAS projectId in bare/dev builds: degrade rather than throw.
    const projectId =
      Constants.expoConfig?.extra?.eas?.projectId ?? Constants.easConfig?.projectId;
    if (!projectId) {
      console.warn("[push] no EAS projectId — skipping push token registration");
      return null;
    }
    const devicePushToken = await Notifications.getDevicePushTokenAsync();
    tokenEcho.noteOwn(String(devicePushToken.data));
    // `development: false` leaves Expo's own detection in place.
    const development = await isIosSimulator();
    return (await Notifications.getExpoPushTokenAsync({ projectId, devicePushToken, development })).data;
  },
  register: async (userId, token) => {
    await invoke("register_push_token", {
      userId,
      token,
      platform: Platform.OS,
      // #1599: sent on every register, since the DS replaces the stored caps each time.
      caps: pushCapsFor(embeddedExtra(), Platform.OS),
      installSecret: await installSecret(),
    });
    tokenEcho.confirmOwn();
  },
  warn: (message, error) => {
    console.warn(message, error);
  },
});

/** Sign-out released this device's token on the DS (#2259), so whoever signs in next registers. */
export function forgetPushRegistrations(): void {
  registrar.forgetAll();
}

/** Permission + registration; never throws. `prompt` may fire the one-shot OS prompt (never at login). */
export function ensurePushRegistration(
  userId: string,
  options: EnsureOptions = {},
): Promise<string | null> {
  return registrar.ensure(userId, { prompt: true, ...options });
}

/** Calls `onRotation` when the OS rotates the push token (#1423), never for our own request's echo. Returns a disposer. */
export function addPushTokenRotationListener(onRotation: () => void): () => void {
  const sub = Notifications.addPushTokenListener((token) => {
    if (!tokenEcho.isRotation(String(token.data))) {
      return;
    }
    onRotation();
  });
  return () => {
    sub.remove();
  };
}

export async function getPushPermissionInfo(): Promise<{
  granted: boolean;
  canAskAgain: boolean;
}> {
  const status = await Notifications.getPermissionsAsync();
  return { granted: status.granted, canAskAgain: status.canAskAgain };
}

export function openNotificationSettings(): Promise<void> {
  return Linking.openSettings();
}

export interface PushHandlers {
  // Passes data unresolved: the caller may hold the tap until unlock.
  onTap: (data: unknown) => void;
  onDataReceived: (conversationId: string, kind: string) => void;
}

export type { Routing } from "./routing";

// Resolve a payload to something routable; null means open the app.
export async function resolveNotificationRouting(data: unknown): Promise<Routing | null> {
  const decided = readPayloadRouting(data);
  if (decided === null) {
    return null;
  }
  try {
    const resolved = await invoke<Record<string, unknown> | null>("resolve_push_handle", {
      handle: decided.handle,
    });
    return readRouting(resolved);
  } catch {
    // Offline or expired handle: degrade to opening the app rather than guess.
  }
  return null;
}

/**
 * The tap that cold-started the app (#1422); taken once and cleared so it never routes twice. On
 * Android a tap on a notification the rich-push handler posted reaches this store through
 * `PushTapActivity` (#1614), whatever state the app's task was in.
 */
export function takeLaunchNotificationData(): unknown | null {
  return takeLaunchTap({
    getLast: () => Notifications.getLastNotificationResponse(),
    clear: () => Notifications.clearLastNotificationResponse(),
  });
}

export function addPushListeners(handlers: PushHandlers): () => void {
  const responseSub = Notifications.addNotificationResponseReceivedListener(
    (response) => {
      try {
        Notifications.clearLastNotificationResponse();
      } catch {
        // Unavailable: routing this tap again later is harmless.
      }
      handlers.onTap(response.notification.request.content.data);
    },
  );

  const receivedSub = Notifications.addNotificationReceivedListener(
    (notification) => {
      void (async () => {
        const conv = await resolveNotificationRouting(notification.request.content.data);
        if (conv) {
          handlers.onDataReceived(conv.conversationId, conv.kind);
        }
      })();
    },
  );

  return () => {
    responseSub.remove();
    receivedSub.remove();
  };
}

// Clearing read notifications (#1508): see ./dismiss.ts and ./dismissTask.ts.

async function presentedTray(): Promise<Presented[]> {
  const presented = await Notifications.getPresentedNotificationsAsync();
  return presented.map((n) => ({
    identifier: n.request.identifier,
    data: n.request.content.data,
    postedAt: n.date,
    threadId: "threadIdentifier" in n.request.content ? n.request.content.threadIdentifier : null,
  }));
}

/**
 * Clear this device's tray notifications for a conversation that was read, but only those
 * already posted when it was read (`postedBy`). `fromCursorSync` (#1508 path 4, a read learned
 * from another device) keeps reaction notifications: see `dismissesOnRead`. A notification that
 * names its own conversation needs no network (#2612); only the rest are resolved through the DS,
 * and what that cannot resolve is left to the other paths.
 */
export async function dismissConversationNotifications(
  conversationId: string,
  opts: { fromCursorSync?: boolean } = {},
): Promise<void> {
  // Taken before any await: the tray is read later, possibly after Android thawed the process.
  const readAt = Date.now();
  try {
    const tray = await presentedTray();
    const covered = tray.filter((n) => handleOfPresented(n) !== null && postedBy(n, readAt));
    if (!opts.fromCursorSync) {
      const known = covered.filter((n) => conversationOfPresented(n) === conversationId);
      await dismissHandles(trayHandles(known));
    }
    // A cursor sync also needs the kind, which only the DS tells apart on every platform.
    const unresolved = covered.filter((n) => {
      const own = conversationOfPresented(n);
      return own === null || (opts.fromCursorSync === true && own === conversationId);
    });
    if (unresolved.length === 0) {
      return;
    }
    const matches = await Promise.all(
      unresolved.map(async (n) => {
        const routing = await resolveNotificationRouting({ h: handleOfPresented(n) });
        return dismissesOnRead(routing, conversationId, opts.fromCursorSync === true)
          ? handleOfPresented(n)
          : null;
      }),
    );
    await dismissHandles(matches.filter((h): h is string => h !== null));
  } catch {
    // The other two paths still clear it.
  }
}

/** Clear tray notifications the DS records as read. Never guess from local unread counts. */
export async function reconcileReadNotifications(userId: string): Promise<void> {
  try {
    const handles = trayHandles(await presentedTray());
    if (handles.length === 0) {
      return;
    }
    const read = await invoke<string[]>("dismissed_push_handles", { userId, handles });
    if (Array.isArray(read) && read.length > 0) {
      await dismissHandles(read);
    }
  } catch {
    // Offline, an older DS (404), or no tray access: try again next time.
  }
}
