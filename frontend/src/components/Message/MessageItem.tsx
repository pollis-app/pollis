import { senderColorKey, senderName } from "../../utils/senderName";
import React from "react";
import { useRowT } from "../../i18n/useRowT";
import { Reply, CornerUpLeft } from "lucide-react";
import { ThreadReplyCount } from "./ThreadReplyCount";
import { formatTimeOfDay, formatFullTimestamp, formatShortDateTime, toMs } from "../../utils/format";
import { observer } from "mobx-react-lite";
import { MessageBody } from "./MessageBody";
import { stripFormatting } from "../../../../design/messageFormat";
import { MessageUnfurls } from "./MessageUnfurls";
import { getUsernameColor, getUsernameChipColor } from "../../utils/usernameColor";
import { AttachmentDisplay } from "./AttachmentDisplay";
import { MessageAvatar } from "./MessageAvatar";
import { ImportedAuthorAvatar } from "./ImportedAuthorAvatar";
import { MessageActions } from "./MessageActions";
import { MessageReactions } from "./MessageReactions";
import { OriginReactions } from "./OriginReactions";
import { ReceiptLine } from "./ReceiptLine";
import { UndecryptableMessage } from "./UndecryptableMessage";
import { UnsentMessageActions } from "./UnsentMessageActions";
import { probeRender } from "../../utils/renderProbe";
import type { MessageRenderContext } from "./messageRenderContext";
import type { Message, MessageReceipts } from "../../types";
import { PressButton } from "../ui/PressButton";
import { sentBeforeJoin } from "../../utils/replyQuote";
import { aliasAvatar, aliasName } from "../../utils/groupAlias";
import { BotBadge } from "../ui/BotBadge";
import { NameTag } from "../ui/NameTag";
import {
  displayAuthorKey,
  displayTime,
  forwardedAuthorName,
  isMovedIn,
  originBadgeKeys,
  notOnPollis,
  originLabels,
  originViaKey,
  shownOnOtherDay,
} from "../../utils/messageOrigin";
import { canClaim, claimantId, claimedMember } from "../../utils/discordClaim";

interface MessageItemProps {
  message: Message;
  /** List-wide render inputs; see `messageRenderContext.ts`. */
  ctx: MessageRenderContext;
  /** Resolved by the list (#874). `undefined` = no reply; `null` = not loaded. */
  replyToMessage?: Message | null;
  authorUsername?: string;
  isAuthorAdmin?: boolean;
  /** Author joined within a week (#1506): draws the "new" tag. */
  isAuthorNew?: boolean;
  /** Viewer is a group admin: may delete others' messages. */
  canModerate?: boolean;
  /** Modern skin: row starts a sender group (avatar + header). Defaults to true. */
  isGroupStart?: boolean;
  onReply?: (messageId: string) => void;
  onOpenThread?: (messageId: string) => void;
  threadReplyCount?: number;
  onEdit?: (messageId: string) => void;
  onDelete?: (messageId: string) => void;
  /** Bookmarks + permalinks (#854); absent props hide the affordance. */
  onToggleSave?: (messageId: string) => void;
  onCopyLink?: (messageId: string) => void;
  onReport?: (messageId: string) => void;
  /** "Claim your messages" on a forwarded Discord message (#2465); offered only when it applies. */
  onClaim?: (messageId: string) => void;
  onTogglePin?: (messageId: string) => void;
  /** Outcome of this message's last copy-link click (#889). */
  copyLinkState?: "idle" | "copied" | "failed";
  isSaved?: boolean;
  isPinned?: boolean;
  onScrollToReply?: (messageId: string) => void;
  /** Receipts for this message only (#857), drawn as the status line (#2140); Modern skin, DMs only. */
  receipt?: MessageReceipts;
  peerCount?: number;
  isDm?: boolean;
}

