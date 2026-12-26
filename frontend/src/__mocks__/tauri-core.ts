/** Browser mock for @tauri-apps/api/core (VITE_PLAYWRIGHT); state seeds from window.__POLLIS_PRELOAD__. */

import {
  appendChannel,
  channelBlocks,
  deleteCategory,
  flattenBlocks,
  moveCategory,
  moveChannel,
} from '../utils/channelLayout';
import { deriveSlug } from '../utils/urlRouting';

interface MockUser {
  id: string;
  email: string;
  username: string;
}

interface MockGroup {
  id: string;
  name: string;
  description?: string;
  owner_id: string;
  created_at: string;
  current_user_role?: string;
}

interface MockChannel {
  id: string;
  group_id: string;
  name: string;
  description?: string;
  /** The stored kind of a channel made before #2557 ("voice"): clients no longer read it. */
  channel_type?: string;
  /** #2031: the category it sits in; absent = the uncategorised block. */
  category_id?: string | null;
  /** #2555: `secret` = only `members` see it; absent = public. */
  visibility?: 'public' | 'secret';
  /** #2555: a secret channel's members, as `secret_channel_member` holds them. */
  members?: MockSecretMember[];
  /** #2581: the roles a secret channel is given to (`admin` or role ids). */
  role_ids?: string[];
}

/** #2555: one row of a secret channel's member list. */
interface MockSecretMember {
  user_id: string;
  added_by: string;
  added_at: string;
  /** #2581: `false` for someone in it only through its roles. */
  direct?: boolean;
}

/** #2031: a group's channel category. */
interface MockCategory {
  id: string;
  group_id: string;
  name: string;
}

interface MockMessage {
  id: string;
  conversation_id: string;
  sender_id: string;
  content?: string;
  reply_to_id?: string;
  /** ISO-8601; a number is the legacy epoch-seconds shape, only for specs of `toMs` (#874). */
  sent_at: string | number;
  edited_at?: string;
  thread_id?: string;
  /** The durable outbox (#1335): our own message not delivered yet. */
  send_state?: 'pending' | 'failed';
  /** The edit outbox (#1555): our edit, not confirmed yet; `content` holds it. */
  edit_state?: 'pending' | 'failed';
  /** The sender's link preview (#1987), as the core reads it from the trailer. */
  link_preview?: Record<string, unknown> | null;
  /** A forwarded message's source author (#1180), as the core reads it from the origin trailer. */
  origin?: Record<string, unknown> | null;
  /** Deleted for everyone: a tombstone with no text. */
  deleted_at?: string;
}

/** Mirrors `ThreadSummary` in `pollis-core/src/commands/messages/types.rs`. */
interface MockThreadSummary {
  thread_id: string;
  reply_count: number;
  last_reply_at?: string;
}

interface MockProfile {
  id: string;
  username?: string;
  preferred_name?: string;
  phone?: string;
  avatar_url?: string;
  email?: string;
}

/// The only code the mocked email-change flow accepts, for BOTH of its codes.
const MOCK_OTP_CODE = '000000';
/// The Secret Key a `newAccount` signup hands back (#1924).
const MOCK_NEW_SECRET_KEY = 'A3-MOCK42-SECRET-KEY00-FOR-SIGNUP';

/// `verify_otp` rejects this code as the DS's 401 does (#1305).
const MOCK_WRONG_OTP_CODE = '111111';
/// `verify_otp` accepts this code, then a later bootstrap step fails (#1305).
const MOCK_POST_VERIFY_FAILURE_CODE = '500500';

interface MockGroupMember {
  user_id: string;
  username?: string;
  display_name?: string;
  avatar_url?: string;
  role: 'admin' | 'member';
  joined_at: string;
  /** #1182: a bot account (the Bot badge). */
  is_bot?: boolean;
}

/** A bot host (#1182), as `get_bot` returns it (camelCase, like every bot command). */
interface MockBotHost {
  deviceId: string;
  name: string;
  platform?: string | null;
  lastSeenAt: string | null;
  createdAt: string;
}

/** A bot (#1182): `BotSummary` fields plus its hosts; `hostCount` is derived. */
interface MockBot {
  userId: string;
  groupId: string;
  displayName: string;
  username: string;
  createdBy: string;
  createdAt: string;
  hosts: MockBotHost[];
}

/**
 * A bot's App (#2005), as `get_bot_app` returns it minus the ids: the approved App, what the
 * runtime reports, and the build waiting for approval. Preloaded by a spec as realistic data
 * (`e2e/bot-app-approval.spec.ts`); `channels` defaults to the group's channels.
 */
interface MockBotApp {
  approved: Record<string, any> | null;
  approvalRefusal: { code: string; detail: string } | null;
  report: { state: 'running' | 'awaiting_approval' | 'refused'; reason: string; detail: string; updatedAt: string } | null;
  pending: Record<string, any> | null;
  running?: { appHash: string; version: string; autoUpdated: boolean } | null;
  channels?: Array<{ id: string; name: string }>;
  latestSeq: number;
}

/// #1182: the pairing code the mock "pollis-bot" printed; anything else is a mismatch.
const MOCK_BOT_PAIR_CODE = 'K7M2Q9XA';
/// #1182: a code whose pairing request has expired.
const MOCK_BOT_EXPIRED_CODE = 'EXP1RED0';
/// #1182: mirrors `MAX_BOTS_PER_GROUP` in pollis-api.
const MOCK_GROUP_BOT_CAP = 25;

interface MockDmChannel {
  id: string;
  created_by: string;
  created_at: string;
  members: Array<{ user_id: string; username?: string; added_by: string; added_at: string }>;
}

/** One Vault entry (#107). Mirrors `VaultMessage` in `hooks/queries/useVault`. */
interface MockVaultMessage {
  id: string;
  user_id: string;
  content: string;
  created_at: string;
  updated_at: string;
  pinned: boolean;
  /** The Vault's queue (#2100): stored, not yet saved. */
  send_state?: 'pending' | 'failed' | 'rejected';
}

interface MockBookmark {
  message_id: string;
  conversation_id: string;
  saved_at: string;
}

/** One pin (#99): a snapshot of the message at pin time, as `PinnedMessage` in pollis-core. */
interface MockPin {
  id: string;
  conversation_id: string;
  message_id: string;
  pinned_by: string;
  pinned_at: string;
  content: string;
  sender_id: string;
  sender_username?: string | null;
  sent_at: string;
  /** #2127: the message's preview, sealed with the snapshot. */
  link_preview?: Record<string, unknown> | null;
  /** #2430: an imported or forwarded message's origin, sealed with the snapshot. */
  origin?: unknown;
}

/** One custom emoji (#848). Mirrors `CustomEmoji` in `frontend/src/types`. */
interface MockCustomEmoji {
  group_id: string;
  group_name: string;
  shortcode: string;
  content_hash: string;
  content_type: string;
  animated: boolean;
  size_bytes: number;
  created_by: string;
}

/** Mirrors `InviteLinkSummary` (#847): no token, the server stores only its hash. */
interface MockInviteLink {
  id: string;
  group_id: string;
  created_at: string;
  creator_username: string | null;
  expires_at: string | null;
  max_uses: number | null;
  uses: number;
  revoked_at: string | null;
}

/** Mirrors `GroupInvite` in `hooks/queries/useGroups`, plus its group (#1506). */
interface MockGroupInvite {
  id: string;
  group_id: string;
  invitee_id: string;
  invitee_username: string | null;
  /** #2085: the invitee's display name, with the row. */
  invitee_preferred_name?: string | null;
  inviter_id: string;
  inviter_username: string | null;
  created_at: string;
}

/** Mirrors `PendingInvite` in `hooks/queries/useGroups` (#1560). */
interface MockPendingInvite {
  id: string;
  group_id: string;
  group_name: string;
  inviter_id: string;
  inviter_username?: string;
  created_at: string;
  channels?: MockChannel[];
}

/** Mirrors `VoiceInputMode` in `pollis-core/src/commands/voice/gate.rs`. */
type MockVoiceInputMode = 'voice_activity' | 'push_to_talk';

/** Port of `TransmitGate` (pollis-core/src/commands/voice/gate.rs, #849); the UI reads derived states. */
interface MockVoiceGate {
  mode: MockVoiceInputMode;
  self_muted: boolean;
  deafened: boolean;
  ptt_held: boolean;
  muted_before_deafen: boolean;
}

/** Mirrors `MessageReceipts` in `pollis-core/src/commands/messages/receipts.rs`; user-id lists, not flags. */
interface MockReceipt {
  message_id: string;
  delivered_by: string[];
  read_by: string[];
  /** Reader id → when they read it (#2140); a preload may leave it out. */
  read_at?: Record<string, string>;
}

/** Mirrors `PendingEnrollmentRequest` (#1096): no code. `correctCode` is mock-only and never listed. */
interface MockPendingEnrollment {
  request_id: string;
  new_device_id: string;
  created_at: string;
  expires_at: string;
  correctCode: string;
}

/** #1735: mirrors `HistoryTransfer` in `services/api.ts`. */
interface MockHistoryTransfer {
  transfer_id: string;
  role: 'source' | 'receiver';
  peer_device_id: string;
  peer_device_name: string | null;
  via: 'link' | 'sibling';
  state: string;
  chunks_done: number;
  rows_done: number;
  rows_skipped: number;
  deferred_conversations: number;
  estimated_total?: number | null;
  error?: string | null;
  updated_at: string;
}

interface MockTransferSource {
  device_id: string;
  device_name: string | null;
  platform?: string | null;
  last_active_at?: string | null;
  online: boolean;
  supports_transfer?: boolean | null;
  approved_this_device?: boolean | null;
}

interface MockPendingTransferRequest {
  transfer_id: string;
  requester_device_id: string;
  requester_device_name: string | null;
  requester_added_at: string | null;
  via: 'link' | 'sibling';
  pin_required: boolean;
  created_at: string;
}

/** A per-group alias (#2003), as `list_group_aliases` returns it. */
interface MockGroupAlias {
  group_id: string;
  user_id: string;
  display_name: string | null;
  avatar_url: string | null;
}

/** #294: a group role, as `list_group_roles` returns it. */
interface MockGroupRole {
  id: string;
  group_id: string;
  name: string;
  mentionable: boolean;
  discord_role_id: string | null;
  member_ids: string[];
  builtin?: boolean;
}

/** #294: a typed role name as pollis-core normalizes it (`pollis_api::roles::role_name_from`), ASCII only. */
function roleNameMock(raw: string): string | null {
  const name = raw
    .replace(/^@/, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32)
    .replace(/-+$/, '');
  return name || null;
}

/** #294: names a group's own role may never take (`pollis_api::roles::RESERVED_ROLE_NAMES`). */
const RESERVED_ROLE_NAMES = ['all', 'everyone', 'here', 'admin', 'admins'];

/** #294: a typed role name as pollis-core checks it: normalized, refused when empty or reserved. */
function checkedRoleNameMock(raw: string): string {
  const normal = roleNameMock(raw);
  if (!normal) {
    throw 'core_error:role_name_invalid: A role name needs a letter or a number.';
  }
  if (RESERVED_ROLE_NAMES.includes(normal)) {
    throw 'core_error:role_name_reserved: That name is taken by Pollis.';
  }
  return normal;
}

/** #294: the built-in Admin role of `groupId`: its members are the group's admins. */
function adminRoleOf(groupId: string): MockGroupRole {
  const roster = store.groupMembers[groupId] ?? [];
  const me = store.session?.id;
  const admins = roster.filter((m) => m.role === 'admin').map((m) => m.user_id);
  if (admins.length === 0 && me && roleInGroup(groupId) === 'admin') {
    admins.push(me);
  }
  return {
    id: 'admin',
    group_id: groupId,
    name: 'admin',
    mentionable: store.adminRoleMentionable[groupId] ?? false,
    discord_role_id: null,
    member_ids: admins,
    builtin: true,
  };
}

/** #294: the role, when this user may manage it (an admin of its group). */
function adminRoleMock(groupId: string, roleId: string): MockGroupRole {
  if (roleInGroup(groupId) !== 'admin') {
    throw 'core_error:group_admin_only: only group admins can manage roles';
  }
  const tag = store.groupRoles.find((x) => x.id === roleId && x.group_id === groupId);
  if (!tag) {
    throw 'Forbidden';
  }
  return tag;
}

/** #294: the DS wakes the group's rooms when its tags change. */
function emitRolesChanged(groupId: string): void {
  // #2581: the group's secret channels follow their roles first, as the DS's triggers do.
  syncRoleChannels(groupId);
  queueMicrotask(() => (window as any).__emitRealtimeEvent?.({ type: 'roles_changed', group_id: groupId }));
}

/** #2581: who holds role `roleId` of `groupId` (the Admin role is the group's admins). */
function roleHolders(groupId: string, roleId: string): string[] {
  if (roleId === 'admin') {
    return adminRoleOf(groupId).member_ids;
  }
  return store.groupRoles.find((x) => x.id === roleId && x.group_id === groupId)?.member_ids ?? [];
}

/** #2581: the channel's roles `userId` holds. */
function rolesHeld(channel: MockChannel, userId: string): string[] {
  return (channel.role_ids ?? []).filter((r) => roleHolders(channel.group_id, r).includes(userId));
}

/**
 * #2581: keep every role-synced secret channel of `groupId` in step with its roles, as migration
 * 000078's triggers do: holders join (`direct: false`), and someone in it only through roles they
 * no longer hold leaves. A direct member always stays.
 */
function syncRoleChannels(groupId: string): void {
  const me = store.session?.id ?? '';
  for (const channel of store.channels[groupId] ?? []) {
    if (channel.visibility !== 'secret' || !(channel.role_ids ?? []).length && !(channel.members ?? []).some((m) => m.direct === false)) {
      continue;
    }
    const kept = (channel.members ?? []).filter((m) => m.direct !== false || rolesHeld(channel, m.user_id).length > 0);
    const holders = new Set((channel.role_ids ?? []).flatMap((r) => roleHolders(groupId, r)));
    for (const user_id of holders) {
      if (!kept.some((m) => m.user_id === user_id)) {
        kept.push({ user_id, added_by: me, added_at: nowIso(), direct: false });
      }
    }
    channel.members = kept;
  }
}

/** #1180: one group's Discord move, as the mock core and relay hold it (`e2e/discord-move*.spec.ts`). */
interface MockDiscordMove {
  status: {
    state: 'none' | 'linking' | 'review' | 'copying' | 'live' | 'finished';
    server_name: string | null;
    server_id: string | null;
    channels: { done: number; total: number };
    messages: { done: number; total: number | null };
    files: { done: number; total: number | null };
    eta_seconds: number | null;
    people: { moved: number; total: number };
    invite_pinned: boolean;
    lock_channels: boolean | null;
    /** #2545: why Discord's approval failed, while linking. */
    link_error: string | null;
  };
  /** #2545: started from New group: the DS renames the group after the server at link time. */
  nameFromServer?: boolean;
  /** The relay's view of the server once the bot is on it; `discord_move_preview` returns it. */
  preview: {
    server: { id: string; name: string };
    retention_warning: string | null;
    channels: {
      discord_id: string;
      name: string;
      slug: string;
      category: string | null;
      private: boolean;
      proposed: { action: 'merge'; pollis_channel_id: string } | { action: 'create' } | { action: 'skip' };
    }[];
  } | null;
  /** What the pages asked for. */
  begins: number;
  completes: Record<string, string>[];
  mapping: { discord_id: string; action: string; pollis_channel_id?: string }[] | null;
  reminds: number;
  undos: number;
  finishes: boolean[];
  /** A spec sets it to see Remind refused as too soon. */
  remindTooSoon?: boolean;
}

/** #1180: someone whose messages a move brought in, as `imported_authors` returns them. */
interface MockImportedAuthor {
  source: string;
  external_id: string;
  display_name: string;
  message_count: number;
  claimed_by: string | null;
  assigned_by_admin: boolean;
  deleted: boolean;
}

/** #1180: a moved group's Discord invite, by token: it admits through Connect Discord only. */
interface MockDiscordInvite {
  group_id: string;
  group_name: string;
  server_name: string;
  channels: { id: string; group_id: string; name: string }[];
}

/** One person in a channel's call, as `list_voice_participants` answers (#2557). */
interface MockCallMember {
  identity: string;
  name: string;
  avatar_url?: string | null;
}

interface MockStore {
  /** #2557: who is in each channel's call, by channel id (a test edits it, then emits `voice_joined`). */
  voiceRooms: Record<string, MockCallMember[]>;
  /** #1180: each group's Discord move, by group id. */
  discordMoves: Record<string, MockDiscordMove>;
  /** #1180: each moved group's imported authors. */
  importedAuthors: Record<string, MockImportedAuthor[]>;
  /** #1180: `assign_imported_author` calls, in order. */
  assignments: { groupId: string; source: string; externalId: string; userId: string | null }[];
  /** #1180: Discord-gated invites, by token. */
  discordInvites: Record<string, MockDiscordInvite>;
  /** #1180: whether the relay is offered (`move_sources` lists Discord). */
  discordRelay: boolean;
  /** #2465: each group's claim records, unrevoked, in the order posted. */
  discordClaims: Record<string, MockDiscordClaim[]>;
  /** #1182: every bot, with its hosts; its member row lives in `groupMembers`. */
  bots: MockBot[];
  /** #2005: each bot's App, by bot user id. */
  botApps: Record<string, MockBotApp>;
  /** #2018: each group's slash commands, as `list_group_commands` returns them. */
  groupCommands: Record<string, unknown[]>;
  /** #2003: every alias the mock DS holds, of members past and present. */
  groupAliases: MockGroupAlias[];
  /** #294: every group's own roles, as `list_group_roles` returns them (after the Admin role). */
  groupRoles: MockGroupRole[];
  /** #294: who may mention each group's built-in Admin role (default: only admins). */
  adminRoleMentionable: Record<string, boolean>;
  /** Bytes `upload_public_file` received, served back by `get_public_file_url`. */
  uploadedFiles: Record<string, string>;
  /** #1338: the DS has called this device revoked; every command refuses. */
  deviceRevoked: boolean;
  /** `logout`'s last `deleteData`, so a spec can see what the app asked for. */
  lastLogoutDeleteData: boolean | null;
  session: MockUser | null;
  profile: MockProfile | null;
  groups: MockGroup[];
  /** Per group, in display order (#2031): uncategorised first, then category by category. */
  channels: Record<string, MockChannel[]>;
  /** #2031: per group, in order. */
  categories: Record<string, MockCategory[]>;
  /** #2031: refuse every arrangement write, as the DS does a non-admin. */
  failArrange: boolean;
  /** #2555: users with no device whose build can show a secret channel. */
  needsUpdate: string[];
  /** #2555: the groups' `admin_visibility`; `count` (the default) names nothing. */
  secretPolicy: 'none' | 'count' | 'details';
  messages: Record<string, MockMessage[]>;
  // Thread replies (#825), keyed by the ROOT message's id.
  threadMessages: Record<string, MockMessage[]>;
  threadSummaries: Record<string, MockThreadSummary[]>;
  dmChannels: MockDmChannel[];
  // Pending message requests (#1971); `list_dm_requests` returns them.
  dmRequests: MockDmChannel[];
  groupMembers: Record<string, MockGroupMember[]>;
  bookmarks: MockBookmark[];
  pins: MockPin[];
  vaultMessages: MockVaultMessage[];
  customEmoji: MockCustomEmoji[];
  inviteLinks: MockInviteLink[];
  groupInvites: MockGroupInvite[];
  pendingInvites: MockPendingInvite[];
  /** Open device-enrollment requests the approval takeover renders (#1096). */
  pendingEnrollments: MockPendingEnrollment[];
  /** What the UI actually submitted to `approve_device_enrollment`. */
  enrollmentApprovals: { requestId: string; verificationCode: string }[];
  /** Every `reset_identity_and_recover` call that got past the email check (#2466). */
  identityResets: { userId: string; confirmEmail: string }[];
  /** QR device link (#1207): accepted PIN, scripted `await_device_link` statuses, approvals. */
  deviceLinkPin: string;
  deviceLinkScript: unknown[];
  deviceLinkApprovals: string[];
  /** Reverse QR sign-in (#1361): offers made, scripted `await_device_offer` statuses, cancels. */
  deviceOffers: number;
  deviceOfferScript: unknown[];
  deviceOfferCancels: number;
  /** Abuse reports filed through `report_user` (#1213), args verbatim. */
  reports: Record<string, unknown>[];
  enrollmentWait: 'none' | 'pending' | 'approved';
  voiceGate: MockVoiceGate;
  // Receipts (#857), keyed by conversation id; DM-only, so a channel id must render nothing.
  receipts: Record<string, MockReceipt[]>;
  reactions: Record<string, { emoji: string; user_ids: string[]; count: number; imported?: number }[]>;
  // Held decoded; see `readPreferences`.
  preferences: Record<string, unknown>;
  clipboard: string;
  // Auto-lock (#851): last pushed window (null = Off) and activity count; Rust owns the timer.
  autoLockMinutes: number | null;
  activityReports: number;
  // Opt-in pagination (#874); off returns each conversation in one page.
  paginate: boolean;
  // Export (#856): what the save dialog returns; null = cancelled.
  exportSavePath: string | null;
  /** Diagnostics (#1305): where `save_diagnostics` last wrote; null until it does. */
  savedDiagnosticsPath: string | null;
  /** Outbox (#1335): while true every send fails as offline; see `window.__tauriFailSends`. */
  failSends: boolean;
  /** #2100: a Vault save is stored in the queue, then fails to reach the DS ("Not saved"). */
  failVaultSaves: boolean;
  /** #2055: the OS says there is no network, so a failed send is not retried in place; `window.__tauriSetOffline`. */
  knownOffline: boolean;
  /** #2469: the Delivery Service cannot be reached; `window.__tauriSetDsDown`. Lists come from the saved copy, ingests fail. */
  dsDown: boolean;
  /** #2469: the core's `ds_unreachable`: whether the last list or ingest read was served offline. */
  dsUnreachable: boolean;
  /** #2055: the core's in-place retry delays (2 s / 5 s / 15 s); specs shorten them. */
  outboxRetryDelaysMs: number[];
  /** Per-channel mute (#1431). */
  mutedChannels: string[];
  /** #1628: this device's read cursor per conversation (a message id); preloaded messages start read. */
  readCursors: Record<string, string>;
  /** #1628: positions another device read and pushed; `refresh_read_cursors` merges them. */
  readElsewhere: Record<string, string>;
  /** #2482: verification decisions another device pushed (peer id → verified); `refresh_verifications` merges them. */
  verifiedElsewhere: Record<string, boolean>;
  /** #2056: every `report_push_activity` this device sent, in order (true = in use). */
  pushActivity: boolean[];
  /** #2110: every `set_presence_active` this device sent, in order (true = in use). */
  presenceActivity: boolean[];
  /** #1628: message ids an ingest already stored, so a replay or receipt wake reports no news. */
  ingested: string[];
  /** Security-event log (#1548), any order. */
  securityEvents: MockSecurityEvent[];
  /** Safety-number change notices (#1605), as a headless fetch would have left them. */
  keyChangeNotices: Array<{ id: number; peer_user_id: string; detected_at: string }>;
  /** `is_permission_granted`'s answer; off by default, as on a fresh install. */
  notificationPermission: boolean;
  /** The minimum-version check (#1611): what `check_client_policy` answers, and what a 426 left. */
  clientPolicy: MockClientPolicyStatus;
  /** #1735: other devices that could send history, open requests from siblings, and transfers. */
  historySources: MockTransferSource[];
  historyPending: MockPendingTransferRequest[];
  historyTransfers: MockHistoryTransfer[];
  /** The PIN `approve_history_transfer` accepts when a request needs one. */
  historyPin: string;
  /** One list of progress frames per `run_history_transfer` call; none left = the run waits for `__historyTransferStep`. */
  historyRunScript: Partial<MockHistoryTransfer>[][];
  historyRequests: Array<{ sourceDeviceId: string; via: string }>;
  historyApprovals: Array<{ transferId: string; pin: string | null }>;
  historyDeclines: string[];
  historyCancels: string[];
  historyRuns: string[];
  /** #1901: whether the caller's ringback loop is playing (`start_ringback` / `stop_ringback`). */
  ringback: boolean;
  /** The call id the next `start_call` returns. */
  nextCallId: string;
}

