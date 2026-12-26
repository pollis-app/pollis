import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useObserver } from "mobx-react-lite";
import { useGroupMembers } from "../../hooks/queries/useGroups";
import { useGroupRoles } from "../../hooks/queries/useGroupRoles";
import { appStore } from "../../stores/appStore";
import { activeLocale } from "../../utils/format";
import { memberName, pickableMembers } from "../../utils/secretChannels";
import { roleHandles, rolesBringingIn } from "../../utils/roles";
import { formatList } from "../../utils/listFormat";
import { CheckList, type CheckOption } from "../ui/CheckList";
import { TextInput } from "../ui/TextInput";

/** Past this many people and roles the list gets a search field. */
const SEARCH_FROM = 6;

/**
 * #2581: the roles a secret channel is given to, picked in the same list as the people. Everyone
 * holding one is in the channel, now and whenever they are given it later.
 */
interface SecretChannelRolePick {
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
  /** The list's spoken name: the heading the page puts over it. */
  ariaLabel: string;
  testId: string;
  /**
   * #2581: a secret channel's picker. An admin also gets the group's roles at the top of the
   * list, each giving the channel to that role; the people a picked role brings in show as
   * chosen, "In through @role". Absent where the people picked are themselves a role's.
   */
  roles?: SecretChannelRolePick;
}

const ROLE = "role:";

/**
 * Pick people of the group for a secret channel (#2555), or for a role (#294): one `CheckList`
 * (#2580), the roles first when offered, then a row per person, bots left out, with a search
 * field once the list is long.
 */
export const SecretMemberPicker: React.FC<SecretMemberPickerProps> = ({
  groupId,
  exclude,
  selected,
  onChange,
  disabled = false,
  emptyLabel,
  ariaLabel,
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
  // Every role the channel is not given yet, an empty one included: whoever gets it later joins.
  const pickableRoles = useMemo(
    () => (roles ? tags.filter((tag) => !roles.exclude?.has(tag.id)) : []),
    [tags, roles],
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

  const toggle = (value: string, on: boolean) => {
    const isRole = value.startsWith(ROLE);
    if (isRole && !roles) {
      return;
    }
    const id = isRole ? value.slice(ROLE.length) : value;
    const next = new Set(isRole ? roles!.selected : selected);
    if (on) {
      next.add(id);
    } else {
      next.delete(id);
    }
    if (isRole) {
      roles!.onChange(next);
    } else {
      onChange(next);
    }
  };

  const needle = query.trim().toLowerCase().replace(/^@/, "");
  const shownRoles = pickableRoles.filter((tag) => needle === "" || tag.name.includes(needle));
  // One list under the page's one heading (#2580): the roles first, as `@name`, then the people.
  const options: CheckOption[] = [
    ...shownRoles.map((tag) => ({
      value: `${ROLE}${tag.id}`,
      label: `@${tag.name}`,
      detail: t("roles.people", { count: tag.member_ids.length }),
    })),
    ...shown.map((m) => {
      // Brought in by a picked role: chosen, and changed only through the role, which it names.
      const via = roles ? roleHandles(tags, rolesBringingIn(tags, roles.selected, m.user_id)) : [];
      return {
        value: m.user_id,
        label: memberName(m),
        detail:
          via.length > 0
            ? t("secret.members.throughRole", { roles: formatList(via, activeLocale()) })
            : m.display_name && m.username
              ? `@${m.username}`
              : undefined,
        disabled: via.length > 0,
      };
    }),
  ];
  const picked = new Set<string>(selected);
  for (const id of roles?.selected ?? []) {
    picked.add(`${ROLE}${id}`);
  }
  for (const o of options) {
    if (o.disabled) {
      picked.add(o.value);
    }
  }
  const roleName = new Map(pickableRoles.map((tag) => [`${ROLE}${tag.id}`, tag.name]));

  return (
    <div data-testid={testId} className="flex flex-col gap-3">
      {offered.length + pickableRoles.length >= SEARCH_FROM && (
        <TextInput
          ariaLabel={t("secret.picker.search")}
          placeholder={t("secret.picker.search")}
          value={query}
          onChange={setQuery}
          disabled={disabled}
          data-testid={`${testId}-search`}
        />
      )}
      {options.length === 0 ? (
        <p data-testid={`${testId}-no-match`} className="text-secondary text-muted">
          {t("secret.picker.noMatch")}
        </p>
      ) : (
        <CheckList
          aria-label={ariaLabel}
          options={options}
          selected={picked}
          onToggle={toggle}
          disabled={disabled}
          optionTestId={(o) =>
            roleName.has(o.value) ? `${testId}-role-${roleName.get(o.value)}` : `${testId}-option-${o.value}`
          }
        />
      )}
      {/* Roles offered but no one left to pick by name: say so under them. */}
      {offered.length === 0 && (
        <p data-testid={`${testId}-empty`} className="text-secondary text-muted">
          {emptyLabel}
        </p>
      )}
    </div>
  );
};
