import React from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { useTypingState } from "../hooks/useTypingState";
import type { Skin } from "../utils/skin";

interface TypingIndicatorProps {
  channelId: string | null;
  conversationId: string | null;
  /** Sets the inset so the text starts where message text does in that skin. */
  skin: Skin;
}

function describe(usernames: string[], t: TFunction): string | null {
  if (usernames.length === 0) {
    return null;
  }
  if (usernames.length === 1) {
    return t("chat:typing.one", { name: usernames[0] });
  }
  if (usernames.length === 2) {
    return t("chat:typing.two", { first: usernames[0], second: usernames[1] });
  }
  return t("chat:typing.several", { count: usernames.length });
}

/**
 * "X is typing…" above the input, in a fixed-height one-line row: the messages never move as it shows or hides (#2082).
 * Starts where message text starts: past the avatar column in Modern (row padding + 3.5rem + gap = 5rem),
 * past the timestamp column in Terminal (row padding + 5rem = 6rem).
 */
export const TypingIndicator: React.FC<TypingIndicatorProps> = ({
  channelId,
  conversationId,
  skin,
}) => {
  const usernames = useTypingState({ channelId, conversationId });
  const { t } = useTranslation();
  const text = describe(usernames, t);

  return (
    <div
      data-testid="typing-indicator"
      className={`${skin === "modern" ? "ps-20" : "ps-24"} pe-4 text-secondary font-mono text-muted truncate`}
      style={{
        minHeight: 16,
        lineHeight: "16px",
        margin: "0.25rem 0"
      }}
    >
      {text}
    </div>
  );
};
