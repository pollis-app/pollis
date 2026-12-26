import React from "react";
import { useTranslation } from "react-i18next";
import { useGroupRoles, useSetGroupRoleMembers } from "../../hooks/queries/useGroupRoles";
import { CheckList } from "../ui/CheckList";
import { SettingsSection } from "../ui/SettingsSection";
import { errorMessage } from "../../utils/errorMessage";
import { ADMIN_ROLE_ID, rolesOf } from "../../utils/roles";

interface MemberRolesSectionProps {
  groupId: string;
  userId: string;
  /** The person's name, for the admin's lead line. */
  name: string;
  /** The viewer is an admin of the group: the roles are a list to pick from. */
  isAdmin: boolean;
  isSelf: boolean;
}

/**
 * A member's roles on their profile in a group (#2580): everyone reads them; an admin picks them
 * there, so "make Sam a moderator" starts from Sam. Each pick is the role page's add or remove.
 */
export const MemberRolesSection: React.FC<MemberRolesSectionProps> = ({ groupId, userId, name, isAdmin, isSelf }) => {
  const { t } = useTranslation("channels");
  const { data: roles = [] } = useGroupRoles(groupId);
  const setMembers = useSetGroupRoleMembers();
  const held = rolesOf(roles, userId);

  if (!isAdmin) {
    return (
      <SettingsSection title={t("roles.profile.heading")} testId="profile-roles">
        <p className="text-body text-fg" data-testid="profile-roles-list">
          {held.length === 0 ? t("roles.profile.none") : held.map((r) => `@${r.name}`).join(" · ")}
        </p>
      </SettingsSection>
    );
  }

  return (
    <SettingsSection
      title={t("roles.profile.heading")}
      description={t("roles.profile.lead", { name })}
      testId="profile-roles"
    >
      <CheckList
        aria-label={t("roles.profile.heading")}
        data-testid="profile-roles-list"
        options={roles.map((r) => ({
          value: r.id,
          label: `@${r.name}`,
          // As on the Members page: no admin control on yourself.
          disabled: r.id === ADMIN_ROLE_ID && isSelf,
        }))}
        selected={new Set(held.map((r) => r.id))}
        optionTestId={(o) => `profile-role-${roles.find((r) => r.id === o.value)?.name ?? o.value}`}
        onToggle={(roleId, on) =>
          setMembers.mutate({ groupId, roleId, add: on ? [userId] : [], remove: on ? [] : [userId] })
        }
      />
      {setMembers.isError && (
        <p role="alert" className="text-secondary text-danger" data-testid="profile-roles-error">
          {errorMessage(setMembers.error, t("roles.profile.failed"))}
        </p>
      )}
    </SettingsSection>
  );
};
