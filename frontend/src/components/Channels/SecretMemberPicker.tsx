import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useObserver } from "mobx-react-lite";
import { useGroupMembers } from "../../hooks/queries/useGroups";
import { useGroupRoles } from "../../hooks/queries/useGroupRoles";
import { appStore } from "../../stores/appStore";
import { activeLocale } from "../../utils/format";
import { memberName, pickableMembers } from "../../utils/secretChannels";
import { membersOfRoles } from "../../utils/roles";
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
  /**
   * #294: an admin also gets the group's roles above the people, each choosing (or clearing)
   * everyone in it at once. Off where the people picked are themselves a role's.
   */
  offerRoles?: boolean;
}

/**
 * Pick people of the group for a secret channel (#2555), or for a role (#294): a checkbox per
 * person, bots left out, with a search field once the list is long.
 */
export const SecretMemberPicker: React.FC<SecretMemberPickerProps> = ({
  groupId,
  exclude,
  selected,
  onChange,
  disabled = false,
  emptyLabel,
  testId,
  offerRoles = false,
}) => {
  const { t } = useTranslation("channels");
  const me = useObserver(() => appStore.currentUser?.id);
  const { data: members = [], isLoading } = useGroupMembers(groupId);
  const isAdmin = members.some((m) => m.user_id === me && m.role === "admin");
  const { data: tags = [] } = useGroupRoles(offerRoles && isAdmin ? groupId : null);
  const [query, setQuery] = useState("");
  const offered = useMemo(() => pickableMembers(members, exclude, "", activeLocale()), [members, exclude]);
  const shown = useMemo(() => pickableMembers(members, exclude, query, activeLocale()), [members, exclude, query]);
  const offeredIds = useMemo(() => new Set(offered.map((m) => m.user_id)), [offered]);
  // A role with nobody left to offer chooses nothing, so it is not shown.
  const pickableRoles = useMemo(
    () =>
      tags
        .map((tag) => ({ tag, ids: membersOfRoles([tag], new Set([tag.id]), offeredIds) }))
        .filter((x) => x.ids.size > 0),
    [tags, offeredIds],
  );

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

  // A role chooses everyone in it, or clears them all; each person stays theirs to change.
  const toggleTag = (ids: ReadonlySet<string>, on: boolean) => {
    const next = new Set(selected);
    for (const id of ids) {
      if (on) {
        next.add(id);
      } else {
        next.delete(id);
      }
    }
    onChange(next);
  };

  return (
    <div data-testid={testId} className="flex flex-col gap-3">
      {pickableRoles.length > 0 && (
        <div className="flex flex-col gap-2.5" data-testid={`${testId}-roles`}>
          <p className="text-secondary font-sans font-medium text-fg">{t("roles.picker.heading")}</p>
          {pickableRoles.map(({ tag, ids }) => (
            <Checkbox
              key={tag.id}
              label={t("roles.picker.option", { name: tag.name, count: ids.size })}
              checked={[...ids].every((id) => selected.has(id))}
              disabled={disabled}
              onChange={(on) => toggleTag(ids, on)}
              data-testid={`${testId}-role-${tag.name}`}
            />
          ))}
          <p className="pt-2 text-secondary font-sans font-medium text-fg">{t("roles.picker.peopleHeading")}</p>
        </div>
      )}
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
