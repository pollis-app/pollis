import { useEffect, useMemo, useRef } from "react";
import { useQuery, useMutation, useQueryClient } from "@tanstack/react-query";
import { invoke } from "../../bridge";
import { appStore } from "../../stores/appStore";
import { unreadQueryKeys } from "./useUnread";
import { noteDsRead, useDsOffline } from "./useDsStatus";
import { useObserver } from "mobx-react-lite";
import type {
  Message,
  DMConversation,
  LinkPreviewDraft,
  Reaction,
} from "../../types";
import type { OutgoingAttachment } from "../../utils/attachmentEnvelope";
import {
  carryStubs,
  mapOutboxRows,
  settleSend,
  withoutOutboxRows,
} from "../../utils/pendingMessages";
import { activityMs, bumpActivity } from "../../utils/dmActivity";
import { createMessageIdPool } from "../../utils/messageIds";
import { shareMessagePage, type MessagePageData } from "../../utils/messageSharing";
import {
  optimisticLinkPreview,
  transformChannelMessage,
  transformMessage,
  type RawChannelMessage,
  type RawMessage,
} from "../../utils/messageTransform";
import { applyLocalChanges, restoreRow, type LocalChange } from "../../utils/pendingMessages";
import {
  prefetchReactions,
  reactableIds,
  REACTIONS_REVEAL_WAIT_MS,
  reactionQueryKeys,
  settleWithin,
} from "./reactionPrefetch";

// Last background ingest per conversation, to debounce channel switching (realtime writes it too).
const lastIngestAt = new Map<string, number>();
const INGEST_DEBOUNCE_MS = 5_000;

function shouldIngest(conversationId: string): boolean {
  const last = lastIngestAt.get(conversationId);
  // Never ingested here: go. (Defaulting to 0 skipped every open in the first 5 s after launch.)
  return last === undefined || performance.now() - last >= INGEST_DEBOUNCE_MS;
}

export function markIngested(conversationId: string): void {
  lastIngestAt.set(conversationId, performance.now());
}

/** Let every conversation ingest again at once: the DS may be back (#2469). */
export function resetIngestDebounce(): void {
  lastIngestAt.clear();
}

export const messageQueryKeys = {
  all: ["messages"] as const,
  channel: (channelId: string | null) => ["messages", "channel", channelId] as const,
  conversation: (conversationId: string | null) => ["messages", "conversation", conversationId] as const,
  dmConversations: (userId: string | null) => ["dm-conversations", userId] as const,
  thread: (threadId: string | null) => ["messages", "thread", threadId] as const,
  /** Prefix covering every open thread — neither `channel` nor `conversation` reaches it. */
  threads: ["messages", "thread"] as const,
  threadSummaries: (conversationId: string | null) =>
    ["messages", "thread-summaries", conversationId] as const,
};

// The transform moved to utils (#2167); importers keep reaching it here.
export {
  linkPreviewFromWire,
  optimisticLinkPreview,
  parseContent,
  transformChannelMessage,
  type RawChannelMessage,
} from "../../utils/messageTransform";

// Rows of the live page shared by id (#2167); frozen in development so an in-place write throws.
const sharePage = shareMessagePage(import.meta.env.DEV);

export const lastMessageQueryKeys = {
  all: ["last-message"] as const,
  // One entry per SET of conversations (#874); invalidate via `all`.
  batch: (conversationIds: string[]) =>
    ["last-message", "batch", conversationIds.join(",")] as const,
};

/** Mirror of `pollis_core::commands::messages::OutboxReport`. */
type OutboxReport = {
  delivered: string[];
  failed: string[];
  edits_delivered: string[];
  edits_failed: string[];
};

type MessagePage = {
  messages: RawChannelMessage[];
  next_cursor: { sent_at: string; id: string } | null;
};

