import React from "react";
import { useTranslation } from "react-i18next";
import { SuggestList } from "./SuggestList";
import { Avatar } from "./Avatar";
import { BotBadge } from "./BotBadge";
import type { MentionCandidate } from "../../utils/mentions";

interface MentionSuggestListProps {
  candidates: MentionCandidate[];
  activeIndex: number;
  query: string;
  onSelect: (candidate: MentionCandidate) => void;
  onHover: (index: number) => void;
}

const MatchedName: React.FC<{ username: string; query: string }> = ({
  username,
  query,
}) => {
  const at = query ? username.toLowerCase().indexOf(query.toLowerCase()) : -1;
  if (at < 0) {
    return <>{username}</>;
  }
  return (
    <>
      {username.slice(0, at)}
      <span className="font-semibold text-accent">
        {username.slice(at, at + query.length)}
      </span>
      {username.slice(at + query.length)}
    </>
  );
};

/** Modern skin's mention list (#843), `absolute` inside the composer (no portal); ChatInput owns the keys. */
export const MentionSuggestList: React.FC<MentionSuggestListProps> = ({
  candidates,
  activeIndex,
  query,
  onSelect,
  onHover,
}) => {
  const { t } = useTranslation("common");

  return (
    <SuggestList
      items={candidates}
      activeIndex={activeIndex}
      query={query}
      testId="mention-suggest-list"
      label={t("mentions.listLabel")}
      matchingKey="mentions.matching"
      itemKey={(c) => c.userId}
      optionTestId={(c) => `mention-option-${c.username}`}
      onSelect={onSelect}
      onHover={onHover}
      renderItem={(c) => (
        <>
          {/* A role (#294) wears the letter tile with `@`, the tile a name without a picture gets. */}
          <Avatar
            avatarKey={c.tag ? null : (c.avatarUrl ?? null)}
            size={22}
            alt={c.username}
            letter={c.tag ? "@" : undefined}
          />
          {/* A role reads `@mods · 2 people`, so it is never taken for a person named "mods". */}
          {c.tag ? (
            <bdi className="truncate text-fg" data-testid={`mention-option-role-${c.username}`}>
              {t("channels:roles.picker.option", { name: c.username, count: c.tag.memberCount })}
            </bdi>
          ) : (
            <span className="truncate text-fg">
              <MatchedName username={c.username} query={query} />
            </span>
          )}
          {c.displayName && c.displayName !== c.username && (
            <span className="truncate text-secondary text-muted">{c.displayName}</span>
          )}
          {c.isBot && <BotBadge data-testid={`mention-option-bot-${c.username}`} />}
        </>
      )}
    />
  );
};
