import React from "react";
import { ChoiceRow } from "./ChoiceRow";

export interface RadioOption {
  value: string;
  label: string;
  /** A second, quieter line under the label. */
  detail?: string;
  disabled?: boolean;
  /** BCP-47 tag of the label's own language (an endonym), so it shapes and picks fonts as that language. */
  lang?: string;
}

interface RadioListProps {
  options: RadioOption[];
  value: string | null;
  onChange: (value: string) => void;
  "aria-label": string;
  "data-testid"?: string;
  /** Per-row test id; defaults to `<data-testid>-<value>`. */
  optionTestId?: (option: RadioOption) => string;
}

/** A pick-one choice as a vertical list of `ChoiceRow`s; the chosen row is tinted, with its label in the accent and a ✓. Arrow keys move the choice. `CheckList` is its pick-any twin. */
export const RadioList: React.FC<RadioListProps> = ({
  options,
  value,
  onChange,
  "aria-label": ariaLabel,
  "data-testid": testId,
  optionTestId,
}) => {
  const enabled = options.filter((o) => !o.disabled);

  const move = (from: HTMLButtonElement, value: string, step: number) => {
    if (enabled.length === 0) {
      return;
    }
    const at = enabled.findIndex((o) => o.value === value);
    const next = enabled[(at + step + enabled.length) % enabled.length];
    onChange(next.value);
    // Focus follows the choice, as in a native radio group.
    const rows = Array.from(from.parentElement?.querySelectorAll<HTMLButtonElement>("[role=radio]") ?? []);
    rows.find((row) => row.dataset.value === next.value)?.focus();
  };

  return (
    <div role="radiogroup" aria-label={ariaLabel} data-testid={testId} className="flex flex-col gap-1.5">
      {options.map((option) => {
        const selected = option.value === value;
        // Only the chosen row (or the first, before any choice) is in the tab order.
        const tabbable = selected || (value === null && option.value === enabled[0]?.value);
        return (
          <ChoiceRow
            key={option.value}
            kind="radio"
            label={option.label}
            detail={option.detail}
            lang={option.lang}
            value={option.value}
            selected={selected}
            disabled={option.disabled}
            tabIndex={tabbable ? 0 : -1}
            data-testid={optionTestId ? optionTestId(option) : testId ? `${testId}-${option.value}` : undefined}
            onClick={() => onChange(option.value)}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown" || e.key === "ArrowRight") {
                e.preventDefault();
                move(e.currentTarget, option.value, 1);
              } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
                e.preventDefault();
                move(e.currentTarget, option.value, -1);
              }
            }}
          />
        );
      })}
    </div>
  );
};
