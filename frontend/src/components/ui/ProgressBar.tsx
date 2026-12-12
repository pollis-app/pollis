import React from "react";

interface ProgressBarProps {
  /** 0–100. */
  percent: number;
  "aria-label": string;
  "data-testid"?: string;
}

/** A thin determinate bar: the accent over a hairline track. */
export const ProgressBar: React.FC<ProgressBarProps> = ({ percent, "aria-label": label, "data-testid": testId }) => {
  const value = Math.round(Math.min(100, Math.max(0, percent)));
  return (
    <div
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value}
      data-testid={testId}
      className="w-full h-1 rounded-full overflow-hidden bg-line"
    >
      <div className="h-full bg-accent transition-[width] duration-200" style={{ width: `${value}%` }} />
    </div>
  );
};
