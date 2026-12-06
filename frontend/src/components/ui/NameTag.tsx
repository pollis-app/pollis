import React from "react";
import { useSkin } from "../../hooks/queries/usePreferences";

interface NameTagProps {
  /** The word drawn in Modern ("Bot", "Discord"). */
  label: string;
  /** The word drawn in Terminal ("[bot]", "[discord]"). */
  terminalLabel: string;
  title?: string;
  "data-testid"?: string;
}

/**
 * A quiet tag beside a name that says who someone is: the Bot badge (#1182), the source badge of
 * a forwarded message (#1180). `surfaceHigh` fill, `textDim` ink, the chip radius, never the
 * accent and never a border; Terminal draws it as a bracketed word.
 */
export const NameTag: React.FC<NameTagProps> = ({ label, terminalLabel, title, "data-testid": testId }) => {
  const isTerminal = useSkin() === "terminal";
  return (
    <span
      data-testid={testId}
      title={title}
      className={
        isTerminal
          ? "flex-shrink-0 self-center font-mono text-meta text-dim select-none"
          : "flex-shrink-0 self-center rounded-chip bg-surface-high px-1.5 text-meta font-medium text-dim select-none"
      }
    >
      {isTerminal ? terminalLabel : label}
    </span>
  );
};