type RawDmChannel = {
  id: string;
  created_by: string;
  created_at: string;
  /** Newest local message's `sent_at`, else `created_at` (#1838); the list arrives sorted by it. */
  last_activity_at: string;
  /** `preferred_name` (#2085): the display name, with the row. */
  members: Array<{ user_id: string; username?: string; preferred_name?: string | null; avatar_url?: string; added_by: string; added_at: string }>;
};

type MessagesQueryResult = MessagePageData;

export function useMessages(channelId: string | null, conversationId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);
  const queryClient = useQueryClient();
  const isChannel = !!channelId;
  const queryKey = isChannel
    ? messageQueryKeys.channel(channelId)
    : messageQueryKeys.conversation(conversationId);
  const targetId = channelId ?? conversationId;

  const query = useQuery({
    queryKey,
    queryFn: async (): Promise<MessagesQueryResult> => {
      // Stubs for sends the store doesn't hold survive the refetch (#1335).
      const cached = queryClient.getQueryData<MessagesQueryResult>(queryKey);
      const cachedStubs = cached?.messages;
      let page: MessagePage;
      if (isChannel && channelId) {
        page = await invoke<MessagePage>('read_channel_messages', {
          channelId,
          limit: 50,
        });
      } else if (conversationId) {
        page = await invoke<MessagePage>('read_dm_messages', {
          dmChannelId: conversationId,
          limit: 50,
        });
      } else {
        return { messages: [], nextCursor: null };
      }
      // Edits and deletes still in flight stay drawn over what the store holds (#2141).
      const messages = applyLocalChanges(
        carryStubs((page.messages || []).map(transformChannelMessage), cachedStubs),
        localChanges,
      );

      // One reactions read for the page (#2115). A first open waits briefly for it so pills
      // paint with their rows instead of pushing the log down a beat later.
      const seeded = prefetchReactions(queryClient, reactableIds(messages), invoke);
      if (cached === undefined) {
        await settleWithin(seeded, REACTIONS_REVEAL_WAIT_MS);
      }

      return { messages, nextCursor: page.next_cursor ?? null };
    },
    enabled: !!(channelId || conversationId) && !!currentUser,
    staleTime: 1000 * 30,
    structuralSharing: sharePage,
  });

  // Background ingest after the local read, skipped if one just ran. Offline (#2469) the page
  // is the stored history; the ingest runs again when the DS answers once more.
  const dsOffline = useDsOffline();
  const ingestInflight = useRef<string | null>(null);
  useEffect(() => {
    if (!currentUser || !targetId) {
      return;
    }
    if (ingestInflight.current === targetId) {
      return;
    }
    if (!shouldIngest(targetId)) {
      return;
    }
    ingestInflight.current = targetId;
    markIngested(targetId);
    const command = isChannel ? 'ingest_channel_envelopes' : 'ingest_dm_envelopes';
    const args = isChannel
      ? { userId: currentUser.id, channelId: targetId }
      : { userId: currentUser.id, dmChannelId: targetId };
    invoke(command, args)
      .catch((e) => {
        console.warn(`[useMessages] ${command} failed:`, e);
      })
      .finally(() => {
        if (ingestInflight.current === targetId) {
          ingestInflight.current = null;
        }
        queryClient.invalidateQueries({ queryKey });
        // A channel ingest stores its siblings' messages too; their badges come from Rust (#1628).
        queryClient.invalidateQueries({ queryKey: unreadQueryKeys.all });
        noteDsRead(queryClient);
      });
  }, [targetId, isChannel, currentUser?.id, dsOffline]);

  return {
    messages: query.data?.messages ?? [],
    nextCursor: query.data?.nextCursor ?? null,
    isLoading: query.isLoading,
  };
}

/** Ids named before the tap (#2141): a stub carries the core's id from its first frame. */
export const messageIdPool = createMessageIdPool(() => invoke<string>("new_message_id"));

