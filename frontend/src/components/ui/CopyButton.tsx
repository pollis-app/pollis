import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, Check, Copy } from "lucide-react";
import { Button } from "./Button";
import { writeClipboardText } from "../../bridge";

/** Same three states as the message copy-link button (#889). */
type CopyState = "idle" | "copied" | "failed";

export interface CopyStateLabels {
  copy: string;
  copied: string;
  failed: string;
}

interface CopyButtonProps {
  value: string;
  labels?: Partial<CopyStateLabels>;
  ariaLabels?: CopyStateLabels;
  /** The idle look: `primary` beside a value (`CodeSnippet`), `ghost` as a page's quiet action. */
  variant?: "primary" | "ghost";
  size?: "sm" | "md";
  className?: string;
  "data-testid"?: string;
}

const COPY_FEEDBACK_MS = 2000;

/**
 * Copy a value, via the clipboard bridge (`navigator.clipboard` is unreliable on WebKitGTK)
 * (#898): the label says Copied or Couldn't copy for a moment, then goes back.
 */
export const CopyButton: React.FC<CopyButtonProps> = ({
  value,
  labels,
  ariaLabels,
  variant: idleVariant = "primary",
  size = "sm",
  className = "",
  "data-testid": testId,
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
    copyState === "failed" ? "danger" : copyState === "copied" ? (idleVariant === "ghost" ? "ghost" : "secondary") : idleVariant;

  return (
    <Button
      onClick={handleCopy}
      variant={variant}
      size={size}
      className={`flex-shrink-0 ${className}`}
      data-testid={testId}
      data-copy-state={copyState}
      aria-label={ariaLabels?.[stateKey]}
    >
      {copyState === "copied" ? <Check size={14} /> : copyState === "failed" ? <AlertCircle size={14} /> : <Copy size={14} />}
      {text[stateKey]}
    </Button>
  );
};
