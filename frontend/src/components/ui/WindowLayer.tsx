import type { ReactNode } from "react";
import { createPortal } from "react-dom";

interface WindowLayerProps {
  children: ReactNode;
}

/**
 * Draws a full-window layer (a picture viewer) at the top of the app instead of where it was opened.
 * A `position: fixed` layer drawn inside a pane can only stack as high as that pane, so a pane
 * beside it (the right sidebar) painted over the viewer's backdrop. Events still reach the React
 * parents that opened it, as before.
 */
export function WindowLayer({ children }: WindowLayerProps) {
  const host = document.getElementById("root") ?? document.body;
  return createPortal(children, host);
}