export function useSendMessage() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation({
    mutationFn: async ({
      channelId,
      conversationId,
      content,
      replyToMessageId,
      threadId,
      messageId,
      attachments,
      linkPreview,
    }: {
      channelId: string;
      conversationId: string;
      content: string;
      replyToMessageId?: string;
      // Thread root (#825), carried inside the ciphertext only.
      threadId?: string;
      optimisticId?: string; // used by onSuccess to replace the optimistic stub
      // The core's id (#1335), so stub and stored row are one message.
      messageId?: string;
      // Attachments for the outbox to upload (#1335); `content` is the caption.
      attachments?: OutgoingAttachment[];
      // A finished composer preview (#1987); the core consumes its staged thumbnail.
      linkPreview?: LinkPreviewDraft | null;
    }) => {
      if (!currentUser) {
        throw new Error("No current user");
      }

      const targetId = channelId || conversationId;
      const id = messageId ?? (await invoke<string>('new_message_id'));
      return await invoke<RawMessage>('send_message', {
        conversationId: targetId,
        senderId: currentUser.id,
        content,
        replyToId: replyToMessageId ?? null,
        threadId: threadId ?? null,
        senderUsername: currentUser.username ?? null,
        messageId: id,
        attachments: attachments ?? [],
        linkPreview: linkPreview ?? null,
      });
    },
    // A DM moves to the top as the send starts (#1838); the stored row is kept even if it fails.
    onMutate: (variables) => {
      if (!variables.channelId && variables.conversationId && currentUser) {
        bumpDMActivity(queryClient, currentUser.id, variables.conversationId, Date.now());
      }
    },
    onSuccess: (newMessage, variables) => {
      const queryKey = variables.channelId
        ? messageQueryKeys.channel(variables.channelId)
        : messageQueryKeys.conversation(variables.conversationId);

      const confirmedMessage: Message = {
        ...transformMessage(newMessage),
        sender_username: currentUser?.username ?? undefined,
      };
      // The thumbnail uploads after the send (#1987): keep the composer's copy until it has.
      if (variables.linkPreview && !confirmedMessage.link_preview?.image) {
        confirmedMessage.link_preview = optimisticLinkPreview(variables.linkPreview);
      }
      // A refetch may already hold the stored row (#1335).
      queryClient.setQueryData<MessagesQueryResult>(queryKey, (old) => {
        const prev = old ?? { messages: [], nextCursor: null };
        return {
          ...prev,
          messages: settleSend(prev.messages, variables.optimisticId, confirmedMessage),
        };
      });

      // Patch the batched previews (#874) containing this conversation.
      const previewId = variables.channelId || variables.conversationId;
      queryClient.setQueriesData<LastMessageMap>(
        {
          queryKey: lastMessageQueryKeys.all,
          // Match on the requested ids, so a first-ever message still lands.
          predicate: (query) => {
            const idList = query.queryKey[2];
            return typeof idList === "string" && idList.split(",").includes(previewId);
          },
        },
        (old) => ({ ...(old ?? {}), [previewId]: confirmedMessage }),
      );

      // A just-sent row has no reactions (#2141): seed that, so nothing reads them from the DS.
      queryClient.setQueryData<Reaction[]>(
        reactionQueryKeys.message(confirmedMessage.id),
        (old) => old ?? [],
      );
      // The patch above is the row (#2141); re-reading the page would only repeat it. Only a
      // refetch still in flight may have read the store before this row was written, and
      // would put the stub back, so then read once more.
      if (queryClient.isFetching({ queryKey }) > 0) {
        queryClient.invalidateQueries({ queryKey });
      }

      // Threaded sends (#825) also change the thread and its reply counts.
      if (variables.threadId) {
        queryClient.invalidateQueries({
          queryKey: messageQueryKeys.thread(variables.threadId),
        });
        queryClient.invalidateQueries({
          queryKey: messageQueryKeys.threadSummaries(
            variables.channelId || variables.conversationId,
          ),
        });
      }
    },
    // The core kept it as failed (#1335): read back so the row shows Retry.
    onError: (_err, variables) => {
      const queryKey = variables.channelId
        ? messageQueryKeys.channel(variables.channelId)
        : messageQueryKeys.conversation(variables.conversationId);
      queryClient.invalidateQueries({ queryKey });
      if (variables.threadId) {
        queryClient.invalidateQueries({
          queryKey: messageQueryKeys.thread(variables.threadId),
        });
      }
    },
  });
}