/** Mirrors `ClientPolicyStatus` in `pollis-core/src/client_policy.rs`. */
interface MockClientPolicyStatus {
  blocked: boolean;
  platform: string | null;
  version: string | null;
  minimum: string | null;
  message: string | null;
  source: 'network' | 'cache' | 'ds' | 'none';
}

const ALLOWED_POLICY: MockClientPolicyStatus = {
  blocked: false,
  platform: 'macos',
  version: '1.17.0',
  minimum: null,
  message: null,
  source: 'none',
};

// Only `core` and `/event` are aliased; real modules like `/window` throw without __TAURI_INTERNALS__.
(window as any).__TAURI_INTERNALS__ = (window as any).__TAURI_INTERNALS__ ?? {
  metadata: {
    currentWindow: { label: 'main' },
    currentWebview: { windowLabel: 'main', label: 'main' },
  },
  plugins: {},
  invoke: (cmd: string, args?: Record<string, unknown>) => invoke(cmd, args),
  transformCallback: () => 0,
  convertFileSrc: (path: string) => path,
  registerListener: () => {},
  unregisterListener: () => {},
  runCallback: () => {},
};

/** Vite can inline a second copy of this module into the lazy plugin chunk; it forwards to the first. */
const PRIMARY_HOOKS = [
  '__tauriMock',
  '__tauriFailSends',
  '__tauriSetOffline',
  '__tauriRevokeDevice',
  '__tauriRejectWith',
  '__tauriSetClientPolicy',
  '__tauriInvokeCounts',
  '__resetTauriInvokeCounts',
  '__tauriLastArgs',
  '__tauriHold',
  '__tauriRelease',
  '__tauriSetLatency',
  '__tauriInvokeLog',
  '__emitRealtimeEvent',
  '__discordMoveReturns',
  '__discordMoveProgress',
  '__discordClaimReturns',
  '__historyTransferStep',
] as const;
const primaryInvoke = (window as any).__tauriMockInvoke as
  | ((command: string, args?: Record<string, unknown>) => Promise<unknown>)
  | undefined;
const primaryHooks: Record<string, unknown> | null = primaryInvoke
  ? Object.fromEntries(PRIMARY_HOOKS.map((name) => [name, (window as any)[name]]))
  : null;

const preload = (window as any).__POLLIS_PRELOAD__ ?? {};

/** Preloads give preferences as an object or its JSON string; keep the object. */
function readPreferences(raw: unknown): Record<string, unknown> {
  if (typeof raw === 'string') {
    try {
      return JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return {};
    }
  }
  if (raw && typeof raw === 'object') {
    return raw as Record<string, unknown>;
  }
  return {};
}

const store: MockStore = {
  discordMoves: (preload.discordMoves as Record<string, MockDiscordMove> | undefined) ?? {},
  importedAuthors: (preload.importedAuthors as Record<string, MockImportedAuthor[]> | undefined) ?? {},
  assignments: [],
  discordInvites: (preload.discordInvites as Record<string, MockDiscordInvite> | undefined) ?? {},
  discordRelay: preload.discordRelay !== false,
  discordClaims: (preload.discordClaims as Record<string, MockDiscordClaim[]> | undefined) ?? {},
  bots: (preload.bots as MockBot[] | undefined) ?? [],
  botApps: (preload.botApps as Record<string, MockBotApp> | undefined) ?? {},
  groupCommands: (preload.groupCommands as Record<string, unknown[]> | undefined) ?? {},
  groupAliases: (preload.groupAliases as MockGroupAlias[] | undefined) ?? [],
  groupRoles: (preload.groupRoles as MockGroupRole[] | undefined) ?? [],
  adminRoleMentionable: (preload.adminRoleMentionable as Record<string, boolean> | undefined) ?? {},
  voiceRooms: (preload.voiceRooms as Record<string, MockCallMember[]> | undefined) ?? {},
  uploadedFiles: {},
  deviceRevoked: false,
  lastLogoutDeleteData: null,
  session: preload.session ?? null,
  profile: preload.profile ?? null,
  groups: preload.groups ?? [],
  channels: preload.channels ?? {},
  messages: preload.messages ?? {},
  threadMessages: preload.threadMessages ?? {},
  threadSummaries: preload.threadSummaries ?? {},
  dmChannels: preload.dmChannels ?? [],
  dmRequests: preload.dmRequests ?? [],
  groupMembers: preload.groupMembers ?? {},
  bookmarks: preload.bookmarks ?? [],
  pins: preload.pins ?? [],
  vaultMessages: preload.vaultMessages ?? [],
  customEmoji: preload.customEmoji ?? [],
  inviteLinks: preload.inviteLinks ?? [],
  groupInvites: preload.groupInvites ?? [],
  pendingInvites: preload.pendingInvites ?? [],
  pendingEnrollments: preload.pendingEnrollments ?? [],
  enrollmentApprovals: [],
  identityResets: [],
  deviceLinkPin: (preload.deviceLinkPin as string | undefined) ?? '1234',
  deviceLinkScript: (preload.deviceLinkScript as unknown[] | undefined) ?? [],
  deviceLinkApprovals: [],
  deviceOffers: 0,
  deviceOfferScript: (preload.deviceOfferScript as unknown[] | undefined) ?? [],
  deviceOfferCancels: 0,
  reports: [],
  enrollmentWait: (preload.enrollmentWait as 'none' | 'pending' | 'approved' | undefined) ?? 'none',
  voiceGate: {
    mode: 'voice_activity',
    self_muted: false,
    deafened: false,
    ptt_held: false,
    muted_before_deafen: false,
  },
  receipts: preload.receipts ?? {},
  reactions: preload.reactions ?? {},
  preferences: readPreferences(preload.preferences),
  clipboard: '',
  autoLockMinutes: null,
  activityReports: 0,
  paginate: preload.paginate === true,
  exportSavePath:
    preload.exportSavePath === undefined
      ? '/Users/alice/Downloads/pollis-archive.json'
      : preload.exportSavePath,
  savedDiagnosticsPath: null,
  failSends: preload.failSends === true,
  failVaultSaves: preload.failVaultSaves === true,
  knownOffline: preload.knownOffline === true,
  dsDown: preload.dsDown === true,
  dsUnreachable: false,
  outboxRetryDelaysMs: (preload.outboxRetryDelaysMs as number[] | undefined) ?? [2_000, 5_000, 15_000],
  mutedChannels: (preload.mutedChannels as string[] | undefined) ?? [],
  categories: (preload.categories as Record<string, MockCategory[]> | undefined) ?? {},
  failArrange: preload.failArrange === true,
  needsUpdate: (preload.needsUpdate as string[] | undefined) ?? [],
  secretPolicy: (preload.secretPolicy as 'none' | 'count' | 'details' | undefined) ?? 'count',
  readCursors:
    (preload.readCursors as Record<string, string> | undefined) ??
    Object.fromEntries(
      Object.entries((preload.messages ?? {}) as Record<string, MockMessage[]>)
        .filter(([, msgs]) => msgs.length > 0)
        .map(([id, msgs]) => [id, msgs[msgs.length - 1].id]),
    ),
  readElsewhere: {},
  verifiedElsewhere: {},
  pushActivity: [],
  presenceActivity: [],
  ingested: Object.values((preload.messages ?? {}) as Record<string, MockMessage[]>).flatMap((msgs) =>
    msgs.map((m) => m.id),
  ),
  securityEvents: (preload.securityEvents as MockSecurityEvent[] | undefined) ?? [],
  keyChangeNotices:
    (preload.keyChangeNotices as MockStore['keyChangeNotices'] | undefined) ?? [],
  notificationPermission: preload.notificationPermission === true,
  clientPolicy: { ...ALLOWED_POLICY, ...(preload.clientPolicy ?? {}) },
  historySources: (preload.historySources as MockTransferSource[] | undefined) ?? [],
  historyPending: (preload.historyPending as MockPendingTransferRequest[] | undefined) ?? [],
  historyTransfers: (preload.historyTransfers as MockHistoryTransfer[] | undefined) ?? [],
  historyPin: (preload.historyPin as string | undefined) ?? '1234',
  historyRunScript: (preload.historyRunScript as Partial<MockHistoryTransfer>[][] | undefined) ?? [],
  historyRequests: [],
  historyApprovals: [],
  historyDeclines: [],
  historyCancels: [],
  historyRuns: [],
  ringback: false,
  nextCallId: (preload.nextCallId as string | undefined) ?? 'call_mock',
};

(window as any).__tauriMock = store;
(window as any).__tauriFailSends = (fail: boolean) => {
  store.failSends = fail;
};
(window as any).__tauriFailVaultSaves = (fail: boolean) => {
  store.failVaultSaves = fail;
};
(window as any).__tauriSetOffline = (offline: boolean) => {
  store.knownOffline = offline;
};
(window as any).__tauriSetDsDown = (down: boolean) => {
  store.dsDown = down;
};

/** Every unsent message in the store, oldest first — what `flush_outbox` walks. */
function unsentMessages(): MockMessage[] {
  return Object.values(store.messages)
    .flat()
    .filter((m) => m.send_state !== undefined);
}

/** Ids a send or Retry is retrying in place (#2055); a drain's failure leaves them `pending`. */
const retryingIds = new Set<string>();

/** One attempt, as the drain makes it: a failure marks it `failed` unless a retry is still to come. */
function deliverMock(message: MockMessage): MockMessage {
  if (message.send_state === undefined) {
    return message;
  }
  if (store.failSends) {
    if (!retryingIds.has(message.id)) {
      message.send_state = 'failed';
    }
    throw new Error('network unreachable');
  }
  delete message.send_state;
  return message;
}

