import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { observer, useObserver } from "mobx-react-lite";
import { Screen, Header, Body, Button, Group, ListRow, SectionTitle } from "../../components/ui";
import { Hint, ErrorText } from "../../components/groups/FormBits";
import { UserAvatar } from "../../components/UserAvatar";
import { Text } from "../../components/Text";
import { semantic, type as ty, space } from "../../theme/tokens";
import { useNav, useRouteParams } from "../../components/pane/paneContext";
import { useGroupAccess } from "../../hooks/useGroupAccess";
import { useGroupAliases } from "../../hooks/queries/useGroupAliases";
import {
  cancelDiscordClaim,
  useBeginDiscordClaim,
  useDiscordClaims,
  useWithdrawDiscordClaim,
} from "../../hooks/queries/useDiscordClaims";
import { aliasAvatar, aliasName } from "../../lib/groupAlias";
import { acceptedClaim, withdrawable } from "../../lib/discordClaim";
import { haptic } from "../../lib/haptics";
import { appStore } from "../../stores/appStore";
import { pendingClaimStore } from "../../stores/pendingClaimStore";
import { ClaimWaiting } from "../../components/move/ClaimWaiting";
import { useThemeRerender } from "../../components/theme";

function errorText(err: unknown, fallback: string): string {
  return (err as Error | null)?.message || fallback;
}

/**
 * Claim your Discord messages (#2465), desktop's `DiscordClaimsPage` in native patterns. Any
 * member signs in with Discord in the Discord app or the browser, and the answer is collected on
 * the return to the app (#2545, `ClaimWaiting` for Copy link); the page lists the group's claims: one's own with Unclaim, every
 * claim with Revoke for an admin. Both are two taps on the row.
 */
