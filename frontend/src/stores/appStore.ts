import { makeAutoObservable } from 'mobx';
import type { AppState, User, Group, Channel, MessageQueueItem, VoiceParticipant, ClientPolicyStatus } from '../types';
import type { ShareAudioState, VoiceState, VoiceGateState } from '../types/voice-state';
import { VOICE_GATE_INITIAL, voiceCounterpartyUserId } from '../types/voice-state';
import { userIdFromVoiceIdentity } from '../voice/identity';
import type { SourceList } from '../screenshare/screenShareSession';
import type { CameraSource } from '../camera/types';
import { isSpeaking } from '../voice/participantAudio';
// One-way edge: presenceStore imports nothing of ours, so this cannot cycle.
import { presenceStore } from './presenceStore';
import { chatGroupId } from '../utils/chatGroup';

type CameraRemote = { trackKey: string; width: number; height: number };
type EnrollmentApproval = { requestId: string; newDeviceId: string };
export type IncomingCall = { callId: string; roomName: string; callerId: string; callerUsername: string };
type OutgoingCall = { callId: string; calleeId: string };
// `readable`: the alert is about a message, so reading the conversation anywhere clears it (#1628).
type StatusBarAlert = {
  senderUsername: string;
  roomId: string;
  readable?: boolean;
  /** #2531: a reaction's alert opens the conversation at this message. */
  messageId?: string;
};

class AppStore implements AppState {
  currentUser: User | null = null;
  username: string | null = null;
  userAvatarUrl: string | null = null;

  selectedGroupId: string | null = null;
  selectedChannelId: string | null = null;
  /** The category a "+" on its label asked the next new channel to land in (#2031). */
  newChannelCategoryId: string | null = null;
  selectedConversationId: string | null = null;

  groups: Group[] = [];
  channels: Record<string, Channel[]> = {};
  messageQueue: MessageQueueItem[] = [];

  replyToMessageId: string | null = null;
  showThreadId: string | null = null;
  isLoading = false;
  error: string | null = null;

  unreadCounts: Record<string, number> = {};
  /** The first counts have landed: a badge from here on is news, so it may pop in (#2125). */
  unreadHydrated = false;

  // Voice + local share state; the union is in `types/voice-state.ts`.
  voiceState: VoiceState = { kind: 'idle' };

  // Bottom-bar alert for a message elsewhere; cleared on navigation.
  statusBarAlert: StatusBarAlert | null = null;

  voiceError: string | null = null;

  // Speaker state is derived from each participant's audio DU (#385).
  voiceParticipants: VoiceParticipant[] = [];

  /** Remote webcams by identity; separate from `participant.video` since both coexist (#394). */
  cameraRemotes: Record<string, CameraRemote> = {};

  /** Track key currently being viewed in the inline stream pane, if any. */
  viewingScreenShareTrackKey: string | null = null;

  // Enrollment approval takeover, set by `useLiveKitRealtime`.
  pendingEnrollmentApproval: EnrollmentApproval | null = null;

  updateRequired = false;

  // #1611: this build is below the published minimum; the whole window is the blocked page.
  clientBlocked: ClientPolicyStatus | null = null;

  // Version the in-app poller found; null = none.
  availableUpdateVersion: string | null = null;

  // When equal to selectedChannelId, MainContent shows the delete-channel confirm bar.
  pendingDeleteChannelId: string | null = null;

  // Incoming 1:1 call ringing this device.
  incomingCall: IncomingCall | null = null;

  // Outgoing 1:1 call awaiting pickup; held to address `cancel_call`.
  outgoingCall: OutgoingCall | null = null;

  constructor() {
    makeAutoObservable(this, {}, { autoBind: true });
  }

  setCurrentUser(user: User | null) {
    this.currentUser = user;
    // Presence only covers others, so it must know who "we" are.
    presenceStore.setSelfUserId(user?.id ?? null);
  }

  setUsername(username: string | null) {
    this.username = username;
    if (this.currentUser) {
      this.currentUser = {
        ...this.currentUser,
        username: username ?? this.currentUser.username,
      };
    }
  }

  setUserAvatarUrl(url: string | null) {
    this.userAvatarUrl = url;
  }

  setSelectedGroupId(groupId: string | null) {
    this.selectedGroupId = groupId;
    this.selectedChannelId = null;
  }

