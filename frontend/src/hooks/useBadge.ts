import { useEffect } from 'react';
import { useTranslation } from 'react-i18next';
import { getCurrentWindow, getVersion, Image, setTrayLabels, setTrayUnread, type PollisImage } from '../bridge';
import { appStore } from '../stores/appStore';
import { useObserver } from 'mobx-react-lite';
import { useTauriReady } from './useTauriReady';
import { isMac, isWindows } from '../utils/platform';
import { logIgnored } from '../utils/log';
import { applyUnreadBadge, badgePlatform } from '../utils/unreadBadge';

// The taskbar icons (Windows, Linux), fetched once per URL.
const taskbarIcons = new Map<string, Promise<PollisImage>>();

function loadTaskbarIcon(url: string): Promise<PollisImage> {
  let icon = taskbarIcons.get(url);
  if (!icon) {
    icon = fetch(url)
      .then((res) => res.arrayBuffer())
      .then((buf) => Image.fromBytes(new Uint8Array(buf)));
    // A failed load is retried on the next change rather than cached.
    icon.catch(() => taskbarIcons.delete(url));
    taskbarIcons.set(url, icon);
  }
  return icon;
}

// One sync at a time: an icon fetch still in flight must not let an older count land last.
let badgeQueue: Promise<void> = Promise.resolve();

/**
 * Shows `total` unread on this window's app icon, the way this platform shows it (#2262).
 * @public Also imported by the real-app check `e2e/taskbar-icon-linux.js`, through the Vite dev server.
 */
export function syncUnreadBadge(total: number): Promise<void> {
  badgeQueue = badgeQueue.then(() =>
    applyUnreadBadge(total, {
      win: getCurrentWindow(),
      loadIcon: loadTaskbarIcon,
      platform: badgePlatform({ isMac, isWindows }),
    }),
  );
  return badgeQueue;
}

/** Sync unread to the Dock badge / taskbar icon (`utils/unreadBadge.ts`) and the tray. Call once from AppShell. */
export function useBadge() {
  const { isReady } = useTauriReady();
  const total = useObserver(() => appStore.totalUnread);
  const { t, i18n } = useTranslation('common');
  const language = i18n.resolvedLanguage;

  useEffect(() => {
    if (!isReady) {
      return;
    }

    void syncUnreadBadge(total);

    if (!isMac) {
      void setTrayUnread(total, t('tray.unread', { count: total })).catch((err) => {
        console.warn('[tray] setTrayUnread failed:', err);
      });
    }
  }, [isReady, total, t, language]);

  // The tray menu is drawn by the shell; hand it this language's copy on start and on every switch (#1724).
  useEffect(() => {
    if (!isReady) {
      return;
    }
    let cancelled = false;
    void getVersion()
      .then((version) => {
        if (cancelled) {
          return;
        }
        return setTrayLabels({
          open: t('tray.open'),
          muteMic: t('tray.muteMic'),
          unmuteMic: t('tray.unmuteMic'),
          muteMicIdle: t('tray.muteMicIdle'),
          version: t('tray.version', { version }),
          quit: t('tray.quit'),
        });
      })
      .catch((err) => {
        console.warn('[tray] setTrayLabels failed:', err);
      });
    return () => {
      cancelled = true;
    };
  }, [isReady, t, language]);

  useEffect(() => {
    if (!isReady) {
      return;
    }
    return () => {
      syncUnreadBadge(0).catch(logIgnored);
    };
  }, [isReady]);
}
