import React, { useCallback, useRef, useMemo, useState, useEffect } from "react";
import { Trans, useTranslation } from "react-i18next";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { observer } from "mobx-react-lite";
import { discardStagedAttachment, invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import { MessageList } from "../Message/MessageList";
import { ReplyPreview } from "../Message/ReplyPreview";
import { MessageQueue } from "../Message/MessageQueue";
import { ChatInput, type Attachment, type ChatInputHandle } from "../ui/ChatInput";
import { LoadingSpinner } from "../ui/LoaderSpinner";
import { Button } from "../ui/Button";
import { IconButton } from "../ui/IconButton";
import { EditMessageBar } from "../ui/EditMessageBar";
import { ConfirmBar } from "../ui/ConfirmBar";
import { ComposerBarHeader } from "../ui/ComposerBarHeader";
import { useMessages, useSendMessage, messageQueryKeys, useDeleteMessage, useEditMessage, useAcceptDMRequest, useBlockUser } from "../../hooks/queries";
import { messageIdPool, useDiscardUnsent } from "../../hooks/queries/useMessages";
import { optimisticLinkPreview, transformChannelMessage, type RawChannelMessage, useThreadSummaries } from "../../hooks/queries/useMessages";
import { useSkin } from "../../hooks/queries/usePreferences";
import { usePrefetchReactions } from "../../hooks/queries/useReactions";
import { reactableIds } from "../../hooks/queries/reactionPrefetch";
import { useLinkPreviewsEnabled } from "../../hooks/queries/useLinkPreviews";
import { useLinkPreviewDraft } from "../../hooks/useLinkPreviewDraft";
import { ComposerLinkPreview } from "../ui/ComposerLinkPreview";
import type { LinkPreviewDraft } from "../../utils/linkPreview";
import { useRightPanel } from "./RightPanel/useRightPanel";
import { useGroupMembers, useDeleteChannel } from "../../hooks/queries/useGroups";
import { channelRoomId } from "../../utils/secretChannels";
import type { Message, MessageAttachment } from "../../types";
import { outgoingAttachments, releaseStaged, type OutgoingAttachment } from "../../utils/attachmentEnvelope";
import { useTypingPublisher } from "../../hooks/useTypingPublisher";
import { useFinishFlow } from "../../hooks/useFinishFlow";
import { messageNavStore } from "../../stores/messageNavStore";
import { messageJumpStore } from "../../stores/messageJumpStore";
import { TypingIndicator } from "../TypingIndicator";
import { EmptyState } from "../ui/EmptyState";
import { probeRender } from "../../utils/renderProbe";
import { useLateArrival } from "../../hooks/useLateArrival";

// DM not yet accepted: the chat input becomes an accept/block bar.
export interface PendingDmRequest {
  senderUserId: string;
  senderName: string;
  onAccepted?: () => void;
  onBlocked?: () => void;
}

type PageCursor = { sent_at: string; id: string };

type RawMessagePage = {
  messages: RawChannelMessage[];
  next_cursor: PageCursor | null;
};

type MessagesQueryData = {
  messages: Message[];
  nextCursor: PageCursor | null;
};

/** Pages fetched beyond the live page (#1039). Live: older pages behind the live tail. Anchored: a window around a jump target, paged both ways, with the live page hidden until contiguous. Stamped with its log key (#927). */
type MessageWindow =
  | {
      mode: "live";
      logKey: string;
      messages: Message[];
      cursor: PageCursor | null;
      /** Before the first fetch, continue from the initial page's cursor. */
      fetched: boolean;
    }
  | {
      mode: "anchored";
      logKey: string;
      messages: Message[];
      olderCursor: PageCursor | null;
      newerCursor: PageCursor;
    };

const NO_WINDOW: MessageWindow = {
  mode: "live",
  logKey: "",
  messages: [],
  cursor: null,
  fetched: false,
};

const PAGE_SIZE = 50;

function overlaps(a: Message[], ids: Set<string>): boolean {
  return a.some((m) => ids.has(m.id));
}

/** `sent_at`, then `id`: the page reads' tie-break. */
function isOlder(a: PageCursor, b: PageCursor): boolean {
  return a.sent_at < b.sent_at || (a.sent_at === b.sent_at && a.id < b.id);
}

function olderOf(a: PageCursor, b: PageCursor): PageCursor {
  return isOlder(a, b) ? a : b;
}

function newerOf(a: PageCursor, b: PageCursor): PageCursor {
  return isOlder(a, b) ? b : a;
}

interface MainContentProps {
  pendingDmRequest?: PendingDmRequest | null;
  /** Focus the composer on mount; off where the chat sits beside something else (the call's panel, #2116). */
  autoFocus?: boolean;
}

export const MainContent: React.FC<MainContentProps> = observer(({ pendingDmRequest = null, autoFocus = true }) => {
  probeRender("MainContent");
  const { t } = useTranslation("nav");
  const {
    selectedChannelId,
    selectedConversationId,
    // The open chat's group: a channel's, null in a DM, so a DM never resolves roles or aliases (#2126).
    chatGroupId,
    replyToMessageId,
    setReplyToMessageId,
    currentUser,
    pendingDeleteChannelId,
    setPendingDeleteChannelId,
  } = appStore;
  const acceptDmRequestMutation = useAcceptDMRequest();
  const blockUserMutation = useBlockUser();
  const navigate = useNavigate();
  const { finish } = useFinishFlow();
  const routeSearch = useSearch({ strict: false }) as { message?: string };
  const deleteChannelMutation = useDeleteChannel();
  const isDeletingThisChannel =
    !!selectedChannelId && pendingDeleteChannelId === selectedChannelId;

  const { data: groupMembers = [] } = useGroupMembers(chatGroupId ?? null);
  const adminUserIds = useMemo(
    () => new Set(groupMembers.filter((m) => m.role === "admin").map((m) => m.user_id)),
    [groupMembers],
  );
  const viewerIsAdmin =
    !!chatGroupId && !!currentUser && adminUserIds.has(currentUser.id);

  const chatInputRef = useRef<ChatInputHandle>(null);

  // LiveKit room: the group's for a public channel, a secret channel's own (#2555), the
  // conversation's for a DM.
  const selectedChannel = chatGroupId && selectedChannelId
    ? appStore.channels[chatGroupId]?.find((c) => c.id === selectedChannelId)
    : undefined;
  const typingRoomId = selectedChannelId
    ? (chatGroupId ? channelRoomId(chatGroupId, selectedChannel) : null)
    : selectedConversationId ?? null;
  const typing = useTypingPublisher({
    roomId: typingRoomId,
    channelId: selectedChannelId ?? null,
    conversationId: selectedChannelId ? null : selectedConversationId ?? null,
  });

  const queryClient = useQueryClient();
  const { messages, nextCursor, isLoading: messagesLoading } = useMessages(
    selectedChannelId,
    selectedConversationId
  );
  const logArrived = useLateArrival(!messagesLoading);
  const sendMessageMutation = useSendMessage();
  const { openThread, setSafety } = useRightPanel();
  const { data: threadSummaries } = useThreadSummaries(
    selectedChannelId ?? selectedConversationId ?? null,
  );
  const threadReplyCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const [threadId, summary] of threadSummaries ?? []) {
      counts.set(threadId, summary.reply_count);
    }
    return counts;
  }, [threadSummaries]);
  const deleteMessageMutation = useDeleteMessage();
  const discardUnsentMutation = useDiscardUnsent();
  // Ids ready before the first tap (#2141).
  useEffect(() => {
    messageIdPool.fill();
  }, []);
  const editMessageMutation = useEditMessage();

  const [pendingDeleteId, setPendingDeleteId] = useState<string | null>(null);

  const [editingMessage, setEditingMessage] = useState<Message | null>(null);
  // A delete the core refused (#2141): the row came back, and this says so above the composer.
  const [deleteFailed, setDeleteFailed] = useState(false);
  const [editDraftValue, setEditDraftValue] = useState('');
  // An edit rebuilds the message (#1987): the edit bar previews its text like the composer does.
  const skin = useSkin();
  const linkPreviewsEnabled = useLinkPreviewsEnabled();
  const editLinkPreview = useLinkPreviewDraft(
    editingMessage ? editDraftValue : "",
    !!editingMessage && skin === "modern" && linkPreviewsEnabled,
    editingMessage?.id ?? null,
  );

  const logKey = `${selectedChannelId ?? ""}|${selectedConversationId ?? ""}`;

  const [messageWindow, setMessageWindow] = useState<MessageWindow>(NO_WINDOW);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loadingNewer, setLoadingNewer] = useState(false);
  // Bumped when an anchored window is dropped wholesale (a send), so the log re-opens at newest.
  const [windowEpoch, setWindowEpoch] = useState(0);

  // Another conversation's pages are simply not read.
  const window_ = messageWindow.logKey === logKey ? messageWindow : NO_WINDOW;
  const isAnchored = window_.mode === "anchored";
  const windowMessages = window_.messages;
  // Next OLDER cursor, derived during render: an effect read the previous conversation's pages (#927).
  const pageCursor =
    window_.mode === "anchored"
      ? window_.olderCursor
      : window_.fetched
        ? window_.cursor
        : nextCursor;
  const newerCursor = window_.mode === "anchored" ? window_.newerCursor : null;

  useEffect(() => {
    setEditingMessage(null);
  }, [selectedChannelId, selectedConversationId]);

  // Capture phase so AppShell's navigation handler doesn't fire first.
  useEffect(() => {
    if (!editingMessage && !pendingDeleteId && !replyToMessageId && !isDeletingThisChannel) {
      return;
    }
    const handler = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopImmediatePropagation();
        if (editingMessage) {
          handleCancelEdit();
        } else if (pendingDeleteId) {
          setPendingDeleteId(null);
        } else if (isDeletingThisChannel) {
          setPendingDeleteChannelId(null);
        } else {
          setReplyToMessageId(null);
        }
      }
    };
    window.addEventListener('keydown', handler, { capture: true });
    return () => window.removeEventListener('keydown', handler, { capture: true });
  }, [editingMessage, pendingDeleteId, replyToMessageId, isDeletingThisChannel]);

  useEffect(() => {
    const handler = () => chatInputRef.current?.focus();
    window.addEventListener("pollis:focus-chat-input", handler);
    return () => window.removeEventListener("pollis:focus-chat-input", handler);
  }, []);

  // Live: older pages + live page, deduped and sorted. Anchored: the window alone (#1039).
  const allMessages = useMemo(() => {
    const combined = isAnchored ? windowMessages : [...windowMessages, ...messages];
    const seen = new Set<string>();
    const deduped: Message[] = [];
    for (const m of combined) {
      if (!seen.has(m.id)) {
        seen.add(m.id);
        deduped.push(m);
      }
    }
    return deduped.sort((a, b) => a.created_at - b.created_at);
  }, [isAnchored, windowMessages, messages]);

  // Thread replies stay out of the channel (#825); `allMessages` still resolves them for edit/delete and ReplyPreview.
  const channelMessages = useMemo(
    () => allMessages.filter((m) => !m.thread_id || m.thread_id === m.id),
    [allMessages],
  );

  // Older pages, anchored windows and new arrivals: one reactions read per change (#2115).
  const reactionIds = useMemo(() => reactableIds(channelMessages), [channelMessages]);
  usePrefetchReactions(reactionIds);

  // Ref: a fresh callback re-renders the whole list on every edit keystroke (#874).
  const allMessagesRef = useRef(allMessages);
  const editingRef = useRef(editingMessage);
  editingRef.current = editingMessage;
  allMessagesRef.current = allMessages;

  const loadMore = useCallback(async () => {
    if (!pageCursor || loadingMore || !currentUser) {
      return;
    }
    setLoadingMore(true);
    let prepended = false;
    try {
      let page: RawMessagePage;
      if (selectedChannelId) {
        page = await invoke<RawMessagePage>('read_channel_messages', {
          channelId: selectedChannelId,
          limit: 50,
          cursor: pageCursor,
        });
      } else if (selectedConversationId) {
        page = await invoke<RawMessagePage>('read_dm_messages', {
          dmChannelId: selectedConversationId,
          limit: 50,
          cursor: pageCursor,
        });
      } else {
        return;
      }

      const fetched = page.messages.map(transformChannelMessage);
      const continuation = page.next_cursor ?? null;
      prepended = true;

      // Keyed to the log it was issued for, so a mid-flight switch can't cross-prepend.
      setMessageWindow((prev) => {
        const base = prev.logKey === logKey ? prev : NO_WINDOW;
        const existingIds = new Set(base.messages.map((m) => m.id));
        const newOnes = fetched.filter((m) => !existingIds.has(m.id));
        const merged = [...newOnes, ...base.messages];
        if (base.mode === "anchored") {
          return { ...base, logKey, messages: merged, olderCursor: continuation };
        }
        return {
          mode: "live",
          logKey,
          messages: merged,
          cursor: continuation,
          fetched: true,
        };
      });
    } finally {
      // Only paths that never prepended clear the flag here; a successful load clears it a commit later (#934).
      if (!prepended) {
        setLoadingMore(false);
      }
    }
  }, [pageCursor, loadingMore, currentUser, logKey, selectedChannelId, selectedConversationId]);

  // Passive effect: runs after the commit with the new rows, so `loadingMore` spans that commit.
  useEffect(() => {
    setLoadingMore(false);
    setLoadingNewer(false);
  }, [messageWindow]);

  const liveMessagesRef = useRef(messages);
  liveMessagesRef.current = messages;
  const windowRef = useRef(window_);
  windowRef.current = window_;

  // Anchored window: page toward the present (#1039); hand back to live on overlap, a short page, or a read failure.
  const loadNewer = useCallback(async () => {
    if (!newerCursor || loadingNewer) {
      return;
    }
    const conversationId = selectedChannelId ?? selectedConversationId;
    if (!conversationId) {
      return;
    }
    setLoadingNewer(true);
    let page: RawMessagePage | null = null;
    try {
      page = await invoke<RawMessagePage>("read_messages_after", {
        conversationId,
        cursor: newerCursor,
        limit: PAGE_SIZE,
      });
    } catch (error) {
      console.error("Failed to load newer messages:", error);
    }
    const base = windowRef.current;
    if (base.logKey !== logKey || base.mode !== "anchored") {
      // Already handed back; nothing to append.
      setLoadingNewer(false);
      return;
    }
    const fetched = page ? page.messages.map(transformChannelMessage) : [];
    const continuation = page?.next_cursor ?? null;
    const liveIds = new Set(liveMessagesRef.current.map((m) => m.id));
    const rejoin = !continuation || overlaps(fetched, liveIds);
    const existingIds = new Set(base.messages.map((m) => m.id));
    const merged = [...base.messages, ...fetched.filter((m) => !existingIds.has(m.id))];
    // The window effect clears the flag a commit later (#934).
    setMessageWindow(
      rejoin
        ? { mode: "live", logKey, messages: merged, cursor: base.olderCursor, fetched: true }
        : { ...base, messages: merged, newerCursor: continuation },
    );
  }, [newerCursor, loadingNewer, logKey, selectedChannelId, selectedConversationId]);

  // A send from an anchored window returns to the present; its pages are dropped (not contiguous).
  const leaveAnchoredWindow = useCallback(() => {
    setMessageWindow((prev) => {
      if (prev.logKey !== logKey || prev.mode !== "anchored") {
        return prev;
      }
      return NO_WINDOW;
    });
    setWindowEpoch((n) => n + 1);
  }, [logKey]);

  // Jump to an unloaded message (#850, #1039): merge if contiguous, else open an anchored window.
  const ensureMessageLoaded = useCallback(
    async (messageId: string) => {
      if (allMessagesRef.current.some((m) => m.id === messageId)) {
        return;
      }
      const conversationId = selectedChannelId ?? selectedConversationId;
      if (!conversationId) {
        return;
      }
      const page = await invoke<RawMessagePage>("read_messages_around", {
        conversationId,
        messageId,
        limit: PAGE_SIZE,
      });
      if (page.messages.length === 0) {
        return;
      }
      const fetched = page.messages.map(transformChannelMessage);
      const newest = page.messages[0];
      const pageNewer: PageCursor = { sent_at: newest.sent_at, id: newest.id };
      const pageOlder = page.next_cursor ?? null;
      const liveIds = new Set(liveMessagesRef.current.map((m) => m.id));
      const contiguousWithLive = overlaps(fetched, liveIds);
      const base = windowRef.current;
      const baseIds = new Set(base.messages.map((m) => m.id));
      const touchesBase = base.messages.length > 0 && overlaps(fetched, baseIds);
      const newOnes = fetched.filter((m) => !baseIds.has(m.id));

      if (base.mode === "live") {
        if (contiguousWithLive || touchesBase) {
          // A page touching the live log continues "load more" from its tail.
          setMessageWindow({
            mode: "live",
            logKey,
            messages: [...newOnes, ...base.messages],
            cursor: pageOlder,
            fetched: true,
          });
          return;
        }
        setMessageWindow({
          mode: "anchored",
          logKey,
          messages: fetched,
          olderCursor: pageOlder,
          newerCursor: pageNewer,
        });
        return;
      }

      if (touchesBase) {
        // Overlapping jump: one window spanning both edges.
        const merged = [...newOnes, ...base.messages];
        const olderCursor =
          pageOlder && base.olderCursor
            ? olderOf(pageOlder, base.olderCursor)
            : null;
        setMessageWindow(
          contiguousWithLive
            ? { mode: "live", logKey, messages: merged, cursor: olderCursor, fetched: true }
            : {
                mode: "anchored",
                logKey,
                messages: merged,
                olderCursor,
                newerCursor: newerOf(pageNewer, base.newerCursor),
              },
        );
        return;
      }

      // A jump clean out of the window drops it (not contiguous).
      setMessageWindow(
        contiguousWithLive
          ? { mode: "live", logKey, messages: fetched, cursor: pageOlder, fetched: true }
          : { mode: "anchored", logKey, messages: fetched, olderCursor: pageOlder, newerCursor: pageNewer },
      );
    },
    [logKey, selectedChannelId, selectedConversationId],
  );

  // Best-effort; also queued on the store so the row flashes once it exists.
  const handleScrollToMessage = useCallback(
    (messageId: string) => {
      const conversationId = selectedChannelId ?? selectedConversationId ?? "";
      messageJumpStore.request(conversationId, messageId);
      void ensureMessageLoaded(messageId).catch((error) => {
        console.error("Failed to load the page around a message:", error);
      });
    },
    [ensureMessageLoaded, selectedChannelId, selectedConversationId],
  );

  // A queued jump this log doesn't hold (#1039): fetch around it, once per request.
  const pendingJumpMessageId = messageJumpStore.messageId;
  const pendingJumpConversationId = messageJumpStore.conversationId;
  const fetchedJumpRef = useRef<string | null>(null);
  useEffect(() => {
    const conversationId = selectedChannelId ?? selectedConversationId;
    // Wait for the live page: needed to decide whether a window is needed.
    if (
      !pendingJumpMessageId ||
      !conversationId ||
      messagesLoading ||
      pendingJumpConversationId !== conversationId ||
      fetchedJumpRef.current === pendingJumpMessageId ||
      allMessagesRef.current.some((m) => m.id === pendingJumpMessageId)
    ) {
      return;
    }
    fetchedJumpRef.current = pendingJumpMessageId;
    void ensureMessageLoaded(pendingJumpMessageId).catch((error) => {
      console.error("Failed to load the page around a message:", error);
    });
  }, [
    pendingJumpMessageId,
    pendingJumpConversationId,
    messagesLoading,
    selectedChannelId,
    selectedConversationId,
    ensureMessageLoaded,
  ]);

  // `?message=` survives reloads; consumed once, then stripped.
  const jumpMessageId = routeSearch.message;
  useEffect(() => {
    if (!jumpMessageId) {
      return;
    }
    messageJumpStore.request(
      selectedChannelId ?? selectedConversationId ?? "",
      jumpMessageId,
    );
    handleScrollToMessage(jumpMessageId);
    void navigate({
      to: ".",
      search: (prev: Record<string, unknown>) => ({ ...prev, message: undefined }),
      replace: true,
    });
  }, [jumpMessageId, selectedChannelId, selectedConversationId, handleScrollToMessage, navigate]);

  // The bar closes on the tap and the row reads deleted at once (#2141); a refusal brings it back.
  const handleConfirmDelete = () => {
    const conversationId = selectedChannelId ?? selectedConversationId;
    if (!pendingDeleteId || !conversationId) {
      return;
    }
    setPendingDeleteId(null);
    setDeleteFailed(false);
    // Deleting a message still being sent is discarding it (#2141): it never reaches anyone.
    const target = allMessagesRef.current.find(
      (m) => m.id === pendingDeleteId || m.outbox_id === pendingDeleteId,
    );
    if (target && (target.outbox_id || target.id.startsWith("pending-"))) {
      discardUnsentMutation.mutate({ outboxId: target.outbox_id ?? target.id, conversationId });
      return;
    }
    deleteMessageMutation.mutate(
      { messageId: pendingDeleteId, conversationId },
      {
        onError: (error) => {
          console.error("Failed to delete message:", error);
          setDeleteFailed(true);
        },
      },
    );
  };

  const handleConfirmDeleteChannel = async () => {
    if (!selectedChannelId || !chatGroupId) {
      return;
    }
    try {
      await deleteChannelMutation.mutateAsync({
        groupId: chatGroupId,
        channelId: selectedChannelId,
      });
      setPendingDeleteChannelId(null);
      finish({ to: "/groups/$groupId", params: { groupId: chatGroupId } });
    } catch (error) {
      console.error("Failed to delete channel:", error);
    }
  };

  // Pinned: this re-renders on every edit keystroke (#874).
  const handleEdit = useCallback((messageId: string) => {
    const message = allMessagesRef.current.find((m) => m.id === messageId || m.outbox_id === messageId);
    if (!message) {
      return;
    }
    setPendingDeleteId(null);
    setReplyToMessageId(null);
    setEditDraftValue(message.content_decrypted ?? '');
    setEditingMessage(message);
  }, [setReplyToMessageId]);

  const handleCancelEdit = () => {
    setEditingMessage(null);
  };

  const handleDelete = useCallback((messageId: string) => {
    setEditingMessage(null);
    setReplyToMessageId(null);
    setPendingDeleteId(messageId);
  }, [setReplyToMessageId]);

  const handleReply = useCallback((id: string) => {
    setEditingMessage(null);
    setPendingDeleteId(null);
    setReplyToMessageId(id);
    chatInputRef.current?.focus();
  }, [setReplyToMessageId]);

  const focusComposer = useCallback(() => {
    chatInputRef.current?.focus();
  }, []);

  const getAuthorUsername = useCallback(
    (authorId: string, message?: Message) =>
      message?.sender_display_name ||
      message?.sender_username ||
      (authorId === currentUser?.id ? (currentUser?.username ?? authorId) : authorId),
    [currentUser?.id, currentUser?.username],
  );

  // The bar closes on submit (#2141): the core stores the edit before it posts (#1555), so a
  // stored edit that then fails is labelled on its row. Only one the core never stored brings
  // the bar back, with the text as typed.
  const handleSaveEdit = () => {
    const trimmed = editDraftValue.trim();
    if (!trimmed || !editingMessage) {
      return;
    }
    const conversationId = selectedChannelId ?? selectedConversationId;
    if (!conversationId) {
      return;
    }
    const target = editingMessage;
    const linkPreview = editLinkPreview.takeForSend(trimmed);
    setEditingMessage(null);
    editMessageMutation.mutate(
      {
        conversationId,
        channelId: selectedChannelId ?? undefined,
        // The core's id: a pending row's stub is named `pending-…` (#2141).
        messageId: target.outbox_id ?? target.id,
        newContent: trimmed,
        linkPreview,
      },
      {
        onError: async (error) => {
          console.error("Failed to edit message:", error);
          const queryKey = selectedChannelId
            ? messageQueryKeys.channel(selectedChannelId)
            : messageQueryKeys.conversation(conversationId);
          await queryClient.refetchQueries({ queryKey });
          const row = queryClient
            .getQueryData<MessagesQueryData>(queryKey)
            ?.messages.find((m) => m.id === (target.outbox_id ?? target.id));
          if (row?.edit_unsent || editingRef.current) {
            return;
          }
          setEditDraftValue(trimmed);
          setEditingMessage(target);
        },
      },
    );
  };

  const handleAcceptDmRequest = async () => {
    if (!pendingDmRequest || !selectedConversationId) {
      return;
    }
    try {
      await acceptDmRequestMutation.mutateAsync(selectedConversationId);
      pendingDmRequest.onAccepted?.();
    } catch (err) {
      console.error("Failed to accept DM request:", err);
    }
  };

  const handleBlockDmRequest = async () => {
    if (!pendingDmRequest) {
      return;
    }
    try {
      await blockUserMutation.mutateAsync(pendingDmRequest.senderUserId);
      pendingDmRequest.onBlocked?.();
    } catch (err) {
      console.error("Failed to block user:", err);
    }
  };

  const handleSend = async (
    text: string,
    attachments: Attachment[],
    linkPreview: LinkPreviewDraft | null = null,
  ) => {
    if (!text.trim() && attachments.length === 0) {
      return;
    }
    if (!selectedChannelId && !selectedConversationId) {
      return;
    }
    if (!currentUser) {
      return;
    }
    setDeleteFailed(false);
    // The optimistic insert lands on the live page (#1039).
    if (isAnchored) {
      leaveAnchoredWindow();
    }

    const contentText = text.trim();
    const queryKey = selectedChannelId
      ? messageQueryKeys.channel(selectedChannelId)
      : messageQueryKeys.conversation(selectedConversationId!);

    const optimisticAttachments: MessageAttachment[] = attachments.map((att) => ({
      id: att.id,
      object_key: '',
      content_hash: '',
      sha256: '',
      key_scope: null,
      filename: att.name,
      content_type: att.mimeType,
      file_size: att.size,
      uploaded_at: Date.now(),
      localPreviewUrl: att.preview,
      blurhash: att.blurhash,
      sensitive: att.sensitive,
    }));

    const optimisticId = `pending-${Date.now()}-${Math.random()}`;
    // Named before the tap (#2141): the stub is the core's message from its first frame.
    const preNamed = messageIdPool.take();
    const optimisticMessage: Message = {
      id: optimisticId,
      channel_id: selectedChannelId ?? undefined,
      conversation_id: selectedConversationId ?? undefined,
      sender_id: currentUser.id,
      sender_username: currentUser.username ?? undefined,
      ciphertext: new Uint8Array(),
      nonce: new Uint8Array(),
      content_decrypted: contentText,
      attachments: optimisticAttachments.length > 0 ? optimisticAttachments : undefined,
      is_pinned: false,
      created_at: Date.now(),
      delivered: false,
      status: 'sending',
      outbox_id: preNamed ?? undefined,
      reply_to_message_id: replyToMessageId ?? undefined,
      link_preview: optimisticLinkPreview(linkPreview),
    };

    // A thumbnail the core never took is released with the attachments.
    const releasePreview = () => {
      if (linkPreview?.image) {
        void discardStagedAttachment(linkPreview.image.stagedId).catch(() => undefined);
      }
    };

    queryClient.setQueryData<MessagesQueryData>(queryKey, (old) => {
      const prev = old ?? { messages: [], nextCursor: null };
      return { ...prev, messages: [...prev.messages, optimisticMessage] };
    });
    setReplyToMessageId(null);

    const patchStub = (patch: Partial<Message>) => {
      queryClient.setQueryData<MessagesQueryData>(queryKey, (old) => {
        if (!old) {
          return { messages: [], nextCursor: null };
        }
        return {
          ...old,
          messages: old.messages.map((m) =>
            m.id === optimisticId ? { ...m, ...patch } : m
          ),
        };
      });
    };

    // Named first (#1335) so a refetch of the stored row drops the stub; the outbox uploads attachments.
    let messageId: string;
    let outgoing: OutgoingAttachment[];
    try {
      if (preNamed) {
        messageId = preNamed;
      } else {
        messageId = await invoke<string>("new_message_id");
        patchStub({ outbox_id: messageId });
      }
      outgoing = await outgoingAttachments(attachments);
    } catch (error) {
      await releaseStaged(attachments);
      releasePreview();
      patchStub({ status: 'failed', retryable: false });
      console.error("Failed to send message:", error);
      return;
    }

    try {
      await sendMessageMutation.mutateAsync({
        channelId: selectedChannelId || "",
        conversationId: selectedConversationId || "",
        content: contentText,
        attachments: outgoing,
        replyToMessageId: replyToMessageId ?? undefined,
        linkPreview,
        optimisticId,
        messageId,
      });
    } catch (error) {
      await releaseStaged(attachments);
      releasePreview();
      // The core marked it failed; the refetched row offers Retry.
      patchStub({ status: 'failed' });
      console.error("Failed to send message:", error);
    }
  };

  if (!selectedChannelId && !selectedConversationId) {
    return (
      <EmptyState testId="main-content" messageTestId="empty-channel-message">
        {t("chat.noSelection")}
      </EmptyState>
    );
  }

  return (
    <div
      data-testid="main-content"
      className="flex-1 flex flex-col overflow-hidden min-w-0 bg-bg"
    >
      <div className="flex-1 flex flex-col overflow-hidden min-h-0">
        {messagesLoading ? (
          <div className="flex-1 flex items-center justify-center">
            <LoadingSpinner size="base" />
          </div>
        ) : (
          // The log (or its empty sentence) fades in where the spinner was (#2125).
          <div
            data-testid="message-log-arrival"
            className={`flex-1 flex flex-col overflow-hidden min-h-0 ${logArrived ? "motion-fade" : ""}`}
          >
            <MessageList
              messages={channelMessages}
              // MLS group id (for DMs, the dm_channel_id).
              conversationId={chatGroupId ?? selectedConversationId ?? null}
              groupIdForNames={chatGroupId ?? null}
              adminUserIds={adminUserIds}
              viewerIsAdmin={viewerIsAdmin}
              onOpenThread={openThread}
              onVerifyKeyChange={setSafety}
              threadReplyCounts={threadReplyCounts}
              onReply={handleReply}
              onEdit={handleEdit}
              onDelete={handleDelete}
              pinsConversationId={selectedChannelId ?? selectedConversationId ?? null}
              onScrollToMessage={handleScrollToMessage}
              getAuthorUsername={getAuthorUsername}
              hasMore={!!pageCursor}
              isFetchingMore={loadingMore}
              onLoadMore={loadMore}
              hasNewer={!!newerCursor}
              isFetchingNewer={loadingNewer}
              onLoadNewer={loadNewer}
              windowEpoch={windowEpoch}
              focusComposer={focusComposer}
              linkPreviews={!pendingDmRequest}
            />
          </div>
        )}
      </div>

      {replyToMessageId && (
        <ReplyPreview
          messageId={replyToMessageId}
          allMessages={allMessages}
          onDismiss={() => setReplyToMessageId(null)}
          onScrollToMessage={handleScrollToMessage}
        />
      )}

      <MessageQueue />

      {pendingDmRequest ? (
        <div data-testid="dm-request-bar">
          <ComposerBarHeader heading={t("dmRequest.heading")} />
          <div
            className="flex items-center justify-between gap-4 px-4 pb-3 pt-2 bg-surface"
          >
            <p className="text-secondary font-mono text-dim">
              <Trans
                ns="nav"
                i18nKey="dmRequest.body"
                values={{ name: pendingDmRequest.senderName }}
                components={{ name: <span className="text-fg" /> }}
              />
            </p>
            <div className="flex items-center gap-2 flex-shrink-0">
              <Button
                data-testid="dm-request-accept"
                variant="primary"
                onClick={handleAcceptDmRequest}
                isLoading={acceptDmRequestMutation.isPending}
                loadingText={t("dmRequest.accepting")}
                disabled={acceptDmRequestMutation.isPending || blockUserMutation.isPending}
                autoFocus
              >
                {t("dmRequest.accept")}
              </Button>
              <Button
                data-testid="dm-request-block"
                variant="danger"
                onClick={handleBlockDmRequest}
                isLoading={blockUserMutation.isPending}
                loadingText={t("dmRequest.blocking")}
                disabled={acceptDmRequestMutation.isPending || blockUserMutation.isPending}
              >
                {t("dmRequest.block")}
              </Button>
            </div>
          </div>
        </div>
      ) : editingMessage ? (
        <EditMessageBar
          key={editingMessage.id}
          testId="edit-message-bar"
          inputTestId="edit-message-bar-input"
          cancelTestId="cancel-edit-button"
          heading={t("editBar.heading")}
          cancelLabel={t("editBar.cancel")}
          hint={t("editBar.hint")}
          value={editDraftValue}
          onChange={setEditDraftValue}
          onSave={handleSaveEdit}
          onCancel={handleCancelEdit}
          preview={
            <ComposerLinkPreview
              state={editLinkPreview.state}
              onRemove={editLinkPreview.remove}
            />
          }
        />
      ) : isDeletingThisChannel ? (
        <ConfirmBar
          testId="delete-channel-bar"
          heading={t("deleteChannel.heading")}
          body={t("deleteChannel.body")}
          cancelLabel={t("deleteChannel.cancel")}
          cancelTestId="delete-channel-cancel"
          onCancel={() => setPendingDeleteChannelId(null)}
          confirmLabel={t("common:actions.delete")}
          confirmTestId="delete-channel-confirm"
          onConfirm={handleConfirmDeleteChannel}
          isPending={deleteChannelMutation.isPending}
          pendingLabel={t("deleteChannel.deleting")}
        />
      ) : pendingDeleteId ? (() => {
        const target = allMessages.find((m) => m.id === pendingDeleteId || m.outbox_id === pendingDeleteId);
        const isModerating = !!target && !!currentUser && target.sender_id !== currentUser.id;
        return (
          <ConfirmBar
            testId="delete-message-bar"
            heading={isModerating ? t("deleteMessage.moderateHeading") : t("deleteMessage.heading")}
            body={isModerating ? t("deleteMessage.moderateBody") : t("deleteMessage.body")}
            cancelLabel={t("deleteMessage.cancel")}
            cancelTestId="delete-message-cancel"
            onCancel={() => setPendingDeleteId(null)}
            confirmLabel={isModerating ? t("deleteMessage.remove") : t("common:actions.delete")}
            confirmTestId="delete-message-confirm"
            onConfirm={handleConfirmDelete}
            isPending={deleteMessageMutation.isPending}
            pendingLabel={t("deleteMessage.deleting")}
          />
        );
      })() : (
        <div data-testid="message-form">
          {deleteFailed && (
            <p role="alert" data-testid="delete-message-error" className="px-4 pt-2 text-secondary text-danger">
              {t("deleteMessage.failed")}
            </p>
          )}
          <TypingIndicator
            channelId={selectedChannelId ?? null}
            conversationId={selectedChannelId ? null : selectedConversationId ?? null}
            skin={skin}
          />
          <ChatInput
            ref={chatInputRef}
            onSend={handleSend}
            onValueChange={typing.notify}
            linkPreviews
            autoFocus={autoFocus}
            onHistoryUp={() => {
              messageNavStore.dispatch({ type: "enter" });
              return messageNavStore.active;
            }}
            // @all fans out a notification only in group channels (DMs don't),
            // so the live "@all notifies everyone" hint is gated on one.
            canNotifyAll={!!selectedChannelId}
            draftKey={
              // Room-kind prefix keeps channel and DM draft slots apart.
              selectedChannelId
                ? `channel:${selectedChannelId}`
                : selectedConversationId
                  ? `conv:${selectedConversationId}`
                  : null
            }
          />
        </div>
      )}
    </div>
  );
});
