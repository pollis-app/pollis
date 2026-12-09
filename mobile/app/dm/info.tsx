import { useState } from "react";
import { View } from "react-native";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useTranslation } from "react-i18next";
import {
  Screen,
  Header,
  Body,
  SectionTitle,
  ListRow,
  Button,
  Group,
  Txt,
} from "../../components/ui";
import { UserAvatar } from "../../components/UserAvatar";
import { ExportArchive } from "../../components/ExportArchive";
import { SafetyNumberRows } from "../../components/direct/SafetyNumberRows";
import { Icon } from "../../components/icons";
import { semantic, space, layout } from "../../theme/tokens";
import { useDMChannel, useLeaveDM, usePeerVerificationMap } from "../../hooks/queries";
import { PeerShield, peerShieldLabel } from "../../components/PeerShield";
import { joinList } from "../../i18n/list";
import { appStore } from "../../stores/appStore";
import { observer } from "mobx-react-lite";
import { haptic } from "../../lib/haptics";
import { useThemeRerender } from "../../components/theme";

function DMInfo() {
  useThemeRerender();
  const router = useNav();
  const { t } = useTranslation("mobile");
  const { id } = useRouteParams<{ id?: string }>();
  const channelId = id ?? null;
  const currentUser = appStore.currentUser;
  const [confirmLeave, setConfirmLeave] = useState(false);

  // Keyed under ["dm"] (#907), so realtime events refresh this roster.
  const channel = useDMChannel(channelId);

  const leave = useLeaveDM();
  const verificationByPeer = usePeerVerificationMap();

  const onLeave = () => {
    if (!confirmLeave) {
      haptic("confirmArm");
      setConfirmLeave(true);
      return;
    }
    if (!channelId) {
      return;
    }
    leave.mutate(channelId, {
      onSuccess: () => router.exitToTab("direct"),
    });
  };

  const members = channel.data?.members ?? [];
  // A safety number belongs to a pair (#1563): one per other member.
  const peers = members.filter((m) => m.user_id !== currentUser?.id);

  return (
    <Screen testID="screen-dm-info" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack}
        title={t("dms:settings.pageTitle")}
        backTo={t("conversationInfo.fallbackTitle")}
      />
      <Body>
        <View style={{ paddingHorizontal: space.xxl }}>
          <SectionTitle style={{ paddingHorizontal: 0 }}>
            {members.length > 0
              ? t("dm.participantsCount", { count: members.length })
              : t("dm.participants")}
          </SectionTitle>
          {channel.isLoading ? (
            <Txt variant="secondary">
              {t("common:states.loading")}
            </Txt>
          ) : null}
          {members.length > 0 ? (
            <Group>
              {members.map((m) => {
                const isMe = m.user_id === currentUser?.id;
                const handle = m.username ?? m.user_id.slice(0, 8);
                const name = isMe ? t("conversationInfo.memberSelf", { handle }) : `@${handle}`;
                // Key changed / verified (#2481); never on yourself.
                const verification = isMe ? undefined : verificationByPeer.get(m.user_id);
                return (
                  <ListRow
                    key={m.user_id}
                    testID={`row-member-${m.user_id}`}
                    minHeight={52}
                    glyph={
                      <UserAvatar
                        userId={m.user_id}
                        avatarKey={m.avatar_url ?? null}
                        label={handle}
                        size={layout.touchMin - 8}
                        variant={isMe ? "self" : "default"}
                        on="raised"
                      />
                    }
                    name={name}
                    end={<PeerShield flags={verification} testIDPrefix="icon-member" id={m.user_id} />}
                    accessibilityLabel={joinList(name, peerShieldLabel(verification, t))}
                    onPress={
                      isMe
                        ? undefined
                        : () =>
                            router.push({
                              pathname: "/user/[id]",
                              params: { id: m.user_id },
                            })
                    }
                    chevron={!isMe}
                  />
                );
              })}
            </Group>
          ) : null}
        </View>

        <SafetyNumberRows peers={peers} />

        <ExportArchive conversationId={channelId ?? null} />

        <SectionTitle>{t("dm.danger")}</SectionTitle>
        <View style={{ gap: space.sm, paddingHorizontal: space.xxl }}>
          <Button
            full
            testID="btn-leave"
            variant="danger"
            icon={<Icon.logOut size={20} color={semantic.onDanger} />}
            onPress={onLeave}
            disabled={leave.isPending || !channelId}
          >
            {leave.isPending
              ? t("dms:settings.submitting")
              : confirmLeave
                ? t("dm.tapAgainToConfirm")
                : t("dms:settings.leave")}
          </Button>
          {leave.isError ? (
            <Txt
              variant="secondary"
              style={{ color: semantic.accent }}
            >
              {(leave.error as Error).message || t("dms:settings.leaveFailed")}
            </Txt>
          ) : null}
        </View>
      </Body>
    </Screen>
  );
}

export default observer(DMInfo);
