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

/**
 * #2581: the roles a secret channel is given to, picked above the people. Everyone holding one is
 * in the channel, now and whenever they are given it later.
 */
export interface SecretChannelRolePick {
  selected: ReadonlySet<string>;
  onChange: (next: Set<string>) => void;
  /** Roles the channel already has: not offered again. */
  exclude?: ReadonlySet<string>;
}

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
   * #2581: a secret channel's picker. An admin also gets the group's roles above the people, each
   * giving the channel to that role; the people a picked role brings in show as chosen. Absent
   * where the people picked are themselves a role's.
   */
  roles?: SecretChannelRolePick;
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
  roles,
}) => {
  const { t } = useTranslation("channels");
  const me = useObserver(() => appStore.currentUser?.id);
  const { data: members = [], isLoading } = useGroupMembers(groupId);
  const isAdmin = members.some((m) => m.user_id === me && m.role === "admin");
  const { data: tags = [] } = useGroupRoles(roles && isAdmin ? groupId : null);
  const [query, setQuery] = useState("");
  const offered = useMemo(() => pickableMembers(members, exclude, "", activeLocale()), [members, exclude]);
  const shown = useMemo(() => pickableMembers(members, exclude, query, activeLocale()), [members, exclude, query]);
  const offeredIds = useMemo(() => new Set(offered.map((m) => m.user_id)), [offered]);
  // Every role the channel is not given yet, an empty one included: whoever gets it later joins.
  const pickableRoles = useMemo(
    () => (roles ? tags.filter((tag) => !roles.exclude?.has(tag.id)) : []),
    [tags, roles],
  );
  // The people the picked roles bring in, shown as chosen.
  const throughRoles = useMemo(
    () => (roles ? membersOfRoles(tags, roles.selected, offeredIds) : new Set<string>()),
    [tags, roles, offeredIds],
  );

  if (isLoading) {
    return <p className="text-secondary text-muted">{t("common:states.loading")}</p>;
  }

  if (offered.length === 0 && pickableRoles.length === 0) {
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

  const toggleRole = (roleId: string, on: boolean) => {
    if (!roles) {
      return;
    }
    const next = new Set(roles.selected);
    if (on) {
      next.add(roleId);
    } else {
      next.delete(roleId);
    }
    roles.onChange(next);
  };

  return (
    <div data-testid={testId} className="flex flex-col gap-3">
      {pickableRoles.length > 0 && roles && (
        <div className="flex flex-col gap-2.5" data-testid={`${testId}-roles`}>
          <p className="text-secondary font-sans font-medium text-fg">{t("roles.picker.heading")}</p>
          <p className="text-secondary text-dim">{t("secret.picker.rolesLead")}</p>
          {pickableRoles.map((tag) => (
            <Checkbox
              key={tag.id}
              label={t("roles.picker.option", { name: tag.name, count: tag.member_ids.length })}
              checked={roles.selected.has(tag.id)}
              disabled={disabled}
              onChange={(on) => toggleRole(tag.id, on)}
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
      {/* Roles offered but no one left to pick by name: say so where the people would be. */}
      {offered.length === 0 && (
        <p data-testid={`${testId}-empty`} className="text-secondary text-muted">
          {emptyLabel}
        </p>
      )}
      {offered.length > 0 && shown.length === 0 && (
        <p data-testid={`${testId}-no-match`} className="text-secondary text-muted">
          {t("secret.picker.noMatch")}
        </p>
      )}
      {shown.length > 0 && (
        <div className="flex flex-col gap-2.5">
          {shown.map((m) => {
            const name = memberName(m);
            const label =
              m.display_name && m.username ? t("secret.picker.nameWithHandle", { name, handle: m.username }) : name;
            // Brought in by a picked role: chosen, and theirs to change only through the role.
            const viaRole = throughRoles.has(m.user_id);
            return (
              <Checkbox
                key={m.user_id}
                label={viaRole ? t("secret.picker.throughRole", { name: label }) : label}
                checked={viaRole || selected.has(m.user_id)}
                disabled={disabled || viaRole}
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