/** Apply `fn` to every cached conversation page and open thread. */
function updateMessageLists(
  queryClient: ReturnType<typeof useQueryClient>,
  fn: (messages: Message[]) => Message[],
) {
  queryClient.setQueriesData<unknown>({ queryKey: messageQueryKeys.all }, (old: unknown) => {
    if (Array.isArray(old)) {
      return fn(old as Message[]);
    }
    if (old && typeof old === "object" && Array.isArray((old as MessagesQueryResult).messages)) {
      const page = old as MessagesQueryResult;
      return { ...page, messages: fn(page.messages) };
    }
    return old;
  });
}

/**
 * Re-read one conversation's rows (#2141): its page, whichever key it is cached under (a
 * channel's or a DM's), and any open thread. Never every conversation's.
 */
function invalidateConversation(
  queryClient: ReturnType<typeof useQueryClient>,
  conversationId: string | undefined,
) {
  if (!conversationId) {
    queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
    return;
  }
  queryClient.invalidateQueries({ queryKey: messageQueryKeys.channel(conversationId) });
  queryClient.invalidateQueries({ queryKey: messageQueryKeys.conversation(conversationId) });
  queryClient.invalidateQueries({ queryKey: messageQueryKeys.threads });
}

/**
 * Edits and deletes drawn but not yet stored by the core (#2141), by the core's message id.
 * Every page read lays them over its rows (`applyLocalChanges`) until the change settles.
 */
const localChanges = new Map<string, LocalChange<Message>>();

/** The cache keys one conversation's page may sit under: a channel's or a DM's. */
function conversationKeys(conversationId: string) {
  return [messageQueryKeys.channel(conversationId), messageQueryKeys.conversation(conversationId)];
}

/**
 * Draw `change` on message `id` in its conversation's page and keep it drawn over refetches
 * until `settle` (#2141). Returns the row as it was, for a refusal to put back. Only this
 * conversation's page is touched, never another's (a send failing there meanwhile stays).
 */
function drawLocalChange(
  queryClient: ReturnType<typeof useQueryClient>,
  conversationId: string,
  id: string,
  change: LocalChange<Message>,
): Message | undefined {
  localChanges.set(id, change);
  let before: Message | undefined;
  for (const key of conversationKeys(conversationId)) {
    queryClient.setQueryData<MessagesQueryResult>(key, (old) => {
      if (!old) {
        return old;
      }
      before ??= old.messages.find((m) => m.id === id || m.outbox_id === id);
      return { ...old, messages: applyLocalChanges(old.messages, new Map([[id, change]])) };
    });
  }
  return before;
}

/** The change settled: stop drawing it. Put the row back if it was refused. */
function settleLocalChange(
  queryClient: ReturnType<typeof useQueryClient>,
  conversationId: string,
  id: string,
  change: LocalChange<Message>,
  refusedBefore: Message | undefined,
) {
  // A later change of the same message (a second edit) keeps its own.
  if (localChanges.get(id) === change) {
    localChanges.delete(id);
  }
  if (!refusedBefore) {
    return;
  }
  for (const key of conversationKeys(conversationId)) {
    queryClient.setQueryData<MessagesQueryResult>(key, (old) =>
      old ? { ...old, messages: restoreRow(old.messages, id, refusedBefore) } : old,
    );
  }
}

/** An unsent row to retry or discard, and the conversation whose page to re-read. */
type OutboxTarget = { outboxId: string; conversationId?: string };

