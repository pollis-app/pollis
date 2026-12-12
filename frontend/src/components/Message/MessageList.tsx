import React, { useCallback, useEffect, useLayoutEffect, useRef, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useNavigate } from "@tanstack/react-router";
import { MessageItem } from "./MessageItem";
import { useMessageRenderContext } from "./useMessageRenderContext";
import "./messageHighlight.css";
import {
  centreRow,
  estimateRowPx,
  findRow,
  followThresholdPx,
  loadMoreThresholdPx,
  revealRow,
  ROW_OVERSCAN,
  type MessageRowWindow,
} from "./messageWindow";
import { useBlockedUsers } from "../../hooks/queries";
import { useGroupMembers, useUserGroupsWithChannels } from "../../hooks/queries/useGroups";
import { observer } from "mobx-react-lite";
import { formatDayDivider, toMs } from "../../utils/format";
import { useSkin } from "../../hooks/queries/usePreferences";
import {
  useSavedMessageIds,
  useToggleSavedMessage,
} from "../../hooks/queries/useBookmarks";
import {
  usePinnedMessageIds,
  useTogglePinnedMessage,
} from "../../hooks/queries/usePins";
import { useMessagePermalink } from "../../hooks/useMessagePermalink";
import { messageJumpStore } from "../../stores/messageJumpStore";
import { useConversationReceipts } from "../../hooks/queries/useReceipts";
import { useDMConversations } from "../../hooks/queries/useMessages";
import { probeRender } from "../../utils/renderProbe";
import { appStore } from "../../stores/appStore";
import { messageNavStore } from "../../stores/messageNavStore";
import type { MessageNavAction } from "../../utils/messageNav";
import { arrowStep, isHorizontalArrow, isRtlElement } from "../../utils/direction";
import type { Message } from "../../types";
import { collapseUndecryptable } from "../../utils/collapseUndecryptable";
import { isNewMemberMessage, newMemberJoins } from "../../utils/newMember";
import { continuesRun } from "../../utils/messageOrigin";
import { EmptyState } from "../ui/EmptyState";
import { KeyChangeNoticeRow } from "./KeyChangeNoticeRow";
import { useKeyChangeNotices, type KeyChangeNotice } from "../../hooks/queries/useUserProfile";
import { placeKeyChangeNotices } from "../../utils/keyChangeTimeline";
import { receiptTargetId } from "../../utils/receiptTarget";
import { useMarkConversationRead } from "../../hooks/queries/useUnread";
import { useReadWhileViewing } from "../../hooks/useReadWhileViewing";
import { scrollBehavior } from "../../utils/motion";
import {
  classifyAppend,
  distanceFromEnd,
  followingAfterScroll,
  shouldPinToEnd,
  type AppendResult,
} from "./liveAppend";
import { NewMessagesButton } from "./NewMessagesButton";

// How long the permalink jump highlight stays on the target row.
const HIGHLIGHT_MS = 1800;

const startOfLocalDay = (d: Date): number =>
  new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();

// Time gap (ms) beyond which a same-author message still starts a new group.
const GROUP_GAP_MS = 5 * 60 * 1000;

const DayDivider: React.FC<{ label: string; modern: boolean }> = React.memo(({ label, modern }) => {
  if (modern) {
    return (
      <div
        data-testid="day-divider"
        className="flex items-center gap-3 px-4 select-none mt-msg-divider mb-msg-divider"
      >
        <div className="flex-1 border-t border-line" />
        <span
          className="font-machine text-meta tabular-nums text-muted"
        >
          {label}
        </span>
        <div className="flex-1 border-t border-line" />
      </div>
    );
  }
  return (
    <div
      data-testid="day-divider"
      className="flex items-center gap-3 py-2 select-none"
    >
      <div className="flex-1 h-px bg-line" />
      <span
        className="text-secondary font-mono text-muted"
      >
        {label}
      </span>
      <div className="flex-1 h-px bg-line" />
    </div>
  );
});
DayDivider.displayName = "DayDivider";

interface MessageListProps {
  messages: Message[];
  /** MLS group / DM conversation id; a change resets keyboard log navigation. */
  conversationId?: string | null;
  /** Drives the "new" member tag (#1506). Null for DMs. */
  groupIdForNames?: string | null;
  adminUserIds?: Set<string>;
  /** Viewer is a group admin: may delete others' messages. */
  viewerIsAdmin?: boolean;
  onReply?: (messageId: string) => void;
  onOpenThread?: (messageId: string) => void;
  threadReplyCounts?: Map<string, number>;
  onEdit?: (messageId: string) => void;
  onDelete?: (messageId: string) => void;
  onScrollToMessage?: (messageId: string) => void;
  getAuthorUsername?: (authorId: string, message?: Message) => string;
  hasMore?: boolean;
  isFetchingMore?: boolean;
  onLoadMore?: () => void;
  /** The log is an anchored window (#1039): newer messages exist beyond its last row. */
  hasNewer?: boolean;
  isFetchingNewer?: boolean;
  onLoadNewer?: () => void;
  /** Bumped when the log is replaced with the live tail; re-opens at the newest row. */
  windowEpoch?: number;
  /** Opts into arrow-key log navigation; only the main composer's list passes it. */
  focusComposer?: () => void;
  /** Draw senders' link previews (#1987); off while the conversation is an unaccepted DM request. */
  linkPreviews?: boolean;
  /** Channel or DM id pins are recorded against (#99), not the MLS group id. */
  pinsConversationId?: string | null;
  /** Opens a peer's safety number from a key-change line (#1605). */
  onVerifyKeyChange?: (peerUserId: string) => void;
}

