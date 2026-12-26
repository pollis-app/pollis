import React from "react";
import { ChoiceRow } from "./ChoiceRow";

export interface CheckOption {
  value: string;
  label: string;
  /** A second, quieter line under the label. */
  detail?: string;
  disabled?: boolean;
}

interface CheckListProps {
  options: CheckOption[];
  /** The picked values. */
  selected: ReadonlySet<string>;
  onToggle: (value: string, on: boolean) => void;
  disabled?: boolean;
  "aria-label": string;
  "data-testid"?: string;
  /** Per-row test id; defaults to `<data-testid>-<value>`. */
  optionTestId?: (option: CheckOption) => string;
}

/**
 * A pick-any choice (#2580): `RadioList`'s rows, any number picked. A picked row is tinted, with
 * its label in the accent and a ✓; a click picks or un-picks it. Every row is in the tab order.
 */
export const CheckList: React.FC<CheckListProps> = ({
  options,
  selected,
  onToggle,
  disabled = false,
  "aria-label": ariaLabel,
  "data-testid": testId,
  optionTestId,
}) => (
  <div role="group" aria-label={ariaLabel} data-testid={testId} className="flex flex-col gap-1.5">
    {options.map((option) => {
      const on = selected.has(option.value);
      return (
        <ChoiceRow
          key={option.value}
          kind="checkbox"
          label={option.label}
          detail={option.detail}
          value={option.value}
          selected={on}
          disabled={disabled || option.disabled}
          data-testid={optionTestId ? optionTestId(option) : testId ? `${testId}-${option.value}` : undefined}
          onClick={() => onToggle(option.value, !on)}
        />
      );
    })}
  </div>
);
