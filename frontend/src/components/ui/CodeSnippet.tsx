import React from "react";
import { CopyButton, type CopyStateLabels } from "./CopyButton";

interface CodeSnippetProps {
  value: string;
  labels?: Partial<CopyStateLabels>;
  ariaLabels?: CopyStateLabels;
  "data-testid"?: string;
  copyTestId?: string;
  /** Keep a long value (an App hash) on one line, eliding its middle. */
  singleLine?: boolean;
}

/** Characters kept at the end of a one-line value. */
const SINGLE_LINE_TAIL = 8;

/** Read-only value with a copy button (#898). */
export const CodeSnippet: React.FC<CodeSnippetProps> = ({
  value,
  labels,
  ariaLabels,
  "data-testid": testId,
  copyTestId,
  singleLine = false,
}) => {
  // One line: the middle gives way, so both ends of a hash stay readable; Copy takes the whole value.
  const tail = singleLine ? value.slice(-SINGLE_LINE_TAIL) : "";
  const head = singleLine ? value.slice(0, value.length - tail.length) : value;

  return (
    <div className="flex items-center gap-3 rounded-control border border-line bg-bg px-3 py-2">
      {singleLine ? (
        <code
          dir="ltr"
          title={value}
          data-testid={testId}
          className="flex min-w-0 flex-1 whitespace-nowrap font-mono text-secondary text-fg"
        >
          <span className="min-w-0 truncate">{head}</span>
          <span className="flex-shrink-0">{tail}</span>
        </code>
      ) : (
        <code
          dir="ltr"
          data-testid={testId}
          className="min-w-0 flex-1 break-all font-mono text-secondary text-fg"
        >
          {value}
        </code>
      )}
      <CopyButton value={value} labels={labels} ariaLabels={ariaLabels} data-testid={copyTestId} />
    </div>
  );
};