  setNewChannelCategoryId(categoryId: string | null) {
    this.newChannelCategoryId = categoryId;
  }

  setSelectedChannelId(channelId: string | null) {
    this.selectedChannelId = channelId;
    this.selectedConversationId = null;
  }

  setSelectedConversationId(conversationId: string | null) {
    this.selectedConversationId = conversationId;
    this.selectedChannelId = null;
  }

  setGroups(groups: Group[]) {
    this.groups = groups;
  }

  addGroup(group: Group) {
    this.groups = [...this.groups, group];
  }

  setChannels(groupId: string, channels: Channel[]) {
    this.channels = { ...this.channels, [groupId]: channels };
  }

  addChannel(channel: Channel) {
    this.channels = {
      ...this.channels,
      [channel.group_id]: [...(this.channels[channel.group_id] || []), channel],
    };
  }



  setMessageQueue(queue: MessageQueueItem[]) {
    this.messageQueue = queue;
  }

  addToMessageQueue(item: MessageQueueItem) {
    this.messageQueue = [...this.messageQueue, item];
  }

  updateMessageQueueItem(id: string, updates: Partial<MessageQueueItem>) {
    this.messageQueue = this.messageQueue.map((item) =>
      item.id === id ? { ...item, ...updates } : item,
    );
  }

  removeFromMessageQueue(id: string) {
    this.messageQueue = this.messageQueue.filter((item) => item.id !== id);
  }

  setReplyToMessageId(messageId: string | null) {
    this.replyToMessageId = messageId;
  }

  setShowThreadId(threadId: string | null) {
    this.showThreadId = threadId;
  }

  setLoading(loading: boolean) {
    this.isLoading = loading;
  }

  setError(error: string | null) {
    this.error = error;
  }

  // Whole-set replacement (#844): merging would strand a badge another device cleared.
  hydrateUnread(counts: { conversation_id: string; count: number }[]) {
    const next: Record<string, number> = {};
    for (const c of counts) {
      next[c.conversation_id] = c.count;
    }
    this.unreadCounts = next;
    this.unreadHydrated = true;
  }

  markRead(id: string) {
    if (!(id in this.unreadCounts)) {
      return;
    }
    const next = { ...this.unreadCounts };
    delete next[id];
    this.unreadCounts = next;
  }

  /** After a cursor sync moved `moved` (#1628): drop a message alert whose conversation is now read. */
  clearAlertIfRead(moved: readonly string[]) {
    const alert = this.statusBarAlert;
    if (!alert || !alert.readable || !moved.includes(alert.roomId)) {
      return;
    }
    if ((this.unreadCounts[alert.roomId] ?? 0) > 0) {
      return;
    }
    this.statusBarAlert = null;
  }

  unreadFor(items: { id: string }[]): number {
    return items.reduce((sum, x) => sum + (this.unreadCounts[x.id] ?? 0), 0);
  }

  /** The open chat's group: a channel's, never a DM's (#2126). Roles and aliases read this, not `selectedGroupId`. */
  get chatGroupId(): string | null {
    return chatGroupId(this);
  }

  get totalUnread(): number {
    return Object.values(this.unreadCounts).reduce((sum, n) => sum + n, 0);
  }

  // Each transition guards on `voiceState.kind`; bad ones are logged and dropped.
  voiceStartJoining(channelId: string, counterpartyUserId: string | null) {
    if (this.voiceState.kind !== 'idle') {
      console.warn('[voiceState] voiceStartJoining ignored:', this.voiceState.kind);
      return;
    }
    this.voiceState = { kind: 'joining', channelId, counterpartyUserId, gate: VOICE_GATE_INITIAL };
    this.voiceError = null;
  }

  voiceJoined() {
    if (this.voiceState.kind !== 'joining') {
      console.warn('[voiceState] voiceJoined ignored:', this.voiceState.kind);
      return;
    }
    const { channelId, counterpartyUserId, gate } = this.voiceState;
    this.voiceState = {
      kind: 'joined',
      channelId,
      counterpartyUserId,
      micMuted: gate.self_muted,
      gate,
      // Assume a mic until the backend says otherwise via `mic_availability`.
      micAvailable: true,
      speakerAvailable: true,
      reconnecting: null,
      share: { kind: 'idle' },
      camera: { kind: 'idle' },
    };
  }

