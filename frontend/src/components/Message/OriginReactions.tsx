import React from "react";
import { useTranslation } from "react-i18next";
import type { MessageOrigin } from "../../utils/messageOrigin";

interface OriginReactionsProps {
  origin: MessageOrigin | null;
  className?: string;
}

/** A word-like name (a custom emoji's), drawn as `:name:`; anything else is the emoji itself. */
const NAME = /^[a-z0-9_+-]+$/i;

/**
 * The reactions an imported message had at its source (#1179): read-only counts, never
 * clickable, beside the message's own Pollis reactions.
 */
export const OriginReactions: React.FC<OriginReactionsProps> = ({ origin, className = "" }) => {
  const { t } = useTranslation("chat");
  const reactions = origin?.reactions ?? [];
  if (reactions.length === 0) {
    return null;
  }
  return (
    <ul
      className={`flex flex-wrap items-center gap-1 ${className}`}
      aria-label={t("forwarded.reactionsLabel")}
      data-testid="message-origin-reactions"
    >
      {reactions.map((r) => (
        <li
          key={r.name}
          data-testid="message-origin-reaction"
          className="flex items-center gap-1 rounded-control bg-surface-raised px-1.5 py-0.5 text-secondary font-mono text-dim"
        >
          <span>{NAME.test(r.name) ? `:${r.name}:` : r.name}</span>
          <span>{r.count}</span>
        </li>
      ))}
    </ul>
  );
};
