// Add people to a tag (#294), as a secret channel's Add people (#2555): the picker lists the
// group's people not in the tag yet, you included; Add pops back to the tag page. Admins only.

import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { Screen, Header, Body, Button, BottomAction } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { MemberPicker } from "../../components/groups/MemberPicker";
import { space } from "../../theme/tokens";
import { useAddToGroupTag, useGroupTags } from "../../hooks/queries";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { togglePick } from "../../lib/tags";
import { appStore } from "../../stores/appStore";
import { useThemeRerender } from "../../components/theme";

function AddTagMembers() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const router = useNav();
  const { groupId, tagId } = useRouteParams<{ groupId?: string; tagId?: string }>();
  const id = groupId ?? null;
  const { members, iAmAdmin } = useGroupAccess(id);
  const { data: tags, isLoading } = useGroupTags(iAmAdmin ? id : null);
  const tag = tagId ? tags?.find((x) => x.id === tagId) : undefined;
  const inIt = useMemo(() => new Set(tag?.member_ids ?? []), [tag?.member_ids]);
  const add = useAddToGroupTag(id);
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
    add.mutate({ tagId: tag.id, userIds: [...picked] }, { onSuccess: () => router.back() });
  };

  return (
    <Screen testID="screen-tag-add-members" aboveTabBar={router.inPane}>
      <Header
        onBack={router.onBack}
        title={t("channels:tags.tag.addPeople")}
        subtitle={tag ? `@${tag.name}` : undefined}
      />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        {!iAmAdmin ? (
          <Hint>{t("tags.adminsOnly")}</Hint>
        ) : !tag ? (
          isLoading ? null : <Hint>{t("tags.gone")}</Hint>
        ) : (
          <>
            <Hint>{t("channels:tags.add.lead", { name: tag.name })}</Hint>
            <MemberPicker
              roster={members}
              me={appStore.currentUser?.id}
              includeMe
              exclude={inIt}
              selected={picked}
              onToggle={toggle}
              disabled={add.isPending}
              emptyText={t("channels:tags.add.nobody")}
            />
            {add.isError ? (
              <ErrorText testID="text-tag-add-error">
                {(add.error as Error).message || t("channels:tags.add.failed")}
              </ErrorText>
            ) : null}
          </>
        )}
      </Body>
      {iAmAdmin && tag ? (
        <BottomAction>
          <Button
            full
            testID="btn-tag-add-submit"
            variant="primary"
            loading={add.isPending}
            disabled={picked.size === 0 || add.isPending}
            onPress={onAdd}
          >
            {add.isPending ? t("channels:tags.add.adding") : t("channels:tags.add.submit")}
          </Button>
        </BottomAction>
      ) : null}
    </Screen>
  );
}

export default observer(AddTagMembers);
