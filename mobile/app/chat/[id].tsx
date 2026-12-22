import { joinList } from "../../i18n/list";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  AppState,
  View,
  FlatList,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
} from "react-native";
import Animated, {
  cancelAnimation,
  useAnimatedStyle,
  useSharedValue,
  withTiming,
} from "react-native-reanimated";
import { readsOnArrival, resumedToForeground } from "../../lib/unread";
import { Text } from "../../components/Text";
import { useFocusEffect, useLocalSearchParams, useRouter, type Href } from "expo-router";
import { useTranslation } from "react-i18next";
import { Screen, Header, IconButton, EmptyState } from "../../components/ui";
import { Icon } from "../../components/icons";
import { semantic, type as ty } from "../../theme/tokens";
import { dayKey, dayLabel, rowTimeLabel, timeLabel } from "../../components/chat/dates";
import { DaySeparator } from "../../components/chat/DaySeparator";
import { UndecryptableRow } from "../../components/chat/UndecryptableRow";
import { KeyChangeNoticeRow } from "../../components/chat/KeyChangeNoticeRow";
import { buildChatItems, type ChatListItem } from "../../lib/chatItems";
import { messageRowProps, type RowView } from "../../components/chat/messageRowProps";
import { useQueryClient } from "@tanstack/react-query";
import {
  MessageRowItem,
  type RowContext,
  type RowHandlers,
} from "../../components/chat/MessageRowItem";
import { usePrefetchAvatars } from "../../components/UserAvatar";
import { newMemberJoins } from "../../lib/newMember";
import { conversationRoomName, isSecretChannel } from "../../lib/secretChannels";
import { botIds } from "../../lib/bots";
import { Composer } from "../../components/chat/Composer";
import { authorName } from "../../lib/authorName";
import { aliasAvatar, aliasName } from "../../lib/groupAlias";
import { useGroupAliases } from "../../hooks/queries/useGroupAliases";
import { outgoingText } from "../../lib/messageText";
import { EditBar } from "../../components/chat/EditBar";
import { ReplyBar } from "../../components/chat/ReplyBar";
import { replySnippet, replyTargets } from "../../lib/replyPreview";
import { forwardedAuthorName, isMovedIn, originLabels, originViaKey } from "../../lib/messageOrigin";
import { canClaim, claimedMember } from "../../lib/discordClaim";
import { MessageActionsSheet } from "../../components/chat/MessageActionsSheet";
import { ChannelMenuSheet } from "../../components/chat/ChannelMenuSheet";
import { EmojiPickerSheet } from "../../components/emoji/EmojiPickerSheet";
import { ReactionBreakdownSheet } from "../../components/chat/ReactionBreakdownSheet";
import type { ReactorProfile } from "../../lib/reactionBreakdown";
import { afterSheetClose } from "../../components/chat/SheetOverlay";
import {
  useMessages,
  useSendMessage,
  useRetryMessage,
  useDiscardUnsent,
  useIngestConversation,
  useToggleReaction,
  useConversationReactions,
  useRevealWithReactions,
  useEditMessage,
  useDeleteMessage,
  useConversationReceipts,
  useSendReadReceipts,
  useThreadSummaries,
  useSavedMessageIds,
  useToggleSavedMessage,
  usePinnedMessageIds,
  useTogglePinnedMessage,
  useUserGroupsWithChannels,
  useSecretChannelMembers,
  useGroupMembers,
  useDiscordClaims,
  useDMChannel,
  useIsDmRequest,
  useLinkPreviewsEnabled,
  useKeyChangeNotices,
  usePeerVerificationMap,
  type KeyChangeNotice,
  flattenPages,
  markConversationRead,
  type ConversationKind,
  type MessagesData,
  messageQueryKeys,
  messageIdPool,
  type Message,
} from "../../hooks/queries";
import { useConversationRealtime } from "../../hooks/useConversationRealtime";
import { useTypingPublisher } from "../../hooks/useTypingPublisher";
import { TypingIndicator } from "../../components/chat/TypingIndicator";
import { useReadReceipts } from "../../hooks/useReadReceipts";
import { receiptTargetId } from "../../lib/receiptTarget";
import { readUpToId } from "../../lib/readUpTo";
import { ReadRailCell, ReadRailProvider, ReadRailSlot, type RailPeer } from "../../components/chat/ReadRail";
import { useMentionCandidates } from "../../hooks/useMentionCandidates";
import { useMessageBodyContext } from "../../hooks/useMessageBodyContext";
import { useGroupCommands, useSendCommandRequest } from "../../hooks/queries/useBots";
import { BOT_REQUESTS_UNAVAILABLE, classifyCommandSend } from "../../lib/slashCommands";
import { useUsableEmoji } from "../../hooks/queries/useEmoji";
import * as Clipboard from "expo-clipboard";
import * as ImagePicker from "expo-image-picker";
import { formatMessagePermalink } from "../../lib/permalinks";
import type { PickedAttachment } from "../../lib/attachments";
import { pickedFromAssets } from "../../lib/composerAttachments";
import { ensurePushRegistration } from "../../lib/push";
import { appStore } from "../../stores/appStore";
import { observer } from "mobx-react-lite";
import { OfflineNotice } from "../../components/OfflineNotice";
import { useDsOffline } from "../../hooks/queries/useDsStatus";
import { useNav } from "../../components/pane/paneContext";
import { useOpenMediaViewer } from "../../hooks/useOpenMediaViewer";
import { useIsRegular } from "../../hooks/useLayoutClass";
import { selectConversation } from "../../hooks/useOpenConversation";
import { haptic } from "../../lib/haptics";
import {
  PERF_MARKS,
  perfConfirmed,
  perfEditClosed,
  perfPinnedShown,
  perfTap,
} from "../../lib/perfMarks";
import { PerfSummary } from "../../components/chat/PerfSummary";
import { messageJumpStore } from "../../stores/messageJumpStore";
import { nextJumpStep } from "../../lib/messageJump";
import { useTheme, useThemeRerender } from "../../components/theme";
import { COMPATIBLE_PICK } from "../../lib/pickerOptions";
import { conversationDraftKey, useDraft } from "../../hooks/useDraft";
import { useLinkPreviewDraft } from "../../hooks/useLinkPreviewDraft";
import { ComposerLinkPreview } from "../../components/chat/ComposerLinkPreview";
import { NewMessagesButton } from "../../components/chat/NewMessagesButton";
import { classifyArrivals, distanceFromBottom, isNearBottom } from "../../lib/chatFollow";
import { useReduceMotion } from "../../hooks/useReduceMotion";
import {
  BASE_TIMING,
  CONTENT_FADE_IN,
  MOTION,
  REDUCED_FADE_IN,
  messageRiseIn,
} from "../../theme/motion";

// Scrolled up, the rows on screen hold still while new ones land under them (#2125).
const HOLD_POSITION = { minIndexForVisible: 0 } as const;
const RISE_INVERTED = messageRiseIn(true);
const REVEALED = { opacity: 1 };
// The list's own props, hoisted (#2168): with `strictMode` they let a keystroke's screen render
// skip the FlatList and every cell. The opacity holds the list back until its pills are known.
const LIST_SHOWN = { flex: 1, opacity: 1 } as const;
const LIST_HIDDEN = { flex: 1, opacity: 0 } as const;
// `flex-end` is the visual TOP under `inverted`: anchors a short thread there.
const LIST_CONTENT = {
  paddingTop: 4,
  paddingBottom: 12,
  flexGrow: 1,
  justifyContent: "flex-end",
} as const;
const DAY_LABELS = { dayKey, dayLabel };
function chatItemKey(item: ChatListItem): string {
  return item.key;
}

