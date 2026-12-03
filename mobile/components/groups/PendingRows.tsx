import { joinList } from "../../i18n/list";
import { View } from "react-native";
import { Text } from "../Text";
import { useNav } from "../pane/paneContext";
import { useTranslation } from "react-i18next";
import { Badge, Chip, Group, ListRow } from "../ui";
import { Icon } from "../icons";
import { semantic, type as ty, space } from "../../theme/tokens";
import {
  useAcceptGroupInvite,
  useDeclineGroupInvite,
  type GroupWithChannels,
  type PendingInvite,
} from "../../hooks/queries";

// Join requests you administer (#1216) and unanswered invites, above the channel list.
export function PendingRows({
  groups,
  pendingByGroup,
  invites,
}: {
  groups: GroupWithChannels[];
  pendingByGroup: Map<string, number>;
  invites: PendingInvite[];
}) {
  const { t } = useTranslation("mobile");
  const router = useNav();
  const acceptInvite = useAcceptGroupInvite();
  const declineInvite = useDeclineGroupInvite();
  const requestGroups = groups.filter((g) => pendingByGroup.has(g.id));

  if (requestGroups.length === 0 && invites.length === 0) {
    return null;
  }

  return (
    <View style={{ gap: space.lg, paddingBottom: space.xxl }}>
      {requestGroups.length > 0 ? (
        <View style={{ gap: space.sm }}>
          <Text accessibilityRole="header" style={[ty.section, { paddingStart: space.sm }]}>
            {t("groups.joinRequestsSection")}
          </Text>
          <Group>
            {requestGroups.map((g) => {
              const count = pendingByGroup.get(g.id) ?? 0;
              const sub = t("channels:groups.joinRequestsPending", { count });
              return (
                <ListRow
                  key={g.id}
                  testID={`row-join-requests-${g.id}`}
                  glyph={<Icon.inbox size={20} color={semantic.dim} />}
                  name={g.name}
                  sub={sub}
                  accessibilityLabel={joinList(g.name, sub)}
                  end={<Badge testID={`badge-join-requests-${g.id}`}>{count}</Badge>}
                  chevron
                  onPress={() =>
                    router.push({ pathname: "/group/requests", params: { groupId: g.id } })
                  }
                />
              );
            })}
          </Group>
        </View>
      ) : null}
      {invites.length > 0 ? (
        <View style={{ gap: space.sm }}>
          <Text accessibilityRole="header" style={[ty.section, { paddingStart: space.sm }]}>
            {t("groups.pendingInvites")}
          </Text>
          <Group>
            {invites.map((inv) => (
              <ListRow
                key={inv.id}
                testID={`row-invite-${inv.id}`}
                glyph={<Icon.mail size={20} color={semantic.dim} />}
                name={inv.group_name}
                sub={t("channels:invites.invitedBy", {
                  name: inv.inviter_username
                    ? `@${inv.inviter_username}`
                    : t("nav:statusBar.someone"),
                })}
                end={
                  <View style={{ flexDirection: "row", gap: space.xs }}>
                    <Chip
                      testID={`btn-decline-invite-${inv.id}`}
                      accessibilityLabel={t("groups.declineInviteA11y", { group: inv.group_name })}
                      variant="danger"
                      onPress={() => declineInvite.mutate(inv.id)}
                    >
                      {t("groups.decline")}
                    </Chip>
                    <Chip
                      testID={`btn-accept-invite-${inv.id}`}
                      accessibilityLabel={t("groups.acceptInviteA11y", { group: inv.group_name })}
                      selected
                      onPress={() => acceptInvite.mutate(inv.id)}
                    >
                      {acceptInvite.isPending && acceptInvite.variables === inv.id
                        ? "…"
                        : t("groups.accept")}
                    </Chip>
                  </View>
                }
              />
            ))}
          </Group>
          {/* A failed accept puts the invite back (#1560). */}
          {acceptInvite.isError ? (
            <Text
              testID="text-accept-invite-error"
              accessibilityLiveRegion="polite"
              style={[ty.secondary, { paddingStart: space.sm }]}
            >
              {t("channels:invites.acceptFailed")}
            </Text>
          ) : null}
        </View>
      ) : null}
    </View>
  );
}
