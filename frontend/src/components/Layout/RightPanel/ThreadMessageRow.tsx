import { senderColorKey, senderName } from "../../../utils/senderName";
import { getUsernameColor } from "../../../utils/usernameColor";
import React from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { PresenceAvatar } from "../../ui/PresenceAvatar";
import { AttachmentDisplay } from "../../Message/AttachmentDisplay";
import { UnsentMessageActions } from "../../Message/UnsentMessageActions";
import { MessageBody } from "../../Message/MessageBody";
import { MessageUnfurls } from "../../Message/MessageUnfurls";
import type { MessageRenderContext } from "../../Message/messageRenderContext";
import { formatClockTime, formatFullTimestamp, toMs } from "../../../utils/format";
import type { Message } from "../../../types";
import { aliasAvatar, aliasName } from "../../../utils/groupAlias";
import { BotBadge } from "../../ui/BotBadge";
import { NameTag } from "../../ui/NameTag";
import { Avatar } from "../../ui/Avatar";
import { displayAuthorKey, displayTime, isMovedIn, notOnPollis, originBadgeKeys, originLabels, originViaKey } from "../../../utils/messageOrigin";
import { claimantId, claimedMember } from "../../../utils/discordClaim";

interface ThreadMessageRowProps {
  message: Message;
  /** The panel's one render context (`useMessageRenderContext`), shared by its rows. */
  ctx: MessageRenderContext;
  isRoot?: boolean;
}

/** A message in the thread panel: author, text, attachments. No own-message tint in either skin; terminal drops the avatar. */
export const ThreadMessageRow: React.FC<ThreadMessageRowProps> = observer(
  ({ message, ctx, isRoot = false }) => {
    const { t } = useTranslation("nav");
    const isTerminal = ctx.skin !== "modern";
    const aliases = ctx.aliases;
    const poster = aliasName(aliases, message.sender_id, senderName(message));
    // A forwarded message (#1180) is drawn as its source author, as in the channel.
    const origin = message.origin ?? null;
    // A claimed Discord author is drawn as the member who claimed them (#2465, #1180).
    const claimer = origin ? claimedMember(origin, ctx.discordClaims, ctx.members) : null;
    const author = claimer
      ? aliasName(aliases, claimer.user_id, claimer.display_name || claimer.username || claimer.user_id)
      : origin
        ? origin.author_name
        : poster;
    // The name's one colour, as in the channel (#2146).
    const authorStyle = {
      color: getUsernameColor(
        claimer
          ? senderColorKey({ sender_id: claimer.user_id, sender_username: claimer.username })
          : origin
            ? displayAuthorKey(message)
            : senderColorKey(message),
        ctx.isLightBg,
      ),
    };
    // A bot's replies carry the Bot badge (#1182), as in the channel.
    const botBadge = (origin ? origin.author_is_bot : ctx.botIds?.has(message.sender_id)) ? (
      <BotBadge groupName={origin ? undefined : ctx.groupName} data-testid="thread-bot-badge" />
    ) : null;
    const sourceBadge = origin ? (
      <>
        <NameTag
          data-testid="thread-source-badge"
          title={
            isMovedIn(message)
              ? t("import:move.label.via", { ...originLabels(origin), time: formatFullTimestamp(toMs(message.created_at)) })
              : t(`chat:${originViaKey(origin)}`, {
                  ...originLabels(origin),
                  bot: poster,
                  time: formatFullTimestamp(toMs(message.created_at)),
                })
          }
          label={t(originBadgeKeys(origin).label, originLabels(origin))}
          terminalLabel={t(originBadgeKeys(origin).terminal, originLabels(origin))}
        />
        {notOnPollis(origin, claimantId(origin, ctx.discordClaims)) && (
          <NameTag
            data-testid="thread-not-on-pollis"
            title={t("import:move.label.notOnPollisTitle", { name: origin.author_name })}
            label={t("import:move.label.notOnPollis")}
            terminalLabel={t("import:move.label.notOnPollisTerminal")}
          />
        )}
      </>
    ) : null;
    // App language; `toMs` or seconds-precision timestamps render as 1970 (#874).
    const time = formatClockTime(origin ? displayTime(message) : toMs(message.created_at));
    const testid = isRoot ? "thread-root" : "thread-reply";

    const body = message.deleted_at ? (
      <p className={`italic text-muted ${isTerminal ? "text-row" : "text-body"}`}>
        {t("chat:message.deleted")}
      </p>
    ) : (
      <>
        {message.content_decrypted ? (
          <div
            dir="auto"
            data-testid="thread-message-text"
            className={`whitespace-pre-wrap break-words text-fg ${
              isTerminal ? "text-row" : "text-body"
            }`}
          >
            {/* As the timeline draws it (#2143): formatting (#2142), mentions, links, emoji. */}
            <MessageBody text={message.content_decrypted} ctx={ctx} senderId={message.sender_id} />
            {/* An unsent reply (#1335). */}
            {message.status === "failed" && <UnsentMessageActions message={message} />}
          </div>
        ) : message.content_decrypted == null ? (
          // No text on this device: it could not be decrypted (every message is encrypted).
          <p
            className={`italic text-muted ${isTerminal ? "text-row" : "text-body"}`}
          >
            {t("chat:message.undecryptable.body", { count: 1 })}
          </p>
        ) : null}
        {/* As the timeline (#2143): the sender's preview (#1987, Modern look), then media link tiles. */}
        {message.content_decrypted ? (
          <MessageUnfurls text={message.content_decrypted} preview={message.link_preview} ctx={ctx} />
        ) : null}
        {(message.attachments ?? []).map((attachment) => (
          <div key={attachment.id} className="mt-1">
            <AttachmentDisplay attachment={attachment} roll={message.attachments} />
          </div>
        ))}
      </>
    );

    if (isTerminal) {
      return (
        <div className="px-1 py-0.5" data-testid={testid}>
          <div className="flex items-baseline gap-1.5">
            <span className="shrink-0 text-meta text-muted">{time}</span>
            <span data-testid="thread-author" className="truncate text-row" style={authorStyle}>
              {author}
            </span>
            {sourceBadge}
            {botBadge}
          </div>
          {body}
        </div>
      );
    }

    return (
      <div className="flex gap-2" data-testid={testid}>
        {origin ? (
          <Avatar letter={author} alt={author} size={24} />
        ) : (
          <PresenceAvatar
            userId={message.sender_id}
            avatarKey={aliasAvatar(aliases, message.sender_id, undefined)}
            size={24}
            alt={author}
            variant="list"
          />
        )}
        <div className="min-w-0 flex-1">
          <div className="flex items-baseline gap-2">
            <span data-testid="thread-author" className="truncate text-secondary font-medium" style={authorStyle}>
              {author}
            </span>
            {sourceBadge}
            {botBadge}
            <span className="shrink-0 text-secondary text-muted">{time}</span>
          </div>
          {body}
        </div>
      </div>
    );
  },
);
