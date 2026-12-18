import React, { useEffect, useState, useMemo, useCallback, lazy, Suspense } from "react";
import { useTranslation } from "react-i18next";
import { Outlet, useRouter, useRouterState } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { invoke, getCurrentWindow, hideWindow } from "../../bridge";
import { TitleBar } from "./TitleBar";
import { WindowResizeEdges } from "./WindowResizeEdges";
import { BreadcrumbNav } from "./BreadcrumbNav";
import { Sidebar } from "./Sidebar";
import { RightPanel } from "./RightPanel/RightPanel";
import { useRightPanel } from "./RightPanel/useRightPanel";
import { StatusBarSummary } from "./StatusBarSummary";
import { VoiceBar } from "../Voice/VoiceBar";
import { useSkin } from "../../hooks/queries/usePreferences";
import { useHydrateUnread, useSyncReadCursors } from "../../hooks/queries/useUnread";
import { useSyncVerifications } from "../../hooks/queries/useUserProfile";
import { screenShareSession } from "../../screenshare/screenShareSession";
import { cameraSession } from "../../camera/cameraSession";
import { LoadingSpinner } from "../ui/LoaderSpinner";
import { SearchPanel } from "../SearchPanel";
// Lazy: keeps ~380 KiB of xterm.js out of cold launch (#431).
const TerminalView = lazy(() => import("../TerminalView"));
import { observer } from "mobx-react-lite";
import { appStore } from "../../stores/appStore";
import { isDropTargetActive, shouldShowDropOverlay } from "../../stores/dropTargetStore";
import { panelWidthStore } from "../../stores/panelWidthStore";
import { historyNavStore } from "../../stores/historyNavStore";
import { useUserGroupsWithChannels } from "../../hooks/queries/useGroups";
import { useLiveKitRealtime } from "../../hooks/useLiveKitRealtime";
import { useIncomingCallTakeover } from "../../hooks/useIncomingCallTakeover";
import { useCallRingback } from "../../hooks/useCallRingback";
import { useHistoryTransferRuntime } from "../../hooks/useHistoryTransferRuntime";
import { acceptIncomingCall, declineIncomingCall } from "../../voice/incomingCall";
import { flushOutbox } from "../../hooks/queries/useMessages";
import { retryDs, useDsOffline, useDsStatusFollowsLists } from "../../hooks/queries/useDsStatus";
import { useBadge } from "../../hooks/useBadge";
import { useActivityReport } from "../../hooks/useActivityReport";
import { useAutoLock } from "../../hooks/useAutoLock";
import { AlertTriangle, CloudOff, Download, Mail, Phone } from "lucide-react";
import { startUpdatePolling, stopUpdatePolling } from "../../services/updatePoller";
import { loadDeviceCallRingtone } from "../../utils/notify";
import { logIgnored } from "../../utils/log";
import { probeRender } from "../../utils/renderProbe";
import { usePreferences } from "../../hooks/queries/usePreferences";

// Longer than the caller's own 30 s ring (Call.tsx) so a healthy cancel always wins.
const INCOMING_RING_TIMEOUT_MS = 45_000;
import { voiceSession } from "../../voice";
import { toggleScreenShare } from "../../screenshare/screenShareActions";
import { toggleCamera } from "../../camera/cameraActions";
import { shareOf, cameraOf } from "../../types/voice-state";
import { useGlobalShortcut } from "../../keyboard";
import type { RouterContext } from "../../types/router";
import { PressButton } from "../ui/PressButton";
import { FOCUS_RING } from "../ui/focusRing";
import { StatusBarDismissButton } from "./StatusBarDismissButton";
import { useDiscordMoveReturns } from "../../hooks/queries/useDiscordMove";
import { useDiscordClaimReturns } from "../../hooks/queries/useDiscordClaims";
import { useInviteLinkArrivals } from "../../hooks/useInviteLinkArrivals";
import { useMessagePermalink } from "../../hooks/useMessagePermalink";
import { routeForConversation } from "../../utils/urlRouting";
import { mlsGroupHandles } from "../../utils/secretChannels";

const SIDEBAR_DEFAULT_LS_KEY = "pollis.sidebar_open_by_default";

