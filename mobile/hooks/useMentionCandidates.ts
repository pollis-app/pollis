// Who can be mentioned (#886): ONLY the visible roster, never a directory; never yourself.

import { useMemo } from "react";
import { useObserver } from "mobx-react-lite";
import { appStore } from "../stores/appStore";
import { useGroupMembers, useDMChannels, useSecretChannelMembers, useUserGroupsWithChannels } from "./queries";
import { isSecretChannel } from "../lib/secretChannels";
import type { ConversationKind } from "./queries";
import type { MentionCandidate } from "../lib/mentions";
import { useGroupAliases } from "./queries/useGroupAliases";
import { aliasAvatar } from "../lib/groupAlias";
import { isBotUser } from "../lib/bots";
import { useGroupRoles } from "./queries/useGroupRoles";
import { roleMentionCandidates } from "../lib/roles";
import { isGroupAdmin } from "../lib/identityFields";

export function useMentionCandidates(
  kind: ConversationKind | null,
  conversationId: string | null,
  groupId: string | null,
): MentionCandidate[] {
  const currentUser = useObserver(() => appStore.currentUser);
  const { data: members = [] } = useGroupMembers(
    kind === "channel" ? groupId : null,
  );
  const { data: dms = [] } = useDMChannels();
  // The picker shows each member as this group does (#2003); it still inserts `@handle`.
  const aliases = useGroupAliases(kind === "channel" ? groupId : null);
  // A secret channel (#2555) offers only its own members: the group's others cannot read it.
  const { data: groups } = useUserGroupsWithChannels();
  const secret =
    kind === "channel" &&
    isSecretChannel(groups?.find((g) => g.id === groupId)?.channels.find((c) => c.id === conversationId));
  const { data: secretMembers } = useSecretChannelMembers(secret ? conversationId : null);
  // A channel's `@role`s (#294), after its people; an admin-only one only for admins.
  const { data: tags } = useGroupRoles(kind === "channel" ? groupId : null);

  return useMemo(() => {
    if (kind === "channel") {
      const inChannel = secret ? new Set((secretMembers ?? []).map((m) => m.user_id)) : null;
      const iAmAdmin = isGroupAdmin(members.find((m) => m.user_id === currentUser?.id)?.role, undefined);
      const people: MentionCandidate[] = members
        .filter((m) => m.user_id !== currentUser?.id && !!m.username)
        .filter((m) => !inChannel || inChannel.has(m.user_id))
        .map((m) => ({
          userId: m.user_id,
          username: m.username!,
          displayName: aliases.get(m.user_id)?.display_name ?? undefined,
          avatarUrl: m.avatar_url,
          aliasAvatarUrl: aliasAvatar(aliases, m.user_id, null),
          isBot: isBotUser(m),
        }));
      return [...people, ...roleMentionCandidates(tags ?? [], iAmAdmin)];
    }
    if (kind === "dm" && conversationId) {
      const dm = dms.find((c) => c.id === conversationId);
      if (dm?.user2_id && dm.user2_identifier) {
        return [
          {
            userId: dm.user2_id,
            username: dm.user2_identifier,
            avatarUrl: dm.user2_avatar_url,
          },
        ];
      }
    }
    return [];
  }, [kind, conversationId, members, dms, currentUser?.id, aliases, secret, secretMembers, tags]);
}
