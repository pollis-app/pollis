import {
  useEffect,
  useState,
  useCallback,
  useRef,
} from "react";
import { useTranslation } from "react-i18next";
import { invoke, listen, onDeviceRevoked, deviceWasRevoked, onUpgradeRequired } from "./bridge";
import { observer } from "mobx-react-lite";
import { appStore } from "./stores/appStore";
import { LoginScreen } from "./components/Auth/LoginScreen";
import { SaveSecretKeyScreen } from "./components/Auth/SaveSecretKeyScreen";
import { PinCreateScreen } from "./components/Auth/PinCreateScreen";
import { PinEntryScreen } from "./components/Auth/PinEntryScreen";
import { EnrollmentGateScreen } from "./components/Auth/EnrollmentGateScreen";
import { EnrollmentApprovalPrompt } from "./components/Auth/EnrollmentApprovalPrompt";
import { TerminalApp } from "./components/TerminalApp";
import { TitleBar } from "./components/Layout/TitleBar";
import { BackdropScreen } from "./components/Auth/BackdropScreen";
import { Card } from "./components/ui/Card";
import { UpdateScreen } from "./components/UpdateScreen";
import { HistoryOfferScreen } from "./components/HistoryTransfer/HistoryOfferScreen";
import { AppearanceChoiceScreen } from "./components/Auth/AppearanceChoiceScreen";
import { isFreshSignIn, needsAppearanceChoice } from "./utils/firstRunAppearance";
import { isSupported } from "./utils/historyTransfer";
import { updateWinsOverSession } from "./utils/launchChecks";
import { ClientBlockedScreen } from "./components/ClientBlockedScreen";
import type { ManagedInstallInfo, ClientPolicyStatus } from "./types";
import * as api from "./services/api";
import { getPreference, applyPreferences, applyDeviceFontSize, useApplyPreferences, usePreferences } from "./hooks/queries/usePreferences";
import { restoreWindowState, useWindowState } from "./hooks/useWindowState";
import type { User, AccountInfo } from "./types";
import { LoadingSpinner } from "./components/ui/LoaderSpinner";
import { Button } from "./components/ui/Button";
import { useQueryClient } from "@tanstack/react-query";
import { installTrayVoiceBridge, installVoiceBridge } from "./voice";
import { clearAllDrafts } from "./utils/drafts";
import { AUTO_LOCK_EVENT } from "./utils/autoLock";
import { clearsQueryCache } from "./utils/queryCacheLifecycle";
import { adoptUserLanguage } from "./i18n";
import { forgetBootLook } from "./utils/colorUtils";

type AppState =
  | "initializing"
  | "loading"
  | "email-auth"
  | "save-secret-key"
  | "pin-create"
  | "pin-entry"
  | "enrollment-required"
  | "logout-confirm"
  | "identity-setup"
  | "history-offer"
  | "appearance-choice"
  | "update-required"
  | "ready";

// Dev-only: expose device list on window.__POLLIS_DEBUG__ for console inspection.
function setupDebugDevices(userId: string) {
  api.listUserDevices(userId).then((devices) => {
    (window as unknown as Record<string, unknown>).__POLLIS_DEBUG__ = { userId, devices };
    console.table(devices.map((d) => ({
      device_id: d.device_id,
      is_current: d.is_current ? "<<< THIS" : "",
      last_seen: d.last_seen,
    })));
  }).catch((err) => {
    console.warn("[debug] failed to fetch devices:", err);
  });
}

