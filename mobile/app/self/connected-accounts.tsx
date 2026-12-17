import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { observer, useObserver } from "mobx-react-lite";
import { useQueries } from "@tanstack/react-query";
import { Text } from "../../components/Text";
import { Screen, Header, Body, Group, ListRow, Button } from "../../components/ui";
import { ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { useThemeRerender } from "../../components/theme";
import { semantic, type as ty, space } from "../../theme/tokens";
import { invoke } from "../../lib/native";
import { appStore } from "../../stores/appStore";
import { useUserGroupsWithChannels } from "../../hooks/queries";
import { discordMoveQueryKeys, useImportedAuthors } from "../../hooks/queries/useDiscordMove";
import { cancelDiscordClaim, useBeginDiscordClaim, useDiscordClaims } from "../../hooks/queries/useDiscordClaims";
import { pendingClaimStore } from "../../stores/pendingClaimStore";
import { ClaimWaiting } from "../../components/move/ClaimWaiting";
import { isMovedGroup, type MoveStatus } from "../../lib/discordMove";

/** One moved group: claimed (or assigned) already, or Connect Discord. */
function MovedGroupRow({ groupId, groupName, status }: { groupId: string; groupName: string; status: MoveStatus }) {
  const { t } = useTranslation("import");
  const selfId = useObserver(() => appStore.currentUser?.id ?? null);
  const pending = useObserver(() => pendingClaimStore.pending);
  const authors = useImportedAuthors(groupId);
  const begin = useBeginDiscordClaim(groupId);
  const claims = useDiscordClaims(groupId);
  const mine = (authors.data ?? []).find((a) => a.source === "discord" && a.claimed_by === selfId) ?? null;
  // The group's own claims answer at once; the authors list catches up as messages land.
  const claimedNow = !!claims.data?.some((c) => c.accepted && c.userId === selfId);
  const waiting = begin.isPending || (pending?.groupId === groupId && begin.data?.kind !== "claimed");
  const moved = t("move.accounts.movedFrom", { server: status.server_name ?? "Discord" });

  const done = claimedNow || !!mine;
  let sub = moved;
  if (claimedNow) {
    sub = t("move.accounts.claimed");
  } else if (mine) {
    sub = mine.assigned_by_admin ? t("move.accounts.assigned") : t("move.accounts.claimed");
  }
  return (
    <View>
      <ListRow
        testID={`row-connected-${groupId}`}
        minHeight={64}
        glyph={<Icon.users size={20} color={semantic.dim} />}
        name={groupName}
        sub={sub}
        end={
          done ? (
            <Icon.check size={20} color={semantic.accent} />
          ) : authors.isLoading ? (
            <ActivityIndicator color={semantic.accent} />
          ) : waiting ? (
            <Button
              variant="subtle"
              testID={`btn-connected-cancel-${groupId}`}
              onPress={() => void cancelDiscordClaim()}
            >
              {t("move.accounts.cancel")}
            </Button>
          ) : (
            <Button variant="primary" testID={`btn-connected-connect-${groupId}`} onPress={() => begin.mutate({})}>
              {t("move.accounts.connect")}
            </Button>
          )
        }
      />
      {waiting && !done ? (
        <View style={{ paddingHorizontal: space.xxl, paddingBottom: space.md }}>
          <ClaimWaiting testID={`connected-waiting-${groupId}`} />
        </View>
      ) : null}
      {begin.isError ? (
        <View style={{ paddingHorizontal: space.xxl, paddingBottom: space.md }}>
          <ErrorText testID={`text-connected-failed-${groupId}`}>
            {(begin.error as Error | null)?.message || t("move.accounts.failed")}
          </ErrorText>
        </View>
      ) : null}
    </View>
  );
}

/**
 * Account → Connected accounts (#1180): every group of the user's that moved from Discord, with
 * Connect Discord to claim the messages written there. Pollis forgets the link once it is done.
 */
function ConnectedAccounts() {
  useThemeRerender();
  const { t } = useTranslation("import");
  const userId = useObserver(() => appStore.currentUser?.id ?? null);
  const groupsQuery = useUserGroupsWithChannels();
  const groups = groupsQuery.data ?? [];
  const statuses = useQueries({
    queries: groups.map((g) => ({
      queryKey: discordMoveQueryKeys.status(g.id),
      queryFn: async () => await invoke<MoveStatus>("discord_move_status", { groupId: g.id }),
      enabled: !!userId,
      staleTime: 1000 * 10,
    })),
  });
  const loading = groupsQuery.isLoading || statuses.some((s) => s.isLoading);
  const moved = groups
    .map((g, i) => ({ group: g, status: statuses[i]?.data ?? null }))
    .filter((x): x is { group: (typeof groups)[number]; status: MoveStatus } => isMovedGroup(x.status));

  return (
    <Screen testID="screen-self-connected-accounts">
      <Header title={t("move.accounts.pageTitle")} backTo={t("mobile:self.title")} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>
        <Text style={[ty.secondary, { color: semantic.muted }]}>{t("move.accounts.lead")}</Text>
        {loading ? (
          <ActivityIndicator color={semantic.accent} />
        ) : moved.length === 0 ? (
          <Text testID="text-connected-empty" style={[ty.secondary, { color: semantic.muted }]}>
            {t("move.accounts.empty")}
          </Text>
        ) : (
          <Group title={t("move.accounts.discord")}>
            {moved.map(({ group, status }) => (
              <MovedGroupRow key={group.id} groupId={group.id} groupName={group.name} status={status} />
            ))}
          </Group>
        )}
      </Body>
    </Screen>
  );
}

export default observer(ConnectedAccounts);