/** Retry one unsent message (#1335) under the same id, so it never arrives twice. */
export function useRetryMessage() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async ({ outboxId }: OutboxTarget) =>
      invoke<RawMessage>("retry_message", { messageId: outboxId }),
    onMutate: ({ outboxId }) => {
      updateMessageLists(queryClient, (msgs) =>
        mapOutboxRows(msgs, outboxId, (m) => ({ ...m, status: "sending" as const })),
      );
    },
    onError: (_err, { outboxId }) => {
      updateMessageLists(queryClient, (msgs) =>
        mapOutboxRows(msgs, outboxId, (m) => ({ ...m, status: "failed" as const })),
      );
    },
    onSettled: (_data, _err, { conversationId }) => {
      invalidateConversation(queryClient, conversationId);
      queryClient.invalidateQueries({ queryKey: lastMessageQueryKeys.all });
    },
  });
}

/** Discard one unsent message (#1335); the core withdraws a possibly-sent copy first, or refuses. */
export function useDiscardUnsent() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async ({ outboxId }: OutboxTarget) =>
      invoke<boolean>("discard_unsent_message", { messageId: outboxId }),
    onMutate: ({ outboxId }) => {
      updateMessageLists(queryClient, (msgs) => withoutOutboxRows(msgs, outboxId));
    },
    onSettled: (_data, _err, { conversationId }) => {
      invalidateConversation(queryClient, conversationId);
      queryClient.invalidateQueries({ queryKey: lastMessageQueryKeys.all });
    },
  });
}

/** Deliver the outbox (#1335) on catch-up, network return or reconnect; never on a timer. */
export async function flushOutbox(
  queryClient: ReturnType<typeof useQueryClient>,
): Promise<void> {
  try {
    const report = await invoke<OutboxReport>("flush_outbox");
    const touched =
      (report?.delivered?.length ?? 0) +
      (report?.failed?.length ?? 0) +
      (report?.edits_delivered?.length ?? 0) +
      (report?.edits_failed?.length ?? 0);
    if (touched > 0) {
      await queryClient.invalidateQueries({ queryKey: messageQueryKeys.all });
      await queryClient.invalidateQueries({ queryKey: lastMessageQueryKeys.all });
    }
  } catch (err) {
    console.warn("[outbox] flush_outbox failed:", err);
  }
}

export function useDMConversations() {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: messageQueryKeys.dmConversations(currentUser?.id ?? null),
    queryFn: async (): Promise<DMConversation[]> => {
      if (!currentUser) {
        return [];
      }
      const channels = await invoke<RawDmChannel[]>('list_dm_channels', { userId: currentUser.id });
      return (channels || []).map((c) => {
        const other = c.members.find((m) => m.user_id !== currentUser.id);
        return {
          id: c.id,
          user1_id: currentUser.id,
          user2_identifier: other?.username || other?.user_id || 'Unknown',
          user2_display_name: other?.preferred_name || undefined,
          user2_id: other?.user_id,
          user2_avatar_url: other?.avatar_url,
          member_count: c.members.length,
          peers: c.members
            .filter((m) => m.user_id !== currentUser.id)
            .map((m) => ({
              user_id: m.user_id,
              username: m.username,
              avatar_url: m.avatar_url,
            })),
          created_at: new Date(c.created_at).getTime(),
          // Latest activity (#1838); the core already sorted the list by it.
          updated_at: activityMs(c.last_activity_at ?? c.created_at),
        };
      });
    },
    enabled: !!currentUser,
    staleTime: 1000 * 60,
  });
}

/** Move DM `dmId` up to its activity at `at` (ms) at once (#1838); the next list read agrees. */
function bumpDMActivity(
  queryClient: ReturnType<typeof useQueryClient>,
  userId: string,
  dmId: string,
  at: number,
): void {
  queryClient.setQueryData<DMConversation[]>(
    messageQueryKeys.dmConversations(userId),
    (prev) => bumpActivity(prev, dmId, at),
  );
}

/** After DM ingests: each one's newest local message, sent or received, sets its place (#1838). One read. */
export async function refreshDMActivity(
  queryClient: ReturnType<typeof useQueryClient>,
  userId: string,
  dmIds: string[],
): Promise<void> {
  if (dmIds.length === 0) {
    return;
  }
  try {
    const rows = await invoke<RawChannelMessage[]>('read_last_messages', { conversationIds: dmIds });
    for (const row of rows ?? []) {
      bumpDMActivity(queryClient, userId, row.conversation_id, activityMs(row.sent_at));
    }
  } catch (err) {
    console.warn('[dm] read_last_messages for the DM order failed:', err);
  }
}

