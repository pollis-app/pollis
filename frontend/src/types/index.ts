import type { CheckReason } from "../utils/checkReason";
import type { MessageOrigin } from "../utils/messageOrigin";
import type { ParticipantAudio, ParticipantVideo } from './voice-state';

// Non-null when a package manager owns the binary, so the in-app updater must not run.
export type ManagedInstallInfo = {
  kind: "aur" | "linux_system";
  display_name: string;
  // null when the package manager can't be guessed.
  update_command: string | null;
};

/** Mirrors `ReleaseNotes` in `src-tauri/src/commands/release_notes.rs` (#1916). */
export type ReleaseNotes = {
  /** The newest released version, without a leading `v`. */
  version: string;
  /** That version's changelog entry: Markdown-style text in English, never HTML. */
  notes: string;
};

/** Mirrors `ClientPolicyStatus` in `pollis-core/src/client_policy.rs` (#1611). */
export type ClientPolicyStatus = {
  blocked: boolean;
  platform: string | null;
  /** This build's version. */
  version: string | null;
  /** The platform's minimum, when one is set. */
  minimum: string | null;
  /** The manifest's message, shown instead of the built-in text when set. */
  message: string | null;
  source: "network" | "cache" | "ds" | "none";
};

export interface User {
  id: string;
  clerk_id: string; // Legacy Clerk field, unused — kept for compatibility
  email?: string;
  username?: string;
  preferred_name?: string;
  created_at: number;
  updated_at: number;
}

export interface Group {
  id: string; // ULID
  slug: string;
  name: string;
  description?: string;
  icon_url?: string; // R2 object key or public URL for group icon
  created_by: string; // user_id
  created_at: number;
  updated_at: number;
}

export interface GroupMember {
  user_id: string;
  username?: string;
  display_name?: string;
  avatar_url?: string;
  role: 'admin' | 'member';
  joined_at: string;
  /** #1182: a bot account; read through `isBotUser` (utils/bots.ts). */
  is_bot?: boolean;
}

export * from './bots';
export * from './botApps';

export interface Channel {
  id: string; // ULID
  group_id: string;
  /** Unique within the group, derived from the name by the server (#2523); null from a server that predates slugs. */
  slug?: string | null;
  name: string;
  description?: string;
  /** The category it sits in (#2031); null/absent = the uncategorised block. */
  category_id?: string | null;
  /**
   * #2555: `secret` = only its own members see and read it (its own MLS group); `public` (or
   * absent, from an older core) = every member of the group. Fixed at creation.
   */
  visibility?: 'public' | 'secret';
  created_by: string; // user_id
  created_at: number;
  updated_at: number;
}

/**
 * #2555: a secret channel the viewer is not in, as a group admin may know of it: under the
 * `count` policy only its id (it counts and can be deleted), under `details` also its name and
 * member count. Never its members or content.
 */
export interface HiddenSecretChannel {
  id: string;
  name?: string | null;
  member_count?: number | null;
}

/** #2555: one member of a secret channel, as `list_secret_channel_members` answers. */
export interface SecretChannelMember {
  user_id: string;
  username?: string | null;
  display_name?: string | null;
  avatar_url?: string | null;
  added_by: string;
  added_at: string;
  /** #2581: added directly; `false` when they are in it only through the channel's roles. */
  direct: boolean;
  /** #2581: the channel's roles they hold, which keep them in it. */
  role_ids: string[];
}

/** #2581: a secret channel's members and the roles it is given to (Rust `SecretChannelMembers`). */
export interface SecretChannelMembers {
  members: SecretChannelMember[];
  /** `admin` (the built-in Admin role) or ids of the group's roles. */
  role_ids: string[];
}

/** #294: a group role, as `list_group_roles` answers (Rust `GroupRole`). */
export interface GroupRole {
  id: string;
  group_id: string;
  /** What follows `@`: `a-z`, `0-9`, `_` and `-`. */
  name: string;
  /** False: only the group's admins may mention it. */
  mentionable: boolean;
  /** The Discord role a move made it from (#1180). */
  discord_role_id: string | null;
  /** Its members, current members of the group, oldest first. */
  member_ids: string[];
  /** The built-in Admin role (id `admin`): its members are the group's admins; no rename, no delete. */
  builtin: boolean;
}