function MainApp() {
  const { t } = useTranslation("auth");
  const {
    currentUser,
    setCurrentUser,
    pendingEnrollmentApproval,
    setPendingEnrollmentApproval,
  } = appStore;
  const updateRequired = appStore.updateRequired;
  const clientBlocked = appStore.clientBlocked;

  const [appState, setAppState] = useState<AppState>("initializing");
  const [knownAccounts, setKnownAccounts] = useState<AccountInfo[]>([]);
  // First-device Secret Key; component state only, never persisted.
  const [pendingSecretKey, setPendingSecretKey] = useState<string | null>(null);
  const [pendingEnrollmentUser, setPendingEnrollmentUser] = useState<User | null>(null);
  // QR device link (#1207): approval happens on the QR's device, so no code.
  const [pendingEnrollmentLinked, setPendingEnrollmentLinked] = useState(false);
  // User queued for PIN setup or entry.
  const [pendingPinUser, setPendingPinUser] = useState<User | null>(null);
  // Why the last session ended when the user did not end it (#1338).
  const [sessionNotice, setSessionNotice] = useState<string | null>(null);
  // #1735: this sign-in enrolled the device through another one, so offer that device's history.
  const enrolledThisSessionRef = useRef(false);
  const [historyOffer, setHistoryOffer] = useState<{ user: User; sources: api.TransferSource[] } | null>(null);
  // #1924: this sign-in is the account's first on this install, so a skin-less account picks its look.
  const freshSignInRef = useRef(false);


  /// Final phase of any sign-in; call only after signup or enrollment completes.
  const completeSignIn = useCallback(async (user: User) => {
    // Before the shell renders, so a shared OS account switches language at sign-in.
    await adoptUserLanguage(user.id);
    // #2185: identity and preferences are independent, so they run together; each keeps its
    // own try/catch, and `ready` still waits for initializeIdentity's Welcome joins.
    const identityReady = (async () => {
      try {
        await api.initializeIdentity(user.id);
      } catch (err) {
        console.error("[App] Failed to initialize identity:", err);
      }
    })();
    const preferencesRead = (async (): Promise<string | null> => {
      try {
        const json = await invoke<string>("get_preferences", { userId: user.id });
        const prefs = {
          accent_color: getPreference<string | undefined>(json, "accent_color", undefined),
          background_color: getPreference<string | undefined>(json, "background_color", undefined),
          font_size: getPreference<string | undefined>(json, "font_size", undefined),
          shortcut_overrides: getPreference<{ [commandId: string]: string } | undefined>(
            json,
            "shortcut_overrides",
            undefined,
          ),
        };
        applyPreferences(prefs);
        // Font size is device-local; the legacy remote field (if any) seeds it once.
        applyDeviceFontSize(user.id, prefs);
        return json;
      } catch {
        return null;
      }
    })();
    const [, preferencesJson] = await Promise.all([identityReady, preferencesRead]);
    if (import.meta.env.DEV) {
      setupDebugDevices(user.id);
    }
    const askAppearance = needsAppearanceChoice(freshSignInRef.current, preferencesJson);
    freshSignInRef.current = false;
    setCurrentUser(user);
    setAppState(askAppearance ? "appearance-choice" : "ready");
  }, [setCurrentUser]);

  // skipUpdate: the user already chose to keep this build after a failed update (#1758).
  const checkStoredSession = useCallback(async (opts?: { skipUpdate?: boolean }) => {
    try {
      // #1611: the minimum-version check comes first — before the updater, unlock or any DS
      // traffic. A cache that already allows this build lets launch go on while a fresh check
      // runs behind it (a block it finds still lands); a cached block, or no cache, waits for the
      // check, which the core bounds to a few seconds and fails open.
      const cached = await invoke<ClientPolicyStatus>("peek_client_policy").catch(() => null);
      if (cached && !cached.blocked && cached.source === "cache") {
        invoke<ClientPolicyStatus>("check_client_policy", { force: true })
          .then((status) => {
            if (status.blocked) {
              appStore.setClientBlocked(status);
            }
          })
          .catch((e) => console.warn("[App] client policy check failed:", e));
      } else {
        const policy = await invoke<ClientPolicyStatus>("check_client_policy", { force: true }).catch(
          (e) => {
            console.warn("[App] client policy check failed:", e);
            return null;
          },
        );
        if (policy?.blocked) {
          appStore.setClientBlocked(policy);
          return;
        }
      }

      // Launch-time auto-update, skipped for package-manager installs and dev builds. It runs
      // alongside the session reads (#2185); an available update still wins before anything.
      const checkForUpdate = async (): Promise<boolean> => {
        if (import.meta.env.DEV || opts?.skipUpdate) {
          return false;
        }
        const managed = await invoke<ManagedInstallInfo | null>(
          "detect_managed_install",
        ).catch(() => null);
        if (managed) {
          return false;
        }
        const { check: checkUpdate } = await import("./bridge");
        return !!(await checkUpdate());
      };
      const readSession = async () => {
        const session = await api.getSession();
        if (!session) {
          return { session };
        }
        // Revoked while offline: confirm registration; errors fall through.
        const stillRegistered = await api
          .isCurrentDeviceRegistered(session.user.id)
          .catch(() => true);
        if (!stillRegistered || session.enrollmentRequired) {
          return { session, stillRegistered };
        }
        return { session, stillRegistered, unlockState: await api.getUnlockState() };
      };
      const launch = await updateWinsOverSession(checkForUpdate, readSession);
      if (launch.kind === "update") {
        await invoke("mark_update_required");
        setAppState("update-required");
        return;
      }

      const { session, stillRegistered, unlockState } = launch.value;
      if (session) {
        if (!stillRegistered) {
          deviceWasRevoked();
          return;
        }

        if (session.enrollmentRequired || !unlockState) {
          // Never enrolled (or keystore wiped): the gate comes first.
          setPendingEnrollmentUser(session.user);
          setAppState("enrollment-required");
          return;
        }

        // `is_unlocked` is in-memory; pre-PIN upgrades (`pin_set=false`) go to create.
        if (unlockState.pin_set && !unlockState.is_unlocked) {
          setPendingPinUser(session.user);
          setAppState("pin-entry");
          return;
        }
        if (!unlockState.pin_set) {
          setPendingPinUser(session.user);
          setAppState("pin-create");
          return;
        }

        await completeSignIn(session.user);
      } else {
        try {
          const index = await api.listKnownAccounts();
          setKnownAccounts(index.accounts);
        } catch {
        }
        setAppState("email-auth");
      }
    } catch (error) {
      console.error("[App] Error checking session:", error);
      setAppState("email-auth");
    }
  }, [completeSignIn]);

  const hasInitializedRef = useRef(false);

  useEffect(() => {
    if (hasInitializedRef.current) {
      return;
    }
    hasInitializedRef.current = true;
    restoreWindowState();
    checkStoredSession();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // #1611: a 426 (or a cached block) refuses every command with `upgrade_required`; show why.
  useEffect(
    () =>
      onUpgradeRequired(async () => {
        // Only the core's verdict blocks: a late or stray rejection after an unblock must not.
        const status = await invoke<ClientPolicyStatus>("get_client_policy_status").catch(() => null);
        if (status?.blocked) {
          appStore.setClientBlocked(status);
        }
      }),
    [],
  );

  // #1611: a long-running window is re-checked when it regains focus; the core throttles it.
  useEffect(() => {
    const recheck = () => {
      invoke<ClientPolicyStatus>("check_client_policy", { force: false })
        .then((status) => {
          if (status.blocked) {
            appStore.setClientBlocked(status);
          }
        })
        .catch((e) => console.warn("[App] client policy re-check failed:", e));
    };
    window.addEventListener("focus", recheck);
    return () => window.removeEventListener("focus", recheck);
  }, []);

  useEffect(() => {
    if (appState !== "logout-confirm") {
      return;
    }
    const handle = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setAppState("ready");
      }
    };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [appState]);

  useWindowState();

  useApplyPreferences();

  // Wire voice lifecycle side effects once per app lifetime.
  const queryClient = useQueryClient();
  const prefsQuery = usePreferences().query;
  const prefsRef = useRef(prefsQuery.data);
  prefsRef.current = prefsQuery.data;
  useEffect(() => {
    const handle = installVoiceBridge({
      queryClient,
      preferencesProvider: () => prefsRef.current,
    });
    const trayHandle = installTrayVoiceBridge();
    return () => {
      handle.dispose();
      trayHandle.dispose();
    };
  }, [queryClient]);

  // currentUser cleared while "ready" (e.g. account deletion): go to auth.
  useEffect(() => {
    if (appState === "ready" && !currentUser) {
      setAppState("email-auth");
    }
  }, [appState, currentUser]);

  // Drafts aren't persisted; drop them on any active-user change.
  useEffect(() => {
    clearAllDrafts();
  }, [currentUser?.id]);

  // Locking must empty the query cache, which holds decrypted bodies and outlives AppShell (#851, #1256).
  useEffect(() => {
    if (clearsQueryCache(appState)) {
      queryClient.clear();
    }
  }, [appState, queryClient]);

  const handleAuthSuccess = useCallback(async (result: api.AuthResult) => {
    freshSignInRef.current = isFreshSignIn(result, knownAccounts.map((a) => a.user_id));
    // First-device signup: confirm the Secret Key was saved.
    if (result.newSecretKey) {
      setPendingSecretKey(result.newSecretKey);
      setPendingEnrollmentUser(result.user);
      setAppState("save-secret-key");
      return;
    }

    // Returning device without account_id_key: enrollment gate.
    if (result.enrollmentRequired) {
      setPendingEnrollmentUser(result.user);
      setPendingEnrollmentLinked(result.linked ?? false);
      setAppState("enrollment-required");
      return;
    }

    // Normal returning user: PIN entry or create.
    try {
      const unlockState = await api.getUnlockState();
      setPendingPinUser(result.user);
      setAppState(unlockState.pin_set ? "pin-entry" : "pin-create");
    } catch (err) {
      console.error("[App] getUnlockState failed, falling back to PIN create:", err);
      setPendingPinUser(result.user);
      setAppState("pin-create");
    }
  }, [knownAccounts]);

  const handleSecretKeySaved = useCallback(async () => {
    setPendingSecretKey(null);
    if (pendingEnrollmentUser) {
      // Hand off to PIN create; `account_id_key` exists so `set_pin` can wrap it.
      const user = pendingEnrollmentUser;
      setPendingEnrollmentUser(null);
      setPendingPinUser(user);
      setAppState("pin-create");
    } else {
      setAppState("email-auth");
    }
  }, [pendingEnrollmentUser]);

  const handleEnrolled = useCallback(async (approvedByDevice: boolean) => {
    if (pendingEnrollmentUser) {
      // #1735: the link-time history offer follows a device approval only (as on mobile).
      enrolledThisSessionRef.current = approvedByDevice;
      const user = pendingEnrollmentUser;
      setPendingEnrollmentUser(null);
      setPendingPinUser(user);
      setAppState("pin-create");
    } else {
      setAppState("email-auth");
    }
  }, [pendingEnrollmentUser]);

  const handlePinCreated = useCallback(async () => {
    if (pendingPinUser) {
      const user = pendingPinUser;
      setPendingPinUser(null);
      setAppState("identity-setup");
      // After set_pin; publishes the device cert and joins existing groups + DMs. Idempotent.
      try {
        await api.finalizeDeviceEnrollment(user.id);
      } catch (err) {
        console.error("[App] finalizeDeviceEnrollment failed:", err);
      }
      // #1735: after the joins, before the app: offer to copy history from another of the user's devices.
      if (enrolledThisSessionRef.current) {
        enrolledThisSessionRef.current = false;
        const sources = await api.listHistoryTransferSources().catch((err) => {
          console.warn("[App] listHistoryTransferSources failed:", err);
          return [] as api.TransferSource[];
        });
        if (sources.some(isSupported)) {
          setHistoryOffer({ user, sources });
          setAppState("history-offer");
          return;
        }
      }
      await completeSignIn(user);
    } else {
      setAppState("email-auth");
    }
  }, [pendingPinUser, completeSignIn]);

  const handlePinUnlocked = useCallback(async () => {
    if (pendingPinUser) {
      const user = pendingPinUser;
      setPendingPinUser(null);
      setAppState("identity-setup");
      await completeSignIn(user);
    } else {
      setAppState("email-auth");
    }
  }, [pendingPinUser, completeSignIn]);

  const handlePinForgot = useCallback(async () => {
    // "Forgot PIN" runs Secret-Key recovery, which sets a new PIN.
    if (pendingPinUser) {
      setPendingEnrollmentUser(pendingPinUser);
      setPendingPinUser(null);
      setAppState("enrollment-required");
    } else {
      setAppState("email-auth");
    }
  }, [pendingPinUser]);

  const handlePinSwitchAccount = useCallback(async () => {
    setPendingPinUser(null);
    try {
      await api.logout(false);
    } catch (err) {
      console.error("[App] logout during pin switch-account failed:", err);
    }
    appStore.logout();
    try {
      const index = await api.listKnownAccounts();
      setKnownAccounts(index.accounts);
    } catch {
    }
    setAppState("email-auth");
  }, []);

  const handleEnrollmentCancelled = useCallback(async () => {
    setPendingEnrollmentUser(null);
    setPendingSecretKey(null);
    try {
      await api.logout(false);
    } catch (err) {
      console.error("[App] logout during enrollment cancel failed:", err);
    }
    appStore.logout();
    try {
      const index = await api.listKnownAccounts();
      setKnownAccounts(index.accounts);
    } catch {
    }
    setAppState("email-auth");
  }, []);

  const handleLogout = useCallback(() => {
    setAppState("logout-confirm");
  }, []);

  // Cmd/Ctrl+L: lock without dropping the session.
  const handleLock = useCallback(async () => {
    if (!currentUser) {
      return;
    }
    try {
      await api.lockUnlock();
    } catch (err) {
      console.error("[App] lock failed:", err);
    }
    setPendingPinUser(currentUser);
    setAppState("pin-entry");
  }, [currentUser]);

  // Rust already locked (#851); reuse `handleLock` so there is one path.
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void listen(AUTO_LOCK_EVENT, () => {
      void handleLock();
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [handleLock]);

  const handleDeleteAccount = useCallback(() => {
    setAppState("email-auth");
  }, []);

  const handleLogoutConfirm = useCallback(async (deleteData: boolean) => {
    try {
      await api.logout(deleteData);
    } catch (error) {
      console.error("Failed to logout:", error);
    }
    if (deleteData) {
      forgetBootLook();
    }
    appStore.logout();
    try {
      const index = await api.listKnownAccounts();
      setKnownAccounts(index.accounts);
    } catch {
    }
    setAppState("email-auth");
  }, []);

  // #1338: revoked elsewhere; end the session and say why on sign-in.
  useEffect(
    () =>
      onDeviceRevoked(async () => {
        // Late rejections: act only if THIS device is the revoked one.
        const revoked = await invoke<boolean>("is_current_device_revoked").catch(() => false);
        if (!revoked) {
          return;
        }
        console.warn("[App] this device was removed from the account — signing out");
        try {
          // The core wipes a revoked device itself; the app never asks for it.
          await api.logout(false);
        } catch (error) {
          console.error("Failed to logout a revoked device:", error);
        }
        appStore.logout();
        setPendingPinUser(null);
        setPendingEnrollmentUser(null);
        setPendingSecretKey(null);
        try {
          const index = await api.listKnownAccounts();
          setKnownAccounts(index.accounts);
        } catch {
        }
        setSessionNotice(t("login.deviceRemoved"));
        setAppState("email-auth");
      }),
    [t],
  );

  if (clientBlocked) {
    return (
      <ClientBlockedScreen
        status={clientBlocked}
        onUnblocked={() => {
          appStore.setClientBlocked(null);
          // Blocked at launch: carry on with the launch sequence it stopped.
          if (appState === "initializing") {
            void checkStoredSession();
          }
        }}
      />
    );
  }

  if (appState === "update-required" || updateRequired) {
    const continueWithoutUpdating = async () => {
      // Lift the core's send block that `mark_update_required` set for the install.
      await invoke("clear_update_required").catch((e) => console.warn("clear_update_required failed", e));
      appStore.setUpdateRequired(false);
      // Stopped at launch: resume the sequence the update interrupted. From Settings → Update the
      // app was already running and simply comes back.
      if (appState === "update-required") {
        setAppState("initializing");
        void checkStoredSession({ skipUpdate: true });
      }
    };
    return (
      <div style={{ height: "100%", width: "100%", display: "flex", flexDirection: "column" }}>
        <TitleBar />
        <UpdateScreen onContinue={continueWithoutUpdating} />
      </div>
    );
  }

  if (appState === "initializing") {
    return (
      <div
        data-testid="loading-screen"
        className="flex items-center justify-center h-full w-full bg-bg"
      >
        <span
          data-testid="loading-spinner"
          className="text-secondary font-mono text-muted"
        >
          {t("shell.initializing")}
        </span>
      </div>
    );
  }

  if (appState === "email-auth") {
    return (
      <LoginScreen
        knownAccounts={knownAccounts}
        onAuthSuccess={(result) => {
          setSessionNotice(null);
          return handleAuthSuccess(result);
        }}
        onWipeComplete={() => setKnownAccounts([])}
        notice={sessionNotice}
      />
    );
  }

  if (appState === "logout-confirm") {
    return (
      <BackdropScreen data-testid="logout-confirm-screen" backdropOpacity={0.2} backdropSpeed={0.2}>
        <div className="flex-1 flex items-center justify-center" style={{ position: "relative", zIndex: 1 }}>
          <Card padding="lg" style={{ width: "100%", maxWidth: 360 }}>
            <div className="flex flex-col gap-5">
              <div>
                <h2 className="text-body font-mono font-semibold text-fg">
                  {t("shell.signOutTitle")}
                </h2>
                <p className="text-secondary mt-1 font-mono text-muted">
                  {t("shell.signOutQuestion")}
                </p>
              </div>

              <div className="flex flex-col gap-3">
                <Button
                  data-testid="logout-delete-data-button"
                  onClick={() => handleLogoutConfirm(true)}
                  variant="danger"
                  className="w-full"
                >
                  {t("shell.signOutDelete")}
                </Button>
                <Button
                  data-testid="logout-keep-data-button"
                  onClick={() => handleLogoutConfirm(false)}
                  className="w-full"
                >
                  {t("shell.signOutKeep")}
                </Button>
                <Button
                  data-testid="logout-cancel-button"
                  onClick={() => setAppState("ready")}
                  variant="ghost"
                  className="w-full"
                >
                  {t("common:actions.cancel")}
                </Button>
              </div>
            </div>
          </Card>
        </div>
      </BackdropScreen>
    );
  }

  if (appState === "identity-setup") {
    return (
      <BackdropScreen data-testid="identity-setup-screen" backdropOpacity={0.35}>
        <div className="flex-1 flex items-center justify-center" style={{ position: "relative", zIndex: 1 }}>
          <Card padding="lg" style={{ width: "clamp(280px, 100%, 400px)" }}>
            <div className="flex flex-col gap-3">
              <span
                data-testid="identity-setup-message"
                className="font-mono font-semibold text-accent"
              >
                {t("shell.welcome")}
              </span>
              <p className="text-secondary font-mono flex items-center gap-2 text-fg">
                <span>
                  {t("shell.gettingReady")}
                </span>
                <LoadingSpinner size="sm" />
              </p>
            </div>
          </Card>
        </div>
      </BackdropScreen>
    );
  }

  if (appState === "history-offer" && historyOffer) {
    const offerUser = historyOffer.user;
    return (
      <HistoryOfferScreen
        sources={historyOffer.sources}
        onContinue={() => {
          setHistoryOffer(null);
          setAppState("identity-setup");
          void completeSignIn(offerUser);
        }}
      />
    );
  }

  if (appState === "appearance-choice" && currentUser) {
    return <AppearanceChoiceScreen onDone={() => setAppState("ready")} />;
  }

  if (appState === "save-secret-key" && pendingSecretKey) {
    return (
      <SaveSecretKeyScreen
        secretKey={pendingSecretKey}
        email={pendingEnrollmentUser?.email ?? currentUser?.email ?? null}
        onConfirmed={handleSecretKeySaved}
      />
    );
  }

  if (appState === "pin-create" && pendingPinUser) {
    return (
      <PinCreateScreen
        onCreated={handlePinCreated}
        headline={t("pinCreate.headline")}
        subline={t("pinCreate.subline")}
      />
    );
  }

  if (appState === "pin-entry" && pendingPinUser) {
    return (
      <PinEntryScreen
        userId={pendingPinUser.id}
        username={pendingPinUser.username}
        onUnlocked={handlePinUnlocked}
        onForgotPin={handlePinForgot}
        onSwitchAccount={handlePinSwitchAccount}
      />
    );
  }

  if (appState === "enrollment-required" && pendingEnrollmentUser) {
    return (
      <EnrollmentGateScreen
        linked={pendingEnrollmentLinked}
        userId={pendingEnrollmentUser.id}
        userEmail={pendingEnrollmentUser.email ?? ""}
        onEnrolled={handleEnrolled}
        onCancel={handleEnrollmentCancelled}
        onResetComplete={(newKey) => {
          // Show the new Secret Key once before the main app.
          setPendingSecretKey(newKey);
          setAppState("save-secret-key");
        }}
      />
    );
  }

  if (appState === "ready" && currentUser) {
    return (
      <div
        data-testid="app-ready"
        style={{ height: "100%", width: "100%", display: "flex", flexDirection: "column", overflow: "hidden", position: "relative" }}
      >
        <div style={{ flex: 1, overflow: "hidden" }}>
          <TerminalApp onLogout={handleLogout} onLock={handleLock} onDeleteAccount={handleDeleteAccount} />
        </div>
        {/* Global enrollment-approval takeover. Layered above the main app
            UI so the user MUST act on it before continuing. The overlay
            element itself is fixed-position. */}
        {pendingEnrollmentApproval && (
          <EnrollmentApprovalPrompt
            requestId={pendingEnrollmentApproval.requestId}
            newDeviceId={pendingEnrollmentApproval.newDeviceId}
            onResolved={() => setPendingEnrollmentApproval(null)}
          />
        )}
      </div>
    );
  }

  return (
    <div
      data-testid="loading-screen"
      className="flex items-center justify-center h-full w-full bg-bg"
    >
      <span
        data-testid="loading-spinner"
        className="text-secondary font-mono text-muted"
      >
        {t("shell.loading")}
      </span>
    </div>
  );
}

export default observer(MainApp);