/** A send or Retry, as the core runs it (#2055): `pending` across the retry delays, `failed` once they are spent or the OS says offline. */
async function deliverWithRetries(message: MockMessage): Promise<MockMessage> {
  message.send_state = 'pending';
  retryingIds.add(message.id);
  try {
    for (const delay of [...store.outboxRetryDelaysMs, null]) {
      try {
        return deliverMock(message);
      } catch (err) {
        if (delay === null || store.knownOffline) {
          throw err;
        }
      }
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
    throw new Error('unreachable');
  } catch (err) {
    if (message.send_state !== undefined) {
      message.send_state = 'failed';
    }
    throw err;
  } finally {
    retryingIds.delete(message.id);
  }
}

/** #1338: once revoked, every command rejects except these. */
const WORKS_WHEN_REVOKED = new Set([
  'logout',
  'list_known_accounts',
  'wipe_local_data',
  'is_current_device_revoked',
]);
(window as any).__tauriRevokeDevice = () => {
  store.deviceRevoked = true;
};

/** What the next `check_client_policy` answers (#1611); `get_client_policy_status` too. */
(window as any).__tauriSetClientPolicy = (status: Partial<MockClientPolicyStatus>) => {
  store.clientPolicy = { ...ALLOWED_POLICY, ...status };
};

/** #1826: `get_media_url` fails for these R2 keys (a dropped network) until `__tauriFailMedia(key, false)`. */
const failingMediaKeys = new Set<string>((preload.failMediaKeys ?? []) as string[]);
(window as any).__tauriFailMedia = (key: string, fail: boolean) => {
  if (fail) {
    failingMediaKeys.add(key);
  } else {
    failingMediaKeys.delete(key);
  }
};

/** #2109: files the operator removed; their media commands fail with the core's `attachment_removed`. */
const removedMediaKeys = new Set<string>((preload.removedMediaKeys ?? []) as string[]);
(window as any).__tauriRemoveMedia = (key: string) => {
  removedMediaKeys.add(key);
};

/** `video_poster_cache` (#1894), by content hash. */
const localVideoPosters = new Map<string, { jpeg: string | null; blurhash: string; width: number; height: number }>();

/** Reject every `cmd` call with `message` until cleared, without revoking (#1338). */
const rejectWith = new Map<string, string>();
(window as any).__tauriRejectWith = (cmd: string, message: string | null) => {
  if (message === null) {
    rejectWith.delete(cmd);
  } else {
    rejectWith.set(cmd, message);
  }
};

/** Per-command invoke tally (#874), read via `window.__tauriInvokeCounts`. */
const invokeCounts: Record<string, number> = {};
(window as any).__tauriInvokeCounts = invokeCounts;
(window as any).__resetTauriInvokeCounts = () => {
  for (const key of Object.keys(invokeCounts)) {
    delete invokeCounts[key];
  }
};

// What `read_clipboard_files` / `_image` / `_text` return (#1794); empty by default.
const osClipboard: { files: string[]; image: number[]; text: string | null } = { files: [], image: [], text: null };
(window as any).__setOsClipboard = (next: { files?: string[]; image?: number[]; text?: string | null }) => {
  osClipboard.files = next.files ?? [];
  osClipboard.image = next.image ?? [];
  osClipboard.text = next.text ?? null;
};

/** The window's app-icon state (#2262): the badge count and the byte size of the icon last set. */
const windowChrome: { badge: number | null; iconBytes: number | null } = { badge: null, iconBytes: null };
(window as any).__tauriWindowChrome = windowChrome;
const mockImages = new Map<number, number>();

/** Reply gating (#1040): `__tauriHold(cmd)` parks replies until `__tauriRelease(cmd)`. */
const heldReplies = new Map<string, Array<() => void>>();
const lastInvokeArgs: Record<string, unknown> = {};
(window as any).__tauriLastArgs = lastInvokeArgs;
(window as any).__tauriHold = (command: string) => {
  if (!heldReplies.has(command)) {
    heldReplies.set(command, []);
  }
};
// Commands a spec parks from the first call (`holdCommands` preload), e.g. the launch policy check.
for (const command of (preload.holdCommands ?? []) as string[]) {
  heldReplies.set(command, []);
}
/**
 * Chat latency (#2141): each reply settles this many ms after the call, as a round trip to
 * the DS would; `*` covers every command not named. Set after boot with `__tauriSetLatency`
 * (a spec keeps the boot fast), or from the `invokeLatencyMs` preload.
 */
const invokeLatencyMs: Record<string, number> = { ...((preload.invokeLatencyMs ?? {}) as Record<string, number>) };
(window as any).__tauriSetLatency = (next: Record<string, number>) => {
  for (const key of Object.keys(invokeLatencyMs)) {
    delete invokeLatencyMs[key];
  }
  Object.assign(invokeLatencyMs, next);
};
/** When each command was called and settled (`performance.now()`), for tap→confirmed (#2141). */
const invokeLog: Array<{ command: string; args: Record<string, unknown>; at: number; settledAt: number | null }> = [];
(window as any).__tauriInvokeLog = invokeLog;
(window as any).__tauriRelease = (command: string) => {
  const waiting = heldReplies.get(command) ?? [];
  heldReplies.delete(command);
  for (const settle of waiting) {
    settle();
  }
};

function generateId(): string {
  return Math.random().toString(36).slice(2, 11);
}

function botSummaryMock(bot: MockBot) {
  const { hosts, ...summary } = bot;
  return { ...summary, hostCount: hosts.length };
}

function findBotMock(botUserId: string): MockBot {
  const bot = store.bots.find((b) => b.userId === botUserId);
  if (!bot) {
    throw `bot not found: ${botUserId}`;
  }
  return bot;
}

/** #2465: a claim record as the mock keeps it; `accepted` is computed on read, as the core does. */
interface MockDiscordClaim {
  claimId: string;
  discordUserId: string;
  userId: string;
  claimedAt: number;
}

/** #2465: claims waiting on the browser, by nonce; a spec settles them with `__discordClaimReturns`. */
const discordClaimWaits = new Map<string, { groupId: string }>();
/** #2545: what the relay holds for a claim until the app picks it up (`discord_claim_pickup`). */
const discordClaimResults = new Map<string, { claim: unknown } | { error: string }>();
const discordClaimStarted = new Map<string, string>();
/** #1180: claims started from a Discord-gated invite: finishing one joins the group. */
const discordClaimInvites = new Map<string, string>();

/** #2465: the core's `evaluate`: the earliest claim per Discord account is the accepted one. */
function discordClaimsView(groupId: string) {
  const list = [...(store.discordClaims[groupId] ?? [])].sort(
    (a, b) => a.claimedAt - b.claimedAt || a.claimId.localeCompare(b.claimId),
  );
  const seen = new Set<string>();
  return list.map((c) => {
    const accepted = !seen.has(c.discordUserId);
    seen.add(c.discordUserId);
    return { ...c, accepted };
  });
}

/** #1180: a group's Discord move, created unstarted on first use. */
function discordMoveMock(groupId: string): MockDiscordMove {
  return (store.discordMoves[groupId] ??= {
    status: emptyMoveStatus(),
    preview: null,
    begins: 0,
    completes: [],
    mapping: null,
    reminds: 0,
    undos: 0,
    finishes: [],
  });
}

function emptyMoveStatus(): MockDiscordMove['status'] {
  return {
    state: 'none',
    server_name: null,
    server_id: null,
    channels: { done: 0, total: 0 },
    messages: { done: 0, total: null },
    files: { done: 0, total: null },
    eta_seconds: null,
    people: { moved: 0, total: 0 },
    invite_pinned: false,
    lock_channels: null,
    link_error: null,
  };
}

/** #1180: the status changed; the DS wakes the group's room with `discord_move_status`. */
function emitMoveStatus(groupId: string): void {
  queueMicrotask(() => (window as any).__emitRealtimeEvent?.({ type: 'discord_move_status', group_id: groupId }));
}

/** #1180: the move's admin-only actions refuse a member as the core does. */
function requireMoveAdminMock(groupId: string): void {
  if (roleInGroup(groupId) !== 'admin') {
    throw 'core_error:group_admin_only: only group admins can move a group';
  }
}

/** #1180: messages the move brought in for one author now show as `userId`'s (null: unclaimed). */
function attributeImportedMock(groupId: string, externalId: string, userId: string | null): void {
  for (const ch of store.channels[groupId] ?? []) {
    for (const m of store.messages[ch.id] ?? []) {
      const o = m.origin as Record<string, unknown> | null | undefined;
      if (o && o.author_id === externalId) {
        m.origin = { ...o, claimed_user_id: userId, on_pollis: userId !== null };
      }
    }
  }
  const authors = store.importedAuthors[groupId] ?? [];
  const moved = authors.filter((a) => a.claimed_by).length;
  const move = store.discordMoves[groupId];
  if (move) {
    move.status.people = { ...move.status.people, moved };
  }
}

/** Bots are managed by the group's admins only. */
function requireAdminMock(groupId: string): void {
  const me = store.session?.id;
  const admin = (store.groupMembers[groupId] ?? []).some((m) => m.user_id === me && m.role === 'admin')
    || store.groups.some((g) => g.id === groupId && g.current_user_role === 'admin');
  if (!admin) {
    throw 'Forbidden: only group admins manage bots';
  }
}

function botAppMock(botUserId: string): MockBotApp {
  return (store.botApps[botUserId] ??= {
    approved: null,
    approvalRefusal: null,
    report: null,
    pending: null,
    latestSeq: 0,
  });
}

function botAppViewMock(groupId: string, botUserId: string) {
  const app = botAppMock(botUserId);
  const channels = app.channels ?? (store.channels[groupId] ?? []).map((c) => ({ id: c.id, name: c.name }));
  return JSON.parse(
    JSON.stringify({
      botUserId,
      groupId,
      approved: app.approved,
      approvalRefusal: app.approvalRefusal,
      report: app.report,
      pending: app.pending,
      running: app.running ?? null,
      channels,
      latestSeq: app.latestSeq,
    }),
  );
}

/**
 * `approve_bot_app` with the core's refusals: the manifest hash and the App hash (or developer
 * key) must be what the page showed, and the grants never wider than the manifest.
 */
/** #2387: an App hash Pollis has blocked; the DS refuses its approval with `app_not_available`. */
const MOCK_BLOCKED_APP_HASH = 'b'.repeat(64);

function approveBotAppMock(input: Record<string, any>) {
  if (input.appHash === MOCK_BLOCKED_APP_HASH) {
    throw 'bot app approval refused (400): app_not_available';
  }
  const app = botAppMock(input.botUserId);
  const { pending, approved } = app;
  const matches = (v: Record<string, any> | null) =>
    !!v &&
    v.manifestHash === input.manifestHash &&
    (input.development
      ? input.developerKey && (input.developerKey === v.developerKey || input.developerKey === approved?.developerKey)
      : input.appHash && input.appHash === v.appHash);
  const shown = matches(pending) ? pending : matches(approved) ? approved : null;
  if (!shown) {
    throw 'app_approval_changed: the App changed since this page loaded; look again';
  }
  const manifest = shown.manifest;
  const g = input.grants;
  const wider =
    g.history > manifest.read.history ||
    g.egress.some((h: string) => !manifest.egress.includes(h)) ||
    g.actions.some((a: string) => !manifest.actions.includes(a)) ||
    g.events.some((e: string) => !manifest.read.events.includes(e));
  if (wider) {
    throw 'grants are wider than the manifest';
  }
  const at = nowIso();
  app.latestSeq += 1;
  app.approved = {
    seq: app.latestSeq,
    development: !!input.development,
    appHash: input.development ? null : input.appHash,
    developerKey: input.development ? input.developerKey : null,
    manifestHash: input.manifestHash,
    manifest,
    grants: g,
    source: input.development ? null : shown.source ?? null,
    autoUpdate: input.development ? false : !!input.autoUpdate,
    approverUserId: store.session?.id ?? '',
    issuedAt: Math.floor(Date.now() / 1000),
    cannotSendOutside: !g.egress.some((h: string) => manifest.egress.includes(h)),
  };
  if (shown === pending) {
    app.pending = null;
  }
  app.approvalRefusal = null;
  app.report = { state: 'running', reason: '', detail: '', updatedAt: at };
  app.running = input.development
    ? null
    : { appHash: input.appHash, version: manifest.version, autoUpdated: false };
}

/** #2383: a code from a runtime too old to name its App. */
const MOCK_BOT_OLD_RUNTIME_CODE = 'N3EDAPP2';

/** #2389: a code whose host runs a developer's test build (`pollis app dev`), signed with a developer key. */
const MOCK_BOT_DEV_CODE = 'D3VK3YAA';
/** #2389: a code whose host runs an App allowed to contact one internet host. */
const MOCK_BOT_EGRESS_CODE = 'NETW0RKA';

/**
 * The App the mock host files with a new bot's pairing request (#2383): the neat example App, or
 * (#2389) a developer's test build of it, or an App that may contact api.example.com.
 */
function pairingAppMock(groupId: string, code: string = MOCK_BOT_PAIR_CODE) {
  const egress = code === MOCK_BOT_EGRESS_CODE;
  const developerKey = code === MOCK_BOT_DEV_CODE ? 'ZGV2ZWxvcGVyLWtleS1mb3ItbmVhdC10ZXN0cw==' : null;
  const manifest = {
    name: egress ? 'linear-sync' : 'neat',
    version: '0.1.0',
    description: egress
      ? 'Files messages in #bugs as Linear issues.'
      : 'Says it is neat whenever someone else does.',
    triggers: ['messages'],
    read: { channels: ['*'], history: egress ? 7 : 0, events: ['created'] },
    actions: egress ? ['post', 'react'] : ['post'],
    state: { quota: egress ? 4096 : 0 },
    egress: egress ? ['api.example.com'] : [],
    commands: [],
    schedules: [],
  };
  const channels = (store.channels[groupId] ?? []).map((c) => ({ id: c.id, name: c.name }));
  return {
    deviceName: 'studio-mac',
    app: {
      appHash: developerKey ? null : 'f16504bc0dd146980c0e7566b8c2a1b85bc663e948962616aae6e8a445b4ddc4',
      manifestHash: '3b1f0c2d4e5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0',
      manifest,
      source: 'embedded:app.wasm',
      developerKey,
      changes: [],
      widens: false,
      suggestedGrants: {
        channels: channels.map((c) => ({ id: c.id, name: c.name.toLowerCase() })),
        history: manifest.read.history,
        events: ['created'],
        actions: [...manifest.actions],
        egress: [...manifest.egress],
      },
    },
    channels,
  };
}

function checkNewBotCodeMock(code: string): void {
  const filesAnApp = code === MOCK_BOT_OLD_RUNTIME_CODE || code === MOCK_BOT_DEV_CODE || code === MOCK_BOT_EGRESS_CODE;
  checkBotCodeMock(filesAnApp ? MOCK_BOT_PAIR_CODE : code);
  if (code === MOCK_BOT_OLD_RUNTIME_CODE) {
    throw 'pairing_needs_app: this bot program is too old to say which App it runs; update it and pair again';
  }
}

function checkBotCodeMock(code: string): void {
  if (code === MOCK_BOT_EXPIRED_CODE) {
    throw 'pairing_request_expired: the pairing request has expired';
  }
  if (code !== MOCK_BOT_PAIR_CODE) {
    throw 'pairing_code_mismatch: the typed code does not match the host';
  }
}

function nowIso(): string {
  return new Date().toISOString();
}

interface MessageCursor {
  sent_at: string;
  id: string;
}

interface MockSecurityEvent {
  id: string;
  kind: string;
  device_id: string | null;
  created_at: string;
  metadata: string | null;
}

interface SecurityEventCursor {
  created_at: string;
  id: string;
}

/** One keyset page of security events, as the DS serves it (#1548). */
function securityEventsPage(
  limit: number | null | undefined,
  before: SecurityEventCursor | null | undefined,
  kinds: string[] | null | undefined,
): { events: MockSecurityEvent[]; next_cursor: SecurityEventCursor | null } {
  const size = Math.min(Math.max(limit ?? 100, 1), 500);
  const cmp = (a: SecurityEventCursor, b: SecurityEventCursor) =>
    a.created_at === b.created_at
      ? a.id < b.id ? -1 : a.id > b.id ? 1 : 0
      : a.created_at < b.created_at ? -1 : 1;
  const matching = [...store.securityEvents]
    .filter((e) => !kinds || kinds.length === 0 || kinds.includes(e.kind))
    .filter((e) => !before || cmp(e, before) < 0)
    .sort((a, b) => cmp(b, a));
  const events = matching.slice(0, size);
  const last = events[events.length - 1];
  return {
    events,
    next_cursor:
      matching.length > size && last ? { created_at: last.created_at, id: last.id } : null,
  };
}

/** One page, newest-last; with `paginate` off, the whole conversation. */
function readMessagePage(
  conversationId: string,
  limit?: number,
  cursor?: MessageCursor | null,
): { messages: MockMessage[]; next_cursor: MessageCursor | null } {
  const all = store.messages[conversationId] ?? [];
  if (!store.paginate) {
    return { messages: all, next_cursor: null };
  }
  // `sent_at` may be the legacy number, so compare as strings.
  const at = (m: MockMessage) => String(m.sent_at);
  const chronological = [...all].sort((a, b) =>
    at(a) === at(b) ? a.id.localeCompare(b.id) : at(a).localeCompare(at(b)),
  );
  const older = cursor
    ? chronological.filter(
        (m) =>
          at(m) < cursor.sent_at ||
          (at(m) === cursor.sent_at && m.id < cursor.id),
      )
    : chronological;
  const size = limit && limit > 0 ? limit : older.length;
  const page = older.slice(Math.max(older.length - size, 0));
  const oldestReturned = page[0];
  const hasMore = oldestReturned !== undefined && older.length > page.length;
  return {
    messages: page,
    next_cursor: hasMore
      ? { sent_at: at(oldestReturned), id: oldestReturned.id }
      : null,
  };
}

/** The conversation in log order — `sent_at`, then `id`, the page reads' tie-break. */
function chronologicalMessages(conversationId: string): MockMessage[] {
  const at = (m: MockMessage) => String(m.sent_at);
  return [...(store.messages[conversationId] ?? [])].sort((a, b) =>
    at(a) === at(b) ? a.id.localeCompare(b.id) : at(a).localeCompare(at(b)),
  );
}

/** `read_messages_around` (#850, #1039): `limit` either side of the anchor, newest-first. */
function readMessagesAround(
  conversationId: string,
  messageId: string,
  limit?: number,
): { messages: MockMessage[]; next_cursor: MessageCursor | null } {
  const chronological = chronologicalMessages(conversationId);
  if (!store.paginate) {
    return { messages: chronological, next_cursor: null };
  }
  const anchorIndex = chronological.findIndex((m) => m.id === messageId);
  if (anchorIndex === -1) {
    return { messages: [], next_cursor: null };
  }
  const size = limit && limit > 0 ? limit : chronological.length;
  const from = Math.max(anchorIndex - size, 0);
  const page = chronological.slice(from, anchorIndex + size + 1).reverse();
  const oldest = page[page.length - 1];
  return {
    messages: page,
    next_cursor: from > 0 ? { sent_at: String(oldest.sent_at), id: oldest.id } : null,
  };
}

/** `read_messages_after` (#1039): oldest `limit` rows newer than `cursor`, newest-first. */
function readMessagesAfter(
  conversationId: string,
  cursor: MessageCursor,
  limit?: number,
): { messages: MockMessage[]; next_cursor: MessageCursor | null } {
  const at = (m: MockMessage) => String(m.sent_at);
  const newer = chronologicalMessages(conversationId).filter(
    (m) =>
      at(m) > cursor.sent_at || (at(m) === cursor.sent_at && m.id > cursor.id),
  );
  if (!store.paginate || !limit || limit <= 0) {
    return { messages: newer.reverse(), next_cursor: null };
  }
  const page = newer.slice(0, limit).reverse();
  const newest = page[0];
  return {
    messages: page,
    next_cursor:
      page.length === limit ? { sent_at: at(newest), id: newest.id } : null,
  };
}

/** The `_att` refs in a message body, or none for plain text / bad JSON. */
function parseAttachmentRefs(
  content: string,
): { hash: string; key: string; name?: string; ct?: string }[] {
  if (!content.startsWith('{')) {
    return [];
  }
  try {
    const parsed = JSON.parse(content) as { _att?: unknown };
    return Array.isArray(parsed._att)
      ? (parsed._att as { hash?: string; key?: string; name?: string; ct?: string }[])
          .filter((a) => a.hash && a.key)
          .map((a) => ({ hash: a.hash as string, key: a.key as string, name: a.name, ct: a.ct }))
      : [];
  } catch {
    return [];
  }
}

function findMessage(messageId: string): MockMessage | undefined {
  for (const conversationId of Object.keys(store.messages)) {
    const hit = store.messages[conversationId].find((m) => m.id === messageId);
    if (hit) {
      return hit;
    }
  }
  return undefined;
}

/** #1180/#1179: an import's preload (`discordImport` / `slackImport`): `preview` is real `pollis-import`
 *  output, the Slack one with `preview_archived` (archived channels included) beside it. */
function importPreload(source: string): any {
  const data = (preload as any)[`${source}Import`];
  if (!data?.preview) {
    throw new Error(`no ${source} export found there`);
  }
  return data;
}

function importBase(source: string, includeArchived: boolean): any {
  const data = importPreload(source);
  return includeArchived && data.preview.preview_archived ? data.preview.preview_archived : data.preview;
}

/** What an import plan becomes against `groupId`'s current state (or a new group). */
function importPlanFor(source: string, groupId: string | null, includeArchived: boolean): any {
  const base = importBase(source, includeArchived);
  const plan = JSON.parse(JSON.stringify(base.plan));
  if (groupId) {
    const cats = store.categories[groupId] ?? [];
    const catName = (id: string | null | undefined) => cats.find((k) => k.id === id)?.name.toLowerCase() ?? null;
    const chans = (store.channels[groupId] ?? []).map((c) => `${catName(c.category_id)}|${c.name.toLowerCase()}`);
    const emoji = store.customEmoji.filter((e) => e.group_id === groupId).map((e) => e.shortcode);
    for (const k of plan.categories) {
      k.exists = cats.some((c) => c.name.toLowerCase() === k.name.toLowerCase());
    }
    for (const c of plan.channels) {
      c.exists = chans.includes(`${c.category?.toLowerCase() ?? null}|${c.name.toLowerCase()}`);
    }
    for (const e of plan.emoji) {
      e.exists = !!e.shortcode && emoji.includes(e.shortcode);
    }
  }
  plan.totals.to_create_categories = plan.categories.filter((k: any) => !k.exists).length;
  plan.totals.to_create_channels = plan.channels.filter((c: any) => !c.exists).length;
  plan.totals.to_upload_emoji = plan.emoji.filter((e: any) => e.shortcode && !e.exists).length;
  return plan;
}

function importCandidates(name: string) {
  return store.groups
    .filter((g) => g.name.toLowerCase() === name.toLowerCase() && roleInGroup(g.id) === 'admin')
    .map((g) => ({ group_id: g.id, name: g.name }));
}

function importPreview(source: string, target: string | null, includeArchived: boolean) {
  const base = importBase(source, includeArchived);
  const candidates = importCandidates(base?.plan?.group?.name ?? '');
  let chosen: string | null = null;
  if (target && target !== 'new') {
    chosen = target;
  } else if (target === null && candidates.length === 1) {
    chosen = candidates[0].group_id;
  }
  const plan = importPlanFor(source, chosen, includeArchived);
  const group = chosen ? store.groups.find((g) => g.id === chosen) : null;
  return {
    source,
    path: base.path,
    plan,
    invite_sheet: base.invite_sheet,
    target: group ? { group_id: group.id, name: group.name } : null,
    candidates,
    include_archived: includeArchived,
  };
}

/** Email invites already sent by an import, as `groupId|email` (the DS's pending invites). */
const importInvited = new Set<string>();

function importApply(
  source: string,
  target: string | null,
  options: { include_archived?: boolean; invite_by_email?: boolean } | null,
) {
  const data = importPreload(source);
  if (data.failApply) {
    throw new Error(String(data.failApply));
  }
  const includeArchived = !!options?.include_archived;
  const base = importBase(source, includeArchived);
  let groupId = target && target !== 'new' ? target : null;
  const created = !groupId;
  if (!groupId) {
    groupId = generateId();
    store.groups.push({
      id: groupId,
      name: base.plan.group.name,
      owner_id: store.session?.id ?? 'me',
      created_at: nowIso(),
      current_user_role: 'admin',
    });
    store.channels[groupId] = [];
    store.categories[groupId] = [];
  }
  const plan = importPlanFor(source, groupId, includeArchived);
  const result = {
    group_id: groupId,
    group_name: store.groups.find((g) => g.id === groupId)!.name,
    created_group: created,
    icon_set: created,
    categories_created: 0,
    channels_created: 0,
    channels_moved: 0,
    emoji_uploaded: 0,
    categories_existing: 0,
    channels_existing: 0,
    emoji_existing: 0,
    failures: [] as { kind: string; name: string; error: string }[],
    invite_link: null as unknown,
    invite_link_existing: false,
    email_invites: [] as { username: string; display_name: string; email: string; outcome: string }[],
  };
  for (const k of plan.categories) {
    if (k.exists) {
      result.categories_existing += 1;
      continue;
    }
    store.categories[groupId] = [...(store.categories[groupId] ?? []), { id: generateId(), group_id: groupId, name: k.name }];
    result.categories_created += 1;
  }
  for (const c of plan.channels) {
    if (c.exists) {
      result.channels_existing += 1;
      continue;
    }
    const categoryId = c.category
      ? (store.categories[groupId] ?? []).find((k) => k.name.toLowerCase() === c.category.toLowerCase())?.id ?? null
      : null;
    const channel: MockChannel = {
      id: generateId(),
      group_id: groupId,
      name: c.name,
      description: c.description ?? undefined,
      category_id: categoryId,
    };
    store.channels[groupId] = appendChannel(store.channels[groupId] ?? [], store.categories[groupId] ?? [], channel);
    result.channels_created += 1;
  }
  for (const e of plan.emoji) {
    if (!e.shortcode) {
      continue;
    }
    if (e.exists) {
      result.emoji_existing += 1;
      continue;
    }
    store.customEmoji.push({
      group_id: groupId,
      group_name: result.group_name,
      shortcode: e.shortcode,
      content_hash: generateId(),
      content_type: e.animated ? 'image/gif' : 'image/webp',
      animated: e.animated,
      size_bytes: 1024,
      created_by: store.session?.id ?? 'me',
    });
    result.emoji_uploaded += 1;
  }
  const live = store.inviteLinks.some((l) => l.group_id === groupId && !l.revoked_at);
  if (live) {
    result.invite_link_existing = true;
  } else {
    const id = generateId();
    const token = `${generateId()}.${generateId()}`;
    const expiresAt = new Date(Date.now() + 7 * 24 * 3600_000).toISOString();
    store.inviteLinks.push({
      id,
      group_id: groupId,
      created_at: nowIso(),
      creator_username: store.session?.username ?? null,
      expires_at: expiresAt,
      max_uses: null,
      uses: 0,
      revoked_at: null,
    });
    result.invite_link = { id, token, url: `https://pollis.com/invite/${token}`, expires_at: expiresAt, max_uses: null };
  }
  // Email invites: `slackImport.accounts` are the emails with Pollis accounts.
  if (options?.invite_by_email) {
    const accounts: string[] = data.accounts ?? [];
    for (const p of plan.people.filter((x: any) => !x.is_bot && x.email)) {
      const key = `${groupId}|${p.email}`;
      let outcome = 'no_account';
      if (p.email === store.session?.email) {
        outcome = 'you';
      } else if (accounts.includes(p.email)) {
        outcome = importInvited.has(key) ? 'already_invited' : 'invited';
        importInvited.add(key);
      }
      result.email_invites.push({ username: p.username, display_name: p.display_name, email: p.email, outcome });
    }
  }
  return result;
}


/** #1179: the history import's per-channel cursor, by `groupId|channelId` (the core keeps it in the local store). */
const importHistoryCursor = new Map<string, number>();

/**
 * `import_channel_history`, as `pollis_core::commands::import::history` answers it, for any source:
 * one batch of the channel's messages, posted into the store. `preload.<source>Import.messages[channel]`
 * (`{ content, origin }` each) are posted as given; without them, `plan.channels[].history.messages`
 * generated Slack messages. Files listed in `preload.<source>Import.missingFiles` (by channel) are reported.
 */
function importChannelHistory(source: string, groupId: string, channel: string, limit: number) {
  const data = importPreload(source);
  if (data.failHistory) {
    throw new Error(String(data.failHistory));
  }
  const planned = data.preview.plan.channels.find((c: any) => c.source_id === channel);
  const target = (store.channels[groupId] ?? []).find((c) => c.name.toLowerCase() === planned?.name.toLowerCase());
  if (!planned || !target) {
    throw new Error('import the channels first');
  }
  const key = `${groupId}|${channel}`;
  const given = data.messages ? ((data.messages[channel] ?? []) as { content: string; origin: Record<string, unknown> }[]) : undefined;
  const total: number = given ? given.length : planned.history.messages;
  const start = importHistoryCursor.get(key) ?? 0;
  const end = Math.min(total, start + Math.max(1, limit));
  for (let i = start; i < end; i += 1) {
    const sentAt = (planned.history.first_ms ?? Date.now()) + i * 60_000;
    if (given) {
      store.messages[target.id] = [
        ...(store.messages[target.id] ?? []),
        { id: generateId(), conversation_id: target.id, sender_id: store.session?.id ?? 'me', content: given[i].content, sent_at: nowIso(), origin: given[i].origin as any },
      ];
      continue;
    }
    const msg: MockMessage = {
      id: generateId(),
      conversation_id: target.id,
      sender_id: store.session?.id ?? 'me',
      content: `Imported message ${i + 1}`,
      sent_at: nowIso(),
      origin: {
        source: 'slack',
        author_id: 'U01ANA',
        author_name: 'Ana Lima',
        author_username: 'ana',
        author_is_bot: false,
        message_id: `${Math.floor(sentAt / 1000)}.000${i}`,
        sent_at: sentAt,
        reactions: i === 0 ? [{ name: '\u{1f389}', count: 3 }] : [],
      },
    };
    store.messages[target.id] = [...(store.messages[target.id] ?? []), msg];
  }
  importHistoryCursor.set(key, end);
  const missing = (data.missingFiles?.[channel] ?? []) as unknown[];
  return {
    channel,
    channel_id: target.id,
    channel_name: planned.name,
    total,
    handled: end,
    posted: end - start,
    already_posted: 0,
    pinned: 0,
    files_uploaded: 0,
    files_missing: end > 0 ? missing : [],
    files_missing_unlisted: 0,
    failures: [],
    done: end >= total,
  };
}

/** This user's role: the roster if it names them, else the group row (#942). */
function roleInGroup(groupId: string): string | null {
  const me = store.session?.id;
  const fromRoster = me
    ? (store.groupMembers[groupId]?.find((m) => m.user_id === me)?.role ?? null)
    : null;
  if (fromRoster) {
    return fromRoster;
  }
  const group = store.groups.find((g) => g.id === groupId);
  if (!group) {
    return null;
  }
  return group.current_user_role ?? 'admin';
}

/** Mock `authz::require_member` (#917), worded as `NOT_A_MEMBER`. */
/** #2031: the DS refuses an arrangement from anyone but an admin of the group. */
function requireArrangeMock(groupId: string): void {
  const group = store.groups.find((g) => g.id === groupId);
  if (store.failArrange || !group || (group.current_user_role ?? 'admin') !== 'admin') {
    throw new Error('forbidden');
  }
}

function requireMemberMock(groupId: string): void {
  if (roleInGroup(groupId) === null) {
    throw new Error('core_error:not_group_member: you are not a member of this group');
  }
}

/** A `data:` stand-in for the loopback emoji URL; glyph derived from the shortcode. */
function emojiDataUrl(shortcode: string, contentHash: string): string {
  const hue = Number.parseInt(contentHash.slice(0, 2), 16) * 1.4;
  const letter = (shortcode[0] ?? '?').toUpperCase();
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">` +
    `<rect width="32" height="32" rx="6" fill="hsl(${hue} 70% 45%)"/>` +
    `<text x="16" y="23" font-family="monospace" font-size="20" font-weight="bold" ` +
    `text-anchor="middle" fill="#fff">${letter}</text></svg>`;
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

/** Snapshot as `TransmitGate::snapshot`; `nullGateCommands` is handled before dispatch (#888). */
function gateSnapshot(_command?: string): Record<string, unknown> | null {
  const gate = store.voiceGate;
  const transmitting = gate.self_muted
    ? false
    : gate.mode === 'voice_activity' || gate.ptt_held;
  return {
    mode: gate.mode,
    self_muted: gate.self_muted,
    deafened: gate.deafened,
    ptt_held: gate.ptt_held,
    transmitting,
  };
}

/** What a conversation id means, as `conversation_cache` answers it. */
function describeConversation(conversationId: string): {
  kind: 'channel' | 'dm' | null;
  name: string | null;
  group_id: string | null;
  group_name: string | null;
} {
  for (const group of store.groups) {
    for (const channel of store.channels[group.id] ?? []) {
      if (channel.id === conversationId) {
        return {
          kind: 'channel',
          name: channel.name,
          group_id: group.id,
          group_name: group.name,
        };
      }
    }
  }
  const dm = store.dmChannels.find((d) => d.id === conversationId);
  if (dm) {
    const peer = dm.members.find((m) => m.user_id !== store.session?.id);
    return { kind: 'dm', name: peer?.username ?? null, group_id: null, group_name: null };
  }
  return { kind: null, name: null, group_id: null, group_name: null };
}

/** The mock's `pollis_search_text`: caption plus attachment filenames. */
function searchableText(content: string): { text: string; hasAttachment: boolean } {
  if (!content.trimStart().startsWith('{')) {
    return { text: content, hasAttachment: false };
  }
  try {
    const parsed = JSON.parse(content) as {
      _txt?: string;
      _att?: { name?: string }[];
    };
    if (parsed._txt === undefined && parsed._att === undefined) {
      return { text: content, hasAttachment: false };
    }
    const names = (parsed._att ?? []).map((a) => a.name).filter(Boolean) as string[];
    return {
      text: [parsed._txt ?? '', ...names].filter(Boolean).join(' '),
      hasAttachment: (parsed._att ?? []).length > 0,
    };
  } catch {
    return { text: content, hasAttachment: false };
  }
}

function searchMessagesMock(
  rawQuery: string,
  conversationId: string | null,
  sort: 'recent' | 'relevant' | null,
  limit: number,
  offset: number,
): unknown {
  const tokens = rawQuery.trim().split(/\s+/).filter(Boolean);
  const terms: string[] = [];
  let fromUser: string | null = null;
  let inConversation: string | null = null;
  let requireAttachment = false;
  for (const token of tokens) {
    const lower = token.toLowerCase();
    if (lower.startsWith('from:')) {
      fromUser = token.slice(5).replace(/^@/, '').toLowerCase();
    } else if (lower.startsWith('in:')) {
      inConversation = token.slice(3).replace(/^[#@]/, '').toLowerCase();
    } else if (lower === 'has:attachment') {
      requireAttachment = true;
    } else {
      terms.push(lower);
    }
  }

  const usernameFor = (userId: string): string | null => {
    for (const members of Object.values(store.groupMembers)) {
      const hit = members.find((m) => m.user_id === userId);
      if (hit?.username) {
        return hit.username;
      }
    }
    for (const dm of store.dmChannels) {
      const hit = dm.members.find((m) => m.user_id === userId);
      if (hit?.username) {
        return hit.username;
      }
    }
    return store.session?.id === userId ? store.session.username ?? null : null;
  };

  const all: MockMessage[] = [];
  for (const [conv, list] of Object.entries(store.messages)) {
    if (conversationId && conv !== conversationId) {
      continue;
    }
    all.push(...list);
  }

  const matched = all.filter((m) => {
    if (!m.content) {
      return false;
    }
    const { text, hasAttachment } = searchableText(m.content);
    if (requireAttachment && !hasAttachment) {
      return false;
    }
    if (fromUser && (usernameFor(m.sender_id) ?? m.sender_id).toLowerCase() !== fromUser) {
      return false;
    }
    if (inConversation) {
      const described = describeConversation(m.conversation_id);
      if ((described.name ?? m.conversation_id).toLowerCase() !== inConversation) {
        return false;
      }
    }
    const haystack = text.toLowerCase();
    return terms.every((term) => haystack.includes(term));
  });

  const at = (m: MockMessage) => String(m.sent_at);
  const effectiveSort = sort ?? (conversationId ? 'recent' : 'relevant');
  const ordered = [...matched].sort((a, b) => {
    if (effectiveSort === 'recent') {
      return at(b).localeCompare(at(a));
    }
    // Relevance = term count, then recency; not bm25.
    const score = (m: MockMessage) => {
      const haystack = searchableText(m.content ?? '').text.toLowerCase();
      return terms.reduce((sum, term) => sum + haystack.split(term).length - 1, 0);
    };
    const delta = score(b) - score(a);
    return delta !== 0 ? delta : at(b).localeCompare(at(a));
  });

  const page = ordered.slice(offset, offset + limit);
  const results = page.map((m) => {
    const { text, hasAttachment } = searchableText(m.content ?? '');
    const described = describeConversation(m.conversation_id);
    const lower = text.toLowerCase();
    const highlights: [number, number][] = [];
    for (const term of terms) {
      let from = 0;
      for (;;) {
        const found = lower.indexOf(term, from);
        if (found < 0) {
          break;
        }
        highlights.push([found, found + term.length]);
        from = found + term.length;
      }
    }
    highlights.sort((a, b) => a[0] - b[0]);
    const merged: [number, number][] = [];
    for (const span of highlights) {
      const last = merged[merged.length - 1];
      if (last && span[0] <= last[1]) {
        last[1] = Math.max(last[1], span[1]);
      } else {
        merged.push([...span] as [number, number]);
      }
    }
    return {
      message_id: m.id,
      conversation_id: m.conversation_id,
      conversation_kind: described.kind,
      conversation_name: described.name,
      group_id: described.group_id,
      group_name: described.group_name,
      sender_id: m.sender_id,
      sender_username: usernameFor(m.sender_id),
      thread_id: m.thread_id ?? null,
      has_attachment: hasAttachment,
      has_link: /https?:\/\/|www\./i.test(text),
      content: m.content ?? '',
      sent_at: String(m.sent_at),
      snippet: { text, highlights: merged },
    };
  });

  const returned = offset + results.length;
  const searchable = all.filter((m) => m.content);
  return {
    results,
    total: ordered.length,
    next_cursor: returned < ordered.length ? { offset: returned } : null,
    sort: effectiveSort,
    corpus:
      offset === 0
        ? {
            message_count: searchable.length,
            earliest_sent_at:
              searchable.map(at).sort()[0] ?? null,
            retention_days: 0,
            indexing: false,
          }
        : { message_count: 0, earliest_sent_at: null, retention_days: 0, indexing: false },
  };
}

function handleCommand(command: string, args: Record<string, unknown>): unknown {
  // #888: a gate command that yields no snapshot also applied nothing, so the renderer's optimistic
  // paint must roll back to the unchanged truth on its re-read.
  if ((preload.nullGateCommands ?? []).includes(command)) {
    return null;
  }
  switch (command) {
    case 'get_session':
      return store.session;

    case 'get_unlock_state':
      // PIN set and unlocked, so session specs skip the PIN gate.
      return {
        last_active_user: store.session?.id ?? null,
        is_unlocked: true,
        pin_set: true,
      };

    case 'set_pin':
    case 'unlock':
    case 'lock':
      return null;

    // Auto-lock (#851): Rust times it; specs read `autoLockMinutes` and emit 'auto-lock'.
    case 'set_auto_lock_timeout':
      store.autoLockMinutes = (args.minutes as number | null) ?? null;
      return null;

    case 'report_user_activity':
      store.activityReports += 1;
      return null;

    case 'initialize_identity':
    case 'finalize_device_enrollment':
      return null;

    // Lost Secret Key (#2466): the core re-checks the typed email against the account's.
    case 'reset_identity_and_recover': {
      const { userId, confirmEmail } = args as { userId: string; confirmEmail: string };
      const stored = store.session?.email ?? '';
      if (confirmEmail.trim().toLowerCase() !== stored.trim().toLowerCase()) {
        throw 'email confirmation does not match';
      }
      store.identityResets.push({ userId, confirmEmail });
      return MOCK_NEW_SECRET_KEY;
    }

    // A falsy answer signs the app out at startup.
    case 'is_current_device_registered':
      return true;

    case 'detect_managed_install':
      return preload.managedInstall ?? null;

    case 'check_client_policy':
    case 'get_client_policy_status':
      return { ...store.clientPolicy };

    // The cache-only verdict launch reads first (#1611); none unless a spec seeds one.
    case 'peek_client_policy':
      return { ...ALLOWED_POLICY, ...(preload.clientPolicyCache ?? {}) };

    case 'detect_read_only_location':
      return null;

    // Accounts this install already knows (`knownAccounts` preload, #1924); none by default.
    case 'list_known_accounts':
      return { accounts: preload.knownAccounts ?? [], active_user_id: store.session?.id ?? null };

    // Retention (#2176): a change returns once the core has deleted and handed the space back,
    // which `retentionSaveDelayMs` stands in for.
    case 'get_message_retention':
      return (window as unknown as { __retentionDays?: number }).__retentionDays ?? 0;

    case 'set_message_retention': {
      const delay = (preload.retentionSaveDelayMs as number | undefined) ?? 0;
      return new Promise((resolve) => setTimeout(() => {
        (window as unknown as { __retentionDays?: number }).__retentionDays = args.days as number;
        resolve(null);
      }, delay));
    }

    case 'list_peer_verifications':
      return [...new Set([...verifiedPeers, ...keyChangedPeers])].map((id) => ({
        peer_user_id: id,
        verified: verifiedPeers.has(id),
        key_changed: keyChangedPeers.has(id),
      }));

    case 'list_key_change_notices': {
      const { peerUserIds } = args as { peerUserIds: string[] };
      return store.keyChangeNotices.filter((n) => peerUserIds.includes(n.peer_user_id));
    }

    // `= []` defaults don't cover `null`, so return lists.
    case 'list_dm_requests':
      return store.dmRequests;

    // Accepting a request makes it an ordinary DM (#1987's card then draws).
    case 'accept_dm_request': {
      const { dmChannelId } = args as { dmChannelId: string };
      store.dmRequests = store.dmRequests.filter((r) => r.id !== dmChannelId);
      return null;
    }

    case 'list_pending_invites':
    case 'list_join_requests':
    case 'get_join_requests':
    case 'get_group_join_requests':
    case 'list_devices':
    case 'list_user_devices':
    case 'get_pinned_messages':
      return [];

    // Seeded by a spec that shows a blocked author's message (#1965); none by default.
    case 'list_blocked_users':
      return (preload.blockedUsers ?? []) as unknown[];

    case 'list_security_events':
      return securityEventsPage(
        args.limit as number | null | undefined,
        args.before as SecurityEventCursor | null | undefined,
        args.kinds as string[] | null | undefined,
      );

    case 'list_pending_enrollment_requests':
      return store.pendingEnrollments.map((e) => ({
        request_id: e.request_id,
        new_device_id: e.new_device_id,
        created_at: e.created_at,
        expires_at: e.expires_at,
      }));

    case 'create_device_link': {
      if ((args.pin as string) !== store.deviceLinkPin) {
        throw new Error("That PIN isn't right.");
      }
      return {
        link_id: 'link_mock_1',
        qr_payload: 'pollis-link:v1:link_mock_1:BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU',
        expires_at: Math.floor(Date.now() / 1000) + 60,
      };
    }
    // Nothing scripted: never resolves, like the Rust wait.
    case 'await_device_link':
      return store.deviceLinkScript.length > 0 ? store.deviceLinkScript.shift() : new Promise(() => {});
    case 'approve_device_link':
      store.deviceLinkApprovals.push(args.linkId as string);
      return null;
    case 'cancel_device_link':
      return null;
    case 'report_user':
      store.reports.push({ ...args });
      return null;
    // Reverse direction (#1361); an empty script waits forever.
    case 'create_device_offer': {
      store.deviceOffers += 1;
      return {
        link_id: `offer_mock_${store.deviceOffers}`,
        qr_payload: `pollis-link:v2:offer_mock_${store.deviceOffers}:BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc`,
        expires_at: Math.floor(Date.now() / 1000) + 120,
      };
    }
    case 'await_device_offer':
      return store.deviceOfferScript.length > 0 ? store.deviceOfferScript.shift() : new Promise(() => {});
    case 'cancel_device_offer':
      store.deviceOfferCancels += 1;
      return null;
    case 'claim_device_link': {
      const payload = args.payload as string;
      if (!payload.startsWith('pollis-link:v1:')) {
        throw new Error("core_error:link_code_not_pollis: That isn't a Pollis sign-in code.");
      }
      return { id: 'u_linked', email: 'me@pollis.test', username: 'mia', enrollment_required: true };
    }
    // `enrollmentWait: 'pending'` holds the wait open (#1207); `'approved'` lets the device in (#1735).
    case 'await_enrollment_approval':
      if (store.enrollmentWait === 'approved') {
        return { status: 'approved' };
      }
      return store.enrollmentWait === 'pending' ? new Promise(() => {}) : null;

    // #1735: copy message history between the account's own devices.
    case 'list_history_transfer_sources':
      return store.historySources.map((source) => ({ ...source }));
    case 'list_pending_history_transfer_requests':
      return store.historyPending.map((request) => ({ ...request }));
    case 'list_history_transfers':
      return store.historyTransfers.map((transfer) => ({ ...transfer }));
    case 'request_history_transfer': {
      const { sourceDeviceId, via } = args as { sourceDeviceId: string; via: 'link' | 'sibling' };
      store.historyRequests.push({ sourceDeviceId, via });
      const source = store.historySources.find((s) => s.device_id === sourceDeviceId);
      if (!source) {
        throw new Error("core_error:history_device_unverified: That device can't be verified as one of yours.");
      }
      const transfer: MockHistoryTransfer = {
        transfer_id: `ht_${store.historyRequests.length}`,
        role: 'receiver',
        peer_device_id: sourceDeviceId,
        peer_device_name: source.device_name,
        via,
        state: 'awaiting_approval',
        chunks_done: 0,
        rows_done: 0,
        rows_skipped: 0,
        deferred_conversations: 0,
        updated_at: nowIso(),
      };
      store.historyTransfers.unshift(transfer);
      return { ...transfer };
    }
    case 'approve_history_transfer': {
      const { transferId, pin } = args as { transferId: string; pin: string | null };
      store.historyApprovals.push({ transferId, pin });
      const request = store.historyPending.find((r) => r.transfer_id === transferId);
      if (!request) {
        throw new Error('core_error:history_not_waiting: This request is no longer waiting for approval.');
      }
      if (request.pin_required && pin !== store.historyPin) {
        throw new Error("That PIN isn't right.");
      }
      store.historyPending = store.historyPending.filter((r) => r.transfer_id !== transferId);
      const transfer: MockHistoryTransfer = {
        transfer_id: transferId,
        role: 'source',
        peer_device_id: request.requester_device_id,
        peer_device_name: request.requester_device_name,
        via: request.via,
        state: 'transferring',
        chunks_done: 0,
        rows_done: 0,
        rows_skipped: 0,
        deferred_conversations: 0,
        updated_at: nowIso(),
      };
      store.historyTransfers.unshift(transfer);
      return { ...transfer };
    }
    case 'decline_history_transfer': {
      const { transferId } = args as { transferId: string };
      store.historyDeclines.push(transferId);
      store.historyPending = store.historyPending.filter((r) => r.transfer_id !== transferId);
      return null;
    }
    case 'cancel_history_transfer': {
      const { transferId } = args as { transferId: string };
      store.historyCancels.push(transferId);
      historyStep(transferId, { state: 'cancelled' });
      return null;
    }
    case 'run_history_transfer':
      return runHistoryTransferMock(args.transferId as string, args.onProgress as Channel<unknown> | undefined);
    case 'start_device_enrollment':
      return { request_id: 'req_linked_1', verification_code: 'H7K2PQ3M', expires_at: '2099-01-01T00:00:00Z' };

    // Accepts only the request's real code, as Rust's own derivation would.
    case 'approve_device_enrollment': {
      const { requestId, verificationCode } = args as {
        requestId: string;
        verificationCode: string;
      };
      store.enrollmentApprovals.push({ requestId, verificationCode });
      const req = store.pendingEnrollments.find((e) => e.request_id === requestId);
      if (!req || verificationCode !== req.correctCode) {
        throw new Error('verification code does not match');
      }
      store.pendingEnrollments = store.pendingEnrollments.filter(
        (e) => e.request_id !== requestId,
      );
      return null;
    }
    case 'reject_device_enrollment': {
      const { requestId } = args as { requestId: string };
      store.pendingEnrollments = store.pendingEnrollments.filter(
        (e) => e.request_id !== requestId,
      );
      return null;
    }

    // `= []` doesn't cover `null`; a null here crashes the message log (#850).
    case 'get_reactions': {
      const { messageId } = args as { messageId: string };
      return store.reactions[messageId] ?? [];
    }
    // An entry per requested id, empty when none, like the core (#2115).
    case 'get_reactions_for_messages': {
      const { messageIds } = args as { messageIds: string[] };
      return Object.fromEntries(messageIds.map((id) => [id, store.reactions[id] ?? []]));
    }
    // #2531: what a reaction notification may quote, from the local copy only (the core's rule).
    case 'get_reacted_message': {
      const { conversationId, messageId, userId } = args as { conversationId: string; messageId: string; userId: string };
      const held = Object.values(store.messages).flat().find((m) => m.id === messageId);
      if (!held) {
        return { held: false, not_mine: false, text: null, body_key: null };
      }
      if (held.sender_id !== userId || held.conversation_id !== conversationId) {
        return { held: true, not_mine: true, text: null, body_key: null };
      }
      const text = (held.content ?? '').slice(0, 200);
      return { held: true, not_mine: false, text: text.length > 0 ? text : null, body_key: null };
    }
    case 'add_reaction': {
      const { messageId, userId, emoji } = args as { messageId: string; userId: string; emoji: string };
      const list = (store.reactions[messageId] ??= []);
      const existing = list.find((r) => r.emoji === emoji);
      if (existing) {
        if (!existing.user_ids.includes(userId)) {
          existing.user_ids.push(userId);
          existing.count = existing.user_ids.length + (existing.imported ?? 0);
        }
      } else {
        list.push({ emoji, user_ids: [userId], count: 1 });
      }
      return null;
    }
    case 'remove_reaction': {
      const { messageId, userId, emoji } = args as { messageId: string; userId: string; emoji: string };
      const list = store.reactions[messageId] ?? [];
      const existing = list.find((r) => r.emoji === emoji);
      if (existing) {
        existing.user_ids = existing.user_ids.filter((id) => id !== userId);
        existing.count = existing.user_ids.length + (existing.imported ?? 0);
      }
      store.reactions[messageId] = list.filter((r) => r.count > 0);
      return null;
    }

    case 'read_thread_messages':
      return store.threadMessages[args.threadId as string] ?? [];

    case 'list_thread_summaries':
      return store.threadSummaries[args.conversationId as string] ?? [];

    case 'connect_rooms':
    case 'subscribe_realtime':
    case 'subscribe_camera_events':
    case 'subscribe_screen_share_events':
    case 'poll_mls_welcomes':
    case 'catch_up_all_mls_groups':
    case 'process_pending_commits':
    case 'stop_ring':
    case 'start_ring':
    case 'tray_set_unread':
      return null;

    case 'start_ringback':
      store.ringback = true;
      return null;
    case 'stop_ringback':
      store.ringback = false;
      return null;

    // A 1:1 call rings the callee at once; ending it is fire-and-forget.
    case 'start_call':
      return { call_id: store.nextCallId, room_name: `call-${store.nextCallId}` };
    case 'cancel_call':
    case 'dismiss_call_on_my_devices':
      return null;

    // #1628: report the newest newly-seen message from someone else past the read cursor.
    case 'ingest_channel_envelopes':
    case 'ingest_dm_envelopes': {
      // #2469: as the core does, an unreachable DS fails the ingest and marks the state offline.
      store.dsUnreachable = store.dsDown;
      if (store.dsDown) {
        throw new Error('ds_post /v1/messages/catch-up: error sending request (mock DS down)');
      }
      const target = (args.channelId ?? args.dmChannelId) as string;
      const msgs = store.messages[target] ?? [];
      const fresh = msgs.filter((m) => !store.ingested.includes(m.id));
      store.ingested.push(...fresh.map((m) => m.id));
      const news = unreadIn(target).filter((m) => fresh.includes(m));
      return news.length > 0 ? [news[news.length - 1]] : [];
    }

    // The catch-up after an outage covers every channel of the group, and prefers a mention.
    case 'ingest_missed_channel_envelopes': {
      const handle = `@${store.session?.username ?? ''}`;
      const siblings = Object.values(store.channels).find((list) => list.some((c) => c.id === args.channelId)) ?? [];
      return siblings.flatMap((c) => {
        const news = unreadIn(c.id).filter((m) => !store.ingested.includes(m.id));
        store.ingested.push(...news.map((m) => m.id));
        const named = news.filter((m) => m.content?.split(/\s+/).includes(handle)).pop();
        return named ? [{ ...named, mention: 'user' }] : news.slice(-1);
      });
    }

    case 'get_unread_counts':
      return Object.keys(store.messages)
        .map((id) => ({ conversation_id: id, count: unreadIn(id).length }))
        .filter((u) => u.count > 0);

    case 'mark_conversation_read': {
      const id = args.conversationId as string;
      const theirs = (store.messages[id] ?? []).filter((m) => m.sender_id !== store.session?.id);
      const newest = theirs[theirs.length - 1];
      if (!newest || store.readCursors[id] === newest.id) {
        return false;
      }
      store.readCursors[id] = newest.id;
      return true;
    }

    // #2056: the DS holds phone pushes while this is true; the spec reads the log back.
    case 'report_push_activity':
      store.pushActivity.push(Boolean(args.active));
      return null;

    // #2110: what peers see as this device's `active` attribute; the spec reads the log back.
    case 'set_presence_active':
      store.presenceActivity.push(Boolean(args.active));
      return null;

    case 'refresh_verifications': {
      const changed: string[] = [];
      for (const [peer, verified] of Object.entries(store.verifiedElsewhere)) {
        if (verifiedPeers.has(peer) !== verified) {
          if (verified) {
            verifiedPeers.add(peer);
          } else {
            verifiedPeers.delete(peer);
          }
          changed.push(peer);
        }
      }
      store.verifiedElsewhere = {};
      return changed;
    }

    case 'refresh_read_cursors': {
      const moved: string[] = [];
      for (const [id, at] of Object.entries(store.readElsewhere)) {
        const msgs = store.messages[id] ?? [];
        const here = msgs.findIndex((m) => m.id === store.readCursors[id]);
        if (msgs.findIndex((m) => m.id === at) > here) {
          store.readCursors[id] = at;
          moved.push(id);
        }
      }
      store.readElsewhere = {};
      return moved;
    }

    // The real `@tauri-apps/api/image` + `/window` modules call these through `__TAURI_INTERNALS__` (#2262).
    case 'plugin:image|from_bytes': {
      const bytes = args.bytes as ArrayLike<number> | ArrayBuffer;
      const rid = mockImages.size + 1;
      mockImages.set(rid, bytes instanceof ArrayBuffer ? bytes.byteLength : bytes.length);
      return rid;
    }

    case 'plugin:window|set_badge_count':
      windowChrome.badge = (args.value as number | null | undefined) ?? null;
      return null;

    case 'plugin:window|set_icon':
      windowChrome.iconBytes = mockImages.get(args.value as number) ?? null;
      return null;

    case 'plugin:notification|is_permission_granted':
      return store.notificationPermission;

    case 'plugin:notification|notify':
      return null;

    // Bots (#1182), with the core's refusals: a typed code must match the one the
    // host printed, an expired request is refused, and a group holds at most the cap.
    case 'list_group_bots': {
      const { groupId } = args as { groupId: string };
      requireAdminMock(groupId);
      return store.bots.filter((b) => b.groupId === groupId).map(botSummaryMock);
    }

    // #2018: any member reads the group's commands; a `request` command has no transport yet.
    case 'list_group_commands': {
      const { groupId } = args as { groupId: string };
      return store.groupCommands[groupId] ?? [];
    }

    case 'send_command_request':
      throw 'bot_requests_unavailable: this App\'s command is delivered privately to the bot, which this version cannot do yet; nothing was sent or posted';

    case 'get_bot': {
      const { botUserId } = args as { botUserId: string };
      const bot = findBotMock(botUserId);
      requireAdminMock(bot.groupId);
      return {
        ...botSummaryMock(bot),
        hosts: bot.hosts.map((h) => ({ ...h })),
        groupBotCap: MOCK_GROUP_BOT_CAP,
      };
    }

    case 'preview_bot_pairing': {
      const { groupId, code } = args as { groupId: string; code: string };
      requireAdminMock(groupId);
      checkNewBotCodeMock(code);
      return pairingAppMock(groupId, code);
    }

    // #2383: adding the bot approves the App its host filed, with what the admin left on.
    case 'create_bot': {
      const { input } = args as { input: Record<string, any> };
      const { groupId, code, displayName } = input as { groupId: string; code: string; displayName: string };
      requireAdminMock(groupId);
      checkNewBotCodeMock(code);
      const filed = pairingAppMock(groupId, code).app;
      if (store.bots.filter((b) => b.groupId === groupId).length >= MOCK_GROUP_BOT_CAP) {
        throw `bot_cap_reached: the group already has ${MOCK_GROUP_BOT_CAP} bots`;
      }
      const userId = `u_bot_${generateId()}`;
      const username = `${displayName.toLowerCase().replace(/[^a-z0-9]+/g, '_')}_bot`;
      const at = nowIso();
      const bot: MockBot = {
        userId,
        groupId,
        displayName,
        username,
        createdBy: store.session?.id ?? '',
        createdAt: at,
        hosts: [{ deviceId: `dev_${generateId()}`, name: 'bot-host-1', platform: 'linux', lastSeenAt: at, createdAt: at }],
      };
      store.bots.push(bot);
      store.botApps[userId] = { approved: null, approvalRefusal: null, report: null, pending: { ...filed }, latestSeq: 0 };
      approveBotAppMock({ ...input, botUserId: userId, development: false, autoUpdate: false });
      (store.groupMembers[groupId] ??= []).push({
        user_id: userId,
        username,
        display_name: displayName,
        role: 'member',
        joined_at: at,
        is_bot: true,
      });
      return botSummaryMock(bot);
    }

    case 'add_bot_host': {
      const { botUserId, code } = args as { botUserId: string; code: string };
      const bot = findBotMock(botUserId);
      requireAdminMock(bot.groupId);
      checkBotCodeMock(code);
      const at = nowIso();
      const host: MockBotHost = {
        deviceId: `dev_${generateId()}`,
        name: `bot-host-${bot.hosts.length + 1}`,
        lastSeenAt: null,
        createdAt: at,
      };
      bot.hosts.push(host);
      return { ...host };
    }

    case 'revoke_bot_host': {
      const { botUserId, deviceId } = args as { botUserId: string; deviceId: string };
      const bot = findBotMock(botUserId);
      requireAdminMock(bot.groupId);
      bot.hosts = bot.hosts.filter((h) => h.deviceId !== deviceId);
      return null;
    }

    case 'delete_bot': {
      const { botUserId } = args as { botUserId: string };
      const bot = findBotMock(botUserId);
      requireAdminMock(bot.groupId);
      store.bots = store.bots.filter((b) => b.userId !== botUserId);
      store.groupMembers[bot.groupId] = (store.groupMembers[bot.groupId] ?? []).filter(
        (m) => m.user_id !== botUserId,
      );
      return null;
    }

    // Moving a group (#1180): the sources Bring in history lists.
    case 'move_sources':
      return [
        ...(store.discordRelay ? [{ id: 'discord', kind: 'live' }] : []),
        { id: 'slack', kind: 'file' },
        { id: 'telegram', kind: 'file' },
        { id: 'matrix', kind: 'file' },
      ];

    case 'discord_move_status': {
      const { groupId } = args as { groupId: string };
      if (roleInGroup(groupId) === null) {
        throw 'core_error:not_group_member: you are not a member of this group';
      }
      return { ...discordMoveMock(groupId).status };
    }
    case 'discord_move_begin': {
      const { groupId } = args as { groupId: string };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      if (move.status.state !== 'none' && move.status.state !== 'linking') {
        throw 'core_error:discord_move_in_progress: this group is already moving';
      }
      move.begins += 1;
      move.status = { ...emptyMoveStatus(), state: 'linking' };
      emitMoveStatus(groupId);
      return { authorize_url: `https://discord.com/oauth2/authorize?client_id=mock&state=mv_${groupId}_${move.begins}` };
    }
    case 'discord_move_begin_new_group': {
      // #2545: a group with no channels, named for now; the DS renames it after the server.
      const { provisionalName } = args as { provisionalName: string };
      const group: MockGroup = {
        id: generateId(),
        name: provisionalName,
        owner_id: store.session?.id ?? 'u_me',
        created_at: nowIso(),
        current_user_role: 'admin',
      };
      store.groups.push(group);
      store.channels[group.id] = [];
      const move = discordMoveMock(group.id);
      move.nameFromServer = true;
      move.begins += 1;
      move.status = { ...emptyMoveStatus(), state: 'linking' };
      return {
        group_id: group.id,
        authorize_url: `https://discord.com/oauth2/authorize?client_id=mock&state=mv_${group.id}_${move.begins}`,
      };
    }
    case 'discord_move_complete': {
      // #2545: asked whenever the page may have news: status while waiting or once linked, the
      // refusal as an error.
      const { groupId, params } = args as { groupId: string; params: Record<string, string> };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      move.completes.push({ ...params });
      const refusal: Record<string, string> = {
        access_denied: 'discord_move_cancelled',
        not_allowed: 'discord_move_not_allowed',
        server_taken: 'discord_move_server_taken',
        expired: 'discord_move_expired',
        busy: 'discord_relay_unreachable',
      };
      const error = params.error ?? (move.status.state === 'linking' ? move.status.link_error : null);
      if (error) {
        const code = refusal[error] ?? 'discord_move_failed';
        throw `core_error:${code}: ${error}`;
      }
      if (move.status.state !== 'linking' && move.status.state !== 'review') {
        throw 'core_error:discord_move_not_started: no move is waiting on Discord';
      }
      return { ...move.status };
    }
    case 'discord_move_preview': {
      const { groupId } = args as { groupId: string };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      if (move.status.state !== 'review' || !move.preview) {
        throw 'core_error:discord_move_not_started: the server is not linked yet';
      }
      return JSON.parse(JSON.stringify(move.preview));
    }
    case 'discord_move_configure': {
      const { groupId, mapping } = args as {
        groupId: string;
        mapping: { discord_id: string; action: string; pollis_channel_id?: string }[];
      };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      if (move.status.state !== 'review' || !move.preview) {
        throw 'core_error:discord_move_not_started: the server is not linked yet';
      }
      move.mapping = JSON.parse(JSON.stringify(mapping));
      const channels = (store.channels[groupId] ??= []);
      let total = 0;
      for (const entry of mapping) {
        if (entry.action === 'skip') {
          continue;
        }
        total += 1;
        if (entry.action === 'create') {
          const source = move.preview.channels.find((c) => c.discord_id === entry.discord_id);
          // #2555: a channel private on Discord comes across as a secret channel, its mover first in it.
          channels.push({
            id: `c_moved_${entry.discord_id}`,
            group_id: groupId,
            name: source?.slug ?? entry.discord_id,
            ...(source?.private
              ? {
                visibility: 'secret' as const,
                members: [{ user_id: store.session?.id ?? '', added_by: store.session?.id ?? '', added_at: nowIso() }],
              }
              : {}),
          });
        }
      }
      move.status = {
        ...move.status,
        state: 'copying',
        channels: { done: 0, total },
        messages: { done: 0, total: null },
        files: { done: 0, total: null },
        people: { moved: 0, total: (store.importedAuthors[groupId] ?? []).length },
      };
      emitMoveStatus(groupId);
      return { ...move.status };
    }
    case 'discord_move_remind': {
      const { groupId } = args as { groupId: string };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      if (move.remindTooSoon) {
        throw 'core_error:discord_move_remind_too_soon: a reminder went out less than an hour ago';
      }
      move.reminds += 1;
      return null;
    }
    case 'discord_move_undo': {
      const { groupId } = args as { groupId: string };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      if (move.status.state === 'finished') {
        throw 'core_error:discord_move_failed: a finished move cannot be undone';
      }
      move.undos += 1;
      move.status = emptyMoveStatus();
      move.mapping = null;
      for (const ch of store.channels[groupId] ?? []) {
        if (store.messages[ch.id]) {
          store.messages[ch.id] = store.messages[ch.id].filter((m) => m.sender_id !== 'discord-import');
        }
      }
      store.importedAuthors[groupId] = [];
      emitMoveStatus(groupId);
      return { ...move.status };
    }
    case 'discord_move_finish': {
      const { groupId, lockChannels } = args as { groupId: string; lockChannels: boolean };
      requireMoveAdminMock(groupId);
      const move = discordMoveMock(groupId);
      if (move.status.state !== 'copying' && move.status.state !== 'live') {
        throw 'core_error:discord_move_not_started: nothing is moving';
      }
      move.finishes.push(lockChannels);
      move.status = { ...move.status, state: 'finished', lock_channels: lockChannels, eta_seconds: null };
      emitMoveStatus(groupId);
      return { ...move.status };
    }
    case 'imported_authors': {
      const { groupId } = args as { groupId: string };
      return [...(store.importedAuthors[groupId] ?? [])]
        .sort((a, b) => b.message_count - a.message_count)
        .map((a) => ({ ...a }));
    }
    case 'assign_imported_author': {
      const { groupId, source, externalId, userId } = args as {
        groupId: string;
        source: string;
        externalId: string;
        userId: string | null;
      };
      requireMoveAdminMock(groupId);
      const author = (store.importedAuthors[groupId] ?? []).find((a) => a.source === source && a.external_id === externalId);
      if (!author) {
        throw 'core_error:discord_claim_failed: no such author';
      }
      store.assignments.push({ groupId, source, externalId, userId });
      author.claimed_by = userId;
      author.assigned_by_admin = userId !== null;
      attributeImportedMock(groupId, externalId, userId);
      emitMoveStatus(groupId);
      return null;
    }

    // #2465: claiming forwarded Discord messages.
    case 'discord_claims': {
      const { groupId } = args as { groupId: string };
      return discordClaimsView(groupId);
    }
    case 'discord_claim_begin': {
      const { groupId, inviteToken } = args as { groupId: string; conversationId?: string; inviteToken?: string };
      if (inviteToken && !store.discordInvites[inviteToken]) {
        throw 'core_error:discord_claim_failed: this invite link is not valid';
      }
      if (!inviteToken && roleInGroup(groupId) === null) {
        throw 'core_error:not_group_member: you are not a member of this group';
      }
      const nonce = `n_${discordClaimStarted.size + 1}_${Date.now()}`;
      discordClaimStarted.set(nonce, groupId);
      discordClaimWaits.set(nonce, { groupId });
      if (inviteToken) {
        discordClaimInvites.set(nonce, inviteToken);
      }
      return { nonce, url: `https://discord-relay-dev.pollis.com/claim/start?n=${nonce}&ret=49152` };
    }
    case 'discord_claim_pickup': {
      // #2545: null while Discord's page is still open; the result once, then the nonce is spent.
      const { nonce } = args as { nonce: string };
      const result = discordClaimResults.get(nonce);
      if (result) {
        discordClaimResults.delete(nonce);
        discordClaimStarted.delete(nonce);
        if ('error' in result) {
          throw result.error;
        }
        return result.claim;
      }
      if (discordClaimWaits.has(nonce)) {
        return null;
      }
      throw 'core_error:discord_claim_failed: no claim started';
    }
    case 'discord_claim_cancel': {
      const { nonce } = args as { nonce: string };
      if (discordClaimWaits.delete(nonce)) {
        discordClaimResults.set(nonce, { error: 'core_error:discord_claim_cancelled: cancelled' });
      }
      return null;
    }
    case 'discord_claim_withdraw': {
      const { groupId, claimId } = args as { groupId: string; claimId: string };
      const list = store.discordClaims[groupId] ?? [];
      const target = list.find((c) => c.claimId === claimId);
      if (!target) {
        throw 'core_error:discord_claim_failed: no such claim';
      }
      if (target.userId !== store.session?.id) {
        try {
          requireAdminMock(groupId);
        } catch {
          throw "core_error:group_admin_only: only group admins can revoke someone else's Discord claim";
        }
      }
      store.discordClaims[groupId] = list.filter((c) => c.claimId !== claimId);
      return null;
    }

    // Bot Apps (#2005): the admins' approval page and the members' marks.
    case 'get_bot_app': {
      const { groupId, botUserId } = args as { groupId: string; botUserId: string };
      requireAdminMock(groupId);
      findBotMock(botUserId);
      return botAppViewMock(groupId, botUserId);
    }

    case 'approve_bot_app': {
      const { input } = args as { input: Record<string, any> };
      requireAdminMock(input.groupId);
      findBotMock(input.botUserId);
      approveBotAppMock(input);
      return botAppViewMock(input.groupId, input.botUserId);
    }

    case 'list_group_apps': {
      const { groupId } = args as { groupId: string };
      return store.bots
        .filter((b) => b.groupId === groupId)
        .flatMap((b) => {
          const app = store.botApps[b.userId];
          if (!app?.approved || app.approvalRefusal) {
            return [];
          }
          const a = app.approved;
          return [
            {
              botUserId: b.userId,
              development: a.development,
              manifest: a.manifest,
              manifestJson: JSON.stringify(a.manifest),
              grants: a.grants,
              cannotSendOutside: a.cannotSendOutside,
            },
          ];
        });
    }

    case 'list_muted_channels':
      return [...store.mutedChannels];

    // Per-group aliases (#2003), with the DS's rules: members read a group's
    // aliases (former members' included), only the owner or a group admin resets.
    case 'list_group_aliases': {
      const { groupId, requesterId } = args as { groupId: string; requesterId: string };
      const member = (store.groupMembers[groupId] ?? []).some((m) => m.user_id === requesterId);
      if (!member) {
        return [];
      }
      return store.groupAliases.filter((a) => a.group_id === groupId);
    }

    // Group roles (#294), with the DS's rules: members read them, admins manage them; the
    // built-in Admin role first, its members the group's admins.
    case 'list_group_roles': {
      const { groupId } = args as { groupId: string };
      if (roleInGroup(groupId) === null) {
        return [];
      }
      return [
        adminRoleOf(groupId),
        ...store.groupRoles
          .filter((x) => x.group_id === groupId)
          .map((x) => ({ ...x, member_ids: [...x.member_ids], builtin: false })),
      ];
    }
    case 'create_group_role': {
      const { groupId, name, mentionable, memberIds } = args as { groupId: string; name: string; mentionable: boolean; memberIds: string[] };
      if (roleInGroup(groupId) !== 'admin') {
        throw 'core_error:group_admin_only: only group admins can manage roles';
      }
      const normal = checkedRoleNameMock(name);
      if (store.groupRoles.some((x) => x.group_id === groupId && x.name === normal)) {
        throw "core_error:role_name_taken: There's already a role with that name.";
      }
      const tag: MockGroupRole = {
        id: `tag_${store.groupRoles.length + 1}_${Date.now()}`,
        group_id: groupId,
        name: normal,
        mentionable,
        discord_role_id: null,
        member_ids: [...new Set(memberIds)],
      };
      store.groupRoles.push(tag);
      emitRolesChanged(groupId);
      return { ...tag };
    }
    case 'update_group_role': {
      const { groupId, roleId, name, mentionable } = args as { groupId: string; roleId: string; name?: string; mentionable?: boolean };
      if (roleId === 'admin') {
        if (roleInGroup(groupId) !== 'admin') {
          throw 'core_error:group_admin_only: only group admins can manage roles';
        }
        if (name !== undefined && name !== null) {
          throw "core_error:role_built_in: The Admin role is built in.";
        }
        if (mentionable !== undefined && mentionable !== null) {
          store.adminRoleMentionable[groupId] = mentionable;
        }
        emitRolesChanged(groupId);
        return null;
      }
      const tag = adminRoleMock(groupId, roleId);
      if (name !== undefined && name !== null) {
        const normal = checkedRoleNameMock(name);
        if (store.groupRoles.some((x) => x.group_id === groupId && x.name === normal && x.id !== roleId)) {
          throw "core_error:role_name_taken: There's already a role with that name.";
        }
        tag.name = normal;
      }
      if (mentionable !== undefined && mentionable !== null) {
        tag.mentionable = mentionable;
      }
      emitRolesChanged(groupId);
      return null;
    }
    case 'delete_group_role': {
      const { groupId, roleId } = args as { groupId: string; roleId: string };
      if (roleId === 'admin') {
        throw "core_error:role_built_in: The Admin role is built in.";
      }
      adminRoleMock(groupId, roleId);
      store.groupRoles = store.groupRoles.filter((x) => x.id !== roleId);
      emitRolesChanged(groupId);
      return null;
    }
    // The Members page's admin toggle (the Admin role's add and remove).
    case 'set_member_role': {
      const { groupId, userId, role } = args as { groupId: string; userId: string; role: 'admin' | 'member' };
      if (roleInGroup(groupId) !== 'admin') {
        throw 'core_error:group_admin_only: only group admins can change member roles';
      }
      const roster = store.groupMembers[groupId] ?? [];
      const target = roster.find((m) => m.user_id === userId);
      if (!target) {
        throw 'core_error:target_not_group_member: user is not a member of this group';
      }
      if (role === 'member' && target.role === 'admin' && !roster.some((m) => m.role === 'admin' && m.user_id !== userId)) {
        throw 'core_error:last_admin: A group needs at least one admin. Make someone else an admin first.';
      }
      target.role = role;
      emitRolesChanged(groupId);
      return null;
    }

    case 'set_group_role_members': {
      const { groupId, roleId, add, remove } = args as { groupId: string; roleId: string; add: string[]; remove: string[] };
      const roster = store.groupMembers[groupId] ?? [];
      // The Admin role's people are the members' roles (the set-member-role write).
      if (roleId === 'admin') {
        if (roleInGroup(groupId) !== 'admin') {
          throw 'core_error:group_admin_only: only group admins can manage roles';
        }
        // #2580: a group always keeps an admin (the schema's `group_member_keeps_an_admin`).
        const left = roster.filter((m) => (m.role === 'admin' || add.includes(m.user_id)) && !remove.includes(m.user_id));
        if (left.length === 0) {
          throw 'core_error:last_admin: A group needs at least one admin. Make someone else an admin first.';
        }
        for (const m of roster) {
          if (add.includes(m.user_id) && !m.is_bot) {
            m.role = 'admin';
          }
          if (remove.includes(m.user_id)) {
            m.role = 'member';
          }
        }
        emitRolesChanged(groupId);
        return null;
      }
      const tag = adminRoleMock(groupId, roleId);
      if (add.some((id) => !roster.some((r) => r.user_id === id && !r.is_bot))) {
        throw 'Forbidden';
      }
      tag.member_ids = [...tag.member_ids.filter((id) => !remove.includes(id)), ...add.filter((id) => !tag.member_ids.includes(id))];
      emitRolesChanged(groupId);
      return null;
    }

    case 'list_my_aliases': {
      const { userId } = args as { userId: string };
      return store.groupAliases.filter((a) => a.user_id === userId);
    }

    case 'set_group_alias': {
      const { userId, groupId, displayName, avatarUrl } = args as {
        userId: string;
        groupId: string | null;
        displayName?: string;
        avatarUrl?: string;
      };
      const groupIds = groupId
        ? [groupId]
        : store.groups
            .map((g) => g.id)
            .filter((id) => (store.groupMembers[id] ?? []).some((m) => m.user_id === userId));
      for (const gid of groupIds) {
        if (!(store.groupMembers[gid] ?? []).some((m) => m.user_id === userId)) {
          throw new Error('Forbidden');
        }
        const current = store.groupAliases.find((a) => a.group_id === gid && a.user_id === userId);
        const pick = (next: string | undefined, prev: string | null | undefined) =>
          next === undefined ? prev ?? null : next === '' ? null : next;
        const nextName = pick(displayName, current?.display_name);
        const nextAvatar = pick(avatarUrl, current?.avatar_url);
        store.groupAliases = store.groupAliases.filter((a) => !(a.group_id === gid && a.user_id === userId));
        if (nextName || nextAvatar) {
          store.groupAliases.push({ group_id: gid, user_id: userId, display_name: nextName, avatar_url: nextAvatar });
        }
      }
      return null;
    }

    case 'reset_group_alias': {
      const { groupId, userId, requesterId } = args as { groupId: string; userId: string; requesterId: string };
      const admin = (store.groupMembers[groupId] ?? []).some(
        (m) => m.user_id === requesterId && m.role === 'admin',
      );
      if (requesterId !== userId && !admin) {
        throw new Error('Forbidden');
      }
      store.groupAliases = store.groupAliases.filter((a) => !(a.group_id === groupId && a.user_id === userId));
      return null;
    }

    case 'set_channel_muted': {
      const { channelId, muted } = args as { channelId: string; muted: boolean };
      store.mutedChannels = store.mutedChannels.filter((id) => id !== channelId);
      if (muted) {
        store.mutedChannels.push(channelId);
      }
      return null;
    }

    case 'get_terminal_enabled':
      return false;
    case 'set_terminal_enabled':
      return null;

    case 'save_media_to_path':
      return 'unsupported';

    // #2315: the scripted updater, from `window.__POLLIS_UPDATER__`: `none` (no update),
    // `succeed` (one that installs) or `fail` (one whose install is refused).
    case 'check_for_update':
      return updaterMode() === 'none' ? null : { version: '9.9.9', currentVersion: '1.0.0' };
    case 'install_verified_update': {
      const onEvent = args.onEvent as { onmessage?: ((e: unknown) => void) | null } | undefined;
      const send = (e: unknown) => onEvent?.onmessage?.(e);
      const mode = updaterMode();
      return (async () => {
        send({ event: 'Started', data: { contentLength: 100 } });
        send({ event: 'Progress', data: { chunkLength: 50 } });
        // Slow enough that a spec can see the busy state.
        await new Promise((r) => setTimeout(r, 300));
        if (mode === 'fail') {
          throw 'the update failed its signature check or download: error sending request for url (https://cdn.pollis.com/releases/update.json)';
        }
        send({ event: 'Progress', data: { chunkLength: 50 } });
        send({ event: 'Finished' });
        return null;
      })();
    }

    case 'get_latest_release_notes':
      return preload.releaseNotes ?? null;

    case 'pick_save_path':
      return store.exportSavePath;

    // An empty list is "cancelled"; `__POLLIS_PRELOAD__.openPaths` is what the picker "chose".
    case 'pick_open_paths':
      return (preload.openPaths as string[] | undefined) ?? [];

    // Import (#1180 Discord, #1179 Slack): the plan is `preload.<source>Import.preview` (real
    // `pollis-import` output for the dragons-den and northwind fixtures); the mock marks what a target
    // group already holds and applies it the way `pollis_core::commands::import` does, through the same store.
    case 'import_preview': {
      const { source, target, includeArchived } = args as { source: string; target: string | null; includeArchived?: boolean };
      return importPreview(source, target, !!includeArchived);
    }

    case 'import_apply': {
      const { source, target, options } = args as {
        source: string;
        target: string | null;
        options: { include_archived?: boolean; invite_by_email?: boolean } | null;
      };
      return importApply(source, target, options);
    }

    case 'import_channel_history': {
      const { source, groupId, channel, limit } = args as { source: string; groupId: string; channel: string; limit?: number };
      return importChannelHistory(source, groupId, channel, limit ?? 25);
    }

    // Export (#856): no media cache, so every attachment is "missing".
    case 'export_archive': {
      const { path, conversationId } = args as { path: string; conversationId: string | null };
      const ids = conversationId ? [conversationId] : Object.keys(store.messages);
      const missing = new Map<string, { content_hash: string; storage_key: string; content_type: string | null; file: string }>();
      let messages = 0;
      let attachments = 0;
      for (const id of ids) {
        for (const m of store.messages[id] ?? []) {
          messages += 1;
          for (const att of parseAttachmentRefs(m.content ?? '')) {
            attachments += 1;
            missing.set(att.hash, {
              content_hash: att.hash,
              storage_key: att.key,
              content_type: att.ct ?? null,
              file: `${att.hash.slice(0, 16)}-${att.name ?? att.hash}`,
            });
          }
        }
      }
      const stem = path.replace(/\.json$/, '');
      return {
        path,
        conversations: ids.filter((id) => (store.messages[id] ?? []).length > 0).length,
        messages,
        attachments,
        vault_entries: conversationId ? 0 : store.vaultMessages.length,
        bytes: 1024 * (messages + 1),
        files_dir: `${stem}-files`,
        attachments_written: 0,
        attachments_missing: [...missing.values()],
      };
    }

    case 'fetch_export_attachments': {
      const { attachments } = args as { filesDir: string; attachments: unknown[] };
      return { fetched: attachments.length, failed: [] };
    }

    case 'screenshare_ws_url':
      return null;

    // Screen share / camera: a spec seeds `screenSources` / `cameras`; the default lists are
    // empty, which the Linux path reads as "the portal picks".
    case 'enumerate_screen_sources':
      return (
        (preload.screenSources as { displays: unknown[]; windows: unknown[] } | undefined) ?? {
          displays: [],
          windows: [],
        }
      );
    case 'list_video_devices':
      return (preload.cameras as { cameras: unknown[] } | undefined) ?? { cameras: [] };
    case 'start_screen_share':
    case 'stop_screen_share':
    case 'cancel_screen_share_picker':
    case 'start_camera':
    case 'stop_camera':
    case 'set_video_wants':
    // The live resolution ceilings (#1902); a spec reads the published value from `__tauriLastArgs`.
    case 'set_screen_share_max_height':
    case 'set_camera_max_height':
      return null;

    // The "use the byte path" sentinel (#874); a spec may serve a key via `publicFileUrls`.
    case 'get_public_file_url': {
      const { key } = args as { key: string };
      return (
        store.uploadedFiles[key] ??
        (preload.publicFileUrls as Record<string, string> | undefined)?.[key] ??
        ''
      );
    }

    // Explicit no-ops so they don't log as unhandled.
    case 'tray_set_enabled':
    case 'tray_set_close_to_tray':
    case 'tray_set_voice_state':
    case 'tray_set_labels':
    case 'set_revoke_media_on_exit':
    case 'mark_update_required':
    case 'clear_update_required':
      return null;

    // Two-code email change (#1161), fail-closed like the DS.
    case 'request_email_change_otp':
      return null;

    case 'verify_email_change': {
      const { newEmail, code, currentCode } = args as {
        newEmail: string;
        code: string;
        currentCode?: string;
      };
      if (code !== MOCK_OTP_CODE) {
        throw new Error('core_error:otp_invalid: Invalid code. Please check and try again.');
      }
      if (currentCode !== MOCK_OTP_CODE) {
        throw new Error(
          "core_error:email_current_code_mismatch: The code sent to your current email address didn't match. Check it and try again.",
        );
      }
      if (!store.profile) {
        store.profile = { id: store.session?.id ?? '' };
      }
      store.profile.email = newEmail;
      return null;
    }

    case 'get_user_profiles': {
      // Everyone the mock knows by id: self, group rosters, DM members, then `__POLLIS_PRELOAD__.userProfiles`.
      const { userIds } = args as { userIds: string[] };
      const known = new Map<string, { id: string; username?: string; preferred_name?: string; avatar_url?: string }>();
      for (const members of Object.values(store.groupMembers)) {
        for (const m of members) {
          known.set(m.user_id, { id: m.user_id, username: m.username, avatar_url: m.avatar_url });
        }
      }
      for (const dm of store.dmChannels) {
        for (const m of dm.members) {
          if (!known.has(m.user_id)) {
            known.set(m.user_id, { id: m.user_id, username: m.username });
          }
        }
      }
      for (const p of (preload.userProfiles ?? []) as Array<{ id: string; username?: string; preferred_name?: string; avatar_url?: string }>) {
        known.set(p.id, p);
      }
      if (store.session) {
        known.set(store.session.id, {
          id: store.session.id,
          username: store.profile?.username ?? store.session.username,
          preferred_name: store.profile?.preferred_name,
          avatar_url: store.profile?.avatar_url,
        });
      }
      return [...new Set(userIds)].flatMap((id) => (known.has(id) ? [known.get(id)!] : []));
    }

    case 'get_user_profile': {
      if (!store.session) {
        return null;
      }
      // Someone else: as a roster they share with you shows them.
      const asked = (args as { userId?: string } | undefined)?.userId;
      if (asked && asked !== store.session.id) {
        for (const roster of Object.values(store.groupMembers)) {
          const m = roster.find((r) => r.user_id === asked);
          if (m) {
            return { id: m.user_id, username: m.username, preferred_name: m.display_name ?? undefined, avatar_url: m.avatar_url ?? undefined };
          }
        }
      }
      return store.profile ?? {
        id: store.session.id,
        username: store.session.username,
        phone: '',
        avatar_url: undefined,
      };
    }

    case 'update_user_profile': {
      const { username, preferredName, phone, avatarUrl } = args as {
        username?: string | null;
        preferredName?: string | null;
        phone?: string | null;
        avatarUrl?: string | null;
      };
      if (!store.profile) {
        store.profile = { id: store.session?.id ?? '' };
      }
      if (username != null) {
        store.profile.username = username;
      }
      if (preferredName != null) {
        store.profile.preferred_name = preferredName;
      }
      if (phone != null) {
        store.profile.phone = phone;
      }
      if (avatarUrl != null) {
        store.profile.avatar_url = avatarUrl;
      }
      return null;
    }

    case 'list_user_groups':
      return store.groups;

    case 'ds_status':
      return { offline: store.dsUnreachable };

    case 'list_user_groups_with_channels':
      // #2469: with the DS down the core serves the listing it saved; the mock's store is that copy.
      store.dsUnreachable = store.dsDown;
      return store.groups.map((g) => {
        const role = g.current_user_role ?? 'admin';
        return {
          ...g,
          channels: flattenBlocks(channelBlocks(visibleChannels(g.id), store.categories[g.id] ?? [])).map(channelOut),
          categories: (store.categories[g.id] ?? []).map((k) => ({ ...k })),
          current_user_role: role,
          hidden_secret_channels: role === 'admin' ? hiddenSecretChannels(g.id) : [],
        };
      });

    // #2031: arranging a group's channels, as the DS does it (pollis-delivery `channel_order`).
    case 'create_channel_category': {
      const { groupId, name } = args as { groupId: string; name: string };
      requireArrangeMock(groupId);
      const category: MockCategory = { id: generateId(), group_id: groupId, name: name.trim() };
      store.categories[groupId] = [...(store.categories[groupId] ?? []), category];
      return category;
    }

    case 'rename_channel_category': {
      const { groupId, categoryId, name } = args as { groupId: string; categoryId: string; name: string };
      requireArrangeMock(groupId);
      store.categories[groupId] = (store.categories[groupId] ?? []).map((k) =>
        k.id === categoryId ? { ...k, name: name.trim() } : k,
      );
      return null;
    }

    case 'delete_channel_category': {
      const { groupId, categoryId } = args as { groupId: string; categoryId: string };
      requireArrangeMock(groupId);
      const next = deleteCategory(store.channels[groupId] ?? [], store.categories[groupId] ?? [], categoryId);
      store.channels[groupId] = next.channels;
      store.categories[groupId] = next.categories;
      return null;
    }

    case 'move_channel_category': {
      const { groupId, categoryId, position } = args as { groupId: string; categoryId: string; position: number };
      requireArrangeMock(groupId);
      store.categories[groupId] = moveCategory(store.categories[groupId] ?? [], categoryId, position);
      return null;
    }

    case 'move_channel': {
      const { groupId, channelId, categoryId, position } = args as {
        groupId: string;
        channelId: string;
        categoryId: string | null;
        position: number;
      };
      requireArrangeMock(groupId);
      store.channels[groupId] = moveChannel(
        store.channels[groupId] ?? [],
        store.categories[groupId] ?? [],
        channelId,
        categoryId ?? null,
        position,
      );
      return null;
    }

    case 'create_group': {
      const { name, description, ownerId } = args as {
        name: string;
        description?: string | null;
        ownerId: string;
      };
      const group: MockGroup = {
        id: generateId(),
        name,
        description: description ?? undefined,
        owner_id: ownerId,
        created_at: nowIso(),
      };
      store.groups.push(group);
      return group;
    }

    case 'list_group_channels': {
      const { groupId } = args as { groupId: string; requesterId?: string };
      requireMemberMock(groupId);
      return flattenBlocks(channelBlocks(visibleChannels(groupId), store.categories[groupId] ?? [])).map(channelOut);
    }

    case 'get_group_members': {
      const { groupId } = args as { groupId: string; requesterId?: string };
      requireMemberMock(groupId);
      return store.groupMembers[groupId] ?? [];
    }

    case 'create_channel': {
      const { groupId, name, description, categoryId, visibility, memberIds, roleIds } = args as {
        groupId: string;
        name: string;
        description?: string | null;
        creatorId?: string;
        categoryId?: string | null;
        visibility?: 'public' | 'secret' | null;
        memberIds?: string[] | null;
        roleIds?: string[] | null;
      };
      refuseTakenChannelName(store.channels[groupId] ?? [], name, null);
      const secret = visibility === 'secret';
      const me = store.session?.id ?? '';
      // #2555: the DS refuses a secret channel whose first members include an older build.
      if (secret) {
        refuseNeedsUpdate(groupId, [me, ...(memberIds ?? [])]);
      }
      const channel: MockChannel = {
        id: generateId(),
        group_id: groupId,
        name,
        description: description ?? undefined,
        category_id: categoryId ?? null,
        ...(secret
          ? {
            visibility: 'secret' as const,
            members: [me, ...(memberIds ?? []).filter((id) => id !== me)].map((user_id) => ({
              user_id,
              added_by: me,
              added_at: nowIso(),
            })),
            role_ids: [...(roleIds ?? [])],
          }
          : {}),
      };
      // #2031: at the bottom of its block.
      store.channels[groupId] = appendChannel(store.channels[groupId] ?? [], store.categories[groupId] ?? [], channel);
      if (secret && (roleIds ?? []).length > 0) {
        syncRoleChannels(groupId);
      }
      return channelOut(channel);
    }

    // #2555: a secret channel's own members, add and leave, as the DS does them.
    case 'list_secret_channel_members': {
      const { channelId } = args as { channelId: string; requesterId?: string };
      const channel = secretChannelForMember(channelId);
      const roster = store.groupMembers[channel.group_id] ?? [];
      const members = (channel.members ?? []).map((m) => {
        const row = roster.find((r) => r.user_id === m.user_id);
        return {
          user_id: m.user_id,
          username: row?.username ?? null,
          display_name: row?.display_name ?? null,
          avatar_url: row?.avatar_url ?? null,
          added_by: m.added_by,
          added_at: m.added_at,
          direct: m.direct !== false,
          role_ids: rolesHeld(channel, m.user_id),
        };
      });
      return { members, role_ids: [...(channel.role_ids ?? [])] };
    }

    // #2581: give a secret channel to exactly these roles (an admin who is in it).
    case 'set_secret_channel_roles': {
      const { channelId, roleIds } = args as { channelId: string; roleIds: string[]; requesterId?: string };
      const channel = secretChannelForMember(channelId);
      if (roleInGroup(channel.group_id) !== 'admin') {
        throw 'core_error:group_admin_only: only group admins can do that';
      }
      channel.role_ids = [...new Set(roleIds)];
      syncRoleChannels(channel.group_id);
      return null;
    }

    case 'add_secret_channel_members': {
      const { channelId, userIds } = args as { channelId: string; userIds: string[]; requesterId?: string };
      const channel = secretChannelForMember(channelId);
      const roster = store.groupMembers[channel.group_id] ?? [];
      if (userIds.some((id) => !roster.some((r) => r.user_id === id && !r.is_bot))) {
        throw new Error('core_error:target_not_group_member: they are not a member of this group');
      }
      refuseNeedsUpdate(channel.group_id, userIds);
      const me = store.session?.id ?? '';
      for (const id of userIds) {
        const row = (channel.members ?? []).find((m) => m.user_id === id);
        if (row) {
          // #2581: in through a role, now added directly too.
          row.direct = true;
        } else {
          channel.members = [...(channel.members ?? []), { user_id: id, added_by: me, added_at: nowIso() }];
        }
      }
      return null;
    }

    case 'leave_secret_channel': {
      const { channelId, userId } = args as { channelId: string; userId: string };
      const channel = secretChannelForMember(channelId);
      // #2581: someone the channel's roles keep in it leaves only by losing them.
      if (rolesHeld(channel, userId).length > 0) {
        throw "core_error:secret_channel_through_role: You're in this channel through a role. An admin can take you out of the role.";
      }
      channel.members = (channel.members ?? []).filter((m) => m.user_id !== userId);
      // The last member out deletes the channel, history and all.
      if (channel.members.length === 0) {
        store.channels[channel.group_id] = (store.channels[channel.group_id] ?? []).filter((c) => c.id !== channelId);
        delete store.messages[channelId];
      }
      return null;
    }

    case 'delete_channel': {
      const { channelId } = args as { channelId: string; requesterId?: string };
      const groupId = Object.keys(store.channels).find((g) => store.channels[g].some((c) => c.id === channelId));
      if (!groupId) {
        throw new Error('core_error:channel_gone: channel not found');
      }
      const channel = store.channels[groupId].find((c) => c.id === channelId)!;
      const isAdmin = roleInGroup(groupId) === 'admin';
      // A secret channel: an admin not in it may delete it unless the policy hides it (#2555).
      if (!isAdmin || (isHiddenFromMe(channel) && store.secretPolicy === 'none')) {
        throw new Error('core_error:group_admin_only: only group admins can delete channels');
      }
      store.channels[groupId] = store.channels[groupId].filter((c) => c.id !== channelId);
      delete store.messages[channelId];
      return null;
    }

    case 'update_channel': {
      const { channelId, name, description } = args as {
        channelId: string;
        requesterId?: string;
        name?: string | null;
        description?: string | null;
      };
      const groupId = Object.keys(store.channels).find((g) => store.channels[g].some((c) => c.id === channelId));
      if (!groupId) {
        throw new Error('core_error:channel_gone: channel not found');
      }
      if (name != null) {
        refuseTakenChannelName(store.channels[groupId], name, channelId);
      }
      const channel = store.channels[groupId].find((c) => c.id === channelId)!;
      if (name != null) {
        channel.name = name;
      }
      if (description != null) {
        channel.description = description;
      }
      return { ...channel };
    }

    case 'list_messages': {
      const { conversationId } = args as { conversationId: string };
      return store.messages[conversationId] ?? [];
    }

    // `get_*` are legacy aliases of `read_*`.
    case 'get_channel_messages':
    case 'read_channel_messages': {
      const { channelId, limit, cursor } = args as {
        channelId: string;
        limit?: number;
        cursor?: MessageCursor | null;
      };
      return readMessagePage(channelId, limit, cursor);
    }

    case 'get_dm_messages':
    case 'read_dm_messages': {
      const { dmChannelId, conversationId, limit, cursor } = args as {
        dmChannelId?: string;
        conversationId?: string;
        limit?: number;
        cursor?: MessageCursor | null;
      };
      const key = dmChannelId ?? conversationId ?? '';
      return readMessagePage(key, limit, cursor);
    }

    // #874: newest message per conversation; empty conversations are absent.
    case 'read_last_messages': {
      const { conversationIds } = args as { conversationIds: string[] };
      const out: MockMessage[] = [];
      for (const id of conversationIds ?? []) {
        const msgs = store.messages[id] ?? [];
        if (msgs.length === 0) {
          continue;
        }
        out.push(msgs[msgs.length - 1]);
      }
      return out;
    }

    // #1838: the core's order — newest local message, else creation time; ties by id.
    case 'list_dm_channels': {
      store.dsUnreachable = store.dsDown;
      const stamped = store.dmChannels.map((dm) => {
        const msgs = store.messages[dm.id] ?? [];
        const stamp = (v: string | number) =>
          typeof v === 'number' ? new Date(v * 1000).toISOString() : v;
        const newest = msgs.reduce<string | null>((best, m) => {
          const t = stamp(m.sent_at);
          return best === null || Date.parse(t) > Date.parse(best) ? t : best;
        }, null);
        return { ...dm, last_activity_at: newest ?? dm.created_at };
      });
      const at = (s: string) => {
        const ms = Date.parse(s);
        return Number.isFinite(ms) ? ms : 0;
      };
      return stamped.sort((a, b) => {
        const d = at(b.last_activity_at) - at(a.last_activity_at);
        if (d !== 0) {
          return d;
        }
        return a.id < b.id ? 1 : a.id > b.id ? -1 : 0;
      });
    }

    case 'get_safety_number': {
      const { peerUserId } = args as { peerUserId: string };
      let seed = 0;
      for (const ch of peerUserId) {
        seed = (seed * 31 + ch.charCodeAt(0)) % 100000;
      }
      const blocks = Array.from({ length: 12 }, (_, i) =>
        String((seed * (i + 7) + i * 1013) % 100000).padStart(5, '0'),
      );
      return {
        safety_number: blocks.join(' '),
        status: keyChangedPeers.has(peerUserId)
          ? 'changed'
          : verifiedPeers.has(peerUserId)
            ? 'verified'
            : 'unverified',
        peer_identity_version: 1,
        qr_payload: `pollis-key:v1:mock:${peerUserId}`,
      };
    }

    case 'set_contact_verified': {
      const { peerUserId, verified } = args as { peerUserId: string; verified: boolean };
      if (verified) {
        verifiedPeers.add(peerUserId);
      } else {
        verifiedPeers.delete(peerUserId);
      }
      keyChangedPeers.delete(peerUserId);
      return null;
    }

    case 'get_preferences':
      return JSON.stringify(store.preferences);

    case 'save_preferences': {
      const { preferencesJson } = args as { preferencesJson?: string };
      try {
        // Mirrors the DS (#1650): a top-level merge where `null` deletes a key.
        const merged: Record<string, unknown> = { ...store.preferences, ...JSON.parse(preferencesJson ?? '{}') };
        for (const [k, v] of Object.entries(merged)) {
          if (v === null) {
            delete merged[k];
          }
        }
        store.preferences = merged;
      } catch {
      }
      return null;
    }

    // Stored as pending first, then delivered (#1335).
    case 'send_message': {
      const { conversationId, senderId, content, replyToId, threadId, messageId } = args as {
        conversationId: string;
        senderId: string;
        content: string;
        replyToId?: string | null;
        threadId?: string | null;
        messageId?: string | null;
      };
      const id = messageId ?? generateId();
      const attachments = (args.attachments ?? []) as Array<{
        filename: string;
        contentType: string;
        blurhash?: string;
        width?: number;
        height?: number;
        sensitive?: boolean;
        poster?: string;
      }>;
      const body =
        attachments.length === 0
          ? content
          : JSON.stringify({
              _att: attachments.map((a, i) => ({
                key: `media/mock-${id}-${i}.enc`,
                url: `https://r2.mock/media/mock-${id}-${i}.enc`,
                name: a.filename,
                ct: a.contentType,
                size: 0,
                hash: `v2-mock-${id}-${i}`,
                // #2109: a shared object, keyed by its `sha`; without these the renderer refuses to fetch.
                v: 2,
                sha: `sha-${id}-${i}`,
                ...(a.blurhash ? { bh: a.blurhash } : {}),
                ...(a.width ? { w: a.width, h: a.height } : {}),
                ...(a.sensitive ? { sens: true } : {}),
                // The core bounds the frame into `pv` (#1837); the mock passes it through.
                ...(a.poster ? { pv: a.poster } : {}),
              })),
              ...(content ? { _txt: content } : {}),
            });
      let message = findMessage(id);
      if (!message) {
        message = {
          id,
          conversation_id: conversationId,
          sender_id: senderId,
          content: body,
          reply_to_id: replyToId ?? undefined,
          thread_id: threadId ?? undefined,
          sent_at: nowIso(),
          send_state: 'pending',
          link_preview: mockWirePreview(args.linkPreview),
        };
        if (!store.messages[conversationId]) {
          store.messages[conversationId] = [];
        }
        store.messages[conversationId].push(message);
      }
      if (message.send_state === undefined) {
        return message;
      }
      return deliverWithRetries(message);
    }

    case 'new_message_id':
      return generateId();

    case 'retry_message': {
      const message = findMessage(args.messageId as string);
      if (!message) {
        throw new Error('core_error:message_unavailable: Message not found');
      }
      if (message.send_state === undefined) {
        return message;
      }
      return deliverWithRetries(message);
    }

    case 'discard_unsent_message': {
      const message = findMessage(args.messageId as string);
      if (!message || message.send_state === undefined) {
        return false;
      }
      const list = store.messages[message.conversation_id];
      store.messages[message.conversation_id] = list.filter((m) => m.id !== message.id);
      return true;
    }

    case 'flush_outbox': {
      const report = {
        delivered: [] as string[],
        failed: [] as string[],
        edits_delivered: [] as string[],
        edits_failed: [] as string[],
      };
      for (const message of unsentMessages()) {
        try {
          deliverMock(message);
          report.delivered.push(message.id);
        } catch {
          report.failed.push(message.id);
        }
      }
      const edited = Object.values(store.messages)
        .flat()
        .filter((m) => m.edit_state !== undefined);
      for (const message of edited) {
        if (store.failSends) {
          message.edit_state = 'failed';
          report.edits_failed.push(message.id);
        } else {
          delete message.edit_state;
          report.edits_delivered.push(message.id);
        }
      }
      return report;
    }

    // Without this the refetch reverts the optimistic edit (#874).
    case 'edit_message': {
      const { messageId, newContent } = args as {
        messageId: string;
        newContent: string;
      };
      const message = findMessage(messageId);
      if (message) {
        message.content = newContent;
        message.edited_at = nowIso();
        // An edit rebuilds the message, preview included (#1987).
        message.link_preview = mockWirePreview(args.linkPreview);
        // A failed post keeps the edit for the drain (#1555).
        if (store.failSends) {
          message.edit_state = 'failed';
          throw new Error('network unreachable');
        }
        delete message.edit_state;
      }
      return null;
    }

    // Delete for everyone: the row keeps a tombstone; the core's trigger clears the preview with the text (#1987).
    case 'delete_message': {
      const message = findMessage((args as { messageId: string }).messageId);
      if (message) {
        delete message.content;
        message.link_preview = null;
        message.deleted_at = nowIso();
      }
      return null;
    }

    // Vault (#107): one flat list of the caller's own entries.

    case 'get_vault_messages':
      return [...store.vaultMessages].sort((a, b) =>
        a.created_at.localeCompare(b.created_at),
      );

    case 'send_vault_message': {
      // The Vault's durable queue (#2100): the files arrive un-uploaded, the id is the client's.
      const { content: text, messageId } = args as {
        userId: string;
        content: string;
        messageId?: string | null;
      };
      if (store.failSends) {
        throw 'ds_post /v1/vault/save: error sending request for url (https://api.pollis.test/v1/vault/save): connection closed before message completed';
      }
      const id = messageId ?? `vault_${store.vaultMessages.length + 1}`;
      const existing = store.vaultMessages.find((v) => v.id === id);
      if (existing) {
        return existing;
      }
      const files = (args.attachments ?? []) as Array<{ filename: string; contentType: string }>;
      const content =
        files.length === 0
          ? text
          : JSON.stringify({
              _att: files.map((a, i) => ({
                key: `media/mock-${id}-${i}.enc`,
                url: `https://r2.mock/media/mock-${id}-${i}.enc`,
                name: a.filename,
                ct: a.contentType,
                size: 0,
                hash: `mock-${id}-${i}`,
                kv: 0,
                sha: `sha-${id}-${i}`,
              })),
              ...(text ? { _txt: text } : {}),
            });
      const now = new Date().toISOString();
      const entry: MockVaultMessage = {
        id,
        user_id: store.session?.id ?? 'u_me',
        content,
        created_at: now,
        updated_at: now,
        pinned: false,
      };
      store.vaultMessages.push(entry);
      if (store.failVaultSaves) {
        entry.send_state = 'failed';
        throw 'ds_post /v1/vault/save: error sending request for url (https://api.pollis.test/v1/vault/save): connection closed before message completed';
      }
      return entry;
    }

    case 'retry_vault_message': {
      const { id } = args as { id: string };
      const entry = store.vaultMessages.find((v) => v.id === id);
      if (!entry) {
        throw 'vault entry is not queued';
      }
      if (store.failVaultSaves) {
        entry.send_state = 'failed';
        throw 'ds_post /v1/vault/save: error sending request';
      }
      delete entry.send_state;
      return entry;
    }

    case 'discard_unsent_vault_message': {
      const { id } = args as { id: string };
      const before = store.vaultMessages.length;
      store.vaultMessages = store.vaultMessages.filter((v) => !(v.id === id && v.send_state));
      return store.vaultMessages.length !== before;
    }

    case 'edit_vault_message': {
      const { id, newContent } = args as { id: string; newContent: string };
      const entry = store.vaultMessages.find((v) => v.id === id);
      if (entry) {
        entry.content = newContent;
        entry.updated_at = new Date().toISOString();
      }
      return null;
    }

    case 'delete_vault_message': {
      const { id } = args as { id: string };
      const at = store.vaultMessages.findIndex((v) => v.id === id);
      if (at >= 0) {
        store.vaultMessages.splice(at, 1);
      }
      return null;
    }

    case 'set_vault_message_pinned': {
      const { id, pinned } = args as { id: string; pinned: boolean };
      const entry = store.vaultMessages.find((v) => v.id === id);
      if (entry) {
        entry.pinned = pinned;
      }
      return null;
    }

    // Saved messages (#854): conversation derived from the message, resolved locally only.

    case 'list_saved_messages': {
      return [...store.bookmarks]
        .sort((a, b) => b.saved_at.localeCompare(a.saved_at))
        .map((b) => {
          const message = findMessage(b.message_id);
          const available = message != null;
          return {
            message_id: b.message_id,
            conversation_id: b.conversation_id,
            saved_at: b.saved_at,
            available,
            content: available ? message?.content ?? null : null,
            sender_id: available ? message?.sender_id ?? null : null,
            sent_at: available ? message?.sent_at ?? null : null,
          };
        });
    }

    // Pins (#99), newest first; a pin snapshots the message's content and preview (#2127).
    case 'list_pinned_messages': {
      const { conversationId } = args as { conversationId: string };
      return store.pins
        .filter((p) => p.conversation_id === conversationId)
        .sort((a, b) => b.pinned_at.localeCompare(a.pinned_at));
    }

    case 'pin_message': {
      const { conversationId, messageId, userId } = args as {
        conversationId: string;
        messageId: string;
        userId: string;
      };
      if (store.pins.some((p) => p.message_id === messageId && p.conversation_id === conversationId)) {
        return null;
      }
      const message = findMessage(messageId);
      if (!message || message.content == null || message.deleted_at) {
        throw new Error('core_error:pin_unavailable: message not available to pin');
      }
      const sender = Object.values(store.groupMembers)
        .flat()
        .find((m) => m.user_id === message.sender_id);
      store.pins.push({
        id: `pin_${messageId}`,
        conversation_id: conversationId,
        message_id: messageId,
        pinned_by: userId,
        pinned_at: nowIso(),
        content: message.content,
        sender_id: message.sender_id,
        sender_username: sender?.username ?? null,
        sent_at: String(message.sent_at),
        link_preview: message.link_preview ?? null,
        origin: message.origin ?? null,
      });
      return null;
    }

    case 'unpin_message': {
      const { conversationId, messageId } = args as { conversationId: string; messageId: string };
      store.pins = store.pins.filter(
        (p) => !(p.message_id === messageId && p.conversation_id === conversationId),
      );
      return null;
    }

    case 'toggle_saved_message': {
      const { messageId } = args as { messageId: string };
      const existing = store.bookmarks.findIndex((b) => b.message_id === messageId);
      if (existing >= 0 && command === 'toggle_saved_message') {
        store.bookmarks.splice(existing, 1);
        return false;
      }
      if (existing >= 0) {
        return true;
      }
      const message = findMessage(messageId);
      if (!message) {
        throw new Error('cannot save a message this device does not hold');
      }
      store.bookmarks.push({
        message_id: messageId,
        conversation_id: message.conversation_id,
        saved_at: nowIso(),
      });
      return true;
    }

    case 'unsave_message': {
      const { messageId } = args as { messageId: string };
      const at = store.bookmarks.findIndex((b) => b.message_id === messageId);
      if (at < 0) {
        return false;
      }
      store.bookmarks.splice(at, 1);
      return true;
    }

    // #1894: the poster decoded for a video with no `pv`, saved device-locally.
    case 'get_local_video_poster': {
      const { contentHash } = args as { contentHash: string };
      return localVideoPosters.get(contentHash) ?? null;
    }
    case 'save_local_video_poster': {
      const { contentHash, frame } = args as { contentHash: string; frame: string };
      const saved = { jpeg: frame, blurhash: 'L00000fQfQfQfQfQfQfQfQfQfQfQ', width: 1, height: 1 };
      localVideoPosters.set(contentHash, saved);
      return saved;
    }

    case 'resolve_message_permalink': {
      const { conversationId, messageId } = args as {
        conversationId: string;
        messageId: string;
      };
      // Must match both; a message this device lacks resolves to one opaque answer.
      const inConversation = (store.messages[conversationId] ?? []).some(
        (m) => m.id === messageId,
      );
      if (!inConversation) {
        return { found: false, conversation_id: null, message_id: null };
      }
      return {
        found: true,
        conversation_id: conversationId,
        message_id: messageId,
      };
    }

    // Search (#850): mirrors the result shape, not FTS ranking.

    case 'search_messages': {
      const { query, conversationId, sort, limit, cursor } = args as {
        query: string;
        conversationId?: string | null;
        sort?: 'recent' | 'relevant' | null;
        limit?: number;
        cursor?: { offset: number } | null;
      };
      return searchMessagesMock(query, conversationId ?? null, sort ?? null, limit ?? 25, cursor?.offset ?? 0);
    }

    case 'rebuild_search_index':
      return null;

    case 'read_messages_around': {
      const { conversationId, messageId, limit } = args as {
        conversationId: string;
        messageId: string;
        limit?: number;
      };
      return readMessagesAround(conversationId, messageId, limit);
    }

    case 'read_messages_after': {
      const { conversationId, cursor, limit } = args as {
        conversationId: string;
        cursor: MessageCursor;
        limit?: number;
      };
      return readMessagesAfter(conversationId, cursor, limit);
    }

    // Custom emoji (#848): every emoji from every group, one flat list.

    case 'list_usable_emoji':
      return store.customEmoji;

    case 'list_group_emoji': {
      const { groupId } = args as { groupId: string; requesterId?: string };
      requireMemberMock(groupId);
      return store.customEmoji.filter((e) => e.group_id === groupId);
    }

    // #1280: only an admin may remove, as the DS rules.
    case 'remove_group_emoji': {
      const { groupId, shortcode } = args as { groupId: string; shortcode: string };
      if (roleInGroup(groupId) !== 'admin') {
        throw new Error('forbidden');
      }
      store.customEmoji = store.customEmoji.filter(
        (e) => !(e.group_id === groupId && e.shortcode === shortcode),
      );
      return null;
    }

    case 'get_emoji_url': {
      const { contentHash } = args as { contentHash: string };
      // #1562: hashes here fail their first resolve.
      const failFirst = (window as unknown as Record<string, unknown>)
        .__POLLIS_EMOJI_FAIL_FIRST__ as string[] | undefined;
      if (failFirst?.includes(contentHash)) {
        failFirst.splice(failFirst.indexOf(contentHash), 1);
        throw new Error('transient: emoji resolve failed once');
      }
      const emoji = store.customEmoji.find((e) => e.content_hash === contentHash);
      if (!emoji) {
        // Rejecting drives the `:shortcode:` fallback.
        throw new Error('no stored object for that hash');
      }
      return emojiDataUrl(emoji.shortcode, emoji.content_hash);
    }

    case 'create_group_invite_link': {
      const { groupId, expiresInHours, maxUses } = args as {
        groupId: string;
        creatorId: string;
        expiresInHours: number | null;
        maxUses: number | null;
      };
      if (roleInGroup(groupId) !== 'admin') {
        throw new Error('only admins can create invite links');
      }
      const id = generateId();
      const token = `${generateId()}${generateId()}.${generateId()}${generateId()}`;
      const expiresAt =
        expiresInHours == null
          ? null
          : new Date(Date.now() + expiresInHours * 3600_000).toISOString();
      store.inviteLinks.push({
        id,
        group_id: groupId,
        created_at: nowIso(),
        creator_username: store.session?.username ?? null,
        expires_at: expiresAt,
        max_uses: maxUses,
        uses: 0,
        revoked_at: null,
      });
      return {
        id,
        token,
        url: `https://pollis.com/invite/${token}`,
        expires_at: expiresAt,
        max_uses: maxUses,
      };
    }

    case 'list_group_invite_links': {
      const { groupId } = args as { groupId: string };
      if (roleInGroup(groupId) !== 'admin') {
        return [];
      }
      return store.inviteLinks
        .filter((l) => l.group_id === groupId)
        .sort((a, b) => b.created_at.localeCompare(a.created_at))
        .map((l) => ({
          id: l.id,
          created_at: l.created_at,
          creator_username: l.creator_username,
          expires_at: l.expires_at,
          max_uses: l.max_uses,
          uses: l.uses,
          revoked_at: l.revoked_at,
          is_live:
            l.revoked_at == null &&
            (l.expires_at == null || Date.parse(l.expires_at) > Date.now()) &&
            (l.max_uses == null || l.uses < l.max_uses),
        }));
    }

    // #1972: `invitePreviews` maps a token to the group it names; anything else fails like the DS.
    case 'preview_group_invite_link': {
      const { token } = args as { token: string };
      const gated = store.discordInvites[token];
      if (gated) {
        return { group_name: gated.group_name, discord: { group_id: gated.group_id, server_name: gated.server_name, guild_id: 'gld_1' } };
      }
      const previews = (preload.invitePreviews ?? {}) as Record<string, string>;
      if (!(token in previews)) {
        throw new Error('this invite link is not valid');
      }
      return { group_name: previews[token], discord: null };
    }

    case 'get_pending_invites':
      return store.pendingInvites.map(({ channels: _c, ...rest }) => rest);

    case 'accept_group_invite': {
      const { inviteId } = args as { inviteId: string };
      const invite = store.pendingInvites.find((i) => i.id === inviteId);
      if (!invite) {
        throw new Error('invite not found');
      }
      store.pendingInvites = store.pendingInvites.filter((i) => i.id !== inviteId);
      store.groups.push({
        id: invite.group_id,
        name: invite.group_name,
        owner_id: invite.inviter_id,
        created_at: invite.created_at,
        current_user_role: 'member',
      });
      store.channels[invite.group_id] = invite.channels ?? [];
      return null;
    }

    case 'decline_group_invite': {
      const { inviteId } = args as { inviteId: string };
      store.pendingInvites = store.pendingInvites.filter((i) => i.id !== inviteId);
      return null;
    }

    case 'list_group_invites': {
      const { groupId } = args as { groupId: string };
      if (roleInGroup(groupId) === null) {
        throw new Error('core_error:not_group_member: you are not a member of this group');
      }
      return store.groupInvites
        .filter((i) => i.group_id === groupId)
        .map(({ group_id: _g, ...rest }) => rest);
    }

    case 'revoke_group_invite': {
      const { inviteId, userId } = args as { inviteId: string; userId: string };
      const invite = store.groupInvites.find((i) => i.id === inviteId);
      if (!invite) {
        throw new Error('forbidden');
      }
      if (roleInGroup(invite.group_id) !== 'admin' && invite.inviter_id !== userId) {
        throw new Error('forbidden');
      }
      store.groupInvites = store.groupInvites.filter((i) => i.id !== inviteId);
      return null;
    }

    case 'revoke_group_invite_link': {
      const { linkId } = args as { linkId: string };
      const link = store.inviteLinks.find((l) => l.id === linkId);
      if (!link) {
        throw new Error('no such invite link');
      }
      link.revoked_at = nowIso();
      return null;
    }

    // Voice gate (#849): each returns the full snapshot; the renderer never re-derives it.

    case 'toggle_voice_mute': {
      const gate = store.voiceGate;
      const muted = !gate.self_muted;
      if (!muted && gate.deafened) {
        gate.deafened = false;
        gate.muted_before_deafen = false;
      }
      gate.self_muted = muted;
      if (gate.deafened) {
        gate.muted_before_deafen = muted;
      }
      return gateSnapshot(command);
    }

    case 'toggle_voice_deafen': {
      const gate = store.voiceGate;
      if (gate.deafened) {
        gate.deafened = false;
        gate.self_muted = gate.muted_before_deafen;
        gate.muted_before_deafen = false;
      } else {
        gate.muted_before_deafen = gate.self_muted;
        gate.deafened = true;
        gate.self_muted = true;
        gate.ptt_held = false;
      }
      return gateSnapshot(command);
    }

    case 'set_voice_input_mode': {
      const { mode } = args as { mode: MockVoiceInputMode };
      store.voiceGate.mode = mode;
      store.voiceGate.ptt_held = false;
      return gateSnapshot(command);
    }

    case 'set_voice_ptt_held': {
      const { held } = args as { held: boolean };
      store.voiceGate.ptt_held = held;
      return gateSnapshot(command);
    }

    case 'release_voice_ptt': {
      store.voiceGate.ptt_held = false;
      return gateSnapshot(command);
    }

    case 'get_voice_gate_state':
      return gateSnapshot(command);

    // Nothing to capture in a browser: the toggles take their no-source branches.
    case 'list_video_devices':
      return { cameras: [] };
    case 'enumerate_screen_sources':
      return { displays: [], windows: [] };

    case 'list_voice_participants': {
      const { channelId } = args as { channelId: string };
      return store.voiceRooms[channelId] ?? [];
    }
    case 'list_voice_room_counts': {
      const { channelIds } = args as { channelIds: string[] };
      return channelIds.map((id) => ({ channel_id: id, count: (store.voiceRooms[id] ?? []).length }));
    }

    // cpal device ids and server descriptions, as the PulseAudio host lists them (#1989).
    case 'list_audio_devices':
      return [
        { id: 'pulseaudio:alsa_input.pci-0000_00_1f.3.analog-stereo', name: 'Built-in Audio Analog Stereo', kind: 'input' },
        { id: 'pulseaudio:alsa_input.usb-Blue_Microphones_Yeti-00.analog-stereo', name: 'Yeti Stereo Microphone', kind: 'input' },
        { id: 'pulseaudio:alsa_output.pci-0000_00_1f.3.analog-stereo', name: 'Built-in Audio Analog Stereo', kind: 'output' },
        { id: 'pulseaudio:bluez_output.AA_BB_CC_DD_EE_FF.1', name: 'AirPods Pro', kind: 'output' },
      ];

    // Session lifecycle: a join succeeds instantly, so a spec can drive `VoiceSessionManager` itself.
    case 'join_voice_channel':
    case 'get_device_id':
    case 'leave_voice_channel':
    case 'subscribe_voice_events':
    case 'get_last_join_timings':
    case 'set_remote_user_volume':
    case 'prepare_voice_connection':
    case 'publish_voice_presence':
    case 'publish_typing':
    case 'set_voice_audio_processing':
    case 'subscribe_voice_test_events':
    case 'start_mic_test':
    case 'stop_mic_test':
    case 'set_mic_test_monitor':
    case 'record_and_play_back':
    case 'play_test_tone':
    case 'stop_test_playback':
      return null;

    case 'get_conversation_receipts': {
      const { conversationId } = args as { conversationId?: string };
      if (!conversationId) {
        return [];
      }
      return (store.receipts[conversationId] ?? []).map((r) => ({ ...r, read_at: r.read_at ?? {} }));
    }

    case 'mark_messages_read': {
      // `read_by` implies `delivered_by`, as the real schema enforces.
      const { conversationId, userId, messageIds } = args as {
        conversationId?: string;
        userId?: string;
        messageIds?: string[];
      };
      if (!conversationId || !userId) {
        return null;
      }
      const list = (store.receipts[conversationId] ??= []);
      for (const messageId of messageIds ?? []) {
        // Own messages are never acknowledged (receipts.rs).
        const target = findMessage(messageId);
        if (!target || target.sender_id === userId) {
          continue;
        }
        let entry = list.find((r) => r.message_id === messageId);
        if (!entry) {
          entry = { message_id: messageId, delivered_by: [], read_by: [], read_at: {} };
          list.push(entry);
        }
        if (!entry.delivered_by.includes(userId)) {
          entry.delivered_by.push(userId);
        }
        if (!entry.read_by.includes(userId)) {
          entry.read_by.push(userId);
          entry.read_at = { ...entry.read_at, [userId]: new Date().toISOString() };
        }
      }
      return null;
    }

    case 'get_diagnostics':
      // `longDiagnostics`: a log longer than the preview carries, newest line last.
      if (typeof preload.longDiagnostics === 'number') {
        const lines = Array.from({ length: preload.longDiagnostics }, (_, i) => `2026-01-01T00:00:00.000Z [mock] line ${i + 1}`);
        return `Pollis diagnostics\napp: mock\ncore: mock\nos: browser\ngenerated: 2026-01-01T00:00:00Z\n----\n${lines.join('\n')}\n`;
      }
      return 'Pollis diagnostics\napp: mock\ncore: mock\nos: browser\ngenerated: 2026-01-01T00:00:00Z\n----\n2026-01-01T00:00:00.000Z [auth] verify_otp: email=***@example.com\n';

    // The whole report "written" where the save panel pointed (#1305).
    case 'save_diagnostics': {
      const { path } = args as { path: string };
      store.savedDiagnosticsPath = path;
      return null;
    }

    case 'write_clipboard_text': {
      // `failClipboard`: the command returns false and writes nothing (#889).
      if (preload.failClipboard) {
        return false;
      }
      const { text } = args as { text: string };
      store.clipboard = text;
      return true;
    }

    case 'is_current_device_revoked':
      return store.deviceRevoked;

    case 'logout':
      store.session = null;
      store.deviceRevoked = false;
      store.lastLogoutDeleteData = (args.deleteData as boolean | undefined) ?? null;
      return null;

    case 'request_otp':
      return null;

    case 'verify_otp': {
      const { email, code } = args as { email: string; code: string };
      // Real Tauri rejects with a string, not an Error (#1305).
      if (code === MOCK_WRONG_OTP_CODE) {
        throw 'core_error:otp_invalid: Invalid code. Please check and try again.';
      }
      if (code === MOCK_POST_VERIFY_FAILURE_CODE) {
        throw 'ds_post_session /v1/auth/establish-identity 500 Internal Server Error: {"error":"internal error","code":"internal"}';
      }
      const user: MockUser = {
        id: generateId(),
        email,
        username: email.split('@')[0],
      };
      store.session = user;
      // `newAccount` (#1924): a first-device signup, which hands back a Secret Key to save once.
      if (preload.newAccount) {
        return { ...user, new_secret_key: MOCK_NEW_SECRET_KEY };
      }
      // `enrollmentRequired` (#2466): a known account on a new device, which lands on enrollment.
      if (preload.enrollmentRequired) {
        return { ...user, enrollment_required: true };
      }
      return user;
    }

    // A preload's `mediaUrls` stands in for the media server; else null.
    case 'get_media_url': {
      if (removedMediaKeys.has(args.r2Key as string)) {
        throw 'attachment_removed';
      }
      if (failingMediaKeys.has(args.r2Key as string)) {
        throw 'download_media: error sending request: network unreachable';
      }
      const urls = (preload.mediaUrls ?? {}) as Record<string, string>;
      return urls[args.r2Key as string] ?? null;
    }

    case 'stage_attachment':
      stagedAttachmentCount += 1;
      return { id: `mock-staged-${stagedAttachmentCount}`, size_bytes: 0 };

    case 'discard_staged_attachment':
      return true;

    // No bytes behind it: the poster grab fails and the card shows the film icon.
    case 'open_file_preview':
      return { id: 'mock-preview', url: 'http://127.0.0.1:9/file/mock/mock-preview' };

    case 'close_file_preview':
      return true;

    case 'note_attachment_refused':
      return null;

    // `fileSizes` maps a path to its size on disk; any other path cannot be read.
    case 'plugin:fs|stat': {
      const size = ((preload.fileSizes ?? {}) as Record<string, number>)[args.path as string];
      if (size === undefined) {
        throw `no such file: ${args.path}`;
      }
      return { isFile: true, isDirectory: false, isSymlink: false, size, mtime: null, atime: null, birthtime: null };
    }

    // Link previews (#1987): `linkPreviews` maps a URL to the draft the core would build, after
    // `linkPreviewDelayMs`; any other URL has none. Every call lands in `window.__linkPreviewFetches`.
    case 'fetch_link_preview': {
      const url = args.url as string;
      const w = window as unknown as { __linkPreviewFetches?: string[] };
      w.__linkPreviewFetches = [...(w.__linkPreviewFetches ?? []), url];
      const draft = ((preload.linkPreviews ?? {}) as Record<string, unknown>)[url] ?? null;
      const delay = (preload.linkPreviewDelayMs as number | undefined) ?? 0;
      return delay > 0 ? new Promise((resolve) => setTimeout(() => resolve(draft), delay)) : draft;
    }

    case 'get_link_previews_enabled':
      return linkPreviewsEnabled;

    case 'set_link_previews_enabled':
      linkPreviewsEnabled = args.enabled !== false;
      return null;

    // The OS clipboard the paste fallback reads (#1794); `window.__setOsClipboard` fills it.
    case 'read_clipboard_files':
      return [...osClipboard.files];

    case 'read_clipboard_image':
      return new Uint8Array(osClipboard.image);

    case 'read_clipboard_text':
      return osClipboard.text;

    // X11's app-owned paste (#1794); a spec opts in with `window.__pollisAppHandlesPaste = true` before load.
    case 'app_handles_paste':
      return (window as any).__pollisAppHandlesPaste === true;

    case 'search_user_by_username':
    case 'invite_to_group':
    case 'get_prekey_bundle':
    case 'rotate_signed_prekey':
    case 'replenish_one_time_prekeys':
    // Content-addressed like the real one: the same bytes give the same key.
    case 'upload_public_file': {
      const { prefix, data, contentType } = args as { prefix: string; data: number[]; contentType: string };
      let h = 2166136261;
      for (const b of data) {
        h = Math.imul(h ^ b, 16777619) >>> 0;
      }
      const hex = h.toString(16).padStart(8, '0').repeat(8);
      const ext = contentType === 'image/png' ? 'png' : 'jpg';
      const key = `${prefix}/${hex}.${ext}`;
      store.uploadedFiles[key] = URL.createObjectURL(new Blob([new Uint8Array(data)], { type: contentType }));
      return { key, url: store.uploadedFiles[key] };
    }

    case 'download_file':
      return null;

    // Account-key audits (#330, #2114): `ok` unless `accountKeyAudit` preloads another verdict, or `fail` to reject.
    case 'audit_peer_account_key': {
      const { peerUserId } = args as { peerUserId: string };
      const audit = (preload.accountKeyAudit ?? {}) as { status?: string; detail?: string; fail?: boolean };
      if (audit.fail) {
        throw new Error('audit failed');
      }
      return {
        status: audit.status ?? 'ok',
        detail: audit.detail ?? '',
        peer_user_id: peerUserId,
        pinned_identity_version: 1,
        key_rotated: false,
        report: null,
      };
    }

    case 'self_audit_account_key': {
      const audit = (preload.accountKeyAudit ?? {}) as { status?: string; detail?: string };
      return {
        status: audit.status ?? 'ok',
        detail: audit.detail ?? '',
        my_identity_version: 1,
        my_account_id_pub: '',
        report: null,
      };
    }

    default:
      console.warn(`[tauri-mock] Unhandled command: ${command}`, args);
      return null;
  }
}

/**
 * pollis-core's taken-name refusal (#2525, `refuse_taken_name` in commands/groups/channels.rs), for
 * the browser e2e. `deriveSlug` is only a stand-in for `derive_channel_slug` here: the mock needs
 * "General" and "general!" to collide, nothing finer; the real rule is tested in Rust.
 */
function refuseTakenChannelName(channels: MockChannel[], name: string, except: string | null) {
  const taken = channels.find((c) => c.id !== except && deriveSlug(c.name) === deriveSlug(name));
  if (taken) {
    throw new Error(`core_error:channel_name_taken: There's already a channel called ${taken.name}.`);
  }
}

/** #2555: a secret channel this account is not in; it never appears in the account's listings. */
function isHiddenFromMe(channel: MockChannel): boolean {
  const me = store.session?.id;
  return channel.visibility === 'secret' && !(channel.members ?? []).some((m) => m.user_id === me);
}

/** The group's channels this account sees: every public one, and the secret ones it is in. */
function visibleChannels(groupId: string): MockChannel[] {
  return (store.channels[groupId] ?? []).filter((c) => !isHiddenFromMe(c));
}

/** A channel as the core sends it: its visibility, never a secret channel's member rows. */
function channelOut(channel: MockChannel) {
  const { members: _members, ...rest } = channel;
  return { ...rest, visibility: channel.visibility ?? 'public' };
}

/** #2555: an admin's `hidden_secret_channels`, as the group's policy allows. */
function hiddenSecretChannels(groupId: string) {
  if (store.secretPolicy === 'none') {
    return [];
  }
  return (store.channels[groupId] ?? [])
    .filter(isHiddenFromMe)
    .map((c) =>
      store.secretPolicy === 'details'
        ? { id: c.id, name: c.name, member_count: (c.members ?? []).length }
        : { id: c.id, name: null, member_count: null },
    );
}

/** A secret channel this account is in, or `channel_gone`, as the DS answers anyone else. */
function secretChannelForMember(channelId: string): MockChannel {
  for (const channels of Object.values(store.channels)) {
    const channel = channels.find((c) => c.id === channelId);
    if (channel && channel.visibility === 'secret' && !isHiddenFromMe(channel)) {
      return channel;
    }
  }
  throw new Error('core_error:channel_gone: channel not found');
}

/** #2555: `secret_channel_needs_update`, naming whoever has no capable device, as the core does. */
function refuseNeedsUpdate(groupId: string, userIds: string[]) {
  const behind = userIds.filter((id) => store.needsUpdate.includes(id));
  if (behind.length === 0) {
    return;
  }
  const roster = store.groupMembers[groupId] ?? [];
  const names = behind.map((id) => {
    const row = roster.find((r) => r.user_id === id);
    return row?.display_name || row?.username || id;
  });
  // The core's own English, joined as `secret_channels.rs` joins it; the bridge reads the names back out.
  const coreSeparator = ', ';
  throw new Error(`core_error:secret_channel_needs_update: ${names.join(coreSeparator)} needs to update Pollis first.`);
}

/** Messages from someone else past this device's read cursor, oldest first (#1628). */
function unreadIn(conversationId: string): MockMessage[] {
  const msgs = store.messages[conversationId] ?? [];
  const at = msgs.findIndex((m) => m.id === store.readCursors[conversationId]);
  return msgs.slice(at + 1).filter((m) => m.sender_id !== store.session?.id);
}

let stagedAttachmentCount = 0;

/** A sent draft as the core stores it (#1987): the thumbnail is not uploaded in the mock, so none. */
function mockWirePreview(draft: unknown): Record<string, unknown> | null {
  if (!draft || typeof draft !== 'object') {
    return null;
  }
  const { url, title, description } = draft as { url: string; title: string; description?: string | null };
  return { url, title, description: description ?? null, image: null };
}
// "Generate link previews" (#1987), per device; on by default.
let linkPreviewsEnabled = true;

const verifiedPeers = new Set<string>((preload.verifiedPeers as string[] | undefined) ?? []);
// Peers whose server key moved past the local pin (`key_changed`, #2481); verifying re-pins.
const keyChangedPeers = new Set<string>((preload.keyChangedPeers as string[] | undefined) ?? []);

function updaterMode(): 'none' | 'succeed' | 'fail' {
  return (window as unknown as { __POLLIS_UPDATER__?: 'none' | 'succeed' | 'fail' }).__POLLIS_UPDATER__ ?? 'none';
}

export function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (primaryInvoke) {
    return primaryInvoke(command, args) as Promise<T>;
  }
  // Settled on the microtask queue like real IPC; a macrotask hop lets specs see nothing yet.
  invokeCounts[command] = (invokeCounts[command] ?? 0) + 1;
  lastInvokeArgs[command] = args ?? {};
  if (store.deviceRevoked && !WORKS_WHEN_REVOKED.has(command)) {
    return Promise.reject('device_revoked');
  }
  const forcedRejection = rejectWith.get(command);
  if (forcedRejection !== undefined) {
    // A refusal takes the injected round trip too (#2141), so a spec can act while it is out.
    const refusalLatency = invokeLatencyMs[command] ?? 0;
    if (refusalLatency > 0) {
      return new Promise((_, reject) => setTimeout(() => reject(forcedRejection), refusalLatency));
    }
    return Promise.reject(forcedRejection);
  }
  const logged = { command, args: args ?? {}, at: performance.now(), settledAt: null as number | null };
  invokeLog.push(logged);
  return new Promise((resolve, reject) => {
    let reply: () => void;
    try {
      const result = handleCommand(command, args ?? {}) as T;
      reply = () => resolve(result);
    } catch (err) {
      reply = () => reject(err);
    }
    const settle = () => {
      logged.settledAt = performance.now();
      reply();
    };
    const held = heldReplies.get(command);
    const latency = invokeLatencyMs[command] ?? invokeLatencyMs['*'] ?? 0;
    if (held) {
      held.push(settle);
    } else if (latency > 0) {
      setTimeout(settle, latency);
    } else {
      settle();
    }
  });
}

/** The alias replaces the whole module, so the bridge's named imports must exist; inert here. */
export class Channel<T = unknown> {
  id = 0;
  onmessage: ((message: T) => void) | null = null;

  constructor() {
    // Registered so a spec can push realtime events into it (#874).
    openChannels.push(this as unknown as Channel<unknown>);
  }

  toJSON(): string {
    return `__CHANNEL__:${this.id}`;
  }
}

const openChannels: Channel<unknown>[] = [];

(window as any).__emitRealtimeEvent = (event: unknown) => {
  // Only the newest channel is live (StrictMode double-invokes effects).
  const live = openChannels[openChannels.length - 1];
  if (!live) {
    return 0;
  }
  live.onmessage?.(event);
  return 1;
};

/**
 * #2545: Discord's page, in the browser, comes back to the relay: with `preview` the server is
 * linked (state `review`; a move started from New group renames the group after the server and
 * the DS sends `membership_changed`), with `error` the approval failed (`link_error`). The DS wakes
 * the group's room either way. `appLink` also opens the result page's `pollis://discord-move`
 * link in the app.
 */
(window as any).__discordMoveReturns = (
  groupId: string,
  outcome: { error?: string; preview?: MockDiscordMove['preview']; appLink?: boolean; silent?: boolean } = {},
) => {
  const move = discordMoveMock(groupId);
  if (outcome.preview) {
    move.preview = outcome.preview;
  }
  if (outcome.error) {
    move.status = { ...move.status, link_error: outcome.error };
  } else if (move.preview) {
    move.status = {
      ...move.status,
      state: 'review',
      link_error: null,
      server_name: move.preview.server.name,
      server_id: move.preview.server.id,
    };
    if (move.nameFromServer) {
      const group = store.groups.find((g) => g.id === groupId);
      if (group) {
        const taken = new Set(store.groups.filter((g) => g.id !== groupId).map((g) => g.name.toLowerCase()));
        let name = move.preview.server.name;
        for (let n = 2; taken.has(name.toLowerCase()); n += 1) {
          name = `${move.preview.server.name} ${n}`;
        }
        group.name = name;
      }
      move.nameFromServer = false;
      queueMicrotask(() => (window as any).__emitRealtimeEvent?.({ type: 'membership_changed', conversation_id: groupId }));
    }
  }
  if (!outcome.silent) {
    emitMoveStatus(groupId);
  }
  if (outcome.appLink) {
    const query = outcome.error ? `error=${encodeURIComponent(outcome.error)}` : 'result=ok';
    (window as any).__pollisDiscordLinks?.receive(`pollis://discord-move?group=${encodeURIComponent(groupId)}&${query}`);
  }
  return true;
};

/**
 * #1180: the relay reports progress: merge `frame` into the status, optionally bring in `messages`
 * (by channel) and `authors`, and wake the group's room with `discord_move_status`, as the DS does.
 */
(window as any).__discordMoveProgress = (
  groupId: string,
  frame: Partial<MockDiscordMove['status']>,
  extra: { messages?: Record<string, MockMessage[]>; authors?: MockImportedAuthor[] } = {},
) => {
  const move = discordMoveMock(groupId);
  move.status = { ...move.status, ...frame };
  for (const [channelId, msgs] of Object.entries(extra.messages ?? {})) {
    (store.messages[channelId] ??= []).push(...msgs);
  }
  if (extra.authors) {
    store.importedAuthors[groupId] = extra.authors.map((a) => ({ ...a }));
  }
  emitMoveStatus(groupId);
  return true;
};

/**
 * #2465: the browser comes back from Discord for every claim waiting on it: signed in as
 * `discordUserId` (the claim is posted, or refused as taken), or with a Discord `error`.
 */
(window as any).__discordClaimReturns = (outcome: { discordUserId?: string; error?: string; admin?: boolean; appLink?: boolean; roles?: string[] }) => {
  let settled = 0;
  for (const [nonce, wait] of [...discordClaimWaits]) {
    discordClaimWaits.delete(nonce);
    settled += 1;
    const inviteToken = discordClaimInvites.get(nonce);
    discordClaimInvites.delete(nonce);
    if (outcome.error) {
      discordClaimResults.set(nonce, { error: `core_error:${outcome.error}: ${outcome.error}` });
      continue;
    }
    const discordUserId = outcome.discordUserId ?? '';
    const me = store.session?.id ?? '';
    const held = discordClaimsView(wait.groupId).find((c) => c.accepted && c.discordUserId === discordUserId);
    if (held && held.userId !== me) {
      discordClaimResults.set(nonce, { error: 'core_error:discord_claim_taken: already claimed' });
      continue;
    }
    if (held) {
      discordClaimResults.set(nonce, { claim: held });
      continue;
    }
    const claim = { claimId: `claim_${Date.now()}_${settled}`, discordUserId, userId: me, claimedAt: Date.now() };
    // #1180: a claim through a moved group's Discord invite joins it; a Discord admin is a Pollis admin.
    let joined = false;
    const invite = inviteToken ? store.discordInvites[inviteToken] : undefined;
    const role = outcome.admin ? 'admin' : 'member';
    if (invite && !store.groups.some((g) => g.id === invite.group_id)) {
      joined = true;
      store.groups.push({
        id: invite.group_id,
        name: invite.group_name,
        owner_id: 'u_owner',
        created_at: nowIso(),
        current_user_role: role,
      });
      store.channels[invite.group_id] ??= invite.channels.map((c) => ({ ...c }));
      (store.groupMembers[invite.group_id] ??= []).push({
        user_id: me,
        username: store.profile?.username ?? me,
        role,
        joined_at: nowIso(),
      } as never);
    }
    (store.discordClaims[wait.groupId] ??= []).push(claim);
    const author = (store.importedAuthors[wait.groupId] ?? []).find((a) => a.external_id === discordUserId);
    if (author) {
      author.claimed_by = me;
      author.assigned_by_admin = false;
    }
    attributeImportedMock(wait.groupId, discordUserId, me);
    // #294: the proof lists the roles they hold on Discord; the DS puts them in those roles' tags.
    for (const tag of store.groupRoles) {
      if (tag.group_id === wait.groupId && tag.discord_role_id && (outcome.roles ?? []).includes(tag.discord_role_id) && !tag.member_ids.includes(me)) {
        tag.member_ids.push(me);
        emitRolesChanged(wait.groupId);
      }
    }
    discordClaimResults.set(nonce, { claim: { ...claim, accepted: true, groupId: wait.groupId, joined, admin: outcome.admin === true } });
  }
  // #2545: the relay's result page; the app picks the result up on focus or from its link.
  if (outcome.appLink) {
    for (const nonce of discordClaimResults.keys()) {
      (window as any).__pollisDiscordLinks?.receive(`pollis://discord-claim?n=${encodeURIComponent(nonce)}`);
    }
  }
  return settled;
};

/** #1735: the open `run_history_transfer` calls, by transfer. */
const historyRuns = new Map<string, { channel: Channel<unknown> | null; settle: (t: MockHistoryTransfer) => void }>();

/** Merge one progress frame into a transfer, stream it to its run, and end the run at a terminal state or a pause. */
function historyStep(transferId: string, frame: Partial<MockHistoryTransfer>): void {
  const at = store.historyTransfers.findIndex((t) => t.transfer_id === transferId);
  if (at === -1) {
    return;
  }
  const next = { ...store.historyTransfers[at], ...frame, updated_at: nowIso() };
  store.historyTransfers[at] = next;
  const run = historyRuns.get(transferId);
  if (!run) {
    return;
  }
  run.channel?.onmessage?.({ ...next });
  if (['completed', 'declined', 'cancelled', 'expired', 'failed', 'paused'].includes(next.state)) {
    historyRuns.delete(transferId);
    run.settle({ ...next });
  }
}

function runHistoryTransferMock(transferId: string, channel: Channel<unknown> | undefined): Promise<MockHistoryTransfer> {
  store.historyRuns.push(transferId);
  // A progress channel is not a realtime one: keep `__emitRealtimeEvent` aimed at the inbox.
  if (channel) {
    const at = openChannels.indexOf(channel);
    if (at !== -1) {
      openChannels.splice(at, 1);
    }
  }
  return new Promise((resolve) => {
    historyRuns.set(transferId, { channel: channel ?? null, settle: resolve });
    const frames = store.historyRunScript.shift() ?? [];
    frames.forEach((frame, i) => {
      setTimeout(() => historyStep(transferId, frame), 150 * (i + 1));
    });
  });
}

(window as any).__historyTransferStep = (transferId: string, frame: Partial<MockHistoryTransfer>) => {
  historyStep(transferId, frame);
};

export function convertFileSrc(filePath: string, _protocol = "asset"): string {
  return filePath;
}

/** Exports the plugin packages import from core; unused in mock mode. */
export class Resource {
  #rid: number;

  constructor(rid = 0) {
    this.#rid = rid;
  }

  get rid(): number {
    return this.#rid;
  }

  async close(): Promise<void> {
    return Promise.resolve();
  }
}

export class PluginListener {
  constructor(
    public plugin: string,
    public event: string,
    public channelId: number,
  ) {}

  async unregister(): Promise<void> {
    return Promise.resolve();
  }
}

export async function addPluginListener<T>(
  plugin: string,
  event: string,
  _cb: (payload: T) => void,
): Promise<PluginListener> {
  return new PluginListener(plugin, event, 0);
}

export function transformCallback(
  callback?: (response: unknown) => void,
  _once = false,
): number {
  void callback;
  return 0;
}

export function isTauri(): boolean {
  return true;
}

export async function checkPermissions<T>(_plugin: string): Promise<T> {
  return "granted" as unknown as T;
}

export async function requestPermissions<T>(_plugin: string): Promise<T> {
  return "granted" as unknown as T;
}

export const SERIALIZE_TO_IPC_FN = "__TAURI_TO_IPC_KEY__";

if (primaryHooks) {
  Object.assign(window, primaryHooks);
} else {
  (window as any).__tauriMockInvoke = invoke;
}