/** A group's channel category (#2031): group-wide, admin-managed. */
export interface ChannelCategory {
  id: string;
  group_id: string;
  name: string;
}

export interface Message {
  id: string; // ULID
  channel_id?: string; // NULL for direct messages
  conversation_id?: string; // ULID (required - channel or DM conversation)
  sender_id: string; // user_id
  sender_username?: string; // resolved at fetch time from Turso JOIN
  /** #2085: the sender's display name when they set one; labels prefer it. */
  sender_display_name?: string | null;
  ciphertext: Uint8Array; // encrypted content (MLS protocol)
  nonce: Uint8Array; // nonce for encryption
  content_decrypted?: string; // Decrypted content (client-side only, never persisted)
  reply_to_message_id?: string; // ULID of message being replied to
  thread_id?: string; // ULID of thread root (NULL if not in thread)
  is_pinned: boolean;
  created_at: number; // primary timestamp
  delivered: boolean; // delivery status
  attachments?: MessageAttachment[];
  edited_at?: string; // ISO timestamp if message was edited
  deleted_at?: string; // ISO timestamp if message was soft-deleted
  // Our stored edit whose delivery failed (#1555); `content_decrypted` is the edited text.
  edit_unsent?: boolean;
  // A placeholder for a message this device could not decrypt (#1312)
  undecryptable?: boolean;
  undecryptable_count?: number;
  status?: 'pending' | 'sending' | 'sent' | 'failed' | 'cancelled';
  // The outbox row Retry / Discard name (#1335).
  outbox_id?: string;
  // False when the send failed before the core stored it: discard only.
  retryable?: boolean;
  // The DS refused it for good; the outbox will not resend it.
  rejected?: boolean;
  // The sender's link preview (#1987); drawn only for a link in the body (`utils/linkPreview.ts`).
  link_preview?: MessageLinkPreview | null;
  // A forwarded message (#1180): drawn as its source author, never as the bot that posted it.
  origin?: MessageOrigin | null;
}

export interface DMConversation {
  id: string; // ULID (conversation_id)
  user1_id: string; // user_id
  user2_identifier: string; // username/email/phone of other user
  /** #2085: the peer's display name, with the row. */
  user2_display_name?: string;
  user2_id?: string;
  user2_avatar_url?: string;
  /** Total members including the viewer (#857); optional. */
  member_count?: number;
  /** Every member except the viewer (#1563). */
  peers?: Array<{ user_id: string; username?: string; avatar_url?: string }>;
  created_at: number;
  updated_at: number;
}

export interface MessageQueueItem {
  id: string; // ULID
  message_id: string;
  status: 'pending' | 'sending' | 'sent' | 'failed' | 'cancelled';
  retry_count: number;
  created_at: number;
  updated_at: number;
}

export interface PresignedUploadResponse {
  upload_url: string;
  object_key: string;
  public_url: string;
}

// Mirrors `pollis_core::commands::messages::Reaction`; unread since #874 but the commands remain.
export interface Reaction {
  emoji: string;
  user_ids: string[];
  // The Pollis reactors plus `imported`.
  count: number;
  // Reactions a message moved from Discord has there (#1180): counts, never people. Absent from older cores.
  imported?: number;
}

// Mirrors `pollis_core::commands::emoji::CustomEmoji` (#848). `content_hash` is the identity and resolves without membership.
export interface CustomEmoji {
  group_id: string;
  group_name: string;
  // `[a-z0-9_]{2,32}`, enforced at the DS.
  shortcode: string;
  content_hash: string;
  content_type: string;
  animated: boolean;
  size_bytes: number;
  // Only the creator or a group admin may remove it.
  created_by: string;
}

/** DM receipts for one message (#857); mirrors `MessageReceipts`. `read_by` ⊆ `delivered_by`. */
export interface MessageReceipts {
  message_id: string;
  /** Readers whose device fetched and decrypted the message. */
  delivered_by: string[];
  /** Readers who actually saw it on screen in a focused window. */
  read_by: string[];
  /** Reader id → when they read it, the reader's own timestamp (#2140); one per `read_by` entry. */
  read_at: Record<string, string>;
}

