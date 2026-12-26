import { useMemo } from "react";
import { useGroupMembers, useUserGroupsWithChannels } from "../../hooks/queries/useGroups";
import { useGroupAliases } from "../../hooks/queries/useGroupAliases";
import { useDiscordClaims } from "../../hooks/queries/useDiscordClaims";
import { useMentionCandidates } from "../../hooks/queries/useMentionCandidates";
import { useGroupRoles } from "../../hooks/queries/useGroupRoles";
import { adminOnlyRoleNames, roleNamesOf } from "../../utils/roles";
import { useSkin } from "../../hooks/queries/usePreferences";
import { appStore } from "../../stores/appStore";
import { botHandleSet, botIdSet } from "../../utils/bots";
import { mentionLabels } from "../../utils/groupAlias";
import { useBackgroundIsLight } from "../../utils/usernameColor";
import type { MessageRenderContext } from "./messageRenderContext";

/**
 * The render inputs a message body needs (#874), for any view that draws one: the message list
 * and the pinned list (#2127). Read inside an `observer()`; the result is memoised.
 */
export function useMessageRenderContext(
  groupIdForNames: string | null,
  linkPreviews: boolean,
): MessageRenderContext {
  const skin = useSkin();
  const isLightBg = useBackgroundIsLight();
  const currentUser = appStore.currentUser;
  const { data: groupMembers = [] } = useGroupMembers(groupIdForNames);
  // Per-group aliases (#2003): only inside a group; a DM shows main profiles.
  const aliases = useGroupAliases(groupIdForNames);
  const aliasMentionLabels = useMemo(
    () => mentionLabels(aliases, groupMembers),
    [aliases, groupMembers],
  );
  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const groupName = groupIdForNames
    ? groupsWithChannels?.find((g) => g.id === groupIdForNames)?.name
    : undefined;
  // Bot badges (#1182) on a bot's messages and on mentions of it.
  const botIds = useMemo(() => botIdSet(groupMembers), [groupMembers]);
  const botHandles = useMemo(() => botHandleSet(groupMembers), [groupMembers]);

  // Claimed Discord authors (#2465), drawn as the member who claimed them.
  const { data: discordClaims } = useDiscordClaims(groupIdForNames);

  const mentionCandidates = useMentionCandidates();
  // Group roles (#294): every current role's `@name` draws as a mention, the viewer's own as theirs.
  const { data: tags } = useGroupRoles(groupIdForNames);
  const selfRoles = useMemo(() => roleNamesOf(tags ?? [], currentUser?.id), [tags, currentUser?.id]);
  const selfName = currentUser?.username?.toLowerCase();
  // #2580: a role only admins may mention is a mention only in an admin's message, for every
  // reader, the sender included; the members list says who the admins are.
  const adminOnlyRoles = useMemo(
    () => adminOnlyRoleNames(tags ?? [], groupMembers.flatMap((m) => (m.username ? [m.username] : []))),
    [tags, groupMembers],
  );
  const adminIds = useMemo(
    () => new Set(groupMembers.filter((m) => m.role === "admin").map((m) => m.user_id)),
    [groupMembers],
  );
  const mentionNames = useMemo(() => {
    const set = new Set<string>(["all"]);
    for (const c of mentionCandidates) {
      set.add(c.username.toLowerCase());
    }
    for (const tag of tags ?? []) {
      set.add(tag.name);
    }
    if (selfName) {
      set.add(selfName);
    }
    return set;
  }, [mentionCandidates, selfName, tags]);
  // A quoted original from before this user joined never reaches them (`utils/replyQuote.ts`).
  const viewerJoinedAtMs = useMemo(() => {
    const me = groupMembers.find((m) => m.user_id === currentUser?.id);
    const ms = me ? Date.parse(me.joined_at) : NaN;
    return Number.isFinite(ms) ? ms : null;
  }, [groupMembers, currentUser?.id]);

  return useMemo<MessageRenderContext>(
    () => ({
      skin,
      isLightBg,
      currentUserId: currentUser?.id,
      mentionNames,
      selfName,
      selfRoles,
      adminOnlyRoles,
      adminIds,
      viewerJoinedAtMs,
      linkPreviews,
      aliases,
      mentionLabels: aliasMentionLabels,
      botIds,
      botHandles,
      groupName,
      discordClaims,
      members: groupMembers,
    }),
    [
      skin,
      isLightBg,
      currentUser?.id,
      mentionNames,
      selfName,
      selfRoles,
      adminOnlyRoles,
      adminIds,
      viewerJoinedAtMs,
      linkPreviews,
      aliases,
      aliasMentionLabels,
      botIds,
      botHandles,
      groupName,
      discordClaims,
      groupMembers,
    ],
  );
}
