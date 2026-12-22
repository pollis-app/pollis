import React from "react";
import { Check } from "lucide-react";
import { FOCUS_RING } from "./focusRing";

export interface ChoiceRowProps {
  /** `radio` in a `RadioList` (pick one), `checkbox` in a `CheckList` (pick any). */
  kind: "radio" | "checkbox";
  label: string;
  /** A second, quieter line under the label. */
  detail?: string;
  selected: boolean;
  disabled?: boolean;
  /** BCP-47 tag of the label's own language (an endonym). */
  lang?: string;
  value: string;
  tabIndex?: number;
  "data-testid"?: string;
  onClick: () => void;
  onKeyDown?: (e: React.KeyboardEvent<HTMLButtonElement>) => void;
}

/**
 * One full-width choice row, the one look for every list choice (#2580), pick-one or pick-any:
 * a picked row is the `active` tint with its label in the accent and a ✓ at its end; an unpicked
 * row is plain. Never bordered. Mobile's twin is `RadioRow`.
 */
export const ChoiceRow: React.FC<ChoiceRowProps> = ({
  kind,
  label,
  detail,
  selected,
  disabled = false,
  lang,
  value,
  tabIndex,
  "data-testid": testId,
  onClick,
  onKeyDown,
}) => {
  let rowClass = "bg-surface-raised text-fg enabled:hover:bg-hover";
  // Selection is the `active` tint and the accent check, never a solid accent row (#1965).
  if (selected) {
    rowClass = "bg-active text-accent";
  } else if (disabled) {
    rowClass = "bg-surface text-muted cursor-not-allowed";
  }
  return (
    <button
      type="button"
      role={kind}
      aria-checked={selected}
      data-value={value}
      disabled={disabled}
      tabIndex={tabIndex}
      data-testid={testId}
      onClick={onClick}
      onKeyDown={onKeyDown}
      className={`flex items-center gap-3 w-full text-start rounded-control px-4 py-3 border-0 font-mono ${rowClass} ${FOCUS_RING}`}
    >
      <span className="min-w-0 flex-1 flex flex-col">
        <span className="truncate text-body" lang={lang}>
          {label}
        </span>
        {detail && <span className="text-secondary text-dim">{detail}</span>}
      </span>
      <span aria-hidden className="flex items-center justify-center shrink-0 w-4 h-4">
        {selected && <Check className="w-4 h-4" strokeWidth={2.5} />}
      </span>
    </button>
  );
};