export const MessageItem: React.FC<MessageItemProps> = observer(({
  message,
  ctx,
  replyToMessage,
  authorUsername,
  isAuthorAdmin = false,
  isAuthorNew = false,
  canModerate = false,
  isGroupStart = true,
  onReply,
  onOpenThread,
  threadReplyCount = 0,
  onEdit,
  onDelete,
  onToggleSave,
  onTogglePin,
  onCopyLink,
  onReport,
  onClaim,
  copyLinkState = "idle",
  isSaved = false,
  isPinned = false,
  onScrollToReply,
  receipt,
  peerCount = 0,
  isDm = false,
}) => {
  probeRender("MessageItem");
  const t = useRowT("chat");
  const { skin, isLightBg, currentUserId } = ctx;
  if (message.undecryptable) {
    return <UndecryptableMessage message={message} skin={skin} />;
  }
  const isOwn = message.sender_id === currentUserId;
  // Not delivered yet (#1335). Still sending (#2141), it can be replied to, edited and deleted
  // (= discarded) under the core's id; reactions, pins and the rest wait until it is delivered.
  // A failed one offers only Retry / Discard.
  const isUnsent = !!message.outbox_id || message.id.startsWith("pending-");
  const isFailed = message.status === "failed";
  // The Pollis account that posted it: for a forwarded message (#1180), the bridge bot.
  const posterName = aliasName(ctx.aliases, message.sender_id, authorUsername ?? t("message.unknownAuthor"));
  // A forwarded message is drawn as its source author (unclaimed), never as the bot or a member.
  const origin = message.origin ?? null;
  // A claimed Discord author (#2465) is drawn as the member who claimed them, still badged.
  const claimer = origin ? claimedMember(origin, ctx.discordClaims, ctx.members) : null;
  const claimerName = claimer
    ? aliasName(ctx.aliases, claimer.user_id, claimer.display_name || claimer.username || claimer.user_id)
    : null;
  const displayName = origin ? (claimerName ?? origin.author_name) : posterName;
  // Forwarded authors are keyed on their source id, so each keeps one colour of their own; a
  // claimed one takes its member's colour.
  const authorColorKey = claimer
    ? senderColorKey({ sender_id: claimer.user_id, sender_username: claimer.username })
    : origin
      ? displayAuthorKey(message)
      : senderColorKey(message);
  // The time the row shows: when it was sent at its source, for a forwarded message.
  const shownAt = origin ? displayTime(message) : toMs(message.created_at);
  // A backfilled message sent on another day shows that date too: the day divider is the posting day.
  const headerTime =
    origin && shownOnOtherDay({ ...message, created_at: toMs(message.created_at) })
      ? formatShortDateTime(new Date(shownAt).toISOString())
      : formatTimeOfDay(shownAt);
  // Hover text: the full time, then who forwarded it and when it reached Pollis, then the handle.
  const timeTitle = origin
    ? [
        formatFullTimestamp(shownAt),
        // Brought in by a group's move (#1180), or forwarded or imported by a Pollis account.
        isMovedIn(message)
          ? t("import:move.label.via", { ...originLabels(origin), time: formatFullTimestamp(toMs(message.created_at)) })
          : t(originViaKey(origin), {
              ...originLabels(origin),
              bot: posterName,
              time: formatFullTimestamp(toMs(message.created_at)),
            }),
        claimer
          ? t("discordClaim.claimedAs", { ...originLabels(origin), name: origin.author_name })
          : null,
        origin.author_username
          ? t("forwarded.handle", { ...originLabels(origin), username: origin.author_username })
          : null,
      ]
        .filter(Boolean)
        .join("\n")
    : formatFullTimestamp(shownAt);
  // One colour per name, the viewer's own included (#2146): the same per-user colour in the line,
  // the admin chip, reply previews, threads and pins.
  const authorColor = getUsernameColor(authorColorKey, isLightBg);
  // Admin chip (#1488): an admin's name on their stable colour.
  const adminChipClass = "text-ink";
  const adminChipStyle: React.CSSProperties = { background: getUsernameChipColor(authorColorKey) };

  const replyTo = replyToMessage ?? null;

  // A bot's messages carry the Bot badge (#1182). A forwarded message wears it only when its
  // source author is a bot; the bridge bot that posted it is named in the hover text instead.
  const botBadge = (origin ? origin.author_is_bot : ctx.botIds?.has(message.sender_id)) ? (
    <BotBadge groupName={origin ? undefined : ctx.groupName} data-testid="message-bot-badge" />
  ) : null;

  // Where a message came from (#1180), beside the name: "from Discord", and "not on Pollis" for
  // an author who never moved and whose messages no member holds.
  const sourceBadge = origin ? (
    <>
      <NameTag
        data-testid="message-source-badge"
        title={timeTitle}
        label={t(originBadgeKeys(origin).label, originLabels(origin))}
        terminalLabel={t(originBadgeKeys(origin).terminal, originLabels(origin))}
      />
      {notOnPollis(origin, claimantId(origin, ctx.discordClaims)) && (
        <>
          {/* A space inline (Terminal's line); a flex row drops it. */}
          {" "}
          <NameTag
            data-testid="message-not-on-pollis"
            title={t("import:move.label.notOnPollisTitle", { name: origin.author_name })}
            label={t("import:move.label.notOnPollis")}
            terminalLabel={t("import:move.label.notOnPollisTerminal")}
          />
        </>
      )}
    </>
  ) : null;

  // The "new" tag (#1506): Modern skin only.
  const newTag = isAuthorNew ? (
    <span
      data-testid="message-new-tag"
      title={t("message.newMemberTitle")}
      className="flex-shrink-0 self-center px-1.5 rounded-chip bg-surface-high text-accent text-meta font-medium select-none"
    >
      {t("message.newMember")}
    </span>
  ) : null;

  // The quote names the original as its row does: a forwarded original by its source author.
  const replyToAuthor = replyTo
    ? (forwardedAuthorName(replyTo) ?? aliasName(ctx.aliases, replyTo.sender_id, senderName(replyTo)))
    : null;
  const replyToAuthorColor = replyTo
    ? getUsernameColor(replyTo.origin ? displayAuthorKey(replyTo) : senderColorKey(replyTo), isLightBg)
    : null;

  // Every message is encrypted, so a quote says what happened: the original was deleted, could
  // not be decrypted here (or is not on this device), or predates this user joining. Mobile's
  // MessageRow says the same.
  const replyQuoteText = replyTo
    ? replyTo.deleted_at
      ? t("message.deleted")
      : replyTo.content_decrypted == null
        ? t("message.undecryptable.title")
        : stripFormatting(replyTo.content_decrypted).slice(0, 80) ||
          replyTo.attachments?.[0]?.filename ||
          t("message.undecryptable.title")
    : "";
  const missingQuoteText =
    message.reply_to_message_id && sentBeforeJoin(message.reply_to_message_id, ctx.viewerJoinedAtMs)
      ? t("message.beforeJoin")
      : t("message.undecryptable.title");

  const isDeleted = !!message.deleted_at;

  const content = isDeleted
    ? t("message.deleted")
    : (message.content_decrypted ?? t("message.undecryptable.body", { count: 1 }));

  const isVisualMedia = (ct: string) =>
    ct.startsWith("image/") || ct.startsWith("video/");
  const mediaThumbs = message.attachments?.filter((a) => isVisualMedia(a.content_type)) ?? [];
  const otherAttachments = message.attachments?.filter((a) => !isVisualMedia(a.content_type)) ?? [];

  const attachmentBlocks = (
    <>
      {mediaThumbs.length > 0 && (
        <div className="mt-2 flex flex-wrap gap-1">
          {mediaThumbs.map((a) => (
            <AttachmentDisplay key={a.id} attachment={a} roll={message.attachments} />
          ))}
        </div>
      )}

      {otherAttachments.length > 0 && (
        <div className="mt-2 flex flex-col gap-2">
          {otherAttachments.map((a) => (
            <AttachmentDisplay key={a.id} attachment={a} roll={message.attachments} />
          ))}
        </div>
      )}
    </>
  );

  // After the text in both skins: the edited mark, then a failed send's actions.
  const bodyTail = (
    <>
      {(message.edited_at || origin?.edited_at) && !isDeleted && (
        <span
          className="ms-1 text-secondary text-muted"
          data-testid={message.edit_unsent ? "message-edit-unsent" : undefined}
        >
          {message.edit_unsent ? t("message.editUnsent") : t("message.edited")}
        </span>
      )}
      {/* Only a failed send is labelled, with why and its way out. */}
      {message.status === "failed" && isOwn && (
        <UnsentMessageActions message={message} />
      )}
    </>
  );

  // A stub without the core's id yet (an empty id pool) has nothing to name a reply, an edit or
  // a delete by (#2141): no actions until its id arrives.
  const actionsFor = (variant: "modern" | "terminal") =>
    !isDeleted && !(isUnsent && (isFailed || !message.outbox_id)) && (
      <MessageActions
        messageId={message.outbox_id ?? message.id}
        variant={variant}
        pending={isUnsent}
        isOwn={isOwn}
        canModerate={canModerate}
        isSaved={isSaved}
        isPinned={isPinned}
        copyLinkState={copyLinkState}
        onReply={onReply}
        onOpenThread={isUnsent ? undefined : onOpenThread}
        onToggleSave={isUnsent ? undefined : onToggleSave}
        onTogglePin={isUnsent ? undefined : onTogglePin}
        onCopyLink={isUnsent ? undefined : onCopyLink}
        onReport={isUnsent ? undefined : onReport}
        onEdit={onEdit}
        onDelete={onDelete}
        onClaim={
          onClaim && !isUnsent && canClaim(origin, ctx.discordClaims, currentUserId) ? onClaim : undefined
        }
      />
    );

  if (skin === "modern") {
    const nameClass = isAuthorAdmin ? `${adminChipClass} px-1 rounded-chip` : "";
    const nameStyle: React.CSSProperties = isAuthorAdmin ? adminChipStyle : { color: authorColor };

    return (
      <div
        data-testid={`message-${message.id}`}
        aria-label={t("message.fromLabel", { name: displayName })}
        // Focused programmatically by arrow-key navigation; focus-within mirrors hover.
        tabIndex={-1}
        className={`group relative grid grid-cols-[3.5rem_minmax(0,1fr)] gap-x-2 items-start px-4 ${isGroupStart ? "pt-msg-header [--msg-actions-anchor:var(--msg-header-gap)]" : "pt-msg-group [--msg-actions-anchor:var(--msg-group-gap)]"} pb-msg-row focus-within:scroll-mt-8 hover:bg-hover focus-within:bg-hover hover:z-10 focus-within:z-10 outline-none`}
      >
        <div className="flex justify-center pt-0.5 select-none">
          {isGroupStart ? (
            claimer ? (
              // Claimed (#2465): the member's own picture.
              <MessageAvatar
                userId={claimer.user_id}
                username={displayName}
                aliasKey={aliasAvatar(ctx.aliases, claimer.user_id, null)}
                size={36}
              />
            ) : origin ? (
              // No Pollis account stands behind it: their picture in the Discord server when the
              // move brought one (#1180), else a neutral letter tile, never the bot's picture.
              <ImportedAuthorAvatar avatar={origin.author_avatar ?? null} name={displayName} size={36} />
            ) : (
              <MessageAvatar
                userId={message.sender_id}
                username={displayName}
                aliasKey={aliasAvatar(ctx.aliases, message.sender_id, null)}
                size={36}
              />
            )
          ) : (
            <bdi
              dir="ltr"
              title={timeTitle}
              className="font-machine text-meta tabular-nums whitespace-nowrap opacity-0 group-hover:opacity-100 transition-opacity text-muted"
            >
              {formatTimeOfDay(shownAt)}
            </bdi>
          )}
        </div>

        <div className="min-w-0">
          {message.reply_to_message_id && (
            replyTo ? (
              <PressButton
                data-testid={`reply-preview-${message.reply_to_message_id}`}
                onClick={() => onScrollToReply?.(message.reply_to_message_id!)}
                // Muted by colour, never by opacity: the name keeps its one colour (#2146).
                className="flex items-center gap-1 text-secondary mb-0.5 min-w-0 text-muted hover:text-dim transition-colors"
              >
                <CornerUpLeft size={12} className="flex-shrink-0 rtl-mirror" />
                {replyToAuthor && (
                  <bdi
                    className="font-semibold flex-shrink-0"
                    style={{ color: replyToAuthorColor ?? "var(--c-text-dim)" }}
                  >
                    {replyToAuthor}:
                  </bdi>
                )}
                <span className="truncate max-w-xs" dir="auto">
                  {replyQuoteText}
                </span>
              </PressButton>
            ) : (
              <div
                data-testid={`reply-preview-${message.reply_to_message_id}`}
                className="flex items-center gap-1 text-secondary mb-0.5 min-w-0 text-muted"
              >
                <CornerUpLeft size={12} className="flex-shrink-0 rtl-mirror" />
                <span className="truncate max-w-xs">{missingQuoteText}</span>
              </div>
            )
          )}

          {isGroupStart && (
            <div className="flex items-baseline gap-2 min-w-0">
              <bdi
                data-testid="message-author"
                title={origin ? timeTitle : undefined}
                className={`text-body font-semibold flex-shrink-0 ${nameClass}`}
                style={nameStyle}
              >
                {displayName}
              </bdi>
              {sourceBadge}
              {botBadge}
              {newTag}
              <bdi
                data-testid="message-timestamp"
                dir="ltr"
                title={timeTitle}
                className="font-machine text-meta tabular-nums select-none flex-shrink-0 text-muted"
              >
                {headerTime}
              </bdi>
            </div>
          )}

          <div
            data-testid="message-content"
            dir="auto"
            className={`text-body break-words leading-msg ${isDeleted ? "italic text-muted" : "text-fg"}`}
            style={{
              whiteSpace: "pre-wrap",
            }}
          >
            <MessageBody text={content} ctx={ctx} senderId={message.sender_id} />
            {bodyTail}
          </div>

          {!isDeleted && (
            <MessageUnfurls text={content} preview={message.link_preview} ctx={ctx} />
          )}

          {attachmentBlocks}

          <ThreadReplyCount
            count={threadReplyCount}
            onOpen={onOpenThread ? () => onOpenThread(message.id) : undefined}
          />

          {/* Inside the body column so pills align with the text. */}
          {!isDeleted && <OriginReactions origin={origin} className="mt-1" />}
          {!isDeleted && <MessageReactions messageId={message.id} className="mt-1" />}

          {/* The DM status line (#2140): under the whole message, shut unless this row carries it. */}
          {isOwn && isDm && (
            <ReceiptLine messageId={message.id} receipt={receipt} peerCount={peerCount} />
          )}
        </div>

        {actionsFor("modern")}
      </div>
    );
  }

  return (
    <div
      data-testid={`message-${message.id}`}
      aria-label={t("message.fromLabel", { name: displayName })}
      tabIndex={-1}
      // Raised while in use (both rows), so its menus paint over the rows after it (a code block's fill).
      className="group relative px-4 py-1 [--msg-actions-anchor:0.25rem] focus-within:scroll-mt-8 hover:bg-hover focus-within:bg-hover hover:z-10 focus-within:z-10 outline-none"
    >
      {message.reply_to_message_id && (
        replyTo ? (
          <PressButton
            data-testid={`reply-preview-${message.reply_to_message_id}`}
            onClick={() => onScrollToReply?.(message.reply_to_message_id!)}
            // `ps-20` = the time gutter's `w-20`: the arrow starts where the names start (#2146).
            // Muted by colour, never by opacity, so the name keeps its one colour.
            className="flex items-center gap-1 text-secondary font-mono mb-1.5 ps-20 text-muted hover:text-dim transition-colors"
          >
            <Reply size={10} className="rtl-unmirror" />
            {replyToAuthor && (
              <bdi
                className="font-semibold flex-shrink-0"
                style={{ color: replyToAuthorColor ?? "var(--c-text-dim)" }}
              >
                {replyToAuthor}:
              </bdi>
            )}
            <span className="truncate max-w-xs" dir="auto">
              {replyQuoteText}
            </span>
          </PressButton>
        ) : (
          <div
            data-testid={`reply-preview-${message.reply_to_message_id}`}
            className="flex items-center gap-1 text-secondary font-mono mb-1.5 ps-20 text-muted"
          >
            <Reply size={10} className="rtl-unmirror" />
            <span className="truncate max-w-xs">{missingQuoteText}</span>
          </div>
        )
      )}

      <div className="flex items-start gap-0 min-w-0">
        <bdi
          data-testid="message-timestamp"
          dir="ltr"
          title={timeTitle}
          className="flex-shrink-0 text-secondary font-mono tabular-nums select-none w-20 text-muted"
          style={{ lineHeight: "1.5rem" }}
        >
          {formatTimeOfDay(shownAt)}
        </bdi>

        {/* One line from the name on (#2130): name, ":" and text flow inline, and wrapped text
            continues under the name like a shell line. Media and reactions start on their own
            line below, at the name. */}
        <div className="flex-1 min-w-0">
          <div
            className="font-mono text-body break-words"
            style={{ whiteSpace: "pre-wrap" }}
          >
            <bdi
              data-testid="message-author"
              title={origin ? timeTitle : undefined}
              className={`font-semibold ${isAuthorAdmin ? `${adminChipClass} px-1 rounded-chip` : ""}`}
              style={isAuthorAdmin ? adminChipStyle : { color: authorColor }}
            >
              {displayName}
            </bdi>
            {/* Spacing sits on these spans, not on the name: a `<bdi>` resolves `me-*` in the
                name's own direction, which pushes a Latin name off a right-to-left line's edge. */}
            {sourceBadge && <span className="ms-1 align-middle">{sourceBadge}</span>}
            {botBadge && <span className="ms-1 align-middle">{botBadge}</span>}
            {/* Selectable, so a copied line reads "name: text". A picture with no caption gets
                none: there is no text for it to introduce. */}
            {content !== "" && (
              <span className="ms-1 text-muted" aria-hidden="true">
                {": "}
              </span>
            )}
            {/* `dir="auto"` isolates the text, so each body still reads in its own script. */}
            <span
              data-testid="message-content"
              dir="auto"
              className={isDeleted ? "italic text-muted" : "text-fg"}
            >
              <MessageBody text={content} ctx={ctx} senderId={message.sender_id} />
              {bodyTail}
              {/* No receipts in the terminal skin (product call). */}
            </span>
          </div>

          {!isDeleted && (
            <MessageUnfurls text={content} preview={message.link_preview} ctx={ctx} />
          )}

          {attachmentBlocks}

          {!isDeleted && <OriginReactions origin={origin} className="mt-0.5" />}

          {!isDeleted && <MessageReactions messageId={message.id} className="mt-0.5" />}
        </div>
      </div>

      {actionsFor("terminal")}
    </div>
  );
});
