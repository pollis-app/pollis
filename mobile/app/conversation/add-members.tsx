// Add people to a secret channel (#2555): any member of it may add any other member of the group.
// The picker lists the group's people not yet in it; Add pops back to the member page.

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
  useGroupTags,
  useSecretChannelMembers,
} from "../../hooks/queries";
import { applyTagPick } from "../../lib/tags";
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
  const add = useAddSecretChannelMembers(channelId);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());

  // An admin may pick a tag (#294): all of its people not in the channel yet, at once.
  const iAmAdmin = isGroupAdmin(roster.find((m) => m.user_id === me)?.role, undefined);
  const { data: tags = [] } = useGroupTags(iAmAdmin ? groupId : null);
  const pickTag = (userIds: string[], on: boolean) => {
    if (add.isError) {
      add.reset();
    }
    setPicked((prev) => applyTagPick(prev, userIds, on));
  };

  const toggle = (userId: string) => {
    if (add.isError) {
      add.reset();
    }
    setPicked((prev) => {
      const next = new Set(prev);
      if (next.has(userId)) {
        next.delete(userId);
      } else {
        next.add(userId);
      }
      return next;
    });
  };

  const onAdd = () => {
    if (picked.size === 0 || add.isPending) {
      return;
    }
    add.mutate([...picked], { onSuccess: () => router.back() });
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
          tags={iAmAdmin ? tags : undefined}
          onPickTag={pickTag}
          disabled={add.isPending}
          emptyText={t("secretChannel.add.everyoneIn")}
        />
        {add.isError ? (
          <ErrorText testID="text-secret-add-error">
            {(add.error as Error).message || t("secretChannel.add.failed")}
          </ErrorText>
        ) : null}
      </Body>
      <BottomAction>
        <Button
          full
          testID="btn-secret-add-submit"
          variant="primary"
          loading={add.isPending}
          disabled={picked.size === 0 || add.isPending}
          onPress={onAdd}
        >
          {add.isPending ? t("secretChannel.add.adding") : t("secretChannel.add.submit")}
        </Button>
      </BottomAction>
    </Screen>
  );
}

export default observer(AddSecretChannelMembers);