/** Mirrors `pollis_core::commands::r2::AttachmentKeyScope` (#1382, #2109). */
export type AttachmentKeyScope =
  | { kind: "conversation"; conversation_id: string; key_version: number }
  | { kind: "vault" }
  // A shared object (`v: 2`): keyed by the reference's own plaintext digest.
  | { kind: "content" };

/** Where a content string came from, which decides its attachments' key scope. */
export type ContentOrigin = { conversationId: string } | "vault";

/** Wire shapes of a link preview (#1987), shared with mobile through `utils/linkPreview.ts`. */
export type {
  LinkPreviewDraft,
  LinkPreviewWire,
} from "../utils/linkPreview";

/** A received link preview: plain text only, its thumbnail loaded like an image attachment. */
export interface MessageLinkPreview {
  url: string;
  title: string;
  description: string | null;
  // Null while the sender's upload is pending, or when the page had none.
  image: MessageAttachment | null;
}

export interface MessageAttachment {
  id: string;
  object_key: string;       // R2 object key — empty string while upload is in progress
  // The object id: a random file id (#1382) or a shared `v2-` id (#2109). Never key material.
  content_hash: string;
  sha256: string;           // plaintext SHA-256, verified after decrypt
  // null while uploading, or for a pre-#1382 reference that can no longer be opened
  key_scope: AttachmentKeyScope | null;
  // The reference version: 2 for a shared object (#2109), 1 before it.
  version?: number;
  // A reference from a newer app version than this one: drawn as "update to open".
  needs_update?: boolean;
  filename: string;
  content_type: string;
  file_size: number;
  uploaded_at: number;
  blurhash?: string;
  width?: number;
  height?: number;
  // Marked sensitive by the sender (#1568): blurred until revealed.
  sensitive?: boolean;
  // A video's poster JPEG, base64 (#1837): the wire's `pv`.
  poster?: string;
  localPreviewUrl?: string; // Blob URL for optimistic display — never persisted or sent to server
}

// Search (#850): mirrors `pollis_core::commands::messages::types`; mobile copy in `mobile/hooks/queries/useSearch.ts`.

/** `sent_at DESC`, or bm25 with a recency decay. */
export type SearchSort = "recent" | "relevant";

/** `highlights` are UTF-16 `[start, end)` ranges, never HTML. */
export interface SearchSnippet {
  text: string;
  highlights: [number, number][];
}

export interface SearchResult {
  message_id: string;
  conversation_id: string;
  /** `"channel"` | `"dm"`, or null when this device has never listed it. */
  conversation_kind: "channel" | "dm" | null;
  conversation_name: string | null;
  group_id: string | null;
  group_name: string | null;
  sender_id: string;
  sender_username: string | null;
  /** #2085: the sender's display name when they set one. */
  sender_display_name?: string | null;
  thread_id: string | null;
  has_attachment: boolean;
  has_link: boolean;
  content: string;
  sent_at: string;
  snippet: SearchSnippet;
}

export interface SearchCursor {
  offset: number;
}

/** What this device holds; search covers local decrypted history only. */
export interface SearchCorpus {
  message_count: number;
  earliest_sent_at: string | null;
  /** Device-local retention window in days; `0` is Forever. */
  retention_days: number;
  /** The one-time index backfill is still running. */
  indexing: boolean;
}

export interface SearchPage {
  results: SearchResult[];
  /** Total hits, not just this page. */
  total: number;
  next_cursor: SearchCursor | null;
  sort: SearchSort;
  /** Only populated on the first page. */
  corpus: SearchCorpus;
}

export interface AccountInfo {
  user_id: string;
  username: string;
  email?: string;
  avatar_url?: string;
  last_seen: string;
}

export interface AccountsIndex {
  accounts: AccountInfo[];
  last_active_user?: string;
}

export type VoiceConnectionQuality = "excellent" | "good" | "poor" | "lost";

