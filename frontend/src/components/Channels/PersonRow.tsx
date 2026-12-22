import React from "react";
import { useTranslation } from "react-i18next";
import { Avatar } from "../ui/Avatar";
import { memberName } from "../../utils/secretChannels";

interface PersonRowProps {
  person: {
    user_id: string;
    username?: string | null;
    display_name?: string | null;
    avatar_url?: string | null;
  };
  isSelf: boolean;
  testId: string;
  /** A row action, at the row's end (a role's Remove). */
  action?: React.ReactNode;
  /** #2581: a muted line after the name, such as the roles that keep someone in a channel. */
  note?: string;
}

/**
 * One person in a settings page's list of people: a secret channel's members (#2555) and a role's
 * (#294). The avatar, the name (the handle beside a display name), "(you)", then any action.
 */
export const PersonRow: React.FC<PersonRowProps> = ({ person, isSelf, testId, action, note }) => {
  const { t } = useTranslation("channels");
  return (
    <li className="flex items-center gap-3 min-w-0" data-testid={testId}>
      <Avatar avatarKey={person.avatar_url ?? null} size={28} />
      <bdi className="truncate text-body text-fg">{memberName(person)}</bdi>
      {person.display_name && person.username && (
        <bdi className="truncate text-secondary text-muted">@{person.username}</bdi>
      )}
      {isSelf && <span className="shrink-0 text-secondary text-muted">{t("members.self")}</span>}
      {note && (
        <span className="truncate text-secondary text-muted" data-testid={`${testId}-note`}>
          {note}
        </span>
      )}
      {action && (
        <>
          <span className="flex-1" />
          {action}
        </>
      )}
    </li>
  );
};