/** Newest message per conversation, keyed by conversation id. */
export type LastMessageMap = Record<string, Message>;

/** The newest message per conversation in one IPC call (#874); empty conversations are absent. */
export function useLastMessages(conversationIds: string[]) {
  const currentUser = useObserver(() => appStore.currentUser);

  // Sorted + deduped so the key is a property of the set.
  const idsKey = conversationIds.join(",");
  const ids = useMemo(
    () => Array.from(new Set(conversationIds)).sort(),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [idsKey],
  );

  return useQuery({
    queryKey: lastMessageQueryKeys.batch(ids),
    queryFn: async (): Promise<LastMessageMap> => {
      if (ids.length === 0) {
        return {};
      }
      const rows = await invoke<RawChannelMessage[]>('read_last_messages', {
        conversationIds: ids,
      });
      const out: LastMessageMap = {};
      for (const row of rows || []) {
        out[row.conversation_id] = transformChannelMessage(row);
      }
      return out;
    },
    enabled: ids.length > 0 && !!currentUser,
    staleTime: 1000 * 30,
  });
}

export function useLeaveDM() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation({
    mutationFn: async (conversationId: string): Promise<void> => {
      if (!currentUser) {
        throw new Error('No current user');
      }
      await invoke('leave_dm_channel', {
        dmChannelId: conversationId,
        userId: currentUser.id,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: messageQueryKeys.dmConversations(currentUser?.id ?? null),
      });
    },
  });
}

export function useCreateOrGetDMConversation() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation({
    mutationFn: async (identifier: string): Promise<{ id: string }> => {
      if (!currentUser) {
        throw new Error('No current user');
      }
      const found = await invoke<{ id: string; username?: string } | null>(
        'search_user_by_username',
        { username: identifier },
      );
      if (!found) {
        throw new Error(`User "${identifier}" not found`);
      }
      const channel = await invoke<RawDmChannel>('create_dm_channel', {
        creatorId: currentUser.id,
        memberIds: [found.id],
      });
      return { id: channel.id };
    },
    onSuccess: () => {
      queryClient.invalidateQueries({
        queryKey: messageQueryKeys.dmConversations(currentUser?.id ?? null),
      });
    },
  });
}

type DeleteMessageVars = { messageId: string; conversationId: string };

/**
 * Delete for everyone, drawn at once (#2141): the row reads "Message deleted" on the tap, as
 * on mobile, and comes back if the core refuses. The core still redacts before it removes the
 * envelope, so nothing here changes what is sent or in which order.
 */
export function useDeleteMessage() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation({
    mutationFn: async ({ messageId }: DeleteMessageVars) => {
      if (!currentUser) {
        throw new Error('No current user');
      }
      await invoke('delete_message', {
        messageId,
        userId: currentUser.id,
      });
    },
    onMutate: ({ messageId, conversationId }) => {
      const deletedAt = new Date().toISOString();
      const change: LocalChange<Message> = (m) => ({
        ...m,
        content_decrypted: undefined,
        attachments: [],
        link_preview: null,
        deleted_at: deletedAt,
      });
      const before = drawLocalChange(queryClient, conversationId, messageId, change);
      return { change, before };
    },
    onError: (_err, { messageId, conversationId }, context) => {
      if (context) {
        settleLocalChange(queryClient, conversationId, messageId, context.change, context.before);
      }
    },
    onSuccess: (_data, { messageId, conversationId }, context) => {
      if (context) {
        settleLocalChange(queryClient, conversationId, messageId, context.change, undefined);
      }
    },
    // The tombstone drawn on the tap is what the store now holds (#2141): re-reading the page
    // would only re-render every row. A refusal re-reads it, to show what is really there.
    onSettled: (_data, err, { conversationId }) => {
      if (err) {
        invalidateConversation(queryClient, conversationId);
      }
      queryClient.invalidateQueries({ queryKey: lastMessageQueryKeys.all });
    },
  });
}

