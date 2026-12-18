import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useGroupMembers } from "../../hooks/queries/useGroups";
import { activeLocale } from "../../utils/format";
import { memberName, pickableMembers } from "../../utils/secretChannels";
import { Checkbox } from "../ui/Checkbox";
import { TextInput } from "../ui/TextInput";

/** Past this many people the list gets a search field. */
const SEARCH_FROM = 6;

interface SecretMemberPickerProps {
  groupId: string;
  /** Never offered: you, and anyone already in the channel. */
  exclude: ReadonlySet<string>;
  selected: ReadonlySet<string>;
  onChange: (next: Set<string>) => void;
  disabled?: boolean;
  /** Shown when nobody is left to offer. */
  emptyLabel: string;
  testId: string;
}

/**
 * Pick people of the group for a secret channel (#2555): a checkbox per person, bots left out,
 * with a search field once the list is long.
 */
export const SecretMemberPicker: React.FC<SecretMemberPickerProps> = ({
  groupId,
  exclude,
  selected,
  onChange,
  disabled = false,
  emptyLabel,
  testId,
}) => {
  const { t } = useTranslation("channels");
  const { data: members = [], isLoading } = useGroupMembers(groupId);
  const [query, setQuery] = useState("");
  const offered = useMemo(() => pickableMembers(members, exclude, "", activeLocale()), [members, exclude]);
  const shown = useMemo(() => pickableMembers(members, exclude, query, activeLocale()), [members, exclude, query]);

  if (isLoading) {
    return <p className="text-secondary text-muted">{t("common:states.loading")}</p>;
  }

  if (offered.length === 0) {
    return (
      <p data-testid={`${testId}-empty`} className="text-secondary text-muted">
        {emptyLabel}
      </p>
    );
  }

  const toggle = (userId: string, on: boolean) => {
    const next = new Set(selected);
    if (on) {
      next.add(userId);
    } else {
      next.delete(userId);
    }
    onChange(next);
  };

  return (
    <div data-testid={testId} className="flex flex-col gap-3">
      {offered.length >= SEARCH_FROM && (
        <TextInput
          ariaLabel={t("secret.picker.search")}
          placeholder={t("secret.picker.search")}
          value={query}
          onChange={setQuery}
          disabled={disabled}
          data-testid={`${testId}-search`}
        />
      )}
      {shown.length === 0 ? (
        <p data-testid={`${testId}-no-match`} className="text-secondary text-muted">
          {t("secret.picker.noMatch")}
        </p>
      ) : (
        <div className="flex flex-col gap-2.5">
          {shown.map((m) => {
            const name = memberName(m);
            const label =
              m.display_name && m.username ? t("secret.picker.nameWithHandle", { name, handle: m.username }) : name;
            return (
              <Checkbox
                key={m.user_id}
                label={label}
                checked={selected.has(m.user_id)}
                disabled={disabled}
                onChange={(on) => toggle(m.user_id, on)}
                data-testid={`${testId}-option-${m.user_id}`}
              />
            );
          })}
        </div>
      )}
    </div>
  );
};
