import { useEffect, useRef, useMemo } from 'react';
import {
  Channel,
  deviceWasRevoked,
  invoke,
  isPermissionGranted,
  requestPermission,
} from '../bridge';
import { useQueryClient } from '@tanstack/react-query';
import { useObserver } from 'mobx-react-lite';
import { appStore } from '../stores/appStore';
import { userActivityStore } from '../stores/userActivityStore';
import { useTauriReady } from './useTauriReady';
import { retryDsIfOffline } from './queries/useDsStatus';
import { flushOutbox, lastMessageQueryKeys, messageQueryKeys, useDMConversations, markIngested, refreshDMActivity } from './queries/useMessages';
import { receiptQueryKeys } from './queries/useReceipts';
import { discordClaimQueryKeys } from './queries/useDiscordClaims';
import { invalidateMoveStatus } from './queries/useDiscordMove';
import { invalidateVoiceRoom, voiceQueryKeys } from './queries/useVoiceParticipants';
import { usePreferences } from './queries/usePreferences';
import { groupQueryKeys, useMutedChannels, useUserGroupsWithChannels } from './queries/useGroups';
import { botQueryKeys } from './queries/useBots';
import { botAppQueryKeys } from './queries/useBotApps';
import { blocksQueryKeys } from './queries/useBlocks';
import { aliasQueryKeys, channelAliasName } from './queries/useGroupAliases';
import { roleQueryKeys } from './queries/useGroupRoles';
import { notify, setNotifyPrefs, setMutedChannels, loadDeviceCallRingtone } from '../utils/notify';
import { logIgnored } from '../utils/log';
import { runMessageWake, type WakeFresh } from '../utils/messageWake';
import { refreshReadCursors, unreadQueryKeys } from './queries/useUnread';
import { typingStore, typingRoomKey } from '../stores/typingStore';
import { presenceStore } from '../stores/presenceStore';
import { keyChangeNoticeKeys, onProfileChanged, peerVerificationKeys, refreshVerifications } from './queries/useUserProfile';
import { listPendingEnrollmentRequests } from '../services/api';
import { onHistoryTransferHint, type HistoryTransferHint } from './queries/useHistoryTransfers';
import { isTypedCodeRequest } from '../utils/enrollmentPrompt';
import i18n from '../i18n';
import { warmVoiceChannel } from '../utils/voiceWarmup';
import {
  normalizeReactionNotifications,
  reactionEmojiDisplay,
  reactionTitle,
  shouldNotifyReaction,
  type ReactionEvent,
  type ReactionNotifications,
} from '../utils/reactionNotifications';
import {
  REVOKE_RECHECK_TIMEOUT_MS,
  channelIdsOf,
  mentionChannelKnown,
  shouldRecheckRevocation,
  withTimeout,
} from '../utils/realtimeGuards';

/** What the local DB holds of a reacted message (`get_reacted_message`, #2531). */
interface ReactedMessage {
  held: boolean;
  not_mine: boolean;
  text: string | null;
  body_key: string | null;
}

