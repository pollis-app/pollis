// Add people to a role (#294), as a secret channel's Add people (#2555): the picker lists the
// group's people not in the role yet, you included; Add pops back to the role page. Admins only.

import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { Screen, Header, Body, Button, BottomAction } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { MemberPicker } from "../../components/groups/MemberPicker";
import { space } from "../../theme/tokens";
import { useAddToGroupRole, useGroupRoles } from "../../hooks/queries";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { togglePick } from "../../lib/roles";
import { appStore } from "../../stores/appStore";
import { useThemeRerender } from "../../components/theme";

function AddRoleMembers() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId, roleId } = useRouteParams<{ groupId?: string; roleId?: string }>();
  const id = groupId ?? null;
  const { members, iAmAdmin } = useGroupAccess(id);
  const { data: tags, isLoading } = useGroupRoles(iAmAdmin ? id : null);
  const tag = roleId ? tags?.find((x) => x.id === roleId) : undefined;
  const inIt = useMemo(() => new Set(tag?.member_ids ?? []), [tag?.member_ids]);
  const add = useAddToGroupRole(id);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());

  const toggle = (userId: string) => {
    if (add.isError) {
      add.reset();
    }
    setPicked((prev) => togglePick(prev, userId));
  };

  const onAdd = () => {
    if (!tag || picked.size === 0 || add.isPending) {
      return;
    }
    add.mutate({ roleId: tag.id, userIds: [...picked] }, { onSuccess: () => router.back() });
  };

  return (
    <Screen testID="screen-role-add-members" aboveTabBar={router.inPane}>
      <Header
        onBack={router.onBack}
        title={t("channels:roles.role.addPeople")}
        subtitle={tag ? `@${tag.name}` : undefined}
      />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        {!iAmAdmin ? (
          <Hint>{t("roles.adminsOnly")}</Hint>
        ) : !tag ? (
          isLoading ? null : <Hint>{t("roles.gone")}</Hint>
        ) : (
          <>
            <Hint>{t("channels:roles.add.lead", { name: tag.name })}</Hint>
            <MemberPicker
              roster={members}
              me={appStore.currentUser?.id}
              includeMe
              exclude={inIt}
              selected={picked}
              onToggle={toggle}
              disabled={add.isPending}
              emptyText={t("channels:roles.add.nobody")}
            />
            {add.isError ? (
              <ErrorText testID="text-role-add-error">
                {(add.error as Error).message || t("channels:roles.add.failed")}
              </ErrorText>
            ) : null}
          </>
        )}
      </Body>
      {iAmAdmin && tag ? (
        <BottomAction>
          <Button
            full
            testID="btn-role-add-submit"
            variant="primary"
            loading={add.isPending}
            disabled={picked.size === 0 || add.isPending}
            onPress={onAdd}
          >
            {add.isPending ? t("channels:roles.add.adding") : t("channels:roles.add.submit")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(AddRoleMembers);
