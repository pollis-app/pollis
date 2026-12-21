// Mobile types mirroring `frontend/src/types/index.ts` and pollis-core (no voice).

export interface User {
  id: string;
  email?: string;
  username?: string;
  preferred_name?: string;
  created_at: number;
  updated_at: number;
}

export interface Group {
  id: string;
  slug: string;
  name: string;
  description?: string;
  icon_url?: string;
  created_by: string;
  created_at: number;
  updated_at: number;
}

export interface Channel {
  id: string;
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
  visibility?: "public" | "secret";
  created_by: string;
  created_at: number;
  updated_at: number;
}

/**
 * #2555: a secret channel the viewer is not in, as a group admin may know of it: under the
 * `count` policy only its id, under `details` also its name and member count.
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

/** A group's channel category (#2031): group-wide, admin-managed. */
export interface ChannelCategory {
  id: string;
  group_id: string;
  name: string;
}

export interface DMConversation {
  id: string;
  user1_id: string;
  user2_identifier: string;
  user2_id?: string;
  /** #2085: the peer's display name, from the same read as the row. */
  user2_preferred_name?: string;
  user2_avatar_url?: string;
  created_at: number;
  updated_at: number;
}

/** Which key an attachment is sealed under (#1382). */
export type AttachmentKeyScope =
  | { kind: "conversation"; conversation_id: string; key_version: number }
  | { kind: "vault" }
  // A shared object (`v: 2`, #2109): keyed by the reference's own plaintext digest.
  | { kind: "content" };

/** Decides the attachments' key scope; `null` for preview-only surfaces. */
export type ContentOrigin = { conversationId: string } | "vault" | null;

export interface MessageAttachment {
  id: string;
  // Empty while an upload is in progress.
  object_key: string;
  // The object id: a random file id (#1382) or a shared `v2-` id (#2109). Never key material.
  content_hash: string;
  // Plaintext SHA-256, verified after decrypt.
  sha256: string;
  // null while uploading, for a pre-#1382 reference, or from a preview-only origin.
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
  // Marked sensitive by the sender (#1568).
  sensitive?: boolean;
  // A video's poster JPEG, base64 (#1837): the wire's `pv`.
  poster?: string;
  // Never persisted or sent.
  localPreviewUri?: string;
}

/** Wire shapes of a link preview (#1987), shared with desktop through `lib/linkPreview.ts`. */
export type {
  LinkPreviewDraft,
  LinkPreviewWire,
} from "../lib/linkPreview";

/** A received link preview: plain text only, its thumbnail loaded like an image attachment. */
export interface MessageLinkPreview {
  url: string;
  title: string;
  description: string | null;
  // Null while the sender's upload is pending, or when the page had none.
  image: MessageAttachment | null;
}

export interface MessageQueueItem {
  id: string;
  message_id: string;
  status: "pending" | "sending" | "sent" | "failed" | "cancelled";
  retry_count: number;
  created_at: number;
  updated_at: number;
}

export interface AppState {
  currentUser: User | null;

  selectedGroupId: string | null;
  selectedChannelId: string | null;
  selectedConversationId: string | null;

  groups: Group[];
  channels: Record<string, Channel[]>;
  dmConversations: DMConversation[];

  messageQueue: MessageQueueItem[];

  replyToMessageId: string | null;
  isLoading: boolean;
  error: string | null;
}
