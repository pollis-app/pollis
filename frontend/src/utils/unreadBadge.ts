/* The unread indicator on the app's own icon, per platform (#2262).
   macOS: the Dock badge. Windows: the taskbar button draws the window icon, so it swaps to a
   red-dot copy. Linux: both. `setBadgeCount` reaches docks that speak the Unity launcher API
   (Ubuntu Dock, Plank, KDE); panels that draw the window icon instead (Cinnamon, MATE, Xfce)
   only see the swap. Wayland compositors take the icon from the .desktop file, so there the swap
   changes nothing and costs nothing. */

import type { PollisImage, WindowProxy } from "../bridge/window";

export type BadgePlatform = "mac" | "windows" | "linux";

export interface BadgeStrategy {
  /** Call `setBadgeCount` (Dock badge, Unity launcher count). */
  badgeCount: boolean;
  /** Swap the window icon to the red-dot copy while anything is unread. */
  swapIcon: boolean;
}

export const TASKBAR_ICON_DEFAULT = "/taskbar-icon-default.png";
export const TASKBAR_ICON_UNREAD = "/taskbar-icon-notification.png";

export function badgeStrategy(platform: BadgePlatform): BadgeStrategy {
  switch (platform) {
    case "mac":
      return { badgeCount: true, swapIcon: false };
    case "windows":
      return { badgeCount: false, swapIcon: true };
    case "linux":
      return { badgeCount: true, swapIcon: true };
  }
}

/** Anything that is neither macOS nor Windows is a Linux-family desktop (the BSDs included). */
export function badgePlatform(flags: { isMac: boolean; isWindows: boolean }): BadgePlatform {
  if (flags.isMac) {
    return "mac";
  }
  if (flags.isWindows) {
    return "windows";
  }
  return "linux";
}

export interface BadgeTarget {
  win: Pick<WindowProxy, "setBadgeCount" | "setIcon">;
  /** Loads one of the two icon URLs above as an image the window accepts. */
  loadIcon: (url: string) => Promise<PollisImage>;
  platform: BadgePlatform;
}

/** Shows `total` unread on the app icon; 0 clears it. Each half fails on its own, so a missing
    launcher API never stops the icon swap and vice versa. */
export async function applyUnreadBadge(total: number, target: BadgeTarget): Promise<void> {
  const strategy = badgeStrategy(target.platform);
  const jobs: Promise<void>[] = [];
  if (strategy.badgeCount) {
    jobs.push(
      target.win.setBadgeCount(total > 0 ? total : undefined).catch((err) => {
        console.warn("[badge] setBadgeCount failed:", err);
      }),
    );
  }
  if (strategy.swapIcon) {
    jobs.push(
      target
        .loadIcon(total > 0 ? TASKBAR_ICON_UNREAD : TASKBAR_ICON_DEFAULT)
        .then((img) => target.win.setIcon(img))
        .catch((err) => {
          console.warn("[badge] setIcon failed:", err);
        }),
    );
  }
  await Promise.all(jobs);
}
