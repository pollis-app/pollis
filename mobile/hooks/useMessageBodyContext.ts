// What `MessageBodyInline` needs to draw a body as the timeline does (#2127): which `@mentions`
// resolve, which is the viewer, alias labels (#2003) and bot handles (#1182). Shared by the
// conversation screen, the pinned list and the thread screen (#2143).

import { useMemo } from "react";
import { useObserver } from "mobx-react-lite";
import { appStore } from "../stores/appStore";
import { useGroupMembers } from "./queries";
import type { ConversationKind } from "./queries";
import { useGroupAliases } from "./queries/useGroupAliases";
import { useMentionCandidates } from "./useMentionCandidates";
import { botHandles } from "../lib/bots";
import { mentionLabels } from "../lib/groupAlias";
import { useGroupRoles } from "./queries/useGroupRoles";
import { adminOnlyRoleNames, myRoleNames } from "../lib/roles";

export interface MessageBodyContext {
  mentionNames: ReadonlySet<string>;
  selfName: string | null;
  mentionLabels: ReadonlyMap<string, string>;
  botMentions: ReadonlySet<string>;
  /** Names of the group's roles (#294) the viewer is in: a mention of one draws as theirs. */
  selfRoles: ReadonlySet<string>;
  /**
   * #2580: `mentionNames` without the roles only admins may mention, for a message from anyone
   * else (`mentionNamesFor` in lib/roles.ts picks); such a mention is plain text for every reader.
   */
  memberMentionNames: ReadonlySet<string>;
  /** The group's admins, by user id. */
  adminIds: ReadonlySet<string>;
}

export function useMessageBodyContext(
  kind: ConversationKind | null,
  conversationId: string | null,
  groupId: string | null,
): MessageBodyContext {
  const currentUser = useObserver(() => appStore.currentUser);
  const channelGroupId = kind === "channel" ? groupId : null;
  const mentionCandidates = useMentionCandidates(kind, conversationId, groupId);
  const { data: groupMembers } = useGroupMembers(channelGroupId);
  const aliases = useGroupAliases(channelGroupId);
  const { data: tags } = useGroupRoles(channelGroupId);

  const selfName = currentUser?.username?.toLowerCase() ?? null;
  const mentionNames = useMemo(() => {
    const set = new Set<string>(["all"]);
    for (const c of mentionCandidates) {
      set.add(c.username.toLowerCase());
    }
    if (selfName) {
      set.add(selfName);
    }
    // Every role draws as a mention, the ones only admins may use too (#294).
    for (const tag of tags ?? []) {
      set.add(tag.name);
    }
    return set;
  }, [mentionCandidates, selfName, tags]);
  const selfRoles = useMemo(() => myRoleNames(tags ?? [], currentUser?.id), [tags, currentUser?.id]);
  const memberMentionNames = useMemo(() => {
    const adminOnly = adminOnlyRoleNames(
      tags ?? [],
      (groupMembers ?? []).flatMap((m) => (m.username ? [m.username] : [])),
    );
    return new Set([...mentionNames].filter((n) => !adminOnly.has(n)));
  }, [mentionNames, tags, groupMembers]);
  const adminIds = useMemo(
    () => new Set((groupMembers ?? []).filter((m) => m.role === "admin" || m.role === "owner").map((m) => m.user_id)),
    [groupMembers],
  );
  const labels = useMemo(
    () => mentionLabels(aliases, groupMembers ?? []),
    [aliases, groupMembers],
  );
  const botMentions = useMemo(() => botHandles(groupMembers ?? []), [groupMembers]);

  return useMemo(
    () => ({ mentionNames, selfName, mentionLabels: labels, botMentions, selfRoles, memberMentionNames, adminIds }),
    [mentionNames, selfName, labels, botMentions, selfRoles, memberMentionNames, adminIds],
  );
}
