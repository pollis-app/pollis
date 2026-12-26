import { memo } from "react";
import type { ComponentProps } from "react";
import type Animated from "react-native-reanimated";
import { MessageRow } from "./MessageRow";
import { ReadRailSlot, type RailPeer } from "./ReadRail";
import { rowTimeLabel, timeLabel } from "./dates";
import { replySnippet } from "../../lib/replyPreview";
import { forwardedAuthorName, notOnPollis } from "../../lib/messageOrigin";
import { sentBeforeJoin } from "../../lib/replyQuote";
import { isNewMemberMessage } from "../../lib/newMember";
import { aliasAvatar, type AliasMap } from "../../lib/groupAlias";
import { claimantId, claimedMember, type ClaimLike } from "../../lib/discordClaim";
import { retryTarget, unsentReason } from "../../hooks/queries/pendingMessages";
import type { Reaction } from "../../hooks/queries/useReactions";
import type { MessageReceipts } from "../../hooks/queries/useReceipts";
import type { MessageAttachment } from "../../types";
import type { Message } from "../../hooks/queries";
import { mentionNamesFor } from "../../lib/roles";

/**
 * What every row of one conversation shares (#2141). Built once per screen with `useMemo`; none
 * of it moves while the user types, so a keystroke re-renders no row.
 */
export interface RowContext {
  currentUserId: string | undefined;
  /** Own rows draw the receipt count: a group DM's (#857). */
  showReceipts: boolean;
  peerCount: number;
  /** A DM request not yet accepted: no link previews (#1987). */
  hidePreviews: boolean;
  author: (senderId: string, senderUsername: string | undefined, senderDisplayName?: string | null) => string | null | undefined;
  unknownAuthor: string;
  deletedLabel: string;
  aliases: AliasMap | undefined;
  avatarKeyById: ReadonlyMap<string, string | null | undefined>;
  newMemberJoinMs: ReadonlyMap<string, number>;
  botSenders: ReadonlySet<string>;
  botGroup: string | undefined;
  botMentions: ReadonlySet<string> | undefined;
  selfRoles: ReadonlySet<string> | undefined;
  mentionNames: ReadonlySet<string> | undefined;
  /** #2580: the names without the roles only admins may mention, and who the admins are. */
  memberMentionNames: ReadonlySet<string> | undefined;
  adminIds: ReadonlySet<string> | undefined;
  selfName: string | null | undefined;
  mentionLabels: ReadonlyMap<string, string> | undefined;
  viewerJoinedAtMs: number | null;
  /** The group's Discord claims (#2465) and roster: a claimed Discord author shows as the member. */
  claims: readonly ClaimLike[] | undefined;
  members: readonly ClaimMember[] | undefined;
}

/** The roster fields a claimed row reads. */
export interface ClaimMember {
  user_id: string;
  username?: string | null;
  display_name?: string | null;
}

/**
 * The row's actions, each taking the row's message or id (#2141). The screen builds them once,
 * reading its latest state through a ref, so they never change and never go stale.
 */
export interface RowHandlers {
  onLongPress: (m: Message) => void;
  onReply: (m: Message) => void;
  onRetry: (outboxId: string) => void;
  onDiscard: (outboxId: string) => void;
  onOpenThread: (rootId: string) => void;
  onToggleReaction: (messageId: string, emoji: string, reacted: boolean) => void;
  onShowReactions: (messageId: string, emoji: string) => void;
  onPressAvatar: (senderId: string) => void;
  onPressReplyQuote: (messageId: string) => void;
  onOpenAttachment: (attachment: MessageAttachment) => void;
}