export const MessageList: React.FC<MessageListProps> = observer(({
  messages,
  conversationId,
  groupIdForNames,
  adminUserIds,
  viewerIsAdmin = false,
  onReply,
  onOpenThread,
  threadReplyCounts,
  pinsConversationId = null,
  onEdit,
  onDelete,
  onScrollToMessage,
  getAuthorUsername,
  hasMore,
  isFetchingMore,
  onLoadMore,
  hasNewer = false,
  isFetchingNewer = false,
  onLoadNewer,
  windowEpoch = 0,
  focusComposer,
  onVerifyKeyChange,
  linkPreviews = true,
}) => {
  probeRender("MessageList");
  const { t } = useTranslation("chat");
  const skin = useSkin();
  const containerRef = useRef<HTMLDivElement>(null);
  const { data: blockedUsers = [] } = useBlockedUsers();
  const blockedIds = useMemo(
    () => new Set(blockedUsers.map((b) => b.user_id)),
    [blockedUsers],
  );

  const sortedMessages = useMemo(
    () =>
      collapseUndecryptable([...messages]
        .filter((m) => {
          const hasText = m.content_decrypted != null && m.content_decrypted !== "";
          const hasAttachments = (m.attachments?.length ?? 0) > 0;
          // undefined = decryption failed; keep it so it renders as [encrypted].
          const decryptionFailed = m.content_decrypted === undefined;
          const isSoftDeleted = !!m.deleted_at;
          return hasText || hasAttachments || decryptionFailed || isSoftDeleted || !!m.undecryptable;
        })
        .sort((a, b) => a.created_at - b.created_at)),
    [messages]
  );

  // The "new" member tag (#1506): tagged for a week after `joined_at`.
  const { data: groupMembers = [] } = useGroupMembers(groupIdForNames ?? null);
  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const groupCreatorId = groupIdForNames
    ? groupsWithChannels?.find((g) => g.id === groupIdForNames)?.created_by
    : undefined;
  const newMemberJoinMs = useMemo(
    () => newMemberJoins(groupMembers, groupCreatorId),
    [groupMembers, groupCreatorId],
  );

  // Receipts (#857): one query for the whole list, DM-only.
  const selectedChannelId = appStore.selectedChannelId;
  const selectedConversationId = appStore.selectedConversationId;
  const isDm = !selectedChannelId && !!selectedConversationId;
  const { receipts } = useConversationReceipts(isDm ? selectedConversationId : null);
  const { data: dmConversations = [] } = useDMConversations();
  const peerCount = useMemo(() => {
    if (!isDm) {
      return 0;
    }
    const conv = dmConversations.find((c) => c.id === selectedConversationId);
    return Math.max((conv?.member_count ?? 2) - 1, 1);
  }, [isDm, dmConversations, selectedConversationId]);

  // List-wide render inputs, subscribed once so the row memo holds (#874).
  const currentUser = appStore.currentUser;
  const renderCtx = useMessageRenderContext(groupIdForNames ?? null, linkPreviews);

  // One tick per DM (#1637), on the newest own message with a receipt. A window
  // anchored on older history (`hasNewer`) does not hold that message, so none.
  const receiptMessageId = useMemo(() => {
    if (!isDm || hasNewer) {
      return null;
    }
    return receiptTargetId([...sortedMessages].reverse(), currentUser?.id, receipts);
  }, [isDm, hasNewer, sortedMessages, currentUser?.id, receipts]);

  // Reply targets in one pass, not a per-row find() (#874).
  const replyTargets = useMemo(() => {
    const wanted = new Set<string>();
    for (const m of sortedMessages) {
      if (m.reply_to_message_id) {
        wanted.add(m.reply_to_message_id);
      }
    }
    if (wanted.size === 0) {
      return new Map<string, Message>();
    }
    const map = new Map<string, Message>();
    for (const m of sortedMessages) {
      if (wanted.has(m.id)) {
        map.set(m.id, m);
      } else if (m.outbox_id && wanted.has(m.outbox_id)) {
        // A reply to a message still being sent names the core's id (#2141).
        map.set(m.outbox_id, m);
      }
    }
    return map;
  }, [sortedMessages]);

  // Safety-number changes (#1605): durable notices from any ingest path, DMs only.
  const dmPeers = useMemo(() => {
    if (!isDm) {
      return [];
    }
    return dmConversations.find((c) => c.id === selectedConversationId)?.peers ?? [];
  }, [isDm, dmConversations, selectedConversationId]);
  const dmPeerIds = useMemo(() => dmPeers.map((p) => p.user_id), [dmPeers]);
  const { data: keyChangeNotices } = useKeyChangeNotices(dmPeerIds);
  const peerLabels = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of dmPeers) {
      if (p.username) {
        map.set(p.user_id, `@${p.username}`);
      }
    }
    return map;
  }, [dmPeers]);
  const onVerifyRef = useRef(onVerifyKeyChange);
  onVerifyRef.current = onVerifyKeyChange;
  const verifyKeyChange = useCallback((peerUserId: string) => {
    onVerifyRef.current?.(peerUserId);
  }, []);

  type TimelineItem =
    | { kind: "message"; key: string; ts: number; message: Message }
    | { kind: "keyChange"; key: string; ts: number; notice: KeyChangeNotice };
  const timeline: TimelineItem[] = useMemo(() => {
    const items: TimelineItem[] = sortedMessages.map((message) => ({
      kind: "message",
      // Keyed by the core's id (#2141): a stub and the stored row it becomes are one element.
      key: `msg:${message.outbox_id ?? message.id}`,
      ts: toMs(message.created_at),
      message,
    }));
    if (!keyChangeNotices?.length) {
      return items;
    }
    const placed = placeKeyChangeNotices(
      keyChangeNotices,
      items.length ? items[0].ts : null,
      items.length ? items[items.length - 1].ts : null,
      !!hasMore,
      hasNewer,
    );
    if (placed.length === 0) {
      return items;
    }
    const merged: TimelineItem[] = [];
    let i = 0;
    for (const { notice, at } of placed) {
      while (i < items.length && items[i].ts <= at) {
        merged.push(items[i]);
        i += 1;
      }
      merged.push({ kind: "keyChange", key: `key-change:${notice.id}`, ts: at, notice });
    }
    while (i < items.length) {
      merged.push(items[i]);
      i += 1;
    }
    return merged;
  }, [sortedMessages, keyChangeNotices, hasMore, hasNewer]);

  // Windowing (#874). Rows are keyed, so a prepend keeps measured heights.
  const timelineRef = useRef(timeline);
  timelineRef.current = timeline;
  const getItemKey = useCallback(
    (index: number) => timelineRef.current[index]?.key ?? index,
    [],
  );
  const rowEstimatePx = estimateRowPx(skin);
  const rowEstimateRef = useRef(rowEstimatePx);
  rowEstimateRef.current = rowEstimatePx;
  const estimateSize = useCallback(() => rowEstimateRef.current, []);
  const logKey = `${selectedChannelId ?? ""}|${selectedConversationId ?? ""}`;
  const liveTail = !hasNewer && !isFetchingNewer;
  const liveTailRef = useRef(liveTail);
  liveTailRef.current = liveTail;

  // Following the newest message is a state (#2263), owned here and nowhere else: true on opening
  // the log (it opens at the newest row), then moved only by scrolls (`followingAfterScroll`).
  // The virtualizer's `followOnAppend` re-judged "at the end" against one row's estimate on every
  // append, and followed with a smooth scroll aimed at the new row's estimated height: a row that
  // measured taller (several lines, a link preview) left the reader short of the end, past the
  // threshold, and every later message then went unfollowed.
  const followingRef = useRef(true);
  // The log is on its way to the end for the reader (the new-messages button, their own send).
  const seekingEndRef = useRef(false);
  // The reader is somewhere on purpose: walking the log by keyboard, or a jump on its way.
  const heldRef = useRef(false);
  const followKey = `${logKey}#${windowEpoch}`;
  const followKeyRef = useRef(followKey);
  if (followKeyRef.current !== followKey) {
    followKeyRef.current = followKey;
    followingRef.current = true;
    seekingEndRef.current = false;
  }
  // An anchored window (#1039) never follows; only a scroll back to the end starts it again.
  if (!liveTail) {
    followingRef.current = false;
    seekingEndRef.current = false;
  }

  const virtualizer = useVirtualizer({
    count: timeline.length,
    getScrollElement: () => containerRef.current,
    estimateSize,
    getItemKey,
    overscan: ROW_OVERSCAN,
    // Re-pins the visible row across any count change (older page prepended, etc.).
    anchorTo: "end",
    // Following is ours (#2263): one owner, `followingRef`.
    followOnAppend: false,
    scrollEndThreshold: rowEstimatePx,
  });
  // For listeners attached once per mount.
  const virtualizerRef = useRef(virtualizer);
  virtualizerRef.current = virtualizer;

  // Live arrivals (#2125), classified during render so a rising row's first paint already
  // carries its class. The DOM still shows the previous commit here, so "at the bottom" is where
  // the reader was before these rows landed. Once per timeline (StrictMode renders twice); the
  // initial load, older pages and a stub's swap for its confirmed row are never arrivals.
  const risingKeysRef = useRef(new Set<string>());
  const appendRef = useRef<{
    logKey: string;
    timeline: TimelineItem[];
    result: AppendResult;
    consumed: boolean;
  } | null>(null);
  if (appendRef.current?.timeline !== timeline) {
    const prev = appendRef.current;
    const ownKeys = new Set<string>();
    for (const item of timeline) {
      if (item.kind === "message" && item.message.sender_id === currentUser?.id) {
        ownKeys.add(item.key);
      }
    }
    const container = containerRef.current;
    const result = classifyAppend(
      prev ? { logKey: prev.logKey, keys: prev.timeline.map((x) => x.key) } : null,
      { logKey, keys: timeline.map((x) => x.key) },
      {
        following: container ? followingRef.current : true,
        liveTail,
        isOwn: (key) => ownKeys.has(key),
      },
    );
    if (prev?.logKey !== logKey) {
      risingKeysRef.current.clear();
    }
    for (const key of result.animate) {
      risingKeysRef.current.add(key);
    }
    appendRef.current = { logKey, timeline, result, consumed: false };
  }

  // "N new messages" while scrolled up; following again by any route clears it.
  const [unseen, setUnseen] = useState(0);
  useEffect(() => {
    setUnseen(0);
  }, [logKey, windowEpoch]);

  // Scrolls move "following" (#2263). Content growing below the reader fires no scroll event.
  const listMounted = timeline.length > 0;
  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    const onScroll = () => {
      const distancePx = distanceFromEnd(container);
      if (distancePx <= 1) {
        seekingEndRef.current = false;
      }
      const following = followingAfterScroll({
        distancePx,
        thresholdPx: followThresholdPx(),
        liveTail: liveTailRef.current,
        seekingEnd: seekingEndRef.current,
        held: heldRef.current,
      });
      followingRef.current = following;
      if (following) {
        setUnseen(0);
      }
    };
    // The reader taking over (wheel, touch, scrollbar, keys) ends a seek still under way.
    const onInput = () => {
      seekingEndRef.current = false;
    };
    // A scroll gesture (wheel, touch, the scrollbar) also takes the scroll from the virtualizer:
    // opening at the newest row and every pin leave it re-aiming at its target for as long as rows
    // keep measuring (up to 5 s), so a row measuring after the reader scrolled up carried them
    // back to the end. Aiming it at where the reader is ends that. Keys are left alone: message
    // navigation scrolls through the virtualizer itself.
    const onGesture = (e: Event) => {
      onInput();
      if (e.type === "pointerdown" && e.target !== container) {
        return;
      }
      virtualizerRef.current.scrollToOffset(container.scrollTop);
    };
    const inputs = ["keydown"] as const;
    const gestures = ["wheel", "touchmove", "pointerdown"] as const;
    container.addEventListener("scroll", onScroll, { passive: true });
    for (const type of inputs) {
      container.addEventListener(type, onInput, { passive: true });
    }
    for (const type of gestures) {
      container.addEventListener(type, onGesture, { passive: true });
    }
    return () => {
      container.removeEventListener("scroll", onScroll);
      for (const type of inputs) {
        container.removeEventListener(type, onInput);
      }
      for (const type of gestures) {
        container.removeEventListener(type, onGesture);
      }
    };
  }, [listMounted]);

  const indexByMessageId = useMemo(() => {
    const map = new Map<string, number>();
    timeline.forEach((item, index) => {
      if (item.kind === "message") {
        map.set(item.message.id, index);
      }
    });
    return map;
  }, [timeline]);
  const indexByMessageIdRef = useRef(indexByMessageId);
  indexByMessageIdRef.current = indexByMessageId;

  const rowWindow = useMemo<MessageRowWindow>(
    () => ({
      container: () => containerRef.current,
      indexOf: (messageId: string) => indexByMessageIdRef.current.get(messageId),
      virtualizer,
    }),
    [virtualizer],
  );
  // Ref so the row callbacks keep empty deps (#874).
  const rowWindowRef = useRef(rowWindow);
  rowWindowRef.current = rowWindow;

  // Open at the newest message; re-runs because the dev double mount rewinds the scroll.
  const hasRows = timeline.length > 0;
  useEffect(() => {
    if (!hasRows) {
      return;
    }
    virtualizer.scrollToIndex(timelineRef.current.length - 1, { align: "end" });
  }, [logKey, windowEpoch, hasRows, virtualizer]);

  const goToNewest = useCallback(() => {
    setUnseen(0);
    followingRef.current = liveTailRef.current;
    seekingEndRef.current = liveTailRef.current;
    virtualizer.scrollToEnd({ behavior: scrollBehavior() });
  }, [virtualizer]);

  // Act on a timeline's arrivals once: count the unseen, or take a sender who is scrolled up to
  // the message they just sent.
  useLayoutEffect(() => {
    const append = appendRef.current;
    if (!append || append.consumed) {
      return;
    }
    append.consumed = true;
    const { unseen: arrived, jumpToEnd } = append.result;
    if (arrived > 0) {
      setUnseen((n) => n + arrived);
    }
    if (jumpToEnd) {
      goToNewest();
    }
  }, [timeline, goToNewest]);

  // While following, keep the log pinned to its end after every commit that changes its size: a
  // new row, a row measuring taller than its estimate, a reaction row, a preview or an image
  // landing late (#2263). Instant, as the new row already slides in (#2125): a glide aimed at an
  // estimate ends short when the row measures. A seek the reader asked for keeps gliding, re-aimed.
  const totalSize = virtualizer.getTotalSize();
  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container || timeline.length === 0) {
      return;
    }
    const pin = shouldPinToEnd({
      following: followingRef.current,
      liveTail,
      distancePx: distanceFromEnd(container),
    });
    if (pin) {
      virtualizer.scrollToEnd({ behavior: seekingEndRef.current ? scrollBehavior() : "auto" });
    }
  }, [totalSize, timeline, liveTail, virtualizer]);

  const maybeLoadMore = useCallback(() => {
    const container = containerRef.current;
    if (!container || !hasMore || isFetchingMore) {
      return;
    }
    // Read at call time: rem-based, follows font size (#934).
    const threshold = loadMoreThresholdPx();
    const scrollable = container.scrollHeight - container.clientHeight > threshold;
    if (!scrollable || container.scrollTop < threshold) {
      onLoadMore?.();
    }
  }, [hasMore, isFetchingMore, onLoadMore]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    container.addEventListener("scroll", maybeLoadMore, { passive: true });
    return () => container.removeEventListener("scroll", maybeLoadMore);
  }, [maybeLoadMore]);

  // Also on content change: a viewport at the top or not full gets no scroll event (#927).
  useEffect(() => {
    maybeLoadMore();
  }, [maybeLoadMore, timeline.length]);

  // Mirror for an anchored window (#1039); not while a jump is pending.
  const pendingJumpMessageId = messageJumpStore.messageId;
  const maybeLoadNewer = useCallback(() => {
    const container = containerRef.current;
    if (!container || !hasNewer || isFetchingNewer || pendingJumpMessageId) {
      return;
    }
    const threshold = loadMoreThresholdPx();
    const scrollable = container.scrollHeight - container.clientHeight > threshold;
    const fromBottom = distanceFromEnd(container);
    if (!scrollable || fromBottom < threshold) {
      onLoadNewer?.();
    }
  }, [hasNewer, isFetchingNewer, onLoadNewer, pendingJumpMessageId]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    container.addEventListener("scroll", maybeLoadNewer, { passive: true });
    return () => container.removeEventListener("scroll", maybeLoadNewer);
  }, [maybeLoadNewer]);

  useEffect(() => {
    maybeLoadNewer();
  }, [maybeLoadNewer, timeline.length]);

  // Reading is marking read (#2056): arrival, refocus, return from idle and scrolling to the
  // bottom all clear the conversation, but only while the user is here and sees the newest row.
  const { mutate: markConversationRead } = useMarkConversationRead(currentUser?.id ?? null);
  useReadWhileViewing({
    conversationId: selectedChannelId ?? selectedConversationId ?? null,
    scrollRef: containerRef,
    atLiveTail: !hasNewer && !isFetchingNewer,
    thresholdPx: rowEstimatePx,
    markRead: markConversationRead,
  });

  // Stable identity (#874); the target is often off-window, so reveal it first.
  const onScrollToMessageRef = useRef(onScrollToMessage);
  onScrollToMessageRef.current = onScrollToMessage;
  const replyRevealRef = useRef(0);
  const scrollToMessage = useCallback((messageId: string) => {
    const token = ++replyRevealRef.current;
    // Taken back to a quoted message: not following until a scroll brings them back to the end.
    followingRef.current = false;
    seekingEndRef.current = false;
    void revealRow(
      rowWindowRef.current,
      messageId,
      "center",
      () => replyRevealRef.current !== token,
    ).then((el) => {
      if (el && replyRevealRef.current === token) {
        centreRow(rowWindowRef.current, messageId);
      }
    });
    onScrollToMessageRef.current?.(messageId);
  }, []);

  const savedMessageIds = useSavedMessageIds();
  const toggleSavedMutation = useToggleSavedMessage();
  const pinnedMessageIds = usePinnedMessageIds(pinsConversationId);
  const togglePinMutation = useTogglePinnedMessage();
  const { copyPermalink } = useMessagePermalink();
  const [copyLinkState, setCopyLinkState] = useState<{
    messageId: string;
    state: "copied" | "failed";
  } | null>(null);

  useEffect(() => {
    if (!copyLinkState) {
      return;
    }
    const timer = window.setTimeout(() => setCopyLinkState(null), 2000);
    return () => window.clearTimeout(timer);
  }, [copyLinkState]);

  // Row callbacks pinned via refs so rows never get new props (#874).
  const toggleSavedRef = useRef(toggleSavedMutation);
  toggleSavedRef.current = toggleSavedMutation;
  const handleToggleSave = useCallback((messageId: string) => {
    toggleSavedRef.current.mutate(messageId);
  }, []);

  const togglePinRef = useRef(togglePinMutation);
  togglePinRef.current = togglePinMutation;
  const pinnedIdsRef = useRef(pinnedMessageIds);
  pinnedIdsRef.current = pinnedMessageIds;
  const pinsConversationIdRef = useRef(pinsConversationId);
  pinsConversationIdRef.current = pinsConversationId;
  const handleTogglePin = useCallback((messageId: string) => {
    const conversationId = pinsConversationIdRef.current;
    if (!conversationId) {
      return;
    }
    const message = sortedMessagesRef.current.find((m) => m.id === messageId);
    togglePinRef.current.mutate({
      conversationId,
      messageId,
      isPinned: pinnedIdsRef.current.has(messageId),
      source: message
        ? {
            content: message.content_decrypted ?? "",
            sender_id: message.sender_id,
            sender_username: message.sender_username ?? null,
            sender_display_name: message.sender_display_name ?? null,
            sent_at: new Date(message.created_at).toISOString(),
            origin: message.origin ?? null,
          }
        : null,
    });
  }, []);

  const sortedMessagesRef = useRef(sortedMessages);
  sortedMessagesRef.current = sortedMessages;
  const copyPermalinkRef = useRef(copyPermalink);
  copyPermalinkRef.current = copyPermalink;

  const handleCopyLink = useCallback(
    async (messageId: string) => {
      const message = sortedMessagesRef.current.find((m) => m.id === messageId);
      // The message's own conversation: `conversationId` is the MLS group id for channels.
      const targetConversationId = message?.conversation_id;
      if (!targetConversationId) {
        setCopyLinkState({ messageId, state: "failed" });
        return;
      }
      const ok = await copyPermalinkRef.current(targetConversationId, messageId);
      setCopyLinkState({ messageId, state: ok ? "copied" : "failed" });
    },
    [],
  );

  const navigate = useNavigate();
  const handleReport = useCallback(
    (messageId: string) => {
      const message = sortedMessagesRef.current.find((m) => m.id === messageId);
      if (!message) {
        return;
      }
      if (message.conversation_id) {
        navigate({
          to: "/report/$userId/$conversationId/$messageId",
          params: { userId: message.sender_id, conversationId: message.conversation_id, messageId },
        });
      } else {
        navigate({ to: "/report/$userId", params: { userId: message.sender_id } });
      }
    },
    [navigate],
  );

  // #2465: claiming a forwarded Discord author's messages runs on its own page (no modals),
  // posting the claim through this message's channel.
  const groupIdRef = useRef(groupIdForNames);
  groupIdRef.current = groupIdForNames;
  const handleClaim = useCallback(
    (messageId: string) => {
      const message = sortedMessagesRef.current.find((m) => m.id === messageId);
      const groupId = groupIdRef.current;
      if (!message?.origin || !groupId || !message.conversation_id) {
        return;
      }
      navigate({
        to: "/groups/$groupId/discord-claims",
        params: { groupId },
        search: { channel: message.conversation_id, author: message.origin.author_id },
      });
    },
    [navigate],
  );

  // Read during render so this observer subscribes to the jump store.
  const requestedJumpMessageId = messageJumpStore.messageId;
  // Walking the log by keyboard, or a jump (a permalink, a saved message) on its way, is not the
  // reader following the newest message: a row measuring meanwhile must not pin them back to the
  // end (#2263). When it ends, where they are decides again.
  const held = messageNavStore.active || !!requestedJumpMessageId;
  heldRef.current = held;
  if (held) {
    followingRef.current = false;
    seekingEndRef.current = false;
  }
  const wasHeldRef = useRef(held);
  useEffect(() => {
    const wasHeld = wasHeldRef.current;
    wasHeldRef.current = held;
    const container = containerRef.current;
    if (held || !wasHeld || !container) {
      return;
    }
    followingRef.current = followingAfterScroll({
      distancePx: distanceFromEnd(container),
      thresholdPx: followThresholdPx(),
      liveTail: liveTailRef.current,
      seekingEnd: false,
      held: false,
    });
  }, [held]);
  const jumpTargetMessageId =
    requestedJumpMessageId &&
    sortedMessages.some((m) => m.id === requestedJumpMessageId)
      ? requestedJumpMessageId
      : null;

  // The flash outlives the effect: claiming the jump clears `jumpTargetMessageId`, which re-runs
  // it, and a cleanup that cancelled the timer left the class (a held tint under reduced motion).
  const flashRef = useRef<{ el: HTMLElement; timer: ReturnType<typeof setTimeout> } | null>(null);
  const endFlash = useCallback(() => {
    const flash = flashRef.current;
    if (!flash) {
      return;
    }
    flashRef.current = null;
    clearTimeout(flash.timer);
    flash.el.classList.remove("pollis-message-flash");
    messageJumpStore.clearHighlight();
  }, []);
  useEffect(() => endFlash, [endFlash]);

  // Consume a pending jump once its row exists; reveal it first if off-window (#874). A layout
  // effect, so a row already rendered is centred before paint, never shown on the log's edge (#2226).
  useLayoutEffect(() => {
    if (!jumpTargetMessageId) {
      return;
    }
    let cancelled = false;
    const land = (el: HTMLElement) => {
      if (!messageJumpStore.claimMessage(jumpTargetMessageId)) {
        return;
      }
      centreRow(rowWindowRef.current, jumpTargetMessageId);
      endFlash();
      el.classList.add("pollis-message-flash");
      flashRef.current = { el, timer: setTimeout(endFlash, HIGHLIGHT_MS) };
    };
    const rendered = findRow(rowWindowRef.current, jumpTargetMessageId);
    if (rendered) {
      land(rendered);
      return;
    }
    void revealRow(
      rowWindowRef.current,
      jumpTargetMessageId,
      "center",
      () => cancelled,
    ).then((el) => {
      if (el && !cancelled) {
        land(el);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [jumpTargetMessageId, timeline.length, endFlash]);

  // Arrow-key log navigation; machine in utils/messageNav.ts.

  const navigableIds = useMemo(
    () => sortedMessages.filter((m) => !blockedIds.has(m.sender_id)).map((m) => m.id),
    [sortedMessages, blockedIds],
  );
  const navigableIdsRef = useRef(navigableIds);
  navigableIdsRef.current = navigableIds;
  const focusComposerRef = useRef(focusComposer);
  focusComposerRef.current = focusComposer;

  useEffect(() => {
    if (!focusComposer) {
      return;
    }
    const ctx = {
      orderedIds: () => navigableIdsRef.current,
      // The rendered action bar is the source of truth for this row's buttons.
      actionsFor: (messageId: string) => {
        const row = findRow(rowWindowRef.current, messageId);
        if (!row) {
          return [];
        }
        return Array.from(row.querySelectorAll<HTMLElement>("[data-nav-action]")).map(
          (el) => el.dataset.navAction as MessageNavAction,
        );
      },
      focusComposer: () => focusComposerRef.current?.(),
    };
    messageNavStore.registerContext(ctx);
    return () => messageNavStore.unregisterContext(ctx);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [!!focusComposer]);

  useEffect(() => {
    if (messageNavStore.active) {
      messageNavStore.dispatch({ type: "cancel" });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conversationId]);

  // Project logical focus onto DOM focus; reveal off-window rows (#874).
  const navState = messageNavStore.state;
  useEffect(() => {
    if (navState.mode === "composer") {
      return;
    }
    const project = (row: HTMLElement) => {
      const target =
        navState.mode === "action"
          ? (row.querySelector<HTMLElement>(`[data-nav-action="${navState.action}"]`) ?? row)
          : row;
      target.focus({ preventScroll: true });
      row.scrollIntoView({ block: "nearest" });
    };
    const rendered = findRow(rowWindowRef.current, navState.messageId);
    if (rendered) {
      project(rendered);
      return;
    }
    let cancelled = false;
    void revealRow(
      rowWindowRef.current,
      navState.messageId,
      "auto",
      () => cancelled,
    ).then((row) => {
      if (row && !cancelled) {
        project(row);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [navState]);

  const handleNavKeyDown = (e: React.KeyboardEvent) => {
    if (!messageNavStore.active) {
      return;
    }
    if (containerRef.current?.querySelector('[data-testid="message-actions-menu"]')) {
      return;
    }
    // stopPropagation: the global registry maps Escape to nav.back.
    if (e.key === "ArrowUp") {
      e.preventDefault();
      e.stopPropagation();
      messageNavStore.dispatch({ type: "up" });
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      e.stopPropagation();
      messageNavStore.dispatch({ type: "down" });
    } else if (isHorizontalArrow(e.key)) {
      e.preventDefault();
      e.stopPropagation();
      const step = arrowStep(e.key, isRtlElement(containerRef.current));
      messageNavStore.dispatch({ type: step > 0 ? "nextAction" : "prevAction" });
    } else if (e.key === "Escape" || e.key === "Tab") {
      e.preventDefault();
      e.stopPropagation();
      messageNavStore.dispatch({ type: "exit" });
    }
  };

  const handleNavBlur = (e: React.FocusEvent) => {
    if (!messageNavStore.active) {
      return;
    }
    const next = e.relatedTarget as Node | null;
    if (next && containerRef.current?.contains(next)) {
      return;
    }
    messageNavStore.dispatch({ type: "cancel" });
  };

  // Computed from the full timeline so dividers/grouping ignore the window.
  const renderTimelineItem = (idx: number) => {
    const item = timeline[idx];
    const prev = idx > 0 ? timeline[idx - 1] : null;
    const currentDay = startOfLocalDay(new Date(item.ts));
    const prevDay = prev ? startOfLocalDay(new Date(prev.ts)) : null;
    const showDivider = prevDay === null || prevDay !== currentDay;

    if (item.kind === "keyChange") {
      return (
        <>
          {showDivider && (
            <DayDivider
              label={formatDayDivider(item.ts)}
              modern={skin === "modern"}
            />
          )}
          <KeyChangeNoticeRow
            noticeId={item.notice.id}
            peerUserId={item.notice.peer_user_id}
            peerLabel={peerLabels.get(item.notice.peer_user_id)}
            at={item.ts}
            skin={skin}
            onVerify={verifyKeyChange}
          />
        </>
      );
    }

    // A system line breaks a sender's group, like a day divider does. Runs group by the author
    // the row shows, so forwarded messages from two Discord authors never share a header (#1180).
    const isGroupStart =
      prev === null ||
      showDivider ||
      prev.kind !== "message" ||
      !continuesRun(
        { sender_id: prev.message.sender_id, origin: prev.message.origin, created_at: prev.ts },
        { sender_id: item.message.sender_id, origin: item.message.origin, created_at: item.ts },
        GROUP_GAP_MS,
      );

    const { message } = item;
    const rendered = blockedIds.has(message.sender_id) ? (
      <div data-testid={`message-blocked-${message.id}`} className="px-4 py-1">
        <div className="flex items-start gap-2 min-w-0">
          <span
            className="flex-shrink-0 font-mono text-body text-dim"
          >
            {t("list.blockedAuthor")}
          </span>
          <span
            className="font-mono text-body text-muted"
          >
            {t(skin === "terminal" ? "list.blockedBodyTerminal" : "list.blockedBody")}
          </span>
        </div>
      </div>
    ) : (
      <MessageItem
        message={message}
        ctx={renderCtx}
        replyToMessage={
          message.reply_to_message_id
            ? (replyTargets.get(message.reply_to_message_id) ?? null)
            : undefined
        }
        authorUsername={
          getAuthorUsername
            ? getAuthorUsername(message.sender_id, message)
            : t("list.unknownAuthor")
        }
        isAuthorAdmin={!message.origin && (adminUserIds?.has(message.sender_id) ?? false)}
        isAuthorNew={
          !message.origin &&
          isNewMemberMessage(newMemberJoinMs, message.sender_id, toMs(message.created_at))
        }
        canModerate={viewerIsAdmin}
        isGroupStart={isGroupStart}
        onReply={onReply}
        onOpenThread={onOpenThread}
        threadReplyCount={threadReplyCounts?.get(message.id) ?? 0}
        onEdit={onEdit}
        onDelete={onDelete}
        onScrollToReply={scrollToMessage}
        isSaved={savedMessageIds.has(message.id)}
        onToggleSave={handleToggleSave}
        isPinned={pinnedMessageIds.has(message.id)}
        onTogglePin={pinsConversationId ? handleTogglePin : undefined}
        onCopyLink={handleCopyLink}
        onReport={handleReport}
        onClaim={groupIdForNames ? handleClaim : undefined}
        copyLinkState={
          copyLinkState?.messageId === message.id ? copyLinkState.state : "idle"
        }
        receipt={message.id === receiptMessageId ? receipts?.get(message.id) : undefined}
        peerCount={peerCount}
        isDm={isDm}
      />
    );

    return (
      <>
        {showDivider && (
          <DayDivider
            label={formatDayDivider(item.ts)}
            modern={skin === "modern"}
          />
        )}
        {rendered}
      </>
    );
  };

  if (timeline.length === 0) {
    return (
      <EmptyState testId="empty-messages">{t("list.empty")}</EmptyState>
    );
  }

  const virtualItems = virtualizer.getVirtualItems();

  return (
    <div
      data-testid="message-list"
      ref={containerRef}
      className="flex-1 overflow-y-auto min-h-0 bg-bg"
      onKeyDown={handleNavKeyDown}
      onBlur={handleNavBlur}
    >
      {isFetchingMore && (
        <p
          data-testid="message-loading-older"
          className="text-secondary font-mono text-center py-2 text-muted"
        >
          {t("common:states.loading")}
        </p>
      )}
      <div
        data-testid="message-window"
        className="relative"
        style={{ height: `${virtualizer.getTotalSize()}px` }}
      >
        {virtualItems.map((virtualRow) => {
          // A live arrival rises in: a transform on the row, so its measured height holds.
          const rising = risingKeysRef.current.has(String(virtualRow.key));
          return (
          // Absolute placement gives each row a BFC, so divider margins measure inside it.
          <div
            key={virtualRow.key}
            data-index={virtualRow.index}
            ref={virtualizer.measureElement}
            className={rising ? "motion-rise" : undefined}
            data-arrival={rising ? "live" : undefined}
            onAnimationEnd={(e) => {
              if (e.target === e.currentTarget) {
                risingKeysRef.current.delete(String(virtualRow.key));
              }
            }}
            style={{
              position: "absolute",
              insetInlineStart: 0,
              insetInlineEnd: 0,
              top: `${virtualRow.start}px`,
            }}
          >
            {renderTimelineItem(virtualRow.index)}
          </div>
          );
        })}
      </div>
      {unseen > 0 && liveTail && (
        <NewMessagesButton count={unseen} skin={skin} onClick={goToNewest} />
      )}
      {isFetchingNewer && (
        <p
          data-testid="message-loading-newer"
          className="text-secondary font-mono text-center py-2 text-muted"
        >
          {t("common:states.loading")}
        </p>
      )}
    </div>
  );
});