export const AppShell: React.FC = observer(() => {
  // Unread badges from the persisted read cursor (#844).
  useHydrateUnread(appStore.currentUser?.id ?? null);
  // Converge with other devices' reads at startup and on focus (#844, #1628).
  useSyncReadCursors(appStore.currentUser?.id ?? null);
  // The same for safety-number verifications (#2482).
  useSyncVerifications(appStore.currentUser?.id ?? null);
  // Hold the account's phone pushes while the user is at this window (#2056).
  useActivityReport(appStore.currentUser?.id ?? null);
  const { t } = useTranslation("nav");
  probeRender("AppShell");
  const [isSyncing, setIsSyncing] = useState(false);
  const [isSearchOpen, setIsSearchOpen] = useState(false);
  const [isDragOver, setIsDragOver] = useState(false);
  // Read synchronously from localStorage (no flash); Cmd+B toggles only this session, not the preference.
  const [isSidebarOpen, setIsSidebarOpen] = useState<boolean>(() => {
    if (typeof window === "undefined") {
      return true;
    }
    const stored = window.localStorage.getItem(SIDEBAR_DEFAULT_LS_KEY);
    if (stored === "true") {
      return true;
    }
    if (stored === "false") {
      return false;
    }
    return true;
  });
  const queryClient = useQueryClient();
  const router = useRouter();
  // #2545: the relay page's pollis://discord-move and pollis://discord-claim links, wherever the
  // person is when one comes.
  useDiscordMoveReturns();
  useDiscordClaimReturns();
  // A pollis://invite/<token> link the app was opened with opens its invite page.
  useInviteLinkArrivals();

  const {
    setGroups,
    setChannels,
    voiceState,
    voiceCounterpartyName,
    statusBarAlert,
    setStatusBarAlert,
    voiceError,
    setVoiceError,
    // Don't destructure `isLocalSpeaking`: observer() would re-render the shell on every speech onset (#874).
    incomingCall,
    viewingScreenShareTrackKey,
    setViewingScreenShareTrackKey,
    shareStopped,
    cameraStopped,
    availableUpdateVersion,
  } = appStore;
  const activeVoiceChannelId =
    voiceState.kind === 'idle' ? null : voiceState.channelId;
  const screenShareError =
    voiceState.kind === 'joined' && voiceState.share.kind === 'failed'
      ? voiceState.share.error
      : null;
  const cameraError =
    voiceState.kind === 'joined' && voiceState.camera.kind === 'failed'
      ? voiceState.camera.error
      : null;

  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const { query: prefsQuery } = usePreferences();
  const { openPermalink } = useMessagePermalink();

  // The status-bar alert opens its conversation, a reaction's at its message (#2531); a
  // channel alert opens the channel, not a DM route.
  const openStatusBarAlert = useCallback(
    async (alert: { roomId: string; messageId?: string }) => {
      if (alert.messageId && (await openPermalink(alert.roomId, alert.messageId))) {
        return;
      }
      const route = routeForConversation(alert.roomId, groupsWithChannels ?? []);
      if (route.kind === "channel") {
        appStore.setSelectedGroupId(route.groupId);
        appStore.setSelectedChannelId(route.channelId);
        router.navigate({
          to: "/groups/$groupId/channels/$channelId",
          params: { groupId: route.groupId, channelId: route.channelId },
        });
        return;
      }
      router.navigate({ to: "/dms/$conversationId", params: { conversationId: route.conversationId } });
    },
    [openPermalink, groupsWithChannels, router],
  );

  // Mirror the preference into localStorage for the next launch.
  const sidebarDefault = prefsQuery.data?.sidebar_open_by_default;
  useEffect(() => {
    if (sidebarDefault !== undefined && typeof window !== "undefined") {
      window.localStorage.setItem(
        SIDEBAR_DEFAULT_LS_KEY,
        sidebarDefault ? "true" : "false",
      );
    }
  }, [sidebarDefault]);

  const currentUser = appStore.currentUser;
  const skin = useSkin();
  // Panel state lives in `useRightPanel`; only the toggle is needed here.
  const { toggle: toggleRightPanel } = useRightPanel();

  // A ring the caller's cancel never reached (lost packet, caller crashed) must still end.
  useEffect(() => {
    if (!incomingCall) {
      return;
    }
    const { callId } = incomingCall;
    const timer = setTimeout(() => {
      if (appStore.incomingCall?.callId === callId) {
        appStore.setIncomingCall(null);
      }
    }, INCOMING_RING_TIMEOUT_MS);
    return () => clearTimeout(timer);
  }, [incomingCall]);

  // Ringtone loop runs in Rust; needs both the ringtone toggle and allow_sound_effects.
  useEffect(() => {
    if (!incomingCall) {
      invoke("stop_ring").catch(logIgnored);
      return;
    }
    const allowGlobal = prefsQuery.data?.allow_sound_effects ?? true;
    const allowDevice = loadDeviceCallRingtone(currentUser?.id ?? null);
    if (allowGlobal && allowDevice) {
      invoke("start_ring").catch(logIgnored);
    }
    return () => {
      invoke("stop_ring").catch(logIgnored);
    };
  }, [incomingCall, currentUser?.id, prefsQuery.data?.allow_sound_effects]);

  const pathname = useRouterState({ select: (s) => s.location.pathname });

  // The terminal stays mounted once opened (PTY + scrollback survive); the URL only governs visibility.
  const isTerminal = pathname === "/terminal";
  const [terminalActivated, setTerminalActivated] = useState(false);
  useEffect(() => {
    if (isTerminal) {
      setTerminalActivated(true);
    }
  }, [isTerminal]);

  // Native file drop: show the overlay and rebroadcast paths as `pollis:pathdrop`.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;

    getCurrentWindow().onDragDropEvent((event) => {
      // No ChatInput mounted: no overlay (the bridge still preventDefaults the drop).
      if (!isDropTargetActive()) {
        setIsDragOver(false);
        return;
      }
      const dragging =
        event.payload.type === "enter" || event.payload.type === "over";
      // For pages with their own drop area (emoji upload).
      window.dispatchEvent(
        new CustomEvent("pollis:pathdragstate", { detail: { dragging } }),
      );
      if (dragging) {
        setIsDragOver(shouldShowDropOverlay());
      } else if (event.payload.type === "drop") {
        setIsDragOver(false);
        const paths = event.payload.paths;
        if (paths.length > 0) {
          window.dispatchEvent(new CustomEvent("pollis:pathdrop", { detail: { paths } }));
        }
      } else {
        setIsDragOver(false);
      }
    }).then((fn) => {
      // StrictMode: cleanup may already have run.
      if (cancelled) { fn(); } else { unlisten = fn; }
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  // Cold-launch MLS sweep (#371): poll Welcomes and process commits for every group, with `isSyncing` set.
  useEffect(() => {
    if (!currentUser) {
      return;
    }
    let cancelled = false;
    setIsSyncing(true);
    invoke('catch_up_all_mls_groups', { userId: currentUser.id })
      .catch((err) => {
        console.warn('[mls] catch_up_all_mls_groups failed:', err);
      })
      .finally(() => {
        if (!cancelled) {
          setIsSyncing(false);
          // Then drain the durable outbox (#1335).
          void flushOutbox(queryClient);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [currentUser?.id]);

  // Network back: drain the outbox (#1335). An event, not a timer.
  useEffect(() => {
    if (!currentUser) {
      return;
    }
    const onOnline = () => {
      void flushOutbox(queryClient);
    };
    window.addEventListener("online", onOnline);
    return () => {
      window.removeEventListener("online", onOnline);
    };
  }, [currentUser?.id, queryClient]);

  // Offline reading (#2469): while what is shown came from this device, try the DS again on the
  // next event that can bring it back — the network returning or the window regaining focus.
  useDsStatusFollowsLists();
  const dsOffline = useDsOffline();
  const [retryingDs, setRetryingDs] = useState(false);
  useEffect(() => {
    if (!dsOffline) {
      return;
    }
    const onBack = () => {
      void retryDs(queryClient);
    };
    window.addEventListener("online", onBack);
    window.addEventListener("focus", onBack);
    return () => {
      window.removeEventListener("online", onBack);
      window.removeEventListener("focus", onBack);
    };
  }, [dsOffline, queryClient]);
  const retryNow = useCallback(() => {
    setRetryingDs(true);
    void retryDs(queryClient).finally(() => {
      setRetryingDs(false);
    });
  }, [queryClient]);

  // Screen-share event + frame Channels; idempotent.
  useEffect(() => {
    if (!currentUser) {
      return;
    }
    screenShareSession.ensureSubscribed().catch((err) => {
      console.warn('[screenshare] ensureSubscribed failed:', err);
    });
    cameraSession.ensureSubscribed().catch((err) => {
      console.warn('[camera] ensureSubscribed failed:', err);
    });
  }, [currentUser?.id]);

  // Changes only when membership shape does; `groupsWithChannels` is a fresh array per refetch.
  const membershipSignature = useMemo(() => {
    if (!groupsWithChannels) {
      return "";
    }
    return groupsWithChannels
      .map((g) => `${g.id}:${mlsGroupHandles(g.channels).join("+")}`)
      .sort()
      .join(",");
  }, [groupsWithChannels]);

  useEffect(() => {
    if (!currentUser || !groupsWithChannels) {
      return;
    }
    for (const group of groupsWithChannels) {
      // The group's MLS group, and each secret channel's own (#2555).
      for (const handle of mlsGroupHandles(group.channels)) {
        invoke('process_pending_commits', { conversationId: handle, userId: currentUser.id }).catch((err) => {
          console.warn(`[mls] process_pending_commits for group ${group.id}:`, err);
        });
      }
    }
  }, [membershipSignature, currentUser?.id]);

  useLiveKitRealtime();
  useIncomingCallTakeover(incomingCall);
  // The caller's ringback (#1901), on the same allow_sound_effects gate as every other sound.
  useCallRingback(prefsQuery.data?.allow_sound_effects ?? true);
  useHistoryTransferRuntime();

  // Warm the lazy call chunks when idle (#874): answering a call navigates programmatically, so no spinner there.
  useEffect(() => {
    const warm = () => {
      void import("../../pages/Call").catch(logIgnored);
      void import("../../pages/IncomingCallPage").catch(logIgnored);
      void import("../../pages/VoiceChannel").catch(logIgnored);
    };
    if (typeof requestIdleCallback === "function") {
      const handle = requestIdleCallback(warm, { timeout: 5000 });
      return () => cancelIdleCallback(handle);
    }
    const handle = setTimeout(warm, 2000);
    return () => clearTimeout(handle);
  }, []);

  // Update poller (module singleton); the launch check is in App.tsx.
  useEffect(() => {
    if (import.meta.env.DEV) {
      return;
    }
    startUpdatePolling();
    return () => {
      stopUpdatePolling();
    };
  }, []);

  useBadge();

  // Idle auto-lock (#851): armed while this shell is mounted; the deadline lives in Rust.
  useAutoLock(currentUser?.id ?? null);

  useEffect(() => {
    if (!groupsWithChannels) {
      return;
    }
    setGroups(groupsWithChannels);
    for (const g of groupsWithChannels) {
      setChannels(g.id, g.channels);
    }
  }, [groupsWithChannels, setGroups, setChannels]);

  const closeSearch = useCallback(() => setIsSearchOpen(false), []);
  // Pinned so the memoised Sidebar doesn't re-render on every shell change (#874).
  const toggleSidebar = useCallback(() => setIsSidebarOpen((v) => !v), []);

  // Clamp dragged px widths when the window shrinks (#985); event-driven.
  useEffect(() => {
    const clamp = () => panelWidthStore.clampToWindow(window.innerWidth);
    // Once on mount too: the display may have changed while closed.
    clamp();
    window.addEventListener("resize", clamp);
    return () => window.removeEventListener("resize", clamp);
  }, []);

  useEffect(() => {
    const handle = () => setIsSearchOpen(true);
    window.addEventListener("pollis:open-search", handle);
    return () => window.removeEventListener("pollis:open-search", handle);
  }, []);

  // Via the router context so App.tsx can flip appState to "pin-entry".
  const { onLock } = router.options.context as RouterContext;

  // Global keyboard commands, by command id (combos in keyboard/commands.ts).

  useGlobalShortcut("app.toggleSidebar", () => {
    setIsSidebarOpen((v) => !v);
  });

  useGlobalShortcut("app.toggleRightPanel", () => {
    toggleRightPanel();
  });

  // history.back() restores the prior chat view exactly.
  useGlobalShortcut("app.toggleTerminal", () => {
    if (pathname === "/terminal") {
      router.history.back();
    } else {
      router.navigate({ to: "/terminal" });
    }
  });

  useGlobalShortcut("app.toggleSearch", () => {
    setIsSearchOpen((prev) => !prev);
  });

  useGlobalShortcut("app.lock", () => {
    onLock();
  });

  useGlobalShortcut("app.closeWindow", () => {
    hideWindow().catch(console.error);
  });

  useGlobalShortcut(
    "voice.toggleMute",
    () => {
      voiceSession
        .toggleMute()
        .catch((err) => console.error("[voice] toggleMute shortcut:", err));
    },
    { enabled: !!activeVoiceChannelId },
  );
  useGlobalShortcut(
    "voice.toggleDeafen",
    () => {
      voiceSession
        .toggleDeafen()
        .catch((err) => console.error("[voice] toggleDeafen shortcut:", err));
    },
    { enabled: !!activeVoiceChannelId },
  );

  // Hold command: `onRelease` also fires on blur/unmount, so the mic is never left open.
  useGlobalShortcut(
    "voice.pushToTalk",
    () => {
      voiceSession
        .setPushToTalkHeld(true)
        .catch((err) => console.error("[voice] pushToTalk down:", err));
    },
    {
      enabled: !!activeVoiceChannelId,
      onRelease: () => {
        voiceSession
          .releasePushToTalk()
          .catch((err) => console.error("[voice] pushToTalk up:", err));
      },
    },
  );

  useGlobalShortcut(
    "voice.leave",
    () => {
      voiceSession.leave();
    },
    { enabled: !!activeVoiceChannelId },
  );

  // Camera and screenshare need a connected room; the toggles read the live state at keypress.
  useGlobalShortcut(
    "voice.toggleCamera",
    () => {
      toggleCamera(cameraOf(appStore.voiceState));
    },
    { enabled: voiceState.kind === "joined" },
  );
  useGlobalShortcut(
    "voice.toggleScreenShare",
    () => {
      toggleScreenShare(shareOf(appStore.voiceState));
    },
    { enabled: voiceState.kind === "joined" },
  );

  // Escape = one history step, same guard as the breadcrumb back chevron. No preventDefault (capture-phase cancel handlers).
  useGlobalShortcut(
    "nav.back",
    () => {
      if (viewingScreenShareTrackKey !== null) {
        setViewingScreenShareTrackKey(null);
        return;
      }
      historyNavStore.goBack();
    },
    { enabled: !isSearchOpen, preventDefault: false },
  );

  useGlobalShortcut("app.sync", () => {
    setIsSyncing(true);
    const mlsPromises: Promise<unknown>[] = [];
    if (currentUser) {
      mlsPromises.push(
        invoke("poll_mls_welcomes", { userId: currentUser.id }).catch(
          (err) => {
            console.warn("[mls] poll_mls_welcomes on sync:", err);
          },
        ),
      );
      for (const group of groupsWithChannels ?? []) {
        for (const handle of mlsGroupHandles(group.channels)) {
          mlsPromises.push(
            invoke("process_pending_commits", {
              conversationId: handle,
              userId: currentUser.id,
            }).catch((err) => {
              console.warn(
                `[mls] process_pending_commits on sync for ${group.id}:`,
                err,
              );
            }),
          );
        }
      }
    }
    Promise.all([queryClient.invalidateQueries(), ...mlsPromises]).finally(() =>
      setIsSyncing(false),
    );
  });

  useEffect(() => {
    const handleWindowFocus = () => {
      if (!document.activeElement || document.activeElement === document.body) {
        const menu = document.querySelector<HTMLElement>('[role="menu"]');
        if (menu) {
          menu.focus();
          return;
        }
        const input = document.querySelector<HTMLElement>(
          'input:not([type="hidden"]), textarea'
        );
        input?.focus();
      }
    };
    window.addEventListener("focus", handleWindowFocus);
    return () => window.removeEventListener("focus", handleWindowFocus);
  }, []);

  useEffect(() => {
    if (statusBarAlert && pathname.includes(statusBarAlert.roomId)) {
      setStatusBarAlert(null);
    }
  }, [pathname, statusBarAlert, setStatusBarAlert]);

  // The bar is chrome, never a solid accent fill (#1965): Modern's is neutral, Terminal's the
  // ground with accent ink, on every screen.
  const modern = skin === "modern";
  const barBg = modern ? "var(--c-surface)" : "var(--c-bg)";
  const barInk = modern ? "var(--c-text-dim)" : "var(--c-accent)";

  const voiceChannelName = useMemo(() => {
    if (!activeVoiceChannelId) {
      return t("shell.voiceChannelFallback");
    }
    if (activeVoiceChannelId.startsWith("call-")) {
      const peerId =
        voiceState.kind === "joined" || voiceState.kind === "joining"
          ? voiceState.counterpartyUserId
          : null;
      if (peerId) {
        if (voiceCounterpartyName) {
          return voiceCounterpartyName;
        }
        if (incomingCall && incomingCall.callerId === peerId) {
          return incomingCall.callerUsername;
        }
      }
      return t("shell.callChannel");
    }
    for (const g of groupsWithChannels ?? []) {
      const ch = g.channels.find((c) => c.id === activeVoiceChannelId);
      if (ch) {
        return ch.name;
      }
    }
    return t("shell.voiceChannelFallback");
  }, [activeVoiceChannelId, groupsWithChannels, voiceState, voiceCounterpartyName, incomingCall, t]);

  return (
    <div
      data-testid="terminal-app"
      className="bg-bg"
      style={{
        height: "100%",
        width: "100%",
        display: "flex",
        flexDirection: "column",
        overflow: "hidden",
        position: "relative",
      }}
    >
      <WindowResizeEdges />

      <SearchPanel isOpen={isSearchOpen} onClose={closeSearch} />

      <TitleBar />

      <BreadcrumbNav />

      <div style={{ flex: 1, overflow: "hidden", display: "flex", flexDirection: "row", position: "relative" }}>
        <Sidebar isOpen={isSidebarOpen} onToggle={toggleSidebar} />
        <div
          style={{
            flex: 1,
            overflow: "hidden",
            display: isTerminal ? "none" : "flex",
            flexDirection: "column",
            minWidth: 0,
            position: "relative",
          }}
        >
          <Outlet />
        </div>
        {/* Right panel (#824): a flex sibling, so it reflows the log. */}
        {!isTerminal && <RightPanel />}
        {terminalActivated && (
          <div
            style={{
              flex: 1,
              overflow: "hidden",
              display: isTerminal ? "flex" : "none",
              flexDirection: "column",
              minWidth: 0,
            }}
          >
            <Suspense fallback={null}>
              <TerminalView visible={isTerminal} />
            </Suspense>
          </div>
        )}
      </div>

      {/* Only once joined: controls need a connected room. */}
      {voiceState.kind === 'joined' && skin === 'terminal' && (
        <VoiceBar
          channelId={voiceState.channelId}
          channelName={voiceChannelName}
        />
      )}

      {isDragOver && (
        <div
          className="absolute inset-0 flex items-center justify-center pointer-events-none"
          style={{ zIndex: 9000, background: "rgba(0,0,0,0.7)" }}
        >
          <div className="flex flex-col items-center gap-2 border-2 border-dashed border-accent rounded-panel py-7 px-14">
            <span className="text-body font-mono text-accent">
              {t("shell.dropFiles")}
            </span>
          </div>
        </div>
      )}

      <div
        className="border-t border-line"
        data-testid="status-bar"
        style={{
          flexShrink: 0,
          background: barBg,
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          padding: "8px 10px",
        }}
      >
        <StatusBarSummary color={barInk} />
        <div className="flex items-center gap-3">
        {availableUpdateVersion && (
          <PressButton
            data-testid="status-bar-update-available"
            className="text-secondary font-mono flex items-center gap-1 cursor-pointer border-0"
            style={{
              color: barInk,
              background: "none",
              padding: 0,
              lineHeight: 0,
            }}
            onClick={() => router.navigate({ to: "/update" })}
            aria-label={t("statusBar.updateAvailableTitle", { version: availableUpdateVersion })}
            title={t("statusBar.updateAvailableTitle", { version: availableUpdateVersion })}
          >
            <Download className="w-4 h-4" />
            <span>{t("statusBar.updateAvailable")}</span>
          </PressButton>
        )}
        {/* Fixed-height slot so the bar doesn't reflow. */}
        <div className="flex items-center justify-end h-4 leading-none">
        {incomingCall ? (
          <div
            data-testid="status-bar-incoming-call"
            className="flex items-center gap-2"
            style={{ color: barInk }}
          >
            <PressButton
              data-testid="status-bar-incoming-call-accept"
              activateOn="click"
              className={`text-secondary font-mono status-bar-blink flex items-center gap-1 cursor-pointer border-0 bg-transparent p-0 text-inherit rounded-chip ${FOCUS_RING}`}
              onClick={() => acceptIncomingCall(router, incomingCall)}
              aria-label={t("statusBar.answerCall", { username: incomingCall.callerUsername })}
            >
              <Phone className="w-4 h-4" />: <bdi>@{incomingCall.callerUsername}</bdi>
            </PressButton>
            <StatusBarDismissButton
              data-testid="status-bar-incoming-call-decline"
              onClick={() => declineIncomingCall(incomingCall)}
              ariaLabel={t("statusBar.declineCall")}
            />
          </div>
        ) : voiceError ? (
          <div
            data-testid="status-bar-voice-error"
            className="flex items-center gap-2"
            style={{ color: barInk }}
          >
            <span className="text-secondary font-mono flex items-center gap-1">
              <AlertTriangle className="w-4 h-4" />
              {voiceError}
            </span>
            <StatusBarDismissButton
              data-testid="status-bar-voice-error-dismiss"
              onClick={() => setVoiceError(null)}
              ariaLabel={t("statusBar.dismissVoiceError")}
            />
          </div>
        ) : screenShareError ? (
          <div
            data-testid="status-bar-screenshare-error"
            className="flex items-center gap-2 min-w-0 flex-1"
            style={{ color: barInk }}
          >
            <span
              className="text-secondary font-mono flex items-center gap-1 min-w-0 truncate"
              title={screenShareError}
            >
              <AlertTriangle className="w-4 h-4 flex-shrink-0" />
              <span className="truncate">{screenShareError}</span>
            </span>
            <StatusBarDismissButton
              data-testid="status-bar-screenshare-error-dismiss"
              onClick={() => shareStopped()}
              ariaLabel={t("statusBar.dismissScreenShareError")}
            />
          </div>
        ) : cameraError ? (
          <div
            data-testid="status-bar-camera-error"
            className="flex items-center gap-2 min-w-0 flex-1"
            style={{ color: barInk }}
          >
            <span
              className="text-secondary font-mono flex items-center gap-1 min-w-0 truncate"
              title={cameraError}
            >
              <AlertTriangle className="w-4 h-4 flex-shrink-0" />
              <span className="truncate">{cameraError}</span>
            </span>
            <StatusBarDismissButton
              data-testid="status-bar-camera-error-dismiss"
              onClick={() => cameraStopped()}
              ariaLabel={t("statusBar.dismissCameraError")}
            />
          </div>
        ) : statusBarAlert ? (
          <PressButton
            data-testid="status-bar-alert"
            activateOn="click"
            className={`text-secondary font-mono status-bar-blink flex items-center gap-1 cursor-pointer border-0 bg-transparent p-0 rounded-chip ${FOCUS_RING}`}
            style={{ color: barInk }}
            onClick={() => {
              void openStatusBarAlert(statusBarAlert);
              setStatusBarAlert(null);
            }}
          >
            <Mail className="w-4 h-4" />: <bdi>@{statusBarAlert.senderUsername}</bdi>
          </PressButton>
        ) : dsOffline ? (
          <div
            data-testid="status-bar-offline"
            className="flex items-center gap-2 min-w-0"
            style={{ color: barInk }}
          >
            <span className="text-secondary font-mono flex items-center gap-1 min-w-0 truncate">
              <CloudOff className="w-4 h-4 flex-shrink-0 text-warning" />
              <span className="truncate">{t("statusBar.offline")}</span>
            </span>
            {retryingDs ? (
              <LoadingSpinner size="sm" />
            ) : (
              <PressButton
                data-testid="status-bar-offline-retry"
                activateOn="click"
                className={`text-secondary font-mono underline cursor-pointer border-0 bg-transparent p-0 text-inherit rounded-chip ${FOCUS_RING}`}
                onClick={retryNow}
                aria-label={t("statusBar.offlineRetryLabel")}
              >
                {t("statusBar.offlineRetry")}
              </PressButton>
            )}
          </div>
        ) : isSyncing ? (
          <div
            data-testid="status-bar-syncing"
            className="flex items-center gap-1.5 text-secondary font-mono pointer-events-none"
            style={{ color: barInk }}
          >
            <span>{t("statusBar.syncing")}</span>
            <LoadingSpinner size="sm" />
          </div>
        ) : null}
        </div>
        </div>
      </div>
    </div>
  );
});
