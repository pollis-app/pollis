import { senderColorKey, senderName } from "../../../utils/senderName";
import { getUsernameColor } from "../../../utils/usernameColor";
import React from "react";
import { useTranslation } from "react-i18next";
import { observer } from "mobx-react-lite";
import { Pin, PinOff } from "lucide-react";
import { usePinnedMessages, useTogglePinnedMessage } from "../../../hooks/queries/usePins";
import { linkPreviewFromWire, parseContent } from "../../../hooks/queries/useMessages";
import { useIsDmRequest } from "../../../hooks/queries/useBlocks";
import { AttachmentDisplay } from "../../Message/AttachmentDisplay";
import { MessageBody } from "../../Message/MessageBody";
import { MessageUnfurls } from "../../Message/MessageUnfurls";
import { useMessageRenderContext } from "../../Message/useMessageRenderContext";
import { LoadingSpinner } from "../../ui/LoaderSpinner";
import { formatClockTime } from "../../../utils/format";
import { EmptyState } from "../../ui/EmptyState";
import { SectionHeader } from "../../ui/SectionHeader";
import { IconButton } from "../../ui/IconButton";
import { appStore } from "../../../stores/appStore";
import { aliasName } from "../../../utils/groupAlias";
import { displayAuthorKey, displayTime } from "../../../utils/messageOrigin";

interface PinnedPanelProps {
  channelId: string | null;
  conversationId: string | null;
}

/** Pinned messages (#99) in the right panel. A missing pin key (fresh external join) shows as "not yet available". */
export const PinnedPanel: React.FC<PinnedPanelProps> = observer(
  ({ channelId, conversationId }) => {
    const { t } = useTranslation("nav");
    const activeConversationId = channelId ?? conversationId;
    const { data: pins = [], isLoading, isError } = usePinnedMessages(activeConversationId);
    const togglePin = useTogglePinnedMessage();
    // No sender previews in an unaccepted DM request, as in its timeline (#1987).
    const isRequest = useIsDmRequest(channelId, conversationId);
    // A pin's body draws as it does in the timeline (#2127): mentions, links, previews. A channel's
    // pins name authors as its group shows them (#2003); a DM's, by main profile.
    const ctx = useMessageRenderContext(channelId ? appStore.chatGroupId : null, !isRequest);
    const aliases = ctx.aliases;
    const isTerminal = ctx.skin !== "modern";

    const gutter = isTerminal ? "px-2.5" : "px-2";

    let body: React.ReactNode;
    if (isLoading) {
      body = (
        <div className="flex justify-center py-6">
          <LoadingSpinner />
        </div>
      );
    } else if (isError) {
      body = (
        <EmptyState background={false} testId="pinned-panel-unavailable">
          {t("pins.unavailable")}
        </EmptyState>
      );
    } else if (pins.length === 0) {
      body = (
        <EmptyState background={false} testId="pinned-panel-empty">
          {t("pins.empty")}
        </EmptyState>
      );
    } else {
      body = (
        <ul className="flex flex-col">
          {pins.map((pin) => {
            const parsed = parseContent(pin.content, { conversationId: pin.conversation_id });
            // #2430: an imported or forwarded message is pinned under its original author and time.
            const author = pin.origin ? pin.origin.author_name : aliasName(aliases, pin.sender_id, senderName(pin));
            const colorKey = pin.origin ? displayAuthorKey({ ...pin, created_at: 0 }) : senderColorKey(pin);
            const shownAt = displayTime({ ...pin, created_at: new Date(pin.sent_at).getTime() });
            return (
              <li
                key={pin.id}
                className={`group border-b border-line ${gutter} py-2`}
                data-testid="pinned-panel-row"
              >
                <div className="flex items-baseline gap-2">
                  <span
                    data-testid="pinned-panel-author"
                    className={`min-w-0 flex-1 truncate font-medium ${
                      isTerminal ? "text-body" : "text-secondary"
                    }`}
                    // The name's one colour, as in the conversation (#2146).
                    style={{ color: getUsernameColor(colorKey, ctx.isLightBg) }}
                  >
                    {author}
                  </span>
                  <span className="shrink-0 text-meta text-muted">
                    {formatClockTime(shownAt)}
                  </span>
                  <IconButton
                    className="shrink-0 opacity-0 transition-opacity focus-visible:opacity-100 group-hover:opacity-100"
                    aria-label={t("pins.unpin")}
                    title={t("pins.unpin")}
                    data-testid="pinned-panel-unpin"
                    onClick={() =>
                      togglePin.mutate({
                        conversationId: pin.conversation_id,
                        messageId: pin.message_id,
                        isPinned: true,
                      })
                    }
                  >
                    <PinOff size={14} aria-hidden="true" />
                  </IconButton>
                </div>
                {parsed.text ? (
                  <p
                    data-testid="pinned-panel-text"
                    dir="auto"
                    className={`mt-0.5 whitespace-pre-wrap break-words text-fg ${
                      isTerminal ? "text-row" : "text-body"
                    }`}
                  >
                    <MessageBody text={parsed.text} ctx={ctx} senderId={pin.sender_id} />
                  </p>
                ) : null}
                {parsed.text ? (
                  <MessageUnfurls
                    text={parsed.text}
                    preview={linkPreviewFromWire(pin.link_preview, { conversationId: pin.conversation_id })}
                    ctx={ctx}
                  />
                ) : null}
                {parsed.attachments && parsed.attachments.length > 0 ? (
                  <div className="mt-1 flex flex-wrap gap-1">
                    {parsed.attachments.map((attachment) => (
                      <AttachmentDisplay key={attachment.id} attachment={attachment} roll={parsed.attachments} />
                    ))}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      );
    }

    return (
      <div className="h-full overflow-y-auto" data-testid="pinned-panel">
        <SectionHeader>
          <Pin size={12} aria-hidden="true" />
          {t("pins.heading")}
        </SectionHeader>
        {body}
      </div>
    );
  },
);
