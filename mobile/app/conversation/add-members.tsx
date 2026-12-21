// Add people to a secret channel (#2555): any member of it may add any other member of the group.
// The picker lists the group's people not yet in it; Add pops back to the member page. An admin
// may also give it to roles here (#2581), as in New channel.

import { useMemo, useState } from "react";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, Button, BottomAction } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { MemberPicker } from "../../components/groups/MemberPicker";
import { space } from "../../theme/tokens";
import {
  useAddSecretChannelMembers,
  useGroupMembers,
  useGroupRoles,
  useSecretChannelMembers,
  useSecretChannelRoles,
  useSetSecretChannelRoles,
} from "../../hooks/queries";
import { togglePick } from "../../lib/roles";
import { isGroupAdmin } from "../../lib/identityFields";
import { appStore } from "../../stores/appStore";
import { useThemeRerender } from "../../components/theme";

function AddSecretChannelMembers() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const params = useRouteParams<{ id?: string; groupId?: string; name?: string }>();
  const channelId = params.id ?? null;
  const groupId = params.groupId ?? appStore.selectedGroupId ?? null;
  const me = appStore.currentUser?.id;

  const { data: roster = [] } = useGroupMembers(groupId);
  const { data: members = [] } = useSecretChannelMembers(channelId);
  const inIt = useMemo(() => new Set(members.map((m) => m.user_id)), [members]);
  const { data: linked = [] } = useSecretChannelRoles(channelId);
  const linkedSet = useMemo(() => new Set(linked), [linked]);
  const add = useAddSecretChannelMembers(channelId);
  const setRoles = useSetSecretChannelRoles(channelId);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [roleIds, setRoleIds] = useState<ReadonlySet<string>>(new Set());
  const pending = add.isPending || setRoles.isPending;
  const failed = add.error ?? setRoles.error;

  // An admin may give it to roles (#2581): their people are in it now and whenever given one later.
  const iAmAdmin = isGroupAdmin(roster.find((m) => m.user_id === me)?.role, undefined);
  const { data: tags = [] } = useGroupRoles(iAmAdmin ? groupId : null);
  const clearError = () => {
    add.reset();
    setRoles.reset();
  };
  const toggleRole = (roleId: string) => {
    clearError();
    setRoleIds((prev) => togglePick(prev, roleId));
  };

  const toggle = (userId: string) => {
    clearError();
    setPicked((prev) => togglePick(prev, userId));
  };

  const onAdd = async () => {
    if ((picked.size === 0 && roleIds.size === 0) || pending) {
      return;
    }
    try {
      if (roleIds.size > 0) {
        await setRoles.mutateAsync([...linked, ...roleIds]);
      }
      if (picked.size > 0) {
        await add.mutateAsync([...picked]);
      }
      router.back();
    } catch {
      // Shown through `failed`.
    }
  };

  return (
    <Screen testID="screen-secret-add-members" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("secretChannel.members.add")} subtitle={params.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        <Hint>{t("secretChannel.add.lead")}</Hint>
        <MemberPicker
          roster={roster}
          me={me}
          exclude={inIt}
          selected={picked}
          onToggle={toggle}
          roles={iAmAdmin ? { tags, selected: roleIds, onToggle: toggleRole, exclude: linkedSet } : undefined}
          disabled={pending}
          emptyText={t("secretChannel.add.everyoneIn")}
        />
        {failed ? (
          <ErrorText testID="text-secret-add-error">
            {(failed as Error).message || t("secretChannel.add.failed")}
          </ErrorText>
        ) : null}
      </Body>
      <BottomAction>
        <Button
          full
          testID="btn-secret-add-submit"
          variant="primary"
          loading={pending}
          disabled={(picked.size === 0 && roleIds.size === 0) || pending}
          onPress={() => void onAdd()}
        >
          {pending ? t("secretChannel.add.adding") : t("secretChannel.add.submit")}
        </Button>
      </BottomAction>
    </Screen>
  );
}

export default observer(AddSecretChannelMembers);
