import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, Check, Copy } from "lucide-react";
import { Button } from "./Button";
import { writeClipboardText } from "../../bridge";

/** Same three states as the message copy-link button (#889). */
type CopyState = "idle" | "copied" | "failed";

interface CopyStateLabels {
  copy: string;
  copied: string;
  failed: string;
}

interface CodeSnippetProps {
  value: string;
  labels?: Partial<CopyStateLabels>;
  ariaLabels?: CopyStateLabels;
  "data-testid"?: string;
  copyTestId?: string;
  /** Keep a long value (an App hash) on one line, eliding its middle. */
  singleLine?: boolean;
}

const COPY_FEEDBACK_MS = 2000;
/** Characters kept at the end of a one-line value. */
const SINGLE_LINE_TAIL = 8;

/** Read-only value with a copy button, via the clipboard bridge (`navigator.clipboard` is unreliable on WebKitGTK) (#898). */
export const CodeSnippet: React.FC<CodeSnippetProps> = ({
  value,
  labels,
  ariaLabels,
  "data-testid": testId,
  copyTestId,
  singleLine = false,
}) => {
  const { t } = useTranslation("common");
  const [copyState, setCopyState] = useState<CopyState>("idle");

  useEffect(() => {
    if (copyState === "idle") {
      return;
    }
    const timer = window.setTimeout(() => setCopyState("idle"), COPY_FEEDBACK_MS);
    return () => window.clearTimeout(timer);
  }, [copyState]);

  const handleCopy = async () => {
    // Back to idle first so a repeat click visibly changes state.
    setCopyState("idle");
    const copied = await writeClipboardText(value).catch(() => false);
    setCopyState(copied ? "copied" : "failed");
  };

  const text: CopyStateLabels = {
    copy: labels?.copy ?? t("actions.copy"),
    copied: labels?.copied ?? t("actions.copied"),
    failed: labels?.failed ?? t("actions.copyFailed"),
  };
  const stateKey = copyState === "idle" ? "copy" : copyState;
  const variant =
    copyState === "copied" ? "secondary" : copyState === "failed" ? "danger" : "primary";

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
      <Button
        onClick={handleCopy}
        variant={variant}
        size="sm"
        className="flex-shrink-0"
        data-testid={copyTestId}
        data-copy-state={copyState}
        aria-label={ariaLabels?.[stateKey]}
      >
        {copyState === "copied" ? (
          <Check size={14} />
        ) : copyState === "failed" ? (
          <AlertCircle size={14} />
        ) : (
          <Copy size={14} />
        )}
        {text[stateKey]}
      </Button>
    </div>
  );
};
