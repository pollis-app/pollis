import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Group, ListRow } from "../ui";
import { RadioRow } from "../RadioRow";
import { Hint, ErrorText } from "./FormBits";
import { Icon } from "../icons";
import { semantic, space } from "../../theme/tokens";
import { useAddToGroupRole, useGroupRoles, useRemoveFromGroupRole } from "../../hooks/queries";
import { ADMIN_ROLE_ID, rolesOf } from "../../lib/roles";

/**
 * A member's roles on their profile in a group (#2580), desktop's `MemberRolesSection`: everyone
 * reads them; an admin picks them there (pick-any rows), so "make Sam a moderator" starts from
 * Sam. Each pick is the role page's add or remove, shown at once.
 */
export function MemberRoles({
  groupId,
  userId,
  name,
  iAmAdmin,
  isSelf,
}: {
  groupId: string;
  userId: string;
  name: string;
  iAmAdmin: boolean;
  isSelf: boolean;
}) {
  const { t } = useTranslation("mobile");
  const { data: roles = [] } = useGroupRoles(groupId);
  const add = useAddToGroupRole(groupId);
  const remove = useRemoveFromGroupRole(groupId);
  const held = rolesOf(roles, userId);
  const failed = add.isError ? add.error : remove.isError ? remove.error : null;

  if (!iAmAdmin) {
    return (
      <Group title={t("channels:roles.profile.heading")} testID="group-profile-roles">
        <ListRow
          testID="text-profile-roles"
          glyph={<Icon.users size={20} color={semantic.dim} />}
          name={held.length === 0 ? t("channels:roles.profile.none") : held.map((r) => `@${r.name}`).join(" · ")}
        />
      </Group>
    );
  }

  return (
    <View style={{ gap: space.sm }}>
      <Group title={t("channels:roles.profile.heading")} testID="group-profile-roles">
        {roles.map((r) => {
          const on = held.some((h) => h.id === r.id);
          return (
            <RadioRow
              key={r.id}
              kind="checkbox"
              testID={`row-profile-role-${r.name}`}
              label={`@${r.name}`}
              selected={on}
              // As on the Members page: no admin control on yourself.
              disabled={r.id === ADMIN_ROLE_ID && isSelf}
              onPress={() => {
                add.reset();
                remove.reset();
                if (on) {
                  remove.mutate({ roleId: r.id, userId });
                } else {
                  add.mutate({ roleId: r.id, userIds: [userId] });
                }
              }}
            />
          );
        })}
      </Group>
      <Hint>{t("channels:roles.profile.lead", { name })}</Hint>
      {failed ? (
        <ErrorText testID="text-profile-roles-error">
          {(failed as Error).message || t("channels:roles.profile.failed")}
        </ErrorText>
      ) : null}
    </View>
  );
}
