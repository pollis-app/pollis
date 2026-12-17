import React from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { I18nextProvider } from "react-i18next";
import "./index.css";
import "./components/ui/motion.css";
// Initializes i18next; the first render waits for the start-up language (#2186).
import i18n, { i18nReady } from "./i18n";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { appStore } from "./stores/appStore";
import { presenceStore } from "./stores/presenceStore";
import { voiceSession } from "./voice";
import { audioLevels } from "./voice/audioLevels";
import { appHandlesPaste, readClipboardText } from "./bridge";
import { onDiscordLinkReceived, onInviteLinkReceived, onJoinLinkReceived, takeDiscordLink, takeInviteLink, takeJoinLink } from "./bridge/joinLinks";
import { installAppPaste } from "./utils/appPaste";
import { installDiscordLinkIntake, installInviteLinkIntake, installJoinLinkIntake } from "./utils/joinLinkIntake";
import { discordLinkStore } from "./stores/discordLinkStore";
import { joinLinkStore } from "./stores/joinLinkStore";
import { initTheme } from "./utils/colorUtils";
import { initMotion } from "./utils/motion";

// Colour and motion tokens and the default skin, painted before anything renders (design/theme.ts).
initTheme();
initMotion();

// Platform tag for CSS (e.g. macOS already rounds corners).
const ua = navigator.userAgent;
const platformTag = /Mac OS X/.test(ua)
  ? "macos"
  : /Windows/.test(ua)
    ? "windows"
    : /Linux/.test(ua)
      ? "linux"
      : "unknown";
document.documentElement.dataset.platform = platformTag;

// On X11 the app reads pastes itself: WebKitGTK's own paste can hang on the clipboard owner (#1794).
appHandlesPaste()
  .then((handles) => {
    if (handles) {
      installAppPaste(readClipboardText);
    }
  })
  .catch(() => {});

// A pollis://join/… link the app was opened with (#2401), held for the join screens.
installJoinLinkIntake(takeJoinLink, onJoinLinkReceived);
// A pollis://invite/<token> link (the Open in Pollis button on pollis.com/invite/…), held for the app shell.
installInviteLinkIntake(takeInviteLink, onInviteLinkReceived);
// A Discord result link (the relay page's Open Pollis, #2545), held for the move and claim flows.
installDiscordLinkIntake(takeDiscordLink, onDiscordLinkReceived);

if (import.meta.env.VITE_PLAYWRIGHT === 'true') {
  (window as any).__pollisJoinLinks = joinLinkStore;
  (window as any).__pollisDiscordLinks = discordLinkStore;
  (window as any).__pollisStore = appStore;
  (window as any).__pollisVoice = voiceSession;
  (window as any).__pollisAudioLevels = audioLevels;
  (window as any).__pollisPresence = presenceStore;
}

const container = document.getElementById("root");

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 1000 * 60, // 1 minute
      gcTime: 1000 * 60 * 5, // 5 minutes (formerly cacheTime)
      // Realtime and explicit invalidations handle freshness.
      refetchOnWindowFocus: false,
      refetchOnReconnect: true,
      retry: 1,
    },
  },
});

// The query cache holds decrypted bodies; specs assert locking empties it (#851).
if (import.meta.env.VITE_PLAYWRIGHT === 'true') {
  (window as any).__pollisQueryClient = queryClient;
}

const root = createRoot(container!);

// After the start-up language's local chunk is in (no English flash). `finally`, not `then`: a broken
// chunk still renders (in English), since i18nReady is bounded and never rejects.
void i18nReady.finally(() => root.render(
  <React.StrictMode>
    <I18nextProvider i18n={i18n}>
      <ErrorBoundary>
        <QueryClientProvider client={queryClient}>
          <App />
        </QueryClientProvider>
      </ErrorBoundary>
    </I18nextProvider>
  </React.StrictMode>
));