/** One conversation row; memoised, so only a row whose own data changed renders again. */
export const MessageRowItem = memo(function MessageRowItem({
  message: m,
  continued,
  ctx,
  handlers,
  reactions,
  receipt,
  threadCount,
  threadLastReplyAt,
  original,
  highlighted,
  entering,
  railPeer,
  readUpTo,
  readUpToLabel,
}: {
  message: Message;
  /** A one-to-one DM's read-up-to rail (#2140): every row keeps its column; one row holds the peer. */
  railPeer: RailPeer | null;
  readUpTo: boolean;
  readUpToLabel: string | null;
  continued: boolean;
  ctx: RowContext;
  handlers: RowHandlers;
  reactions: Reaction[] | undefined;
  receipt: MessageReceipts | undefined;
  threadCount: number;
  threadLastReplyAt: string | null | undefined;
  /** The message this one replies to, when it is loaded. */
  original: Message | undefined;
  highlighted: boolean;
  entering: ComponentProps<typeof Animated.View>["entering"];
}) {
  const mine = ctx.currentUserId === m.sender_id;
  // A forwarded Discord message whose author a member claimed (#2465) is drawn as that member.
  const claimant = claimedMember(m.origin, ctx.claims, ctx.members);
  // A forwarded message (#1180) is drawn as its source author, at the time it was sent there.
  const name =
    (claimant
      ? ctx.author(claimant.user_id, claimant.username ?? undefined, claimant.display_name)
      : null) ??
    forwardedAuthorName(m) ??
    ctx.author(m.sender_id, m.sender_username, m.sender_display_name) ??
    ctx.unknownAuthor;
  const replyTo = m.reply_to_id
    ? original
      ? {
          name:
            forwardedAuthorName(original) ??
            ctx.author(original.sender_id, original.sender_username, original.sender_display_name) ??
            ctx.unknownAuthor,
          snippet: original.deleted_at ? ctx.deletedLabel : replySnippet(original),
        }
      : null
    : undefined;
  // A deleted row has nothing to reply to or act on (desktop hides its actions too). A row
  // still being sent (#2141) may be replied to, edited and deleted (= discarded) under the
  // core's id; its conversation delivers in order, so whatever targets it goes out after it.
  // Reactions and pins wait until it is delivered (the sheet leaves them out).
  const settled = !m.pending && !m.failed && !m.deleted_at;
  // Only once the stub carries the core's id (an empty id pool leaves it without one until the
  // send names it): nothing else can name its reply, edit or delete.
  const actionable = settled || (m.pending === true && !!m.outboxId && !m.failed && !m.deleted_at);
  // The id the core stored it under: a stub's `outboxId`, else its own.
  const coreId = m.outboxId ?? m.id;
  const retryId = retryTarget(m);
  return (
    <MessageRow
      testID={`row-message-${m.id}`}
      messageId={m.id}
      av={name.slice(0, 2)}
      senderId={m.sender_id}
      senderAvatarKey={ctx.avatarKeyById.get(m.sender_id)}
      senderAliasKey={aliasAvatar(ctx.aliases, m.sender_id, null)}
      amber={mine}
      name={name}
      time={rowTimeLabel(m)}
      text={m.content}
      deleted={!!m.deleted_at}
      attachments={m.attachments}
      linkPreview={ctx.hidePreviews ? null : m.link_preview}
      onOpenAttachment={handlers.onOpenAttachment}
      pending={m.pending}
      failed={m.failed}
      unsentReason={unsentReason(m)}
      onRetry={retryId ? () => handlers.onRetry(retryId) : undefined}
      onDiscard={m.failed ? () => handlers.onDiscard(coreId) : undefined}
      edited={!!m.edited_at || !!m.origin?.edited_at}
      editUnsent={m.edit_unsent}
      reactions={m.deleted_at ? undefined : reactions}
      currentUserId={ctx.currentUserId}
      receipt={receipt}
      peerCount={ctx.peerCount}
      showReceipt={mine && ctx.showReceipts}
      readRail={railPeer ? <ReadRailSlot messageId={m.id} peer={readUpTo ? railPeer : null} /> : undefined}
      readUpToLabel={readUpToLabel}
      continued={continued}
      isNew={isNewMemberMessage(ctx.newMemberJoinMs, m.sender_id, m.created_at)}
      isBot={ctx.botSenders.has(m.sender_id)}
      botGroup={ctx.botGroup}
      origin={m.origin}
      notOnPollis={notOnPollis(m.origin, claimantId(m.origin, ctx.claims))}
      claimant={
        claimant
          ? {
              userId: claimant.user_id,
              avatarKey: ctx.avatarKeyById.get(claimant.user_id),
              aliasKey: aliasAvatar(ctx.aliases, claimant.user_id, null),
            }
          : null
      }
      botMentions={ctx.botMentions}
      selfRoles={ctx.selfRoles}
      threadCount={threadCount}
      threadLastReply={threadLastReplyAt ? timeLabel(new Date(threadLastReplyAt).getTime()) : undefined}
      onOpenThread={() => handlers.onOpenThread(m.id)}
      mentionNames={
        ctx.mentionNames && ctx.memberMentionNames && ctx.adminIds
          ? mentionNamesFor(ctx.mentionNames, ctx.memberMentionNames, ctx.adminIds, m.sender_id)
          : ctx.mentionNames
      }
      selfName={ctx.selfName}
      mentionLabels={ctx.mentionLabels}
      onToggleReaction={(emoji, reacted) => handlers.onToggleReaction(m.id, emoji, reacted)}
      onShowReactions={(emoji) => handlers.onShowReactions(m.id, emoji)}
      onPressAvatar={mine || m.origin ? undefined : () => handlers.onPressAvatar(m.sender_id)}
      onLongPress={actionable ? () => handlers.onLongPress(m) : undefined}
      onReply={actionable ? () => handlers.onReply(m) : undefined}
      replyTo={replyTo}
      replyBeforeJoin={replyTo === null && !!m.reply_to_id && sentBeforeJoin(m.reply_to_id, ctx.viewerJoinedAtMs)}
      onPressReplyQuote={original ? () => handlers.onPressReplyQuote(original.id) : undefined}
      highlighted={highlighted}
      entering={entering}
    />
  );
});