// Props embed this screen in the iPad right pane; route usage passes none.
type ChatViewProps = {
  conversationId?: string | null;
  kind?: ConversationKind | null;
  groupId?: string;
  name?: string;
  embedded?: boolean;
};

function TextChat(props: ChatViewProps = {}) {
  const { themeKey } = useTheme();
  const router = useNav();
  const { t } = useTranslation("mobile");
  const params = useLocalSearchParams<{
    id?: string;
    kind?: string;
    name?: string;
  }>();
  const embedded = props.embedded ?? false;
  const conversationId = props.conversationId ?? params.id ?? null;
  const kind: ConversationKind | null =
    props.kind ??
    (params.kind === "channel" || params.kind === "dm" ? params.kind : null);
  const displayName =
    props.name ?? (typeof params.name === "string" ? params.name : undefined);
  const openMedia = useOpenMediaViewer(conversationId, kind);

  const [draft, setDraft] = useDraft(conversationDraftKey(kind, conversationId));
  const [pendingAttachments, setPendingAttachments] = useState<
    PickedAttachment[]
  >([]);
  const [actionTarget, setActionTarget] = useState<Message | null>(null);
  const [pickerTarget, setPickerTarget] = useState<Message | null>(null);
  // Who reacted (long press on a pill): the message and the emoji whose tab opens.
  const [whoTarget, setWhoTarget] = useState<{ messageId: string; emoji: string } | null>(null);
  const closeWho = useCallback(() => setWhoTarget(null), []);
  const [editTarget, setEditTarget] = useState<Message | null>(null);
  const [editDraft, setEditDraft] = useState("");
  // The message the composer is replying to (#1270).
  const [replyTarget, setReplyTarget] = useState<Message | null>(null);
  const [composerFocus, setComposerFocus] = useState(0);
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const currentUser = appStore.currentUser;

  const {
    data,
    isLoading,
    isError,
    fetchNextPage,
    hasNextPage,
    isFetchingNextPage,
  } = useMessages(conversationId, kind);
  const messages = useMemo(() => flattenPages(data), [data]);
  const messageIds = useMemo(
    () => messages.filter((m) => !m.pending && !m.failed).map((m) => m.id),
    [messages],
  );
  const { data: reactionsByMessage } = useConversationReactions(
    conversationId,
    kind,
    messageIds,
  );
  // A fresh open waits (briefly) for its pills, so they paint with their rows (#2115).
  const listRevealed = useRevealWithReactions(
    `${kind}:${conversationId}`,
    reactionsByMessage,
    messageIds,
  );

  // DM receipts (#892), gated on the reciprocal synced preference.
  const isDm = kind === "dm";
  const sendReadReceipts = useSendReadReceipts();
  const { data: receiptsByMessage } = useConversationReceipts(
    isDm ? conversationId : null,
  );
  const { viewabilityConfigCallbackPairs } = useReadReceipts(
    conversationId,
    currentUser?.id ?? null,
    isDm && sendReadReceipts,
  );
  // Top-level rows, newest first: what the receipts are placed against.
  const topLevel = useMemo(
    () => messages.filter((m) => !m.thread_id || m.thread_id === m.id),
    [messages],
  );
  // A DM with more members: one count tick (#1637), on the newest own message with a receipt.
  const receiptMessageId = useMemo(
    () => (isDm ? receiptTargetId(topLevel, currentUser?.id, receiptsByMessage) : null),
    [isDm, topLevel, currentUser?.id, receiptsByMessage],
  );

  // Safety numbers (#1605): durable change notices + this DM's verified state.
  const { data: dmChannel } = useDMChannel(isDm ? conversationId : null);
  const dmPeers = useMemo(
    () => (dmChannel?.members ?? []).filter((m) => m.user_id !== currentUser?.id),
    [dmChannel, currentUser?.id],
  );
  const dmPeerIds = useMemo(() => dmPeers.map((p) => p.user_id), [dmPeers]);
  const { data: keyChangeNotices } = useKeyChangeNotices(dmPeerIds);
  // The same flags as the lists' shields; a re-pin's notice re-reads them (#1605, #2481).
  const verificationByPeer = usePeerVerificationMap();
  const queryClient = useQueryClient();
  const onePeer = dmPeers.length === 1 ? dmPeers[0] : null;
  const peerVerified = !!onePeer && !!verificationByPeer.get(onePeer.user_id)?.verified;
  const peerCount = Math.max(dmPeers.length, 1);
  // A one-to-one DM: the read-up-to rail instead (#2140). Never placed while receipts are off
  // (#892); then the receipts query is empty too.
  const railPeerMember = isDm && onePeer && sendReadReceipts ? onePeer : null;
  const readUpToMessageId = useMemo(
    () =>
      railPeerMember
        ? readUpToId(topLevel, currentUser?.id, railPeerMember.user_id, receiptsByMessage)
        : null,
    [railPeerMember, topLevel, currentUser?.id, receiptsByMessage],
  );
  const peerLabel = useCallback(
    (userId: string) => {
      const p = dmPeers.find((m) => m.user_id === userId);
      return p?.username ? `@${p.username}` : undefined;
    },
    [dmPeers],
  );
  // Link previews (#1987): never drawn in a request not yet accepted; generated per the device setting.
  const isPendingRequest = useIsDmRequest(kind, conversationId);
  const { enabled: linkPreviewsEnabled } = useLinkPreviewsEnabled();
  const draftKey = conversationDraftKey(kind, conversationId);
  const composerPreview = useLinkPreviewDraft(
    draft,
    linkPreviewsEnabled && !isPendingRequest,
    draftKey,
  );
  const editPreview = useLinkPreviewDraft(
    editTarget ? editDraft : "",
    linkPreviewsEnabled && !!editTarget,
    editTarget?.id ?? null,
  );
  const sendMessage = useSendMessage(conversationId, kind);
  const retryMessage = useRetryMessage(conversationId, kind);
  const discardUnsent = useDiscardUnsent(conversationId, kind);
  const ingest = useIngestConversation();
  const toggleReaction = useToggleReaction(conversationId, kind);
  const editMessage = useEditMessage(conversationId, kind);
  const deleteMessage = useDeleteMessage(conversationId, kind);

  // Foreground realtime; the group room is named by group_id, a DM's by its id.
  const groupId =
    props.groupId ??
    (kind === "channel" ? appStore.selectedGroupId ?? undefined : undefined);
  // A secret channel (#2555) is its own MLS group: its typing and live events ride its own room.
  const { data: listedGroups } = useUserGroupsWithChannels();
  const listedChannel = useMemo(
    () =>
      kind === "channel" && conversationId
        ? listedGroups?.find((g) => g.id === groupId)?.channels.find((c) => c.id === conversationId) ?? null
        : null,
    [kind, conversationId, groupId, listedGroups],
  );
  const secretChannel = isSecretChannel(listedChannel);
  const { data: secretMembers } = useSecretChannelMembers(secretChannel ? conversationId : null);
  const roomName = conversationRoomName(kind, conversationId, groupId, listedChannel);
  useConversationRealtime(conversationId, kind, roomName);
  const typing = useTypingPublisher(conversationId, kind, roomName);
  // #2018: the group's Apps' slash commands, and why a send was held back.
  const { data: groupCommands } = useGroupCommands(kind === "channel" ? groupId ?? null : null);
  const sendCommandRequest = useSendCommandRequest();
  const [commandNotice, setCommandNotice] = useState<string | null>(null);

  const onChangeDraft = useCallback(
    (text: string) => {
      setDraft(text);
      setCommandNotice(null);
      typing.notify(text);
    },
    [typing],
  );

  // Contextual notification permission: asked on first conversation open, never at login.
  useEffect(() => {
    const uid = currentUser?.id;
    if (!uid) {
      return;
    }
    void ensurePushRegistration(uid);
  }, [currentUser?.id]);

  useFocusEffect(
    useCallback(() => {
      if (conversationId && kind) {
        void ingest(conversationId, kind);
      }
    }, [conversationId, kind, ingest]),
  );

  // #2469: shown from the store while the DS was out of reach; once it answers again, catch up.
  const dsOffline = useDsOffline();
  const wasOffline = useRef(dsOffline);
  useEffect(() => {
    if (wasOffline.current && !dsOffline && conversationId && kind) {
      void ingest(conversationId, kind);
    }
    wasOffline.current = dsOffline;
  }, [dsOffline, conversationId, kind, ingest]);

  // Unread (#1422): on screen it never badges; the cursor advances on arrival and on leaving.
  useFocusEffect(
    useCallback(() => {
      if (!conversationId) {
        return;
      }
      appStore.setOpenConversationId(conversationId);
      markConversationRead(conversationId);
      return () => {
        appStore.clearOpenConversationId(conversationId);
        markConversationRead(conversationId);
      };
    }, [conversationId]),
  );

  // #2125: new messages are followed only from the bottom (or after the reader's own send).
  // Scrolled up, nothing moves and "N new messages" counts what landed; the first load, an
  // older page and a stub swapping for its stored row never count (lib/chatFollow.ts).
  const listRef = useRef<FlatList<ChatListItem>>(null);
  const newestId = messages[0]?.id;
  const reduceMotion = useReduceMotion();
  const reduceMotionRef = useRef(reduceMotion);
  reduceMotionRef.current = reduceMotion;
  const logKey = `${kind}:${conversationId}`;
  const atBottomRef = useRef(true);
  const [atBottom, setAtBottom] = useState(true);
  const [unseen, setUnseen] = useState(0);
  const shownIds = useMemo(() => messages.map((m) => m.id), [messages]);
  const prevLog = useRef<{ key: string; ids: readonly string[] } | null>(null);
  const selfId = currentUser?.id;
  const arrivals = useMemo(() => {
    const prev = prevLog.current?.key === logKey ? prevLog.current.ids : null;
    const own = new Set(messages.filter((m) => m.sender_id === selfId).map((m) => m.id));
    return classifyArrivals({
      prev,
      next: shownIds,
      atBottom: atBottomRef.current,
      isOwn: (id) => own.has(id),
    });
    // `messages` moves with `shownIds`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shownIds, logKey, selfId]);
  // A row rises once: scrolled away and back, it remounts still.
  const risen = useRef(new Set<string>());
  const rising = useMemo(() => new Set(arrivals.rise), [arrivals]);
  useEffect(() => {
    prevLog.current = { key: logKey, ids: shownIds };
    for (const id of arrivals.rise) {
      risen.current.add(id);
    }
    if (arrivals.unseen > 0) {
      setUnseen((n) => n + arrivals.unseen);
    }
    if (arrivals.follow) {
      requestAnimationFrame(() => {
        listRef.current?.scrollToOffset({ offset: 0, animated: !reduceMotionRef.current });
      });
    }
  }, [arrivals, logKey, shownIds]);
  // Another conversation starts at its newest message with nothing counted.
  useEffect(() => {
    atBottomRef.current = true;
    setAtBottom(true);
    setUnseen(0);
    risen.current = new Set();
  }, [logKey]);
  const onScroll = useCallback((e: NativeSyntheticEvent<NativeScrollEvent>) => {
    // Inverted: the offset is the distance from the newest message.
    const near = isNearBottom(distanceFromBottom(e.nativeEvent.contentOffset.y, true));
    atBottomRef.current = near;
    setAtBottom(near);
    if (near) {
      setUnseen(0);
    }
  }, []);
  const goToNewest = useCallback(() => {
    setUnseen(0);
    listRef.current?.scrollToOffset({ offset: 0, animated: !reduceMotionRef.current });
  }, []);
  const riseIn = reduceMotion ? REDUCED_FADE_IN : RISE_INVERTED;

  // Loading → the log: it fades in where the loading line was (#2125). The list's own static
  // opacity still hides it until its pills are known (#2115); this only softens the reveal.
  const reveal = useSharedValue(listRevealed ? 1 : 0);
  const [revealSettled, setRevealSettled] = useState(listRevealed);
  useEffect(() => {
    if (!listRevealed) {
      cancelAnimation(reveal);
      reveal.value = 0;
      setRevealSettled(false);
      return;
    }
    reveal.value = withTiming(
      1,
      reduceMotionRef.current ? { ...BASE_TIMING, duration: MOTION.fastMs } : BASE_TIMING,
    );
    // Then a plain static style: visibility never rests on Reanimated.
    const timer = setTimeout(() => setRevealSettled(true), MOTION.slowMs + 60);
    return () => clearTimeout(timer);
  }, [listRevealed, reveal]);
  const revealStyle = useAnimatedStyle(() => ({ opacity: reveal.value }));

  useEffect(() => {
    if (!conversationId || !newestId) {
      return;
    }
    // #2056: only while the user is looking; a background ingest leaves it unread.
    if (!readsOnArrival(appStore.openConversationId, conversationId, AppState.currentState)) {
      return;
    }
    markConversationRead(conversationId);
  }, [conversationId, newestId]);

  // #2056: what arrived while the app was in the background is read on coming back to this chat.
  useEffect(() => {
    if (!conversationId) {
      return;
    }
    let previous = AppState.currentState;
    const sub = AppState.addEventListener("change", (next) => {
      const resumed = resumedToForeground(previous, next);
      previous = next;
      if (resumed && readsOnArrival(appStore.openConversationId, conversationId, next)) {
        markConversationRead(conversationId);
      }
    });
    return () => sub.remove();
  }, [conversationId]);

  // The iPad pane stays mounted across conversations: a reply must not outlive its own.
  useEffect(() => {
    setReplyTarget(null);
    setHighlightId(null);
  }, [conversationId]);

  const startReply = useCallback((m: Message) => {
    setEditTarget(null);
    setEditDraft("");
    setReplyTarget(m);
    setComposerFocus((n) => n + 1);
  }, []);

  // The composer hands over its text at the tap (#2099); true = the composer was cleared.
  const onSend = (typed: string): boolean => {
    const text = outgoingText(typed);
    if (!text && pendingAttachments.length === 0) {
      return false;
    }
    // A command is an ordinary message, except a shared name without its bot (not sent) and a
    // `request` command (sealed to the bot, never posted).
    const channelId = kind === "channel" ? conversationId ?? null : null;
    const routed = classifyCommandSend(text, groupCommands ?? [], channelId);
    if (routed.kind === "ambiguous") {
      setCommandNotice(t("common:composer.commandAmbiguous", { command: routed.name }));
      return false;
    }
    if (routed.kind === "request") {
      if (!groupId || !channelId || sendCommandRequest.isPending) {
        return false;
      }
      setCommandNotice(null);
      sendCommandRequest.mutate(
        { groupId, channelId, command: routed.command, args: routed.args },
        {
          onSuccess: () => {
            setDraft("");
            typing.stop();
          },
          onError: (err) => {
            const message = err instanceof Error ? err.message : String(err);
            setCommandNotice(
              message.includes(BOT_REQUESTS_UNAVAILABLE)
                ? t("common:composer.commandRequestUnavailable")
                : t("common:composer.commandRequestFailed"),
            );
          },
        },
      );
      return false;
    }
    // Never waits for a fetch still running: the message goes without it.
    const linkPreview = composerPreview.takeForSend(text);
    setDraft("");
    typing.stop();
    setPendingAttachments([]);
    setReplyTarget(null);
    const perfAction = replyTarget ? "reply" : "send";
    perfTap(perfAction, [{ kind: "rowText", text }]);
    sendMessage.mutate(
      {
        content: text,
        attachments: pendingAttachments,
        // The core's id: a reply to a message still being sent names its stub's outboxId (#2141).
        replyToId: replyTarget ? replyTarget.outboxId ?? replyTarget.id : undefined,
        linkPreview,
      },
      { onSettled: () => perfConfirmed(perfAction) },
    );
    return true;
  };

  const onAttach = useCallback(async () => {
    const result = await ImagePicker.launchImageLibraryAsync({
      mediaTypes: ["images", "videos"],
      allowsMultipleSelection: true,
      quality: 1,
      ...COMPATIBLE_PICK,
    });
    if (result.canceled) {
      return;
    }
    const picked = pickedFromAssets(result.assets, Date.now());
    setPendingAttachments((prev) => [...prev, ...picked]);
  }, []);

  // The bar closes on submit (#2141): the core stores the edit before it posts (#1555), so a
  // stored edit that then fails is labelled on its row. Only one the core never stored brings
  // the bar back, with the text as typed.
  const editTargetRef = useRef(editTarget);
  // Ids ready before the first tap (#2141).
  useEffect(() => {
    messageIdPool.fill();
  }, []);
  editTargetRef.current = editTarget;
  const onSaveEdit = () => {
    const text = outgoingText(editDraft);
    if (!text || !editTarget) {
      return;
    }
    const target = editTarget;
    perfTap("edit", [{ kind: "rowText", text }, { kind: "editClosed" }]);
    setEditTarget(null);
    setEditDraft("");
    editMessage.mutate(
      // The core's id (#2141): a pending row's stub is named `pending-…`.
      { messageId: target.outboxId ?? target.id, newContent: text, linkPreview: editPreview.takeForSend(text) },
      {
        onSettled: () => perfConfirmed("edit"),
        onError: async () => {
          if (!conversationId || !kind) {
            return;
          }
          const key = messageQueryKeys.conversation(conversationId, kind);
          await queryClient.refetchQueries({ queryKey: key });
          const stored = queryClient
            .getQueryData<MessagesData>(key)
            ?.pages.some((p) => p.messages.some((m) => m.id === (target.outboxId ?? target.id) && m.edit_unsent));
          if (stored || editTargetRef.current) {
            return;
          }
          setEditDraft(text);
          setEditTarget(target);
        },
      },
    );
  };

  const { data: threadSummaries } = useThreadSummaries(conversationId);

  // Mention candidates come from the visible roster only (#886).
  const { data: usableEmoji } = useUsableEmoji();
  const mentionCandidates = useMentionCandidates(
    kind,
    conversationId,
    groupId ?? null,
  );
  const savedIds = useSavedMessageIds();
  const toggleSaved = useToggleSavedMessage();
  const pinnedIds = usePinnedMessageIds(conversationId);
  const togglePin = useTogglePinnedMessage();
  // #2141: the commits that show a pin and a closed edit bar (perf builds only).
  useLayoutEffect(() => {
    if (PERF_MARKS) {
      perfPinnedShown(pinnedIds);
    }
  }, [pinnedIds]);
  const editOpen = !!editTarget;
  useLayoutEffect(() => {
    if (PERF_MARKS && !editOpen) {
      perfEditClosed();
    }
  }, [editOpen]);

  // #897: copy is VERIFIED — a thrown write reads as failure.
  const copyToClipboard = useCallback(async (text: string) => {
    let copied = false;
    try {
      copied = await Clipboard.setStringAsync(text);
    } catch {
      copied = false;
    }
    haptic(copied ? "success" : "error");
    return copied;
  }, []);

  // How a body draws (mentions, aliases, bots); the pinned list draws pins the same way (#2127).
  const {
    mentionNames,
    selfName,
    mentionLabels: aliasMentionLabels,
    botMentions,
    selfRoles,
    memberMentionNames,
    adminIds,
  } = useMessageBodyContext(kind, conversationId, groupId ?? null);

  // Inverted-list items, newest first; an unchanged row keeps its item (lib/chatItems.ts).
  const items = useMemo(
    () => buildChatItems(messages, keyChangeNotices ?? [], !!hasNextPage, DAY_LABELS),
    [messages, keyChangeNotices, hasNextPage],
  );

  const repliedTo = useMemo(() => replyTargets(messages), [messages]);

  // Only loaded messages are reachable; an unloaded quote is not pressable.
  const highlightTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(
    () => () => {
      if (highlightTimer.current) {
        clearTimeout(highlightTimer.current);
      }
    },
    [],
  );
  const scrollToMessage = useCallback(
    (messageId: string) => {
      const index = items.findIndex((i) => i.type === "msg" && (i.message.id === messageId || i.key === messageId));
      if (index < 0) {
        return;
      }
      listRef.current?.scrollToIndex({ index, animated: true, viewPosition: 0.5 });
      setHighlightId(messageId);
      if (highlightTimer.current) {
        clearTimeout(highlightTimer.current);
      }
      highlightTimer.current = setTimeout(() => setHighlightId(null), 1400);
    },
    [items],
  );
  // Unmeasured rows: get near by average height, then aim again.
  const onScrollToIndexFailed = useCallback(
    (info: { index: number; averageItemLength: number }) => {
      listRef.current?.scrollToOffset({
        offset: info.averageItemLength * info.index,
        animated: false,
      });
      setTimeout(() => {
        listRef.current?.scrollToIndex({
          index: info.index,
          animated: true,
          viewPosition: 0.5,
        });
      }, 120);
    },
    [],
  );

  // A jump queued by pins, Saved or a permalink: page back until rendered, then claim it.
  const jumpConversationId = messageJumpStore.conversationId;
  const jumpMessageId = messageJumpStore.messageId;
  const pageCount = data?.pages.length ?? 0;
  useEffect(() => {
    if (!jumpMessageId || jumpConversationId !== conversationId) {
      return;
    }
    const step = nextJumpStep({
      index: items.findIndex((i) => i.type === "msg" && (i.message.id === jumpMessageId || i.key === jumpMessageId)),
      loaded: messages.some((m) => m.id === jumpMessageId),
      isLoading,
      isFetchingNextPage,
      hasNextPage: !!hasNextPage,
      pageCount,
    });
    if (step.kind === "scroll") {
      messageJumpStore.claim(jumpMessageId);
      // Next frame: a just-rendered row has no layout yet.
      requestAnimationFrame(() => scrollToMessage(jumpMessageId));
    } else if (step.kind === "loadOlder") {
      void fetchNextPage();
    } else if (step.kind === "giveUp") {
      messageJumpStore.reset();
    }
  }, [
    jumpConversationId,
    jumpMessageId,
    conversationId,
    items,
    messages,
    isLoading,
    isFetchingNextPage,
    hasNextPage,
    pageCount,
    fetchNextPage,
    scrollToMessage,
  ]);

  const onEndReached = useCallback(() => {
    if (hasNextPage && !isFetchingNextPage) {
      void fetchNextPage();
    }
  }, [hasNextPage, isFetchingNextPage, fetchNextPage]);

  const reactWithEmoji = useCallback(
    (messageId: string, emoji: string) => {
      const existing = reactionsByMessage
        ?.get(messageId)
        ?.find((reaction) => reaction.emoji === emoji);
      const reacted = currentUser
        ? existing?.user_ids.includes(currentUser.id) ?? false
        : false;
      if (!reacted) {
        perfTap("react", [{ kind: "reacted", id: messageId, emoji }]);
      }
      toggleReaction.mutate(
        {
          messageId,
          emoji,
          mode: reacted ? "remove" : "add",
        },
        { onSettled: () => perfConfirmed("react") },
      );
    },
    [reactionsByMessage, currentUser, toggleReaction],
  );

  // The two-pane layout embeds this view without a channel name.
  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const group = useMemo(
    () =>
      kind === "channel" && groupId
        ? groupsWithChannels?.find((g) => g.id === groupId) ?? null
        : null,
    [kind, groupId, groupsWithChannels],
  );
  const channelName = useMemo(
    () => group?.channels.find((c) => c.id === conversationId)?.name ?? null,
    [group, conversationId],
  );
  const { data: groupMembers } = useGroupMembers(
    kind === "channel" ? groupId ?? null : null,
  );
  // When this user joined the group: a quoted original from before then never reaches them.
  const viewerJoinedAtMs = useMemo(() => {
    const me = (groupMembers ?? []).find((m) => m.user_id === currentUser?.id);
    const ms = me ? Date.parse(me.joined_at) : NaN;
    return Number.isFinite(ms) ? ms : null;
  }, [groupMembers, currentUser?.id]);
  // The "new" member tag (#1506), same rule as desktop (`lib/newMember.ts`).
  const newMemberJoinMs = useMemo(
    () => newMemberJoins(groupMembers ?? [], group?.owner_id),
    [groupMembers, group?.owner_id],
  );

  // Discord claims (#2465): a claimed Discord author's forwarded messages show as the member.
  const { data: discordClaims } = useDiscordClaims(kind === "channel" ? groupId ?? null : null);

  // Bots (#1182): the roster says who is one; their rows and mentions carry the Bot badge.
  const botSenders = useMemo(() => botIds(groupMembers ?? []), [groupMembers]);

  // Per-group aliases (#2003): inside a group, people show as it shows them; a DM, by main profile.
  const aliases = useGroupAliases(kind === "channel" ? groupId ?? null : null);
  const groupAuthor = useCallback(
    (senderId: string, senderUsername: string | undefined, senderDisplayName?: string | null) =>
      aliasName(aliases, senderId, authorName(senderId, senderUsername, currentUser, senderDisplayName)),
    [aliases, currentUser],
  );

  // Senders' pictures: the roster already carries every member's key. A member
  // row without the field (the create-group seed) is "not known", never "none".
  const avatarKeyById = useMemo(() => {
    const map = new Map<string, string | null | undefined>();
    for (const m of dmChannel?.members ?? []) {
      map.set(m.user_id, m.avatar_url ?? null);
    }
    for (const m of groupMembers ?? []) {
      map.set(m.user_id, m.avatar_url);
    }
    return map;
  }, [dmChannel, groupMembers]);

  // Who the read-up-to rail shows (#2140): the other person, drawn like their message rows.
  const railPeer = useMemo<(RailPeer & { name: string }) | null>(() => {
    if (!railPeerMember) {
      return null;
    }
    const name =
      groupAuthor(railPeerMember.user_id, railPeerMember.username, railPeerMember.preferred_name) ??
      t("chat:list.unknownAuthor");
    return {
      userId: railPeerMember.user_id,
      avatarKey: avatarKeyById.get(railPeerMember.user_id),
      label: name.slice(0, 2),
      name,
    };
  }, [railPeerMember, groupAuthor, avatarKeyById, t]);
  usePrefetchAvatars(
    useMemo(
      () =>
        [...avatarKeyById].map(([userId, key]) => ({
          userId,
          key,
          aliasKey: aliasAvatar(aliases, userId, null),
        })),
      [avatarKeyById, aliases],
    ),
    40,
  );

  // Reactors' names on the sheet's first frame: loaded senders (covers people who have left),
  // then the roster, whose rows carry display names (#2085), then self. The sheet reads
  // profiles only for whoever this cannot name.
  const reactorRoster = useMemo(() => {
    const map = new Map<string, ReactorProfile>();
    for (const m of messages) {
      if (m.sender_username && !map.has(m.sender_id)) {
        map.set(m.sender_id, { username: m.sender_username, preferred_name: m.sender_display_name });
      }
    }
    for (const m of dmChannel?.members ?? []) {
      map.set(m.user_id, {
        username: m.username || map.get(m.user_id)?.username,
        preferred_name: m.preferred_name ?? null,
        avatar_url: m.avatar_url ?? null,
      });
    }
    for (const m of groupMembers ?? []) {
      map.set(m.user_id, {
        username: m.username || map.get(m.user_id)?.username,
        preferred_name: m.display_name ?? null,
        avatar_url: m.avatar_url ?? null,
      });
    }
    if (currentUser) {
      const prev = map.get(currentUser.id);
      map.set(currentUser.id, {
        ...prev,
        username: currentUser.username || prev?.username,
        preferred_name: currentUser.preferred_name ?? prev?.preferred_name,
      });
    }
    return map;
  }, [messages, dmChannel, groupMembers, currentUser]);

  // Header title: never the raw conversation ULID.
  const peerName = useMemo(() => {
    if (kind !== "dm") {
      return null;
    }
    // #2085: the display name first, from the members (they arrive with the DM) or a message row.
    const peerMsg = messages.find((m) => m.sender_id !== currentUser?.id);
    if (dmPeers.length === 1) {
      const [peer] = dmPeers;
      const fromRow = peerMsg?.sender_id === peer.user_id ? peerMsg : undefined;
      const name =
        peer.preferred_name || fromRow?.sender_display_name || fromRow?.sender_username || peer.username;
      if (name) {
        return name;
      }
    }
    if (peerMsg?.sender_display_name || peerMsg?.sender_username) {
      return peerMsg.sender_display_name || peerMsg.sender_username || null;
    }
    // A DM opened before anyone wrote in it: name it from its members.
    const names = dmPeers.map((p) => p.preferred_name || p.username).filter(Boolean);
    return names.length > 0 ? joinList(...names) : null;
  }, [kind, messages, currentUser?.id, dmPeers]);

  // #2085: a DM's title is the live peer name (display name first), so a rename shows at once;
  // the name the route was opened with is only the first frame's fallback.
  const title =
    (kind === "dm" && peerName) ||
    (displayName && displayName.trim()) ||
    channelName ||
    peerName ||
    (kind === "dm"
      ? t("dms:conversation.fallbackTitle")
      : t("channels:channel.fallbackTitle"));

  // A secret channel (#2555) counts its own members, never the group's.
  const headerMemberCount = secretChannel ? secretMembers?.length : groupMembers?.length;
  const subtitle =
    kind === "channel" && group
      ? headerMemberCount && headerMemberCount > 0
        ? `${group.name} · ${t("group.detail.memberCount", {
            count: headerMemberCount,
          })}`
        : group.name
      : undefined;
  const backTo =
    kind === "dm" ? t("tabs.direct") : group?.name ?? undefined;

  const openThread = useCallback(
    (rootId: string) => {
      if (!conversationId || !kind) {
        return;
      }
      router.push({
        pathname: "/chat/thread",
        params: {
          threadId: rootId,
          id: conversationId,
          kind,
          name: title,
        },
      });
    },
    [conversationId, kind, router, title],
  );

  // #2141: what every row shares, and actions that never change identity, so a keystroke or a
  // toggle re-renders no row but its own (MessageRowItem is memoised).
  const rowCtx = useMemo<RowContext>(
    () => ({
      currentUserId: currentUser?.id,
      // The count indicator is a group DM's (#857); a one-to-one DM has the read-up-to rail (#2140).
      showReceipts: isDm && dmPeers.length > 1,
      peerCount,
      hidePreviews: isPendingRequest,
      author: groupAuthor,
      unknownAuthor: t("chat:list.unknownAuthor"),
      deletedLabel: t("chat:message.deleted"),
      aliases,
      avatarKeyById,
      newMemberJoinMs,
      botSenders,
      botGroup: group?.name,
      botMentions,
      selfRoles,
      mentionNames,
      memberMentionNames,
      adminIds,
      selfName,
      mentionLabels: aliasMentionLabels,
      viewerJoinedAtMs,
      claims: discordClaims,
      members: groupMembers,
    }),
    [
      currentUser?.id,
      isDm,
      dmPeers.length,
      peerCount,
      isPendingRequest,
      groupAuthor,
      t,
      aliases,
      avatarKeyById,
      newMemberJoinMs,
      botSenders,
      group?.name,
      botMentions,
      selfRoles,
      mentionNames,
      memberMentionNames,
      adminIds,
      selfName,
      aliasMentionLabels,
      viewerJoinedAtMs,
      discordClaims,
      groupMembers,
    ],
  );
  const latest = useRef({
    retry: retryMessage.mutate,
    discard: discardUnsent.mutate,
    toggleReaction: toggleReaction.mutate,
    startReply,
    openThread,
    scrollToMessage,
    openMedia,
    router,
    kind,
    groupId,
  });
  latest.current = {
    retry: retryMessage.mutate,
    discard: discardUnsent.mutate,
    toggleReaction: toggleReaction.mutate,
    startReply,
    openThread,
    scrollToMessage,
    openMedia,
    router,
    kind,
    groupId,
  };
  const rowHandlers = useMemo<RowHandlers>(
    () => ({
      onLongPress: (m) => setActionTarget(m),
      onReply: (m) => latest.current.startReply(m),
      onRetry: (outboxId) => latest.current.retry(outboxId),
      onDiscard: (outboxId) => latest.current.discard(outboxId),
      onOpenThread: (rootId) => latest.current.openThread(rootId),
      onToggleReaction: (messageId, emoji, reacted) => {
        if (!reacted) {
          perfTap("react", [{ kind: "reacted", id: messageId, emoji }]);
        }
        latest.current.toggleReaction(
          { messageId, emoji, mode: reacted ? "remove" : "add" },
          { onSettled: () => perfConfirmed("react") },
        );
      },
      onShowReactions: (messageId, emoji) => setWhoTarget({ messageId, emoji }),
      onPressAvatar: (senderId) => {
        const { router: nav, kind: k, groupId: g } = latest.current;
        nav.push({
          pathname: "/user/[id]",
          // In a group, the profile shows the group's view of them (#2003).
          params: k === "channel" && g ? { id: senderId, groupId: g } : { id: senderId },
        });
      },
      onPressReplyQuote: (messageId) => latest.current.scrollToMessage(messageId),
      onOpenAttachment: (attachment) => latest.current.openMedia(attachment),
    }),
    [],
  );

  // What `renderItem` reads, in one object; it moves only when one of these does, never per
  // keystroke (the draft is in none of them).
  const rowView = useMemo<RowView>(
    () => ({
      ctx: rowCtx,
      handlers: rowHandlers,
      reactionsByMessage,
      receiptsByMessage,
      receiptMessageId,
      threadSummaries,
      repliedTo,
      highlightId,
      railPeer,
      readUpToMessageId,
      readUpToLabel: (name) => t("chat:receipts.readUpTo", { name }),
      entering: (id) => (rising.has(id) && !risen.current.has(id) ? riseIn : undefined),
    }),
    [
      rowCtx,
      rowHandlers,
      reactionsByMessage,
      receiptsByMessage,
      receiptMessageId,
      threadSummaries,
      repliedTo,
      highlightId,
      railPeer,
      readUpToMessageId,
      t,
      rising,
      riseIn,
    ],
  );

  const renderItem = useCallback(
    ({ item }: { item: ChatListItem }) => {
      if (item.type === "sep") {
        return <DaySeparator label={item.label} />;
      }
      if (item.type === "keyChange") {
        const label = peerLabel(item.notice.peer_user_id);
        return (
          <KeyChangeNoticeRow
            noticeId={item.notice.id}
            peerLabel={label}
            time={timeLabel(item.at)}
            onVerify={() =>
              router.push({
                pathname: "/dm/safety",
                params: {
                  peerId: item.notice.peer_user_id,
                  ...(label ? { name: label } : {}),
                },
              })
            }
          />
        );
      }
      const m = item.message;
      if (m.undecryptable) {
        return (
          <UndecryptableRow
            messageId={m.id}
            time={timeLabel(m.created_at)}
            count={m.undecryptableCount ?? 1}
            onOpenDiagnostics={() => router.push("/self/diagnostics")}
          />
        );
      }
      // Per-row props only (components/chat/messageRowProps.ts): each row takes its own slice.
      return <MessageRowItem {...messageRowProps(m, item.continued, rowView)} />;
    },
    [router, peerLabel, rowView],
  );
  // `ty.meta` is a new snapshot on a theme change, so the footer follows `themeKey`.
  const listFooter = useMemo(
    () =>
      isFetchingNextPage ? (
        <Text style={[ty.meta, { paddingHorizontal: 16, paddingVertical: 10 }]}>
          {t("chat.loadingOlder")}
        </Text>
      ) : null,
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [isFetchingNextPage, t, themeKey],
  );

  const content = (
    <>
      <Header
        hideBack={embedded}
        backTo={backTo}
        title={title}
        titleTestID="text-chat-title"
        subtitle={subtitle}
        titleIcon={
          kind === "channel" ? (
            secretChannel ? (
              <View testID="icon-chat-secret" accessible accessibilityLabel={t("mobile:secretChannel.a11y")}>
                <Icon.lock size={15} color={semantic.dim} />
              </View>
            ) : (
              <Icon.hash size={15} color={semantic.dim} />
            )
          ) : peerVerified ? (
            // Only while `verified = 1`: a key change clears it and the timeline says why (#1605).
            <View
              testID="icon-dm-verified"
              accessible
              accessibilityLabel={t("dms:list.verified")}
            >
              <Icon.shieldCheck size={15} color={semantic.accent} />
            </View>
          ) : undefined
        }
        // Each action only opens a page or sheet: touch-down (#1529).
        actions={
          <>
            <IconButton
              testID="btn-pins"
              pressIn
              accessibilityLabel={
                kind === "dm"
                  ? t("dms:conversation.pinsLabel")
                  : t("channels:channel.pinsLabel")
              }
              icon={<Icon.pin size={22} color={semantic.text} />}
              onPress={
                conversationId && kind
                  ? () =>
                      router.push({
                        pathname: "/conversation/pins",
                        params: { id: conversationId, kind, name: title },
                      })
                  : undefined
              }
            />
            <IconButton
              testID="btn-members"
              pressIn
              accessibilityLabel={t("nav:panel.ariaLabel")}
              icon={<Icon.users size={22} color={semantic.text} />}
              onPress={
                conversationId && kind
                  ? () =>
                      router.push({
                        pathname: "/conversation/info",
                        params: {
                          id: conversationId,
                          kind,
                          name: title,
                          ...(groupId ? { groupId } : {}),
                        },
                      })
                  : undefined
              }
            />
            <IconButton
              testID="btn-chat-menu"
              pressIn
              accessibilityLabel={t("common:actions.moreOptions")}
              icon={<Icon.more size={22} color={semantic.text} />}
              onPress={() => {
                if (!conversationId) {
                  return;
                }
                if (kind === "dm") {
                  router.push({
                    pathname: "/dm/info",
                    params: { id: conversationId },
                  });
                  return;
                }
                if (kind === "channel") {
                  setMenuOpen(true);
                }
              }}
            />
          </>
        }
      />
      {/* Embedded beside a list, the list column already says it (#2469). */}
      {embedded ? null : <OfflineNotice testID="offline-notice-chat" />}
      {isLoading && messages.length === 0 ? (
        <Text
          style={[
            ty.secondary,
            { color: semantic.muted, paddingHorizontal: 16, paddingTop: 12 },
          ]}
        >
          {t("chat.loading")}
        </Text>
      ) : null}
      {isError ? (
        <Text
          accessibilityRole="alert"
          style={[
            ty.secondary,
            { color: semantic.danger, paddingHorizontal: 16, paddingTop: 12 },
          ]}
        >
          {t("chat.loadFailed")}
        </Text>
      ) : null}
      {!isLoading && !isError && items.length === 0 ? (
        // Fades in where the loading line was (#2125).
        <Animated.View entering={reduceMotion ? REDUCED_FADE_IN : CONTENT_FADE_IN}>
          <EmptyState testID="chat-empty" icon="messageCircle">
            {t("chat:list.empty")}
          </EmptyState>
        </Animated.View>
      ) : null}
      <Animated.View style={[{ flex: 1 }, revealStyle, revealSettled ? REVEALED : null]}>
      <ReadRailProvider
        conversationKey={logKey}
        raisedKey={readUpToMessageId ? items.find((i) => i.type === "msg" && i.message.id === readUpToMessageId)?.key ?? null : null}
      >
      <FlatList
        ref={listRef}
        testID="list-messages"
        inverted
        // Not the default "never", whose scroll view takes every touch while the keyboard is up,
        // so a long press did nothing until it was dismissed (#1859). Rows dismiss it themselves.
        keyboardShouldPersistTaps="handled"
        data={items}
        keyExtractor={chatItemKey}
        renderItem={renderItem}
        // Memoises the list's cell renderer on renderItem (#2168): without it every list render
        // hands each cell a new renderer, so every cell re-renders.
        strictMode
        CellRendererComponent={railPeer ? ReadRailCell : undefined}
        extraData={themeKey}
        style={listRevealed ? LIST_SHOWN : LIST_HIDDEN}
        contentContainerStyle={LIST_CONTENT}
        // With `inverted`, the "end" is the visual top (the oldest loaded message).
        onEndReached={onEndReached}
        onEndReachedThreshold={0.4}
        onScroll={onScroll}
        scrollEventThrottle={32}
        maintainVisibleContentPosition={atBottom ? undefined : HOLD_POSITION}
        onScrollToIndexFailed={onScrollToIndexFailed}
        viewabilityConfigCallbackPairs={viewabilityConfigCallbackPairs}
        ListFooterComponent={listFooter}
      />
      </ReadRailProvider>
      {unseen > 0 && !atBottom ? <NewMessagesButton count={unseen} onPress={goToNewest} /> : null}
      {PERF_MARKS ? <PerfSummary /> : null}
      </Animated.View>
      {/* A failed send is told on its own row (UnsentActions), never as a raw error here. */}

      {editTarget ? (
        <EditBar
          draft={editDraft}
          onChangeDraft={setEditDraft}
          onCancel={() => {
            setEditTarget(null);
            setEditDraft("");
          }}
          onSave={onSaveEdit}
          savePending={editMessage.isPending}
          linkPreview={
            <ComposerLinkPreview state={editPreview.state} onRemove={editPreview.remove} />
          }
        />
      ) : (
        <>
          {replyTarget ? (
            <ReplyBar
              name={
                forwardedAuthorName(replyTarget) ??
                groupAuthor(replyTarget.sender_id, replyTarget.sender_username, replyTarget.sender_display_name) ??
                t("chat:list.unknownAuthor")
              }
              snippet={replySnippet(replyTarget) || t("chat:message.undecryptable.title")}
              onPressQuote={() => scrollToMessage(replyTarget.id)}
              onDismiss={() => setReplyTarget(null)}
            />
          ) : null}
          <TypingIndicator
            channelId={kind === "channel" ? conversationId : null}
            conversationId={kind === "dm" ? conversationId : null}
            groupId={kind === "channel" ? groupId ?? null : null}
          />
          <Composer
            focusRequest={composerFocus}
            draft={draft}
            onChangeDraft={onChangeDraft}
            onSend={onSend}
            editable={!!kind && !!conversationId}
            mentionCandidates={mentionCandidates}
            commands={kind === "channel" ? groupCommands : undefined}
            channelId={kind === "channel" ? conversationId ?? null : null}
            commandNotice={commandNotice}
            sendPending={sendCommandRequest.isPending}
            customEmoji={usableEmoji}
            onAttach={() => void onAttach()}
            pendingAttachments={pendingAttachments}
            onRemoveAttachment={(id) =>
              setPendingAttachments((prev) => prev.filter((a) => a.id !== id))
            }
            onChangeAttachment={(id, patch) =>
              setPendingAttachments((prev) => prev.map((a) => (a.id === id ? { ...a, ...patch } : a)))
            }
            canSendEmptyText={pendingAttachments.length > 0}
            linkPreview={
              <ComposerLinkPreview
                state={composerPreview.state}
                onRemove={composerPreview.remove}
              />
            }
          />
        </>
      )}

      {actionTarget ? (
        <MessageActionsSheet
          target={actionTarget}
          quoteName={
            (() => {
              const claimant = claimedMember(actionTarget.origin, discordClaims, groupMembers);
              return claimant
                ? groupAuthor(claimant.user_id, claimant.username ?? undefined, claimant.display_name)
                : null;
            })() ??
            forwardedAuthorName(actionTarget) ??
            groupAuthor(actionTarget.sender_id, actionTarget.sender_username, actionTarget.sender_display_name) ??
            t("chat:list.unknownAuthor")
          }
          quoteTime={rowTimeLabel(actionTarget)}
          forwardedNote={
            actionTarget.origin
              ? [
                  // Brought in by a group's move (#1180), or forwarded or imported by a Pollis account.
                  isMovedIn(actionTarget)
                    ? t("import:move.label.via", {
                        ...originLabels(actionTarget.origin),
                        time: timeLabel(actionTarget.created_at),
                      })
                    : t(`chat:${originViaKey(actionTarget.origin)}`, {
                        ...originLabels(actionTarget.origin),
                        bot:
                          groupAuthor(actionTarget.sender_id, actionTarget.sender_username, actionTarget.sender_display_name) ??
                          t("chat:list.unknownAuthor"),
                        time: timeLabel(actionTarget.created_at),
                      }),
                  // Claimed (#2465): the row shows the member; say who it was on Discord.
                  ...(claimedMember(actionTarget.origin, discordClaims, groupMembers)
                    ? [
                        t("chat:discordClaim.claimedAs", {
                          ...originLabels(actionTarget.origin),
                          name: actionTarget.origin.author_name,
                        }),
                      ]
                    : []),
                  ...(actionTarget.origin.author_username
                    ? [
                        t("chat:forwarded.handle", {
                          ...originLabels(actionTarget.origin),
                          username: actionTarget.origin.author_username,
                        }),
                      ]
                    : []),
                ]
              : undefined
          }
          isOwn={actionTarget.sender_id === currentUser?.id}
          pending={!!actionTarget.pending}
          isSaved={savedIds.has(actionTarget.id)}
          onToggleSave={() => {
            toggleSaved.mutate(actionTarget.id);
            setActionTarget(null);
          }}
          isPinned={pinnedIds.has(actionTarget.id)}
          onTogglePin={
            conversationId
              ? () => {
                  if (!pinnedIds.has(actionTarget.id)) {
                    perfTap("pin", [{ kind: "pinned", id: actionTarget.id }]);
                  }
                  togglePin.mutate(
                    {
                      conversationId,
                      messageId: actionTarget.id,
                      isPinned: pinnedIds.has(actionTarget.id),
                      source: {
                        content: actionTarget.content,
                        sender_id: actionTarget.sender_id,
                        sender_username: actionTarget.sender_username,
                        sender_display_name: actionTarget.sender_display_name,
                        sent_at: new Date(actionTarget.created_at).toISOString(),
                        origin: actionTarget.origin ?? null,
                      },
                    },
                    { onSettled: () => perfConfirmed("pin") },
                  );
                  setActionTarget(null);
                }
              : undefined
          }
          onCopyText={() => copyToClipboard(actionTarget.content)}
          onCopyLink={() =>
            copyToClipboard(
              formatMessagePermalink(
                actionTarget.conversation_id,
                actionTarget.id,
              ),
            )
          }
          onReact={(emoji) => {
            reactWithEmoji(actionTarget.id, emoji);
            setActionTarget(null);
          }}
          onOpenPicker={() => {
            const m = actionTarget;
            setActionTarget(null);
            // iOS refuses to present a Modal over one still going away.
            afterSheetClose(() => setPickerTarget(m));
          }}
          onReply={() => {
            const m = actionTarget;
            setActionTarget(null);
            afterSheetClose(() => startReply(m));
          }}
          onReplyInThread={() => {
            const rootId = actionTarget.id;
            setActionTarget(null);
            afterSheetClose(() => openThread(rootId));
          }}
          onEdit={() => {
            setReplyTarget(null);
            setEditTarget(actionTarget);
            setEditDraft(actionTarget.content);
            setActionTarget(null);
          }}
          onDelete={() => {
            // Deleting a message still being sent is discarding it (#2141): it reaches nobody.
            if (actionTarget.pending) {
              discardUnsent.mutate(actionTarget.outboxId ?? actionTarget.id);
              setActionTarget(null);
              return;
            }
            perfTap("delete", [{ kind: "rowDeleted", id: actionTarget.id }]);
            deleteMessage.mutate(actionTarget.id, {
              onSettled: () => perfConfirmed("delete"),
              // The row came back (the hook's rollback); say why above the composer (#2141).
              onError: () => setCommandNotice(t("nav:deleteMessage.failed")),
            });
            setActionTarget(null);
          }}
          onReport={() => {
            const m = actionTarget;
            setActionTarget(null);
            afterSheetClose(() =>
              router.push({
                pathname: "/report",
                params: { userId: m.sender_id, conversationId: m.conversation_id, messageId: m.id },
              }),
            );
          }}
          onClaim={
            kind === "channel" && groupId && canClaim(actionTarget.origin, discordClaims, currentUser?.id)
              ? () => {
                  const m = actionTarget;
                  setActionTarget(null);
                  afterSheetClose(() =>
                    router.push({
                      pathname: "/group/discord-claims",
                      params: {
                        groupId,
                        channel: m.conversation_id,
                        ...(m.origin ? { author: m.origin.author_id } : {}),
                      },
                    }),
                  );
                }
              : undefined
          }
          onClose={() => setActionTarget(null)}
        />
      ) : null}

      {whoTarget ? (
        <ReactionBreakdownSheet
          messageId={whoTarget.messageId}
          reactions={reactionsByMessage?.get(whoTarget.messageId) ?? []}
          initialEmoji={whoTarget.emoji}
          selfId={currentUser?.id}
          roster={reactorRoster}
          onOpenProfile={(userId) =>
            router.push({ pathname: "/user/[id]", params: { id: userId } })
          }
          onClose={closeWho}
        />
      ) : null}

      {pickerTarget ? (
        <EmojiPickerSheet
          onSelect={(emoji) => {
            reactWithEmoji(pickerTarget.id, emoji);
            setPickerTarget(null);
          }}
          onClose={() => setPickerTarget(null)}
        />
      ) : null}

      {menuOpen && conversationId ? (
        <ChannelMenuSheet
          title={title}
          channelId={conversationId}
          secret={secretChannel}
          onInfo={() => {
            setMenuOpen(false);
            afterSheetClose(() =>
              router.push({
                pathname: "/conversation/info",
                params: { id: conversationId, kind: "channel", name: title, ...(groupId ? { groupId } : {}) },
              }),
            );
          }}
          onGroupSettings={
            groupId
              ? () => {
                  setMenuOpen(false);
                  afterSheetClose(() =>
                    router.push({
                      pathname: "/group/settings",
                      params: { groupId },
                    }),
                  );
                }
              : undefined
          }
          onClose={() => setMenuOpen(false)}
        />
      ) : null}
    </>
  );

  // Embedded: a plain View avoids double-insetting; it keeps the `screen-chat` id for e2e.
  return embedded ? (
    <View testID="screen-chat" style={{ flex: 1, backgroundColor: semantic.bg }}>
      {content}
    </View>
  ) : (
    <Screen testID="screen-chat" wide>
      {content}
    </Screen>
  );
}

export const ChatView = observer(TextChat);

// Regular width never shows a conversation full screen: select it in its tab instead.
function ChatRedirect() {
  const router = useRouter();
  const params = useLocalSearchParams<{ id?: string; kind?: string; name?: string }>();
  const { data: groups, isLoading } = useUserGroupsWithChannels();
  const id = typeof params.id === "string" ? params.id : null;
  const kind = params.kind === "dm" ? "dm" : "channel";
  useEffect(() => {
    if (!id) {
      router.dismissTo("/(tabs)/groups" as Href);
      return;
    }
    if (kind === "channel" && isLoading) {
      return;
    }
    const groupId =
      kind === "channel"
        ? groups?.find((g) => g.channels.some((c) => c.id === id))?.id ??
          appStore.selectedGroupId
        : null;
    router.dismissTo(selectConversation({ id, kind }, groupId) as Href);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id, kind, isLoading]);
  return <Screen testID="screen-chat-redirect" wide>{null}</Screen>;
}

function ChatRoute() {
  useThemeRerender();
  const regular = useIsRegular();
  return regular ? <ChatRedirect /> : <ChatView />;
}

export default observer(ChatRoute);