  voiceSetSpeakerAvailable(available: boolean) {
    if (this.voiceState.kind !== 'joined') {
      return;
    }
    this.voiceState = { ...this.voiceState, speakerAvailable: available };
  }

  /** Mirror of the manager's reconnect state; `null` once the room is back. */
  voiceSetReconnecting(reconnecting: { attempt: number } | null) {
    if (this.voiceState.kind !== 'joined') {
      return;
    }
    this.voiceState = { ...this.voiceState, reconnecting };
  }

  voiceJoinFailed(error: string) {
    if (this.voiceState.kind !== 'joining') {
      console.warn('[voiceState] voiceJoinFailed ignored:', this.voiceState.kind);
      return;
    }
    this.voiceState = { kind: 'idle' };
    this.voiceError = error;
  }

  voiceStartLeaving() {
    if (this.voiceState.kind !== 'joining' && this.voiceState.kind !== 'joined') {
      console.warn('[voiceState] voiceStartLeaving ignored:', this.voiceState.kind);
      return;
    }
    this.voiceState = { kind: 'leaving', channelId: this.voiceState.channelId };
  }

  voiceLeft() {
    this.voiceState = { kind: 'idle' };
  }

  voiceSetMicMuted(muted: boolean) {
    if (this.voiceState.kind !== 'joined') {
      return;
    }
    this.voiceState = { ...this.voiceState, micMuted: muted };
  }

  /** Mirror the Rust-owned gate snapshot (#849); `micMuted` follows it. While `joining` it is the manager's prediction. */
  voiceSetGate(gate: VoiceGateState) {
    if (this.voiceState.kind === 'joined') {
      this.voiceState = { ...this.voiceState, gate, micMuted: gate.self_muted };
    } else if (this.voiceState.kind === 'joining') {
      this.voiceState = { ...this.voiceState, gate };
    }
  }

  voiceSetMicAvailable(available: boolean) {
    if (this.voiceState.kind !== 'joined') {
      return;
    }
    this.voiceState = { ...this.voiceState, micAvailable: available };
  }

