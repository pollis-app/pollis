import type { CSSProperties } from "react";
import { FOCUS_RING } from "./focusRing.ts";

/**
 * Class list of the `TextInput` / `TextArea` control: filled, never bordered (#2545, the house
 * rule for every input), with the one focus ring on keyboard focus. An error is said in the line
 * under the field (and `aria-invalid`), not by an edge.
 */
export function fieldControlClass(extra: string): string {
  // `rounded-control`, the per-skin radius buttons use, so a field and a button on one form share a corner (#1964).
  return `w-full py-2 ${extra} font-mono text-body rounded-control ${FOCUS_RING} transition-all bg-surface-raised text-fg border-0`;
}

/** Runtime style of the same control: the focus chevron takes the start padding; disabled dims it. */
export function fieldControlStyle(isFocused: boolean, disabled: boolean): CSSProperties {
  return {
    paddingInlineStart: isFocused && !disabled ? "1.5rem" : "0.75rem",
    paddingInlineEnd: "0.75rem",
    outline: "none",
    opacity: disabled ? 0.5 : 1,
    cursor: disabled ? "not-allowed" : undefined,
  };
}