type EditMessageVars = {
  conversationId: string;
  channelId?: string;
  messageId: string;
  newContent: string;
  // An edit rebuilds the message (#1987): no preview here means none after it.
  linkPreview?: LinkPreviewDraft | null;
};

type EditMessageContext = {
  queryKey: readonly unknown[];
  change: LocalChange<Message>;
  before: Message | undefined;
};

export function useEditMessage() {
  const queryClient = useQueryClient();
  const currentUser = useObserver(() => appStore.currentUser);

  return useMutation<void, Error, EditMessageVars, EditMessageContext>({
    mutationFn: async ({ conversationId, messageId, newContent, linkPreview }) => {
      if (!currentUser) {
        throw new Error('No current user');
      }
      await invoke('edit_message', {
        conversationId,
        messageId,
        userId: currentUser.id,
        newContent,
        linkPreview: linkPreview ?? null,
      });
    },
    onMutate: ({ channelId, conversationId, messageId, newContent, linkPreview }) => {
      const queryKey = channelId
        ? messageQueryKeys.channel(channelId)
        : messageQueryKeys.conversation(conversationId);
      const editedAt = new Date().toISOString();
      const preview = optimisticLinkPreview(linkPreview);
      const change: LocalChange<Message> = (m) => ({
        ...m,
        content_decrypted: newContent,
        edited_at: editedAt,
        link_preview: preview,
      });
      const before = drawLocalChange(queryClient, channelId || conversationId, messageId, change);
      return { queryKey, change, before };
    },
    onError: (_err, { channelId, conversationId, messageId }, context) => {
      if (context) {
        settleLocalChange(queryClient, channelId || conversationId, messageId, context.change, context.before);
      }
    },
    onSuccess: (_data, { channelId, conversationId, messageId }, context) => {
      if (context) {
        settleLocalChange(queryClient, channelId || conversationId, messageId, context.change, undefined);
      }
    },
    // The text drawn on submit is what the store now holds (#2141), so a delivered edit does
    // not re-read the page (that re-rendered every row). A failed one is read back (the core
    // kept it, labelled, #1555), and so is one with a preview, whose thumbnail lands later.
    onSettled: (_data, err, vars, context) => {
      if (context && (err || vars.linkPreview)) {
        queryClient.invalidateQueries({ queryKey: context.queryKey });
      }
    },
  });
}

/** Mirrors the Rust `ThreadSummary` in `pollis-core/src/commands/messages/types.rs`. */
export type ThreadSummary = {
  thread_id: string;
  reply_count: number;
  last_reply_at?: string;
};

/** Replies in one thread, oldest-first (#825); local-only since `thread_id` is inside the ciphertext. */
export function useThreadMessages(threadId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: messageQueryKeys.thread(threadId),
    queryFn: async (): Promise<Message[]> => {
      if (!threadId) {
        return [];
      }
      const rows = await invoke<RawChannelMessage[]>("read_thread_messages", {
        threadId,
      });
      return (rows || []).map(transformChannelMessage);
    },
    enabled: !!threadId && !!currentUser,
    staleTime: 1000 * 30,
  });
}

/** Reply counts per thread root for a conversation. */
export function useThreadSummaries(conversationId: string | null) {
  const currentUser = useObserver(() => appStore.currentUser);

  return useQuery({
    queryKey: messageQueryKeys.threadSummaries(conversationId),
    queryFn: async (): Promise<Map<string, ThreadSummary>> => {
      if (!conversationId) {
        return new Map();
      }
      const rows = await invoke<ThreadSummary[]>("list_thread_summaries", {
        conversationId,
      });
      return new Map((rows || []).map((r) => [r.thread_id, r]));
    },
    enabled: !!conversationId && !!currentUser,
    staleTime: 1000 * 30,
  });
}