// Mirrors the RealtimeEvent enum in pollis-core/src/realtime.rs.
type RealtimeEvent =
  | {
    type: 'new_message';
    channel_id: string | null;
    conversation_id: string | null;
  }
  | {
    type: 'all_mention';
    group_id: string;
    channel_id: string;
    sender_id: string;
    sender_username: string | null;
  }
  // #843: like all_mention, but sent only to the members named.
  | {
    type: 'user_mention';
    group_id: string;
    channel_id: string;
    sender_id: string;
    sender_username: string | null;
  }
  | {
    // To every device of the user, content-free; each re-checks and only the revoked one signs out.
    type: 'device_revoked';
  }
  | {
    type: 'dm_created';
    conversation_id: string;
    // Our OWN id when another of our devices created or accepted the DM (#1410).
    sender_id?: string | null;
    sender_username?: string | null;
  }
  | {
    type: 'membership_changed';
    conversation_id?: string | null;
    // 'invite' notifies; 'approval' and omitted are silent refetches.
    kind?: 'invite' | 'approval' | null;
    inviter_username?: string | null;
    group_name?: string | null;
  }
  | {
    type: 'voice_joined';
    channel_id: string;
    user_id: string;
    display_name: string;
  }
  | {
    type: 'voice_left';
    channel_id: string;
    user_id: string;
  }
  | {
    type: 'voice_roster_changed';
    channel_id: string;
  }
  | {
    type: 'member_role_changed';
    group_id: string;
  }
  | {
    // #2003: someone's alias in this group changed; with no group, one of our own did.
    type: 'group_aliases_changed';
    group_id?: string;
  }
  | {
    // #1182: a host joined one of this admin's bots; DS-only.
    type: 'bots_changed';
    group_id: string;
  }
  | {
    // #294: a group's roles or their members changed; DS-only.
    type: 'roles_changed';
    group_id: string;
  }
  | {
    // #1180: a group's move from Discord changed.
    type: 'discord_move_status';
    group_id: string;
  }
  | {
    type: 'join_requests_changed';
    group_id: string;
  }
  | {
    type: 'edited_message';
    channel_id: string | null;
    conversation_id: string | null;
    message_id: string;
    sender_id: string;
  }
  | {
    type: 'deleted_message';
    channel_id: string | null;
    conversation_id: string | null;
    message_id: string;
    deleted_by: string;
  }
  | {
    type: 'enrollment_requested';
    request_id: string;
    new_device_id: string;
    /// QR device link id (#1207 / #1361); carries no code (#1096).
    link_id: string | null;
  }
  | {
    // #1735: another of our devices moved a history transfer on (DS-originated, content-free).
    type: 'history_transfer';
    transfer_id: string;
    event: HistoryTransferHint;
  }
  | {
    // #1431: mutes changed on another device; re-read them.
    type: 'channel_mutes_changed';
  }
  | {
    // #1628: another of our devices pushed read cursors; converge (DS-originated, content-free).
    type: 'read_cursors_changed';
  }
  | {
    // #2482: another of our devices pushed verification decisions; converge (DS-originated, content-free).
    type: 'verifications_changed';
  }
  | {
    // #2084: this user's public profile changed (DS-originated, content-free); re-read it.
    type: 'profile_changed';
    user_id: string;
  }
  | {
    // #1182: an admin approved another host for a bot; sent only to a bot's inbox, so the app never sees it.
    type: 'bot_host_approval';
    request_id: string;
  }
  | {
    type: 'realtime_reconnected';
    room_id: string;
  }
  | {
    type: 'call_invite';
    call_id: string;
    room_name: string;
    // Attributed by pollis-core's dispatcher, never chosen by the caller.
    caller_id: string;
    caller_username: string;
  }
  | {
    type: 'call_canceled';
    call_id: string;
  }
  // #2531: someone reacted to one of our messages. DS-originated; the sender is the verified reactor.
  | ({ type: 'reaction' } & ReactionEvent)
  | {
    type: 'typing';
    channel_id: string | null;
    conversation_id: string | null;
    user_id: string;
    username: string | null;
    is_typing: boolean;
  }
  | {
    type: 'presence_changed';
    user_id: string;
    room_id: string;
    present: boolean;
    /** #2110: some session of theirs in this room is in use; false = away. */
    active?: boolean;
  }
  | {
    type: 'key_changed';
    peer_user_id: string;
    peer_identity_version: number;
  }
  | {
    type: 'roster_changed';
    conversation_id: string;
    epoch_before: number;
    epoch_after: number;
  };

