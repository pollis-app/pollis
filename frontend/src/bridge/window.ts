/** Window bridge over `@tauri-apps/api/window`; only the methods the renderer uses. */

import { type DragDropPayload } from "./runtime";

type UnlistenFn = () => void;

export class LogicalSize {
  readonly width: number;
  readonly height: number;
  readonly type = "Logical" as const;
  constructor(width: number, height: number) {
    this.width = width;
    this.height = height;
  }
}

export class LogicalPosition {
  readonly x: number;
  readonly y: number;
  readonly type = "Logical" as const;
  constructor(x: number, y: number) {
    this.x = x;
    this.y = y;
  }
}

type SizeArg = { width: number; height: number } | LogicalSize;
type PositionArg = { x: number; y: number } | LogicalPosition;

/** Mirrors Tauri's `ResizeDirection`. */
export type ResizeDirection =
  | "North"
  | "NorthEast"
  | "East"
  | "SouthEast"
  | "South"
  | "SouthWest"
  | "West"
  | "NorthWest";

export interface PollisImage {
  // The real Tauri `Image`; `bytes` keeps the type structural.
  readonly bytes?: Uint8Array;
}

export interface WindowProxy {
  setSize: (size: SizeArg) => Promise<void>;
  setPosition: (pos: PositionArg) => Promise<void>;
  center: () => Promise<void>;
  innerSize: () => Promise<{ width: number; height: number }>;
  outerPosition: () => Promise<{ x: number; y: number }>;
  scaleFactor: () => Promise<number>;
  onResized: (cb: () => void) => Promise<UnlistenFn>;
  onMoved: (cb: () => void) => Promise<UnlistenFn>;
  onDragDropEvent: (cb: (event: { payload: DragDropPayload }) => void) => Promise<UnlistenFn>;
  setBadgeCount: (n: number | undefined) => Promise<void>;
  setIcon: (img: PollisImage) => Promise<void>;
  minimize: () => Promise<void>;
  toggleMaximize: () => Promise<void>;
  close: () => Promise<void>;
  hide: () => Promise<void>;
  show: () => Promise<void>;
  startDragging: () => Promise<void>;
  startResizeDragging: (direction: ResizeDirection) => Promise<void>;
}

// Lazy, so a browser-only build never loads the Tauri window module. The load itself is shared,
// so calls made before it finishes still reach the window in the order they were made (#2262).
let tauriWindowProxy: Promise<WindowProxy> | null = null;
function tauriWindow(): Promise<WindowProxy> {
  if (!tauriWindowProxy) {
    tauriWindowProxy = loadTauriWindow();
    tauriWindowProxy.catch(() => {
      tauriWindowProxy = null;
    });
  }
  return tauriWindowProxy;
}

async function loadTauriWindow(): Promise<WindowProxy> {
  const w = await import("@tauri-apps/api/window");
  const dpi = await import("@tauri-apps/api/dpi");
  const real = w.getCurrentWindow();
  return {
    setSize: (s) =>
      real.setSize(s instanceof LogicalSize ? new dpi.LogicalSize(s.width, s.height) : new dpi.LogicalSize(s.width, s.height)),
    setPosition: (p) =>
      real.setPosition(
        p instanceof LogicalPosition
          ? new dpi.LogicalPosition(p.x, p.y)
          : new dpi.LogicalPosition(p.x, p.y),
      ),
    center: () => real.center(),
    innerSize: () => real.innerSize() as Promise<{ width: number; height: number }>,
    outerPosition: () => real.outerPosition() as Promise<{ x: number; y: number }>,
    scaleFactor: () => real.scaleFactor(),
    onResized: (cb) => real.onResized(() => cb()),
    onMoved: (cb) => real.onMoved(() => cb()),
    onDragDropEvent: (cb) =>
      real.onDragDropEvent((event) =>
        cb({ payload: event.payload as DragDropPayload }),
      ),
    setBadgeCount: (n) => real.setBadgeCount(n),
    setIcon: (img) => real.setIcon(img as never),
    minimize: () => real.minimize(),
    toggleMaximize: () => real.toggleMaximize(),
    close: () => real.close(),
    hide: () => real.hide(),
    show: () => real.show(),
    startDragging: () => real.startDragging(),
    startResizeDragging: (direction) =>
      real.startResizeDragging(direction as unknown as Parameters<typeof real.startResizeDragging>[0]),
  };
}

// Sync like Tauri's; methods load lazily on first call.
export function getCurrentWindow(): WindowProxy {
  const lazy = (): Promise<WindowProxy> => tauriWindow();
  return {
    setSize: (s) => lazy().then((w) => w.setSize(s)),
    setPosition: (p) => lazy().then((w) => w.setPosition(p)),
    center: () => lazy().then((w) => w.center()),
    innerSize: () => lazy().then((w) => w.innerSize()),
    outerPosition: () => lazy().then((w) => w.outerPosition()),
    scaleFactor: () => lazy().then((w) => w.scaleFactor()),
    onResized: (cb) => lazy().then((w) => w.onResized(cb)),
    onMoved: (cb) => lazy().then((w) => w.onMoved(cb)),
    onDragDropEvent: (cb) => lazy().then((w) => w.onDragDropEvent(cb)),
    setBadgeCount: (n) => lazy().then((w) => w.setBadgeCount(n)),
    setIcon: (img) => lazy().then((w) => w.setIcon(img)),
    minimize: () => lazy().then((w) => w.minimize()),
    toggleMaximize: () => lazy().then((w) => w.toggleMaximize()),
    close: () => lazy().then((w) => w.close()),
    hide: () => lazy().then((w) => w.hide()),
    show: () => lazy().then((w) => w.show()),
    startDragging: () => lazy().then((w) => w.startDragging()),
    startResizeDragging: (direction) => lazy().then((w) => w.startResizeDragging(direction)),
  };
}

export async function availableMonitors(): Promise<
  Array<{
    size: { width: number; height: number };
    position: { x: number; y: number };
    scaleFactor: number;
  }>
> {
  const w = await import("@tauri-apps/api/window");
  const monitors = await w.availableMonitors();
  return monitors.map((m) => ({
    size: { width: m.size.width, height: m.size.height },
    position: { x: m.position.x, y: m.position.y },
    scaleFactor: m.scaleFactor,
  }));
}

/** `hide_window`: macOS hides, elsewhere closes (see `src-tauri/src/lib.rs`). */
export async function hideWindow(): Promise<void> {
  const { invoke: tauriInvoke } = await import("@tauri-apps/api/core");
  await tauriInvoke("hide_window");
}