export interface VoiceParticipant {
  identity: string;
  name: string;
  // Mute + speaking DU (#385); transition only via voice/participantAudio.ts.
  audio: ParticipantAudio;
  // Screenshare DU (#385), not camera; transition only via setScreenShare/clearScreenShare.
  video: ParticipantVideo;
  isLocal: boolean;
  avatarKey?: string | null;
  // Undefined until the first `connection_quality_changed`.
  connectionQuality?: VoiceConnectionQuality;
}

export interface AudioDevice {
  id: string;
  name: string;
  kind: 'input' | 'output';
}

export * from "./blocks";
export * from "./bots";

// Account-key transparency (#330), mirrors pollis-core/src/commands/transparency.rs. Advisory only.

interface AccountKeyVersion {
  identity_version: number;
  seq: number;
  account_id_pub: string; // lowercase hex
  included: boolean; // did its inclusion proof verify against the signed head
}

interface AccountReport {
  user_id: string;
  found: boolean;
  sth_tree_size: number;
  root_hex: string;
  keys: AccountKeyVersion[];
  chain_valid: boolean;
  violations: string[];
}

type AuditStatus = "ok" | "pending" | "alarm" | "unavailable";

export interface SelfAuditReport {
  status: AuditStatus;
  detail: string; // one-line, human-readable explanation (English)
  reason?: CheckReason | null; // the same as a code (#2340); absent from older cores
  my_identity_version: number;
  my_account_id_pub: string; // lowercase hex
  report: AccountReport | null; // null when unavailable
}

export interface PeerAuditReport {
  status: AuditStatus;
  detail: string;
  reason?: CheckReason | null;
  peer_user_id: string;
  pinned_identity_version: number | null; // null if no local TOFU pin
  key_rotated: boolean; // pinned key present AND a newer version published
  report: AccountReport | null;
}

// Build verification (#484); mirrors Rust `BuildVerifyStatus`.
export type BuildVerifyStatus =
  | "verified"
  | "pending"
  | "mismatch"
  | "unavailable";

interface ReleaseArtifact {
  platform: string; // darwin | windows | linux
  arch: string; // aarch64 | x86_64
  bundle: string; // dmg | app | nsis | appimage | deb | rpm
  // `exe` is the only layer a running app can hash itself against.
  layer: "payload" | "signed" | "exe";
  artifact_name: string;
  payload_sha256: string; // lowercase hex
  artifact_sha256: string; // lowercase hex
  provenance_uri: string;
  // "unknown" for roles before #939 (append-only); treat as absent.
  toolchain: Toolchain;
  included: boolean; // inclusion proof verified against the latest binaries STH
}

// Mirrors Rust `Toolchain` (`verifiable_log_builder::binaries`).
interface Toolchain {
  rustc: string; // e.g. "1.96.0", or "unknown" pre-#939
  node: string;
  pnpm: string;
  // Runner image, plus a "+helper:<os>@<version>" suffix on Linux.
  runner_image: string;
  source_date_epoch: number; // Unix seconds — the tag commit's timestamp
}

interface ReleaseReport {
  release_tag: string;
  found: boolean;
  sth_tree_size: number;
  root_hex: string;
  artifacts: ReleaseArtifact[];
  chain_valid: boolean;
  violations: string[];
}

export interface BuildVerifyReport {
  status: BuildVerifyStatus;
  detail: string; // one-line, human-readable explanation (English)
  reason?: CheckReason | null;
  version: string; // package version, e.g. "1.1.0"
  commit: string | null; // exact source commit, or null if not baked in
  my_payload_sha256: string; // the payload hash this device computed
  report: ReleaseReport | null; // null when unavailable
}

export interface AppState {
  currentUser: User | null;

  selectedGroupId: string | null;
  selectedChannelId: string | null;
  selectedConversationId: string | null; // For DMs

  groups: Group[];
  channels: Record<string, Channel[]>; // group_id -> channels

  messageQueue: MessageQueueItem[];

  replyToMessageId: string | null;
  showThreadId: string | null;
  isLoading: boolean;
  error: string | null;
}