export function useLiveKitRealtime() {
  const { isReady: isTauriReady } = useTauriReady();
  const queryClient = useQueryClient();
  const { selectedChannelId, selectedConversationId, currentUser } = useObserver(
    () => ({
      selectedChannelId: appStore.selectedChannelId,
      selectedConversationId: appStore.selectedConversationId,
      currentUser: appStore.currentUser,
    }),
  );

  const { query: prefsQuery } = usePreferences();
  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const { data: dmConversations } = useDMConversations();

  const allRoomIds = useMemo<string[]>(() => {
    const ids: string[] = [];
    // One room per GROUP: a public channel's send publishes to the group room. A secret
    // channel (#2555) is its own MLS group with its own always-open room, as a DM is.
    if (groupsWithChannels) {
      for (const group of groupsWithChannels) {
        ids.push(group.id);
        for (const channel of group.channels) {
          if (channel.visibility === 'secret') {
            ids.push(channel.id);
          }
        }
      }
    }
    if (dmConversations) {
      for (const conv of dmConversations) {
        ids.push(conv.id);
      }
    }
    if (currentUser) {
      ids.push(`inbox-${currentUser.id}`);
    }
    return ids;
  }, [groupsWithChannels, dmConversations, currentUser?.id]);

  const roomNameMapRef = useRef<Map<string, string>>(new Map());
  // The channel whose ingest covers each group or secret-channel room; a DM's room is its own.
  const roomChannelMapRef = useRef<Map<string, string>>(new Map());
  // Bare channel names, for "Alice in #general" (#2531).
  const channelNameMapRef = useRef<Map<string, string>>(new Map());
  // The channels this account can see: a mention for any other is dropped.
  const knownChannelIdsRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    const map = new Map<string, string>();
    const channelNames = new Map<string, string>();
    const channelIds = new Set<string>();
    const roomChannels = new Map<string, string>();
    if (groupsWithChannels) {
      for (const group of groupsWithChannels) {
        for (const channel of group.channels) {
          map.set(channel.id, `${group.name} / #${channel.name}`);
          channelNames.set(channel.id, channel.name);
          channelIds.add(channel.id);
          roomChannels.set(channel.visibility === 'secret' ? channel.id : group.id, channel.id);
        }
      }
    }
    channelNameMapRef.current = channelNames;
    knownChannelIdsRef.current = channelIds;
    roomChannelMapRef.current = roomChannels;
    if (dmConversations) {
      for (const conv of dmConversations) {
        map.set(conv.id, conv.user2_identifier);
      }
    }
    roomNameMapRef.current = map;
  }, [groupsWithChannels, dmConversations]);

  // The handler is created once; these refs hold current values.

  const selectedChannelIdRef = useRef<string | null>(selectedChannelId);
  const selectedConversationIdRef = useRef<string | null>(selectedConversationId);
  useEffect(() => { selectedChannelIdRef.current = selectedChannelId; }, [selectedChannelId]);
  useEffect(() => { selectedConversationIdRef.current = selectedConversationId; }, [selectedConversationId]);

  const queryClientRef = useRef(queryClient);
  useEffect(() => { queryClientRef.current = queryClient; }, [queryClient]);

  // One registration re-check per window, however many device-revoked nudges arrive.
  const revokeCheckRef = useRef<{ lastAt: number | null; inFlight: boolean }>({ lastAt: null, inFlight: false });

  const currentUserIdRef = useRef<string | null>(currentUser?.id ?? null);
  useEffect(() => { currentUserIdRef.current = currentUser?.id ?? null; }, [currentUser?.id]);

  // #2531: the synced "Reactions to my messages" setting, re-checked here as the DS checked it.
  const reactionPref = normalizeReactionNotifications(prefsQuery.data?.reaction_notifications);
  const reactionPrefRef = useRef<ReactionNotifications>(reactionPref);
  useEffect(() => { reactionPrefRef.current = reactionPref; }, [reactionPref]);

  const activeVoiceChannelId = useObserver(() =>
    appStore.voiceState.kind === 'idle' ? null : appStore.voiceState.channelId,
  );
  const activeVoiceChannelIdRef = useRef<string | null>(activeVoiceChannelId);
  useEffect(() => { activeVoiceChannelIdRef.current = activeVoiceChannelId; }, [activeVoiceChannelId]);

  // Re-check OS permission when the notification preference changes.

  useEffect(() => {
    if (!isTauriReady) {
      return;
    }
    const allowSound = prefsQuery.data?.allow_sound_effects ?? true;
    const allowOsNotif = prefsQuery.data?.allow_desktop_notifications ?? false;
    const allowCallRingtone = loadDeviceCallRingtone(currentUser?.id ?? null);

    const sync = async () => {
      let granted = await isPermissionGranted();
      if (!granted && allowOsNotif) {
        const state = await requestPermission();
        granted = state === 'granted';
      }
      setNotifyPrefs({ allowSound, allowOsNotif, osPermissionGranted: granted, allowCallRingtone });
    };
    sync().catch((err) => {
      console.error('[realtime] notification permission sync failed:', err);
      setNotifyPrefs({ allowSound, allowOsNotif, osPermissionGranted: false, allowCallRingtone });
    });
  }, [isTauriReady, prefsQuery.data?.allow_sound_effects, prefsQuery.data?.allow_desktop_notifications, currentUser?.id]);

  // #1431: keep local sounds and banners to the DS's mute rule.
  const { data: mutedChannels } = useMutedChannels();
  useEffect(() => {
    setMutedChannels(mutedChannels ?? []);
  }, [mutedChannels]);

  // One-shot fallback for an enrollment nudge missed while offline (not an interval).
  useEffect(() => {
    if (!isTauriReady || !currentUser) {
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const pending = await listPendingEnrollmentRequests(currentUser.id);
        if (cancelled || pending.length === 0) {
          return;
        }
        const r = pending[0];
        notify('enrollment', {
          title: i18n.t('settings:notify.enrollmentTitle'),
          body: i18n.t('settings:notify.enrollmentBody'),
          enrollment: {
            requestId: r.request_id,
            newDeviceId: r.new_device_id,
          },
        });
      } catch (err) {
        console.warn('[realtime] enrollment poll fallback failed:', err);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [isTauriReady, currentUser?.id]);

  // Recreated if the user identity changes.

  useEffect(() => {
    if (!isTauriReady || !currentUser) {
      return;
    }

    const channel = new Channel<RealtimeEvent>();

    // Local reads don't ingest, so realtime hints must. Resolves to what the ingest reported as
    // news (#1628): the newest new, unread message from someone else per conversation; null on failure.
    const ingestAndInvalidate = (
      channelId: string | null,
      conversationId: string | null,
      missed = false,
    ): Promise<WakeFresh[] | null> => {
      const targetId = channelId ?? conversationId;
      if (!targetId) {
        return Promise.resolve(null);
      }
      const channelCommand = missed ? 'ingest_missed_channel_envelopes' : 'ingest_channel_envelopes';
      const command = channelId ? channelCommand : 'ingest_dm_envelopes';
      const args = channelId
        ? { userId: currentUser.id, channelId }
        : { userId: currentUser.id, dmChannelId: conversationId };
      markIngested(targetId);
      return invoke<WakeFresh[] | null>(command, args)
        .then((fresh) => (Array.isArray(fresh) ? fresh : null))
        .catch((err) => {
          console.warn(`[realtime] ${command} failed:`, err);
          return null;
        })
        .finally(() => {
          // Badges come from Rust's counts, never a local increment (#1628).
          queryClientRef.current.invalidateQueries({ queryKey: unreadQueryKeys.all });
          if (channelId) {
            queryClientRef.current.invalidateQueries({ queryKey: messageQueryKeys.channel(channelId) });
            // A channel ingest covers the whole group, claim records (#2465) included.
            queryClientRef.current.invalidateQueries({ queryKey: discordClaimQueryKeys.all });
          } else if (conversationId) {
            queryClientRef.current.invalidateQueries({ queryKey: messageQueryKeys.conversation(conversationId) });
            // Receipts (#857) arrive on this path as MLS control envelopes.
            queryClientRef.current.invalidateQueries({ queryKey: receiptQueryKeys.conversation(conversationId) });
          }
          queryClientRef.current.invalidateQueries({ queryKey: lastMessageQueryKeys.all });
          // Threads have their own key (#874).
          queryClientRef.current.invalidateQueries({ queryKey: messageQueryKeys.threads });
          queryClientRef.current.invalidateQueries({
            queryKey: messageQueryKeys.threadSummaries(targetId),
          });
        });
    };

    const notifyMention = (
      category: 'all_mention' | 'user_mention',
      channelId: string,
      senderUsername: string,
      cooldownKey?: string,
    ) => {
      const bodyKey = category === 'all_mention' ? 'chat:notify.allMentionBody' : 'chat:notify.userMentionBody';
      notify(category, {
        roomId: channelId,
        cooldownKey,
        title: roomNameMapRef.current.get(channelId) ?? i18n.t('chat:notify.mentionTitle'),
        body: i18n.t(bodyKey, { name: senderUsername }),
        senderUsername,
      });
    };

    // The wake names no sender and may be a receipt (#1628): announce only what the ingest
    // reports as news. A channel ingest covers the whole group, so siblings may report too.
    // `missed`: the catch-up after an outage. Every room reconnects at once, so its conversations
    // share one sound and banner, and it stands in for the mention pings lost meanwhile (#2593).
    const wakeMessages = async (
      channelId: string | null,
      conversationId: string | null,
      missed = false,
    ): Promise<void> => {
      await runMessageWake({
        ingest: () => ingestAndInvalidate(channelId, conversationId, missed),
        // The ingest's own `finally` already invalidated the counts.
        refreshUnread: () => {},
        selfId: currentUserIdRef.current,
        // #2056: "on screen" means actively read; a blurred, hidden or idle window still alerts.
        isSelected: (id) =>
          userActivityStore.isActive &&
          (id === selectedChannelIdRef.current || id === selectedConversationIdRef.current),
        announce: async (m) => {
          const handle = m.sender_username ?? i18n.t('nav:statusBar.someone');
          // A channel message names the sender as its group shows them (#2003); a DM, by main profile.
          const senderUsername = channelId
            ? await channelAliasName(queryClientRef.current, currentUser.id, m.conversation_id, m.sender_id, handle)
            : handle;
          if (m.mention) {
            // Someone named this user: other missed messages must not hold that back.
            const cooldownKey = m.mention === 'user' ? 'reconnect-mention' : 'reconnect';
            notifyMention(`${m.mention}_mention`, m.conversation_id, senderUsername, cooldownKey);
            return;
          }
          const title =
            roomNameMapRef.current.get(m.conversation_id) ?? i18n.t('chat:notify.newMessageTitle');
          const body = i18n.t('chat:notify.newMessageBody', { name: senderUsername });
          notify(conversationId ? 'direct_message' : 'channel_message', {
            roomId: m.conversation_id,
            cooldownKey: missed ? 'reconnect' : undefined,
            title,
            body,
            senderUsername,
          });
        },
      });
      // A message sent or received moves its DM to the top (#1838), whether or not it alerted.
      if (conversationId) {
        await refreshDMActivity(queryClientRef.current, currentUser.id, [conversationId]);
      }
    };

    channel.onmessage = async (event) => {
      if (event.type === 'dm_created') {
        queryClientRef.current.invalidateQueries({
          queryKey: messageQueryKeys.dmConversations(currentUser.id),
        });
        // DM requests have their own key (#874).
        queryClientRef.current.invalidateQueries({
          queryKey: blocksQueryKeys.dmRequests(currentUser.id),
        });
        // Apply the Welcome now, or the inviter's messages can't be decrypted yet.
        invoke('poll_mls_welcomes', { userId: currentUser.id }).catch((err) => {
          console.warn('[realtime] dm_created: poll_mls_welcomes failed:', err);
        });
        invoke('process_pending_commits', {
          conversationId: event.conversation_id,
          userId: currentUser.id,
        }).catch((err) => {
          console.warn('[realtime] dm_created: process_pending_commits failed:', err);
        });
        // Our own other device (#1410): refetch only, no alert.
        if (event.sender_id && event.sender_id === currentUser.id) {
          return;
        }
        const dmSenderUsername = event.sender_username ?? i18n.t('nav:statusBar.someone');
        notify('dm_request', {
          roomId: event.conversation_id,
          title: i18n.t('dms:notify.requestTitle'),
          body: i18n.t('dms:notify.requestBody', { name: dmSenderUsername }),
          senderUsername: dmSenderUsername,
        });
        return;
      }

      if (event.type === 'membership_changed') {
        // Narrowed from `['groups']` (#874), which also refetched every group's channels.
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.userGroupsWithChannels(currentUser.id),
        });
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.userGroups(currentUser.id),
        });
        if (event.conversation_id) {
          queryClientRef.current.invalidateQueries({
            queryKey: groupQueryKeys.members(event.conversation_id),
          });
          // Channel create/rename/delete publish this too (#874).
          queryClientRef.current.invalidateQueries({
            queryKey: groupQueryKeys.channels(event.conversation_id),
          });
        } else {
          // No group named: rosters have the id mid-key, so a predicate is narrowest.
          queryClientRef.current.invalidateQueries({
            predicate: (q) => q.queryKey[0] === 'groups' && q.queryKey[2] === 'members',
          });
        }
        queryClientRef.current.invalidateQueries({ queryKey: ['group-invites'] });
        // A secret channel's member list (#2555): its room carries the change.
        queryClientRef.current.invalidateQueries({ queryKey: ['secret-channel-members'] });
        // Awaited so following actions run on caught-up MLS state (#371).
        try {
          await invoke('poll_mls_welcomes', { userId: currentUser.id });
        } catch (err) {
          console.warn('[realtime] membership_changed: poll_mls_welcomes failed:', err);
        }
        if (event.conversation_id) {
          try {
            await invoke('process_pending_commits', {
              conversationId: event.conversation_id,
              userId: currentUser.id,
            });
          } catch (err) {
            console.warn('[realtime] membership_changed: process_pending_commits failed:', err);
          }
        }
        if (event.kind === 'invite') {
          let inviteBody: string;
          if (!event.inviter_username) {
            inviteBody = i18n.t('channels:notify.inviteBodyUnknown');
          } else if (event.group_name) {
            inviteBody = i18n.t('channels:notify.inviteBodyToGroup', {
              name: event.inviter_username,
              group: event.group_name,
            });
          } else {
            inviteBody = i18n.t('channels:notify.inviteBody', {
              name: event.inviter_username,
            });
          }
          notify('group_invite', {
            roomId: event.conversation_id ?? undefined,
            title: i18n.t('channels:notify.inviteTitle'),
            body: inviteBody,
            senderUsername: event.inviter_username ?? i18n.t('nav:statusBar.someone'),
          });
        }
        return;
      }

      if (event.type === 'member_role_changed') {
        // Targeted (#874): this group's members and the user's own groups.
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.members(event.group_id),
        });
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.userGroupsWithChannels(currentUser.id),
        });
        return;
      }

      // A group's move from Discord changed (#1180): its progress, state or people moved.
      if (event.type === 'discord_move_status') {
        if (event.group_id) {
          invalidateMoveStatus(queryClientRef.current, event.group_id);
        }
        return;
      }
      if (event.type === 'join_requests_changed') {
        // The per-group key also feeds the cross-group aggregate (#874).
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.joinRequests(event.group_id),
        });
        return;
      }

      if (event.type === 'voice_roster_changed') {
        // A peer saw the SFU drop someone who never said goodbye; refetch, no cue.
        invalidateVoiceRoom(queryClientRef.current, event.channel_id);
        return;
      }

      if (event.type === 'voice_joined' || event.type === 'voice_left') {
        invalidateVoiceRoom(queryClientRef.current, event.channel_id);
        // LiveKit doesn't echo our own packets (handled in voice/voiceBridge.ts); only cue for our room.
        if (
          event.user_id !== currentUserIdRef.current
          && event.channel_id === activeVoiceChannelIdRef.current
        ) {
          notify(event.type === 'voice_joined' ? 'voice_other_join' : 'voice_other_leave');
        }
        return;
      }

      if (event.type === 'edited_message') {
        ingestAndInvalidate(event.channel_id, event.conversation_id);
        return;
      }

      if (event.type === 'deleted_message') {
        // Ingest applies the delete tombstone; it also busts the preview cache.
        ingestAndInvalidate(event.channel_id, event.conversation_id);
        return;
      }

      if (event.type === 'realtime_reconnected') {
        // Events aren't replayed, so resync after the outage.
        queryClientRef.current.invalidateQueries({ queryKey: voiceQueryKeys.allRoomCounts });
        queryClientRef.current.invalidateQueries({ queryKey: voiceQueryKeys.allParticipants });
        presenceStore.resetRoom(event.room_id);
        // #1335: flush sends that failed while the link was down.
        void flushOutbox(queryClientRef.current);
        // #2469: lists and pages served offline catch up now.
        retryDsIfOffline(queryClientRef.current);
        // #2482: verifications made elsewhere during the outage.
        void refreshVerifications(queryClientRef.current, currentUser.id);
        // #1628: reads made elsewhere during the outage; the nudge for them was lost too. Awaited,
        // so a message already read on the phone does not alert below.
        const cursorsRead = refreshReadCursors(queryClientRef.current, currentUser.id).catch(logIgnored);
        // Catch up welcomes and commits missed during the outage (#371). Inbox rooms have no MLS group.
        try {
          await invoke('poll_mls_welcomes', { userId: currentUser.id });
        } catch (err) {
          console.warn('[realtime] reconnect: poll_mls_welcomes failed:', err);
        }
        if (!event.room_id.startsWith('inbox-')) {
          await cursorsRead;
          // The wake-ups for messages sent meanwhile were lost: this is their wake.
          const channelId = roomChannelMapRef.current.get(event.room_id) ?? null;
          if (channelId || roomNameMapRef.current.has(event.room_id)) {
            await wakeMessages(channelId, channelId ? null : event.room_id, true);
          } else {
            await invoke('process_pending_commits', {
              conversationId: event.room_id,
              userId: currentUser.id,
            }).catch((err) => {
              console.warn('[realtime] reconnect: process_pending_commits failed:', err);
            });
          }
          // The replayed envelopes' wake-ups were lost, so refresh all messages.
          queryClientRef.current.invalidateQueries({ queryKey: messageQueryKeys.all });
          queryClientRef.current.invalidateQueries({ queryKey: lastMessageQueryKeys.all });
          queryClientRef.current.invalidateQueries({ queryKey: receiptQueryKeys.conversation(event.room_id) });
        }
        return;
      }

      if (event.type === 'read_cursors_changed') {
        void refreshReadCursors(queryClientRef.current, currentUser.id);
        return;
      }

      if (event.type === 'verifications_changed') {
        void refreshVerifications(queryClientRef.current, currentUser.id);
        return;
      }

      if (event.type === 'profile_changed') {
        void onProfileChanged(queryClientRef.current, event.user_id);
        return;
      }

      if (event.type === 'bots_changed') {
        queryClientRef.current.invalidateQueries({ queryKey: botQueryKeys.all });
        // #2005: an approval or the runtime's report changed; the bot's App section re-reads.
        queryClientRef.current.invalidateQueries({ queryKey: botAppQueryKeys.all });
        return;
      }

      if (event.type === 'roles_changed') {
        queryClientRef.current.invalidateQueries({ queryKey: roleQueryKeys.group(event.group_id) });
        return;
      }

      if (event.type === 'group_aliases_changed') {
        queryClientRef.current.invalidateQueries({
          queryKey: event.group_id ? aliasQueryKeys.group(event.group_id) : aliasQueryKeys.all,
        });
        return;
      }

      if (event.type === 'channel_mutes_changed') {
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.mutedChannels(currentUserIdRef.current),
        });
        return;
      }

      if (event.type === 'history_transfer') {
        onHistoryTransferHint(queryClientRef.current, event.transfer_id, event.event);
        return;
      }

      if (event.type === 'enrollment_requested') {
        // QR-linked requests (#1207 / #1361) are approved on the link screen; no code here.
        if (!isTypedCodeRequest(event)) {
          return;
        }
        // Must be explicitly approved or rejected: ignoring one is a takeover vector.
        notify('enrollment', {
          title: i18n.t('settings:notify.enrollmentTitle'),
          body: i18n.t('settings:notify.enrollmentBody'),
          enrollment: {
            requestId: event.request_id,
            newDeviceId: event.new_device_id,
          },
        });
        return;
      }

      if (event.type === 'call_invite') {
        appStore.setIncomingCall({
          callId: event.call_id,
          roomName: event.room_name,
          callerId: event.caller_id,
          callerUsername: event.caller_username,
        });
        // Accepting is the likely next click; have the room's token ready for it.
        warmVoiceChannel(event.room_name);
        notify('incoming_call', {
          title: i18n.t('voice:notify.incomingCallTitle'),
          body: i18n.t('voice:notify.incomingCallBody', { name: event.caller_username }),
          senderUsername: event.caller_username,
          roomId: event.call_id,
        });
        return;
      }

      if (event.type === 'call_canceled') {
        const store = appStore;
        const incoming = store.incomingCall;
        if (incoming && incoming.callId === event.call_id) {
          store.setIncomingCall(null);
        }
        // Clear the outgoing slot so a later hangup doesn't re-send `cancel_call`.
        const outgoing = store.outgoingCall;
        if (outgoing && outgoing.callId === event.call_id) {
          store.setOutgoingCall(null);
        }
        return;
      }

      if (event.type === 'presence_changed') {
        presenceStore.setPresent(event.user_id, event.room_id, event.present, event.active !== false);
        return;
      }

      if (event.type === 'roster_changed') {
        // Refetch only; membership changes aren't announced (#1506).
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.members(event.conversation_id),
        });
        queryClientRef.current.invalidateQueries({
          queryKey: groupQueryKeys.groupInvites(event.conversation_id),
        });
        return;
      }

      if (event.type === 'key_changed') {
        // Advisory; the durable notice is already in the local DB (#1605), so refetch it.
        queryClientRef.current.invalidateQueries({
          queryKey: keyChangeNoticeKeys.all,
        });
        queryClientRef.current.invalidateQueries({
          queryKey: peerVerificationKeys.all,
        });
        queryClientRef.current.invalidateQueries({
          queryKey: ['safety', 'number', event.peer_user_id],
        });
        return;
      }

      if (event.type === 'typing') {
        if (event.user_id === currentUserIdRef.current) {
          return;
        }
        const roomKey = typingRoomKey(event.channel_id, event.conversation_id);
        if (!roomKey) {
          return;
        }
        if (event.is_typing) {
          typingStore.setTyping(roomKey, event.user_id, event.username ?? event.user_id);
        } else {
          typingStore.clearTyping(roomKey, event.user_id);
        }
        return;
      }

      // Confirm with the backend before signing out (a forged nudge can't); errors count as registered.
      if (event.type === 'device_revoked') {
        const userId = currentUserIdRef.current;
        const check = revokeCheckRef.current;
        if (!userId || !shouldRecheckRevocation(check.lastAt, check.inFlight, performance.now())) {
          return;
        }
        check.inFlight = true;
        // Bounded, so a hung call cannot leave the debounce stuck in flight.
        withTimeout(invoke<boolean>('is_current_device_registered', { userId }), REVOKE_RECHECK_TIMEOUT_MS)
          .then((stillRegistered) => {
            if (stillRegistered) {
              return;
            }
            console.warn('[realtime] this device was revoked — signing out');
            deviceWasRevoked();
          })
          .catch(logIgnored)
          .finally(() => {
            check.inFlight = false;
            check.lastAt = performance.now();
          });
        return;
      }

      // #2531: someone reacted to one of our messages. Re-check the setting, skip it while the
      // conversation is actively read (#2056), and quote the message only if it is ours.
      if (event.type === 'reaction') {
        const activelyReading =
          userActivityStore.isActive &&
          (event.conversation_id === selectedChannelIdRef.current ||
            event.conversation_id === selectedConversationIdRef.current);
        const base = {
          event,
          selfId: currentUserIdRef.current,
          pref: reactionPrefRef.current,
          activelyReading,
          notMine: false,
          held: true,
        };
        if (!shouldNotifyReaction(base)) {
          return;
        }
        let reacted: ReactedMessage = { held: false, not_mine: false, text: null, body_key: null };
        try {
          reacted = await invoke<ReactedMessage>('get_reacted_message', {
            conversationId: event.conversation_id,
            messageId: event.message_id,
            userId: currentUser.id,
          });
        } catch (e) {
          logIgnored(e);
        }
        if (!shouldNotifyReaction({ ...base, notMine: reacted.not_mine, held: reacted.held })) {
          return;
        }
        // Checked by shouldNotifyReaction: one emoji, or a custom emoji's `:name:`.
        const emoji = reactionEmojiDisplay(event.emoji) ?? '';
        const handle = event.sender_username ?? i18n.t('nav:statusBar.someone');
        // Named as the channel's group shows the reactor (#2003); a DM, by main profile.
        const name = event.is_dm
          ? handle
          : await channelAliasName(queryClientRef.current, currentUser.id, event.conversation_id, event.sender_id, handle);
        const copy = reactionTitle(name, event.is_dm, channelNameMapRef.current.get(event.conversation_id));
        const title = copy.title === 'name'
          ? copy.name
          : i18n.t('chat:notify.reactionTitleChannel', { name: copy.name, channel: copy.channel });
        const body = reacted.text
          ? i18n.t('chat:notify.reactionBody', { emoji, text: reacted.text })
          : i18n.t('chat:notify.reactionBodyNoText', { emoji });
        notify('reaction', {
          roomId: event.conversation_id,
          cooldownKey: event.message_id,
          messageId: event.message_id,
          title,
          body,
          senderUsername: name,
        });
        return;
      }

      // @all and @username mentions in a group (#843). Both arrive on the per-user inbox room (so
      // they reach members even when they're not in the group's LiveKit room), separate from the
      // new_message event, and fire an OS ping that normal channel messages don't — notify() still
      // suppresses it if the user has notifications off, and enforces the cooldown. The backend
      // sends `user_mention` only to the members actually named, so it routes to the louder
      // `user_mention` category. Skip our own.
      if (event.type === 'all_mention' || event.type === 'user_mention') {
        if (event.sender_id === currentUserIdRef.current) {
          return;
        }
        // Only a channel this account can see (the DS checks the group too).
        // The list may not have loaded yet, or the channel was just created: one fresh read first.
        const known = await mentionChannelKnown(event.channel_id, knownChannelIdsRef.current, async () =>
          channelIdsOf(
            await invoke<{ channels: { id: string }[] }[]>('list_user_groups_with_channels', {
              userId: currentUser.id,
            }),
          ),
        );
        if (!known) {
          return;
        }
        // #2056: a mention in the channel the user is actively reading is already seen.
        if (userActivityStore.isActive && event.channel_id === selectedChannelIdRef.current) {
          return;
        }
        // Named as the channel's group shows the sender (#2003).
        const senderUsername = await channelAliasName(
          queryClientRef.current,
          currentUser.id,
          event.channel_id,
          event.sender_id,
          event.sender_username ?? i18n.t('nav:statusBar.someone'),
        );
        notifyMention(event.type, event.channel_id, senderUsername);
        return;
      }

      if (event.type !== 'new_message') {
        return;
      }

      const channelId = event.channel_id;
      const conversationId = event.conversation_id;
      if (!(channelId ?? conversationId)) {
        return;
      }

      await wakeMessages(channelId, conversationId);
    };

    invoke('subscribe_realtime', { onEvent: channel }).catch((err) => {
      console.error('[realtime] subscribe_realtime failed:', err);
    });

    return () => {
      invoke('connect_rooms', {
        roomIds: [],
        userId: currentUser.id,
        username: currentUser.username ?? currentUser.id,
      }).catch((e) => console.warn('connect_rooms failed', e));
    };
  }, [isTauriReady, currentUser?.id]);

  // Rust diffs the room list.

  useEffect(() => {
    if (!isTauriReady || !currentUser) {
      return;
    }

    invoke('connect_rooms', {
      roomIds: allRoomIds,
      userId: currentUser.id,
      username: currentUser.username ?? currentUser.id,
    }).catch((err) => {
      console.error('[realtime] connect_rooms failed:', err);
    });
  }, [isTauriReady, allRoomIds, currentUser?.id, currentUser?.username]);

  // One-time welcome poll on sign-in, for invites received offline.
  useEffect(() => {
    if (!isTauriReady || !currentUser) {
      return;
    }
    invoke('poll_mls_welcomes', { userId: currentUser.id }).catch((err) => {
      console.warn('[realtime] startup poll_mls_welcomes failed:', err);
    });
  }, [isTauriReady, currentUser?.id]);
}