function DiscordClaimsScreen() {
  useThemeRerender();
  const { t } = useTranslation("chat");
  const router = useNav();
  const { groupId, channel, author } = useRouteParams<{ groupId?: string; channel?: string; author?: string }>();
  const gid = groupId ?? null;
  const { group, members, iAmAdmin } = useGroupAccess(gid);
  const aliases = useGroupAliases(gid);
  const selfId = useObserver(() => appStore.currentUser?.id ?? null);
  const pending = useObserver(() => pendingClaimStore.pending);
  const claims = useDiscordClaims(gid);
  const begin = useBeginDiscordClaim(gid);
  const withdraw = useWithdrawDiscordClaim(gid);
  const [armed, setArmed] = useState<string | null>(null);

  // The claim is posted through a channel of the group: the one it was started from, else the
  // first text channel.
  const channelId =
    channel ?? group?.channels.find((c) => c.channel_type !== "voice")?.id ?? null;
  const waiting = !!pending && pending.groupId === gid;

  const nameOf = (userId: string) => {
    const m = members.find((x) => x.user_id === userId);
    if (!m) {
      return t("discordClaim.formerMember");
    }
    const name = aliasName(aliases, userId, m.display_name || m.username || userId);
    return userId === selfId ? t("discordClaim.you", { name }) : name;
  };

  const list = claims.data ?? [];
  // Opened from a forwarded message whose Discord author someone else already claimed.
  const held = author ? acceptedClaim({ source: "discord", author_id: author }, list) : null;
  const heldByOther = held && held.userId !== selfId ? held : null;
  const mayWithdraw = new Set(withdrawable(list, selfId, iAmAdmin).map((c) => c.claimId));

  const onWithdraw = (claimId: string) => {
    if (!channelId) {
      return;
    }
    if (armed !== claimId) {
      haptic("confirmArm");
      withdraw.reset();
      setArmed(claimId);
      return;
    }
    withdraw.mutate({ conversationId: channelId, claimId }, { onSuccess: () => setArmed(null) });
  };

  let claimBody: React.ReactNode;
  if (waiting) {
    claimBody = (
      <View style={{ gap: space.lg }} testID="discord-claim-waiting">
        <View style={{ flexDirection: "row", alignItems: "center", gap: space.md }}>
          <ActivityIndicator color={semantic.accent} />
          <Text style={[ty.heading, { flex: 1 }]}>{t("discordClaim.waitingTitle")}</Text>
        </View>
        <ClaimWaiting testID="discord-claim-waiting-actions" cancelTestID="btn-discord-claim-cancel" />
      </View>
    );
  } else {
    claimBody = (
      <View style={{ gap: space.lg }} testID="discord-claim-start">
        <Text style={ty.heading}>{t("discordClaim.leadTitle")}</Text>
        <Hint>{t("discordClaim.lead")}</Hint>
        {heldByOther ? (
          <View testID="text-discord-claim-held">
            <Hint>{t("discordClaim.heldByOther", { name: nameOf(heldByOther.userId) })}</Hint>
          </View>
        ) : null}
        {begin.isError ? (
          <ErrorText testID="text-discord-claim-error">{errorText(begin.error, t("discordClaim.failed"))}</ErrorText>
        ) : null}
        {begin.data?.kind === "claimed" ? (
          <View testID="text-discord-claim-done">
            <Hint>{t("import:move.claim.claimed")}</Hint>
          </View>
        ) : null}
        <Button
          full
          variant="primary"
          testID="btn-discord-claim-start"
          loading={begin.isPending}
          disabled={!channelId || begin.isPending}
          onPress={() => {
            if (channelId && !begin.isPending) {
              begin.mutate({ conversationId: channelId });
            }
          }}
        >
          {t("discordClaim.start")}
        </Button>
      </View>
    );
  }

  let listBody: React.ReactNode;
  if (claims.isLoading) {
    listBody = <ActivityIndicator color={semantic.accent} />;
  } else if (claims.isError) {
    listBody = (
      <ErrorText testID="text-discord-claims-error">{errorText(claims.error, t("discordClaim.loadFailed"))}</ErrorText>
    );
  } else if (list.length === 0) {
    listBody = (
      <View testID="text-discord-claims-empty">
        <Hint>{t("discordClaim.empty")}</Hint>
      </View>
    );
  } else {
    listBody = (
      <Group testID="discord-claims-list">
        {list.map((c) => {
          const own = c.userId === selfId;
          const member = members.find((m) => m.user_id === c.userId);
          const isArmed = armed === c.claimId;
          const question = own
            ? t("discordClaim.unclaimQuestion", { id: c.discordUserId })
            : t("discordClaim.revokeQuestion", { name: nameOf(c.userId), id: c.discordUserId });
          return (
            <ListRow
              key={c.claimId}
              testID={`row-discord-claim-${c.claimId}`}
              minHeight={64}
              glyph={
                <UserAvatar
                  userId={c.userId}
                  avatarKey={member?.avatar_url}
                  aliasKey={aliasAvatar(aliases, c.userId, null)}
                  label={member?.username || c.userId}
                  on="raised"
                />
              }
              name={isArmed ? question : nameOf(c.userId)}
              sub={
                isArmed
                  ? t("discordClaim.withdrawConsequence")
                  : c.accepted
                    ? t("discordClaim.account", { id: c.discordUserId })
                    : t("discordClaim.pending", { id: c.discordUserId })
              }
              end={
                mayWithdraw.has(c.claimId) ? (
                  <Button
                    variant={isArmed ? "danger" : "subtle"}
                    testID={own ? `btn-discord-claim-unclaim-${c.claimId}` : `btn-discord-claim-revoke-${c.claimId}`}
                    loading={isArmed && withdraw.isPending}
                    disabled={withdraw.isPending}
                    onPress={() => onWithdraw(c.claimId)}
                  >
                    {isArmed && withdraw.isPending
                      ? own
                        ? t("discordClaim.unclaiming")
                        : t("discordClaim.revoking")
                      : own
                        ? t("discordClaim.unclaim")
                        : t("discordClaim.revoke")}
                  </Button>
                ) : undefined
              }
            />
          );
        })}
      </Group>
    );
  }

  return (
    <Screen testID="screen-group-discord-claims" aboveTabBar={router.inPane}>
      <Header onBack={router.onBack} title={t("discordClaim.menuRow")} subtitle={group?.name} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        {claimBody}
        {/* The section head Preferences uses (Group's title), above whatever the list shows (#2545). */}
        <View style={{ gap: space.sm, paddingTop: space.md }}>
          <SectionTitle style={{ paddingHorizontal: 0, paddingTop: 0, paddingBottom: 0 }}>
            {t("discordClaim.listTitle")}
          </SectionTitle>
          {listBody}
        </View>
        {withdraw.isError ? (
          <ErrorText testID="text-discord-claim-withdraw-error">
            {errorText(withdraw.error, t("discordClaim.withdrawFailed"))}
          </ErrorText>
        ) : null}
      </Body>
    </Screen>
  );
}

export default observer(DiscordClaimsScreen);