  /** The click landed: busy until the source list (or the Linux portal) answers. */
  shareStartEnumerating() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'idle') {
      return;
    }
    this.voiceState = { ...this.voiceState, share: { kind: 'enumerating' } };
  }

  /** Enumeration ended without a share (a cancelled portal emits no event): back to idle. */
  shareEnumerationSettled() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'enumerating') {
      return;
    }
    this.voiceState = { ...this.voiceState, share: { kind: 'idle' } };
  }

  shareStartPicking(sources: SourceList) {
    if (
      this.voiceState.kind !== 'joined' ||
      (this.voiceState.share.kind !== 'idle' && this.voiceState.share.kind !== 'enumerating')
    ) {
      console.warn('[voiceState] shareStartPicking ignored:', this.voiceState.kind, 'share=', this.voiceState.kind === 'joined' ? this.voiceState.share.kind : 'n/a');
      return;
    }
    this.voiceState = { ...this.voiceState, share: { kind: 'picking', sources } };
  }

  shareCancelPicker() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'picking') {
      return;
    }
    this.voiceState = { ...this.voiceState, share: { kind: 'idle' } };
  }

  shareStartStarting(withAudio = false) {
    if (this.voiceState.kind !== 'joined') {
      console.warn('[voiceState] shareStartStarting ignored:', this.voiceState.kind);
      return;
    }
    // From idle or enumerating (Linux portal path) or picking (macOS in-app picker).
    if (
      this.voiceState.share.kind !== 'idle' &&
      this.voiceState.share.kind !== 'enumerating' &&
      this.voiceState.share.kind !== 'picking'
    ) {
      console.warn('[voiceState] shareStartStarting ignored, share=', this.voiceState.share.kind);
      return;
    }
    this.bufferedShareAudio = null;
    this.voiceState = {
      ...this.voiceState,
      share: { kind: 'starting', startedAt: performance.now(), withAudio },
    };
  }

  /** An audio event that arrived while `starting`, consumed by shareStarted. */
  private bufferedShareAudio: ShareAudioState | null = null;

  shareStarted(trackId: string, dimensions: { width: number; height: number } | null) {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'starting') {
      console.warn('[voiceState] shareStarted ignored:', this.voiceState.kind, this.voiceState.kind === 'joined' ? this.voiceState.share.kind : 'n/a');
      return;
    }
    // Starts `pending`: the backend announces audio with its own event, maybe already buffered.
    const audio: ShareAudioState = this.voiceState.share.withAudio
      ? this.bufferedShareAudio ?? { kind: 'pending' }
      : { kind: 'off' };
    this.bufferedShareAudio = null;
    this.voiceState = {
      ...this.voiceState,
      share: { kind: 'active', trackId, dimensions, audio },
    };
  }

  shareAudioStarted() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'active') {
      if (this.voiceState.kind === 'joined' && this.voiceState.share.kind === 'starting') {
        this.bufferedShareAudio = { kind: 'live' };
      }
      return;
    }
    this.voiceState = {
      ...this.voiceState,
      share: { ...this.voiceState.share, audio: { kind: 'live' } },
    };
  }

  /** Audio unavailable or stopped; the video share continues. */
  shareAudioUnavailable(reason: string) {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'active') {
      if (this.voiceState.kind === 'joined' && this.voiceState.share.kind === 'starting') {
        this.bufferedShareAudio = { kind: 'unavailable', reason };
      }
      return;
    }
    this.voiceState = {
      ...this.voiceState,
      share: { ...this.voiceState.share, audio: { kind: 'unavailable', reason } },
    };
  }

  shareSetDimensions(dimensions: { width: number; height: number } | null) {
    if (this.voiceState.kind !== 'joined' || this.voiceState.share.kind !== 'active') {
      return;
    }
    this.voiceState = {
      ...this.voiceState,
      share: { ...this.voiceState.share, dimensions },
    };
  }

  shareFailed(error: string) {
    if (this.voiceState.kind !== 'joined') {
      console.warn('[voiceState] shareFailed ignored, voice=', this.voiceState.kind);
      return;
    }
    this.bufferedShareAudio = null;
    this.voiceState = {
      ...this.voiceState,
      share: { kind: 'failed', error },
    };
  }

  shareStopped() {
    if (this.voiceState.kind !== 'joined') {
      return;
    }
    this.bufferedShareAudio = null;
    this.voiceState = { ...this.voiceState, share: { kind: 'idle' } };
  }

  /** The click landed: busy until the device list answers. */
  cameraStartEnumerating() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.camera.kind !== 'idle') {
      return;
    }
    this.voiceState = { ...this.voiceState, camera: { kind: 'enumerating' } };
  }

  /** Enumeration ended without a capture: back to idle. */
  cameraEnumerationSettled() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.camera.kind !== 'enumerating') {
      return;
    }
    this.voiceState = { ...this.voiceState, camera: { kind: 'idle' } };
  }

  cameraStartPicking(cameras: CameraSource[]) {
    if (
      this.voiceState.kind !== 'joined' ||
      (this.voiceState.camera.kind !== 'idle' && this.voiceState.camera.kind !== 'enumerating')
    ) {
      console.warn('[voiceState] cameraStartPicking ignored:', this.voiceState.kind, 'camera=', this.voiceState.kind === 'joined' ? this.voiceState.camera.kind : 'n/a');
      return;
    }
    this.voiceState = { ...this.voiceState, camera: { kind: 'picking', cameras } };
  }

  cameraCancelPicker() {
    if (this.voiceState.kind !== 'joined' || this.voiceState.camera.kind !== 'picking') {
      return;
    }
    this.voiceState = { ...this.voiceState, camera: { kind: 'idle' } };
  }

  cameraStartStarting() {
    if (this.voiceState.kind !== 'joined') {
      console.warn('[voiceState] cameraStartStarting ignored:', this.voiceState.kind);
      return;
    }
    // From idle or enumerating (a direct start) or picking (after a device pick).
    if (
      this.voiceState.camera.kind !== 'idle' &&
      this.voiceState.camera.kind !== 'enumerating' &&
      this.voiceState.camera.kind !== 'picking'
    ) {
      console.warn('[voiceState] cameraStartStarting ignored, camera=', this.voiceState.camera.kind);
      return;
    }
    this.voiceState = {
      ...this.voiceState,
      camera: { kind: 'starting', startedAt: performance.now() },
    };
  }

  cameraStarted(deviceId: string, dimensions: { width: number; height: number } | null) {
    if (this.voiceState.kind !== 'joined' || this.voiceState.camera.kind !== 'starting') {
      console.warn('[voiceState] cameraStarted ignored:', this.voiceState.kind, this.voiceState.kind === 'joined' ? this.voiceState.camera.kind : 'n/a');
      return;
    }
    this.voiceState = {
      ...this.voiceState,
      camera: { kind: 'active', deviceId, dimensions },
    };
  }

  cameraFailed(error: string) {
    if (this.voiceState.kind !== 'joined') {
      console.warn('[voiceState] cameraFailed ignored, voice=', this.voiceState.kind);
      return;
    }
    this.voiceState = {
      ...this.voiceState,
      camera: { kind: 'failed', error },
    };
  }

  cameraStopped() {
    if (this.voiceState.kind !== 'joined') {
      return;
    }
    this.voiceState = { ...this.voiceState, camera: { kind: 'idle' } };
  }

  setStatusBarAlert(alert: StatusBarAlert | null) {
    this.statusBarAlert = alert;
  }

  setVoiceError(message: string | null) {
    this.voiceError = message;
  }

  setVoiceParticipants(participants: VoiceParticipant[]) {
    this.voiceParticipants = participants;
  }

  // A computed, so it can't drift from the participants (#385).
  get voiceActiveSpeakerIds(): string[] {
    return this.voiceParticipants
      .filter((p) => isSpeaking(p.audio))
      .map((p) => p.identity);
  }

  /** The 1:1 call peer's display name once they are in the room; a computed, so observers only wake when the name changes, not on every speaking flip (#874). */
  get voiceCounterpartyName(): string | null {
    const peerId = voiceCounterpartyUserId(this.voiceState);
    if (!peerId) {
      return null;
    }
    const peer = this.voiceParticipants.find((p) => userIdFromVoiceIdentity(p.identity) === peerId);
    return peer?.name ?? null;
  }

  get isLocalSpeaking(): boolean {
    const local = this.voiceParticipants.find((p) => p.isLocal);
    return local ? isSpeaking(local.audio) : false;
  }

  setViewingScreenShareTrackKey(k: string | null) {
    this.viewingScreenShareTrackKey = k;
  }

  upsertCameraRemote(identity: string, info: CameraRemote) {
    this.cameraRemotes = { ...this.cameraRemotes, [identity]: info };
  }

  /** Remove a remote camera; safe for non-camera track keys. */
  removeCameraRemote(trackKey: string) {
    const next: Record<string, CameraRemote> = {};
    for (const [id, info] of Object.entries(this.cameraRemotes)) {
      if (info.trackKey !== trackKey) {
        next[id] = info;
      }
    }
    this.cameraRemotes = next;
  }

  setPendingEnrollmentApproval(p: EnrollmentApproval | null) {
    this.pendingEnrollmentApproval = p;
  }

  setUpdateRequired(v: boolean) {
    this.updateRequired = v;
  }

  setClientBlocked(status: ClientPolicyStatus | null) {
    this.clientBlocked = status;
  }

  setAvailableUpdateVersion(v: string | null) {
    this.availableUpdateVersion = v;
  }

  setPendingDeleteChannelId(channelId: string | null) {
    this.pendingDeleteChannelId = channelId;
  }

  setIncomingCall(call: IncomingCall | null) {
    this.incomingCall = call;
  }

  setOutgoingCall(call: OutgoingCall | null) {
    this.outgoingCall = call;
  }

  logout() {
    this.currentUser = null;
    presenceStore.setSelfUserId(null);
    this.username = null;
    this.userAvatarUrl = null;
    this.selectedGroupId = null;
    this.selectedChannelId = null;
    this.selectedConversationId = null;
    this.groups = [];
    this.channels = {};
    this.messageQueue = [];
    this.replyToMessageId = null;
    this.showThreadId = null;
    this.isLoading = false;
    this.error = null;
    this.unreadCounts = {};
    this.unreadHydrated = false;
    this.voiceState = { kind: 'idle' };
    this.statusBarAlert = null;
    this.voiceError = null;
    this.voiceParticipants = [];
    this.cameraRemotes = {};
    this.viewingScreenShareTrackKey = null;
    this.pendingEnrollmentApproval = null;
    this.pendingDeleteChannelId = null;
    this.incomingCall = null;
    this.outgoingCall = null;
  }
}

export const appStore = new AppStore();
