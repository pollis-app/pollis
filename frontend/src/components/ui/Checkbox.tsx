import React from "react";
import { FOCUS_RING } from "./focusRing";

interface CheckboxProps {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  className?: string;
  "data-testid"?: string;
}

export const Checkbox: React.FC<CheckboxProps> = ({
  label,
  checked,
  onChange,
  disabled = false,
  className = "",
  "data-testid": testId,
}) => {
  return (
    <label
      className={`flex items-start gap-3 font-mono text-secondary text-dim ${className}`}
      style={{
        cursor: disabled ? "not-allowed" : "pointer",
        lineHeight: 1.6,
      }}
      onClick={() => {
        if (!disabled) {
          onChange(!checked);
        }
      }}
      onKeyDown={(e) => {
        if (!disabled && (e.key === " " || e.key === "Enter")) {
          e.preventDefault();
          onChange(!checked);
        }
      }}
    >
      <span
        data-testid={testId}
        role="checkbox"
        aria-checked={checked}
        tabIndex={0}
        // Filled, never outlined (#2545): unchecked is the control-edge tone (3:1 on every ground), checked the accent with the dark mark.
        className={`flex-shrink-0 flex items-center justify-center mt-px border-0 rounded-chip ${checked ? "bg-accent" : "bg-line-strong"} ${FOCUS_RING}`}
        style={{
          width: 16,
          height: 16,
          transition: "background 150ms",
          opacity: disabled ? 0.5 : 1,
          cursor: disabled ? "not-allowed" : "pointer",
        }}
      >
        {checked && (
          <svg
            width="10"
            height="10"
            viewBox="0 0 10 10"
            fill="none"
            xmlns="http://www.w3.org/2000/svg"
          >
            <path
              d="M2 5L4 7L8 3"
              stroke="var(--c-on-accent)"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        )}
      </span>
      <span>{label}</span>
    </label>
  );
};
