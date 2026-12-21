//! Moving a group from Discord (#1180; `docs/discord-move.md`): the group's ingest key ring,
//! the move's state, the records the Discord relay writes and the clients read.
//!
//! Two kinds of caller:
//!
//! - **Clients** (device-signed, like every other client row): the ingest key ring, a move
//!   ticket for the relay, the move's status, the records, Undo, and the Discord claim's admin
//!   role.
//! - **The Discord relay** ([`crate::Audience::Relay`]): it authenticates with the move's
//!   writer secret (`Authorization: Bearer pmw_…`), which it registered with a ticket an admin
//!   obtained. It can write the group's records and attachments and report progress, and can
//!   read nothing but the group's newest ingest public key.

use serde::{Deserialize, Serialize};

pub use crate::file_keys::FileKeystateOp as IngestKeystateOp;

/// One ring entry: X25519 secret (32) ‖ ML-KEM-768 seed (64) ‖ Ed25519 seed (32, which signs
/// the next entry's public keys for the relay) ‖ `(generation, epoch)` as big-endian i64s.
pub const INGEST_RING_ENTRY_LEN: usize = 32 + 64 + 32 + 16;
/// A public key: X25519 (32) ‖ ML-KEM-768 encapsulation key (1184).
pub const INGEST_PUBLIC_KEY_LEN: usize = 32 + 1184;
/// The prefix of a writer secret; the rest is 43 characters of base64url (32 bytes).
pub const WRITER_SECRET_PREFIX: &str = "pmw_";
/// The most records one relay post carries.
pub const MAX_RECORDS_PER_POST: usize = 100;
/// The most bytes one record's ciphertext may have (base64-decoded).
pub const MAX_RECORD_BYTES: usize = 64 * 1024;
/// The most records one fetch returns.
pub const MAX_FETCH: u32 = 500;
/// The sender id every imported message carries in the apps.
pub const IMPORT_SENDER_ID: &str = "discord-import";

// --- Clients: the ingest key ring --------------------------------------------------------

/// Write the group's ingest key ring (#1180). Mint and rotate: admins only. Rewrap: any member.
///
/// - `mint`: entry 1. `rotate`: a new entry, `key_version` = the DS's newest + 1; both public
///   halves must differ from the newest's, and a group gets at most
///   [`ROTATIONS_PER_HOUR`] rotations an hour (an admin device folds every removal owed since
///   the last rotation into the next one). For both, `wrapped_keyring` / `nonce` wrap that one
///   entry ([`INGEST_RING_ENTRY_LEN`] bytes) under the epoch's ingest KEK, and the DS registers
///   its public halves with the group's head `(generation, epoch)` read from its own log.
/// - `rewrap`: `entries` add wraps of existing entries at `(generation, epoch)`, beside the ones
///   there (never replacing one); it registers nothing. At most [`WRAP_ENTRIES_PER_POST`]
///   entries per request and [`WRAP_POSTS_PER_MEMBER_PER_HOUR`] requests per member per group
///   per hour; each entry keeps the wraps of its newest [`WRAPS_PER_ENTRY`] epochs. `wrapped_keyring` / `nonce` / `public_key` are unused.
///
/// Each entry is wrapped on its own, so an entry nobody can open spoils only itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpsertIngestKeystateBody {
    pub group_id: String,
    /// base64: AES-256-GCM of the new entry under the epoch's ingest KEK (mint, rotate).
    #[serde(default)]
    pub wrapped_keyring: String,
    /// base64: the 12-byte nonce (mint, rotate).
    #[serde(default)]
    pub nonce: String,
    /// The new entry's id (mint, rotate); the newest id held (rewrap).
    pub key_version: i64,
    pub generation: i64,
    pub epoch: i64,
    /// base64: the new entry's public key ([`INGEST_PUBLIC_KEY_LEN`] bytes) (mint, rotate).
    #[serde(default)]
    pub public_key: String,
    /// base64: the new entry's Ed25519 public key (32 bytes) (mint, rotate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_public: Option<String>,
    /// The entries re-wrapped (rewrap).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<IngestEntryWrap>,
    pub device_id: String,
    /// When signed it must equal the authenticated user.
    #[serde(default)]
    pub actor_id: Option<String>,
    pub op: IngestKeystateOp,
}

/// At most this many rotations per group per hour at one head.
pub const ROTATIONS_PER_HOUR: i64 = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestEntryWrap {
    pub key_id: i64,
    /// base64: AES-256-GCM of the entry.
    pub wrapped: String,
    /// base64: the 12-byte nonce.
    pub nonce: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum IngestKeystateUpserted {
    Ok { updated: bool },
}

/// Read a group's wrapped ingest key ring, a page at a time. Members only.
///
/// `after_key_id`: only entries above it (the newest is always included, so a device that
/// holds the rest still checks it). `from`: only wraps at `(generation, epoch)` or later (the
/// oldest epoch the device holds a KEK for); each entry says how many wraps it left out
/// (`wraps_before`). At most [`INGEST_ENTRIES_PER_PAGE`] entries; `next_after` names the next
/// page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestKeystateBody {
    pub group_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_key_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<(i64, i64)>,
}

/// Entries per keystate page.
pub const INGEST_ENTRIES_PER_PAGE: i64 = 256;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestKeystateResponse {
    #[serde(default)]
    pub keystate: Option<StoredIngestKeystate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredIngestKeystate {
    /// The newest entry's id: the key the relay must seal to.
    pub key_version: i64,
    /// base64: the newest entry's public key.
    #[serde(default)]
    pub public_key: Option<String>,
    /// This page's entries, oldest first (and the newest), each wrapped on its own.
    #[serde(default)]
    pub entries: Vec<StoredIngestEntry>,
    /// Ask again with `after_key_id` = this for the next page.
    #[serde(default)]
    pub next_after: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredIngestEntry {
    pub key_id: i64,
    /// What the admin device that wrote the entry registered: both public halves (base64) and
    /// the group's head `(generation, epoch)` then, from the DS's own log (the
    /// `(generation, epoch)` inside an entry is the writer's word only).
    pub public_key: String,
    pub signing_public: String,
    pub head_generation: i64,
    pub head_epoch: i64,
    /// When the DS registered the entry (unix ms).
    #[serde(default)]
    pub created_at_ms: i64,
    /// The entry's wraps from `from` on, newest epoch first. Any member adds them; a device
    /// tries each wrap it holds the epoch for and ignores one that does not open to these
    /// halves.
    pub wraps: Vec<StoredIngestWrap>,
    /// Wraps at epochs before `from`, left out.
    #[serde(default)]
    pub wraps_before: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredIngestWrap {
    pub generation: i64,
    pub epoch: i64,
    /// base64: the entry, wrapped under the ingest KEK of `(generation, epoch)`.
    pub wrapped: String,
    pub nonce: String,
}

/// Wraps kept per entry: the newest this many epochs.
pub const WRAPS_PER_ENTRY: i64 = 64;
/// Re-wrap requests one member may make per group per hour.
pub const WRAP_POSTS_PER_MEMBER_PER_HOUR: i64 = 64;
/// Entries one re-wrap request may carry.
pub const WRAP_ENTRIES_PER_POST: usize = 64;

// --- Clients: the move -------------------------------------------------------------------

/// A short-lived ticket that tells the relay "this user is an admin of this group", for a move
/// action or (`purpose: key`) a key report only. 503 while the DS has no move key configured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveTicketBody {
    pub group_id: String,
    #[serde(default)]
    pub actor_id: Option<String>,
    /// What the ticket is for; absent is `admin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<TicketPurpose>,
}

/// An `admin` ticket acts on the move (admins only); a `key` ticket only reports an ingest key
/// rotation to the relay (any member: whoever commits a removal rotates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TicketPurpose {
    Admin,
    Key,
}

impl TicketPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            TicketPurpose::Admin => "admin",
            TicketPurpose::Key => "key",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum MoveTicketResponse {
    Ok {
        /// `<group id>.<user id>.<expiry ms>.<HMAC-SHA256 base64url>`.
        ticket: String,
    },
}

/// Where a move stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoveState {
    /// Waiting for Discord's Add to server.
    Linking,
    /// A server is bound; the admin is choosing channels.
    Review,
    /// Backfill is running.
    Copying,
    /// Backfill done; new messages, edits and deletes are forwarded.
    Live,
    /// Forwarding stopped; what was copied stays.
    Finished,
}

impl MoveState {
    pub fn as_str(self) -> &'static str {
        match self {
            MoveState::Linking => "linking",
            MoveState::Review => "review",
            MoveState::Copying => "copying",
            MoveState::Live => "live",
            MoveState::Finished => "finished",
        }
    }

    pub fn parse(s: &str) -> Option<MoveState> {
        Some(match s {
            "linking" => MoveState::Linking,
            "review" => MoveState::Review,
            "copying" => MoveState::Copying,
            "live" => MoveState::Live,
            "finished" => MoveState::Finished,
            _ => return None,
        })
    }
}

/// A group's move as the DS holds it. Members only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveStatusBody {
    pub group_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveStatusResponse {
    /// `None`: no move (never started, or undone).
    #[serde(default)]
    pub status: Option<MoveStatusWire>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveStatusWire {
    pub state: MoveState,
    #[serde(default)]
    pub guild_id: Option<String>,
    #[serde(default)]
    pub server_name: Option<String>,
    pub channels_done: i64,
    pub channels_total: i64,
    pub messages_done: i64,
    #[serde(default)]
    pub messages_total: Option<i64>,
    pub files_done: i64,
    #[serde(default)]
    pub files_total: Option<i64>,
    #[serde(default)]
    pub eta_seconds: Option<i64>,
    pub invite_pinned: bool,
    #[serde(default)]
    pub lock_channels: Option<bool>,
    /// The Discord-gated invite link the relay pins, once made.
    #[serde(default)]
    pub invite_link_id: Option<String>,
    /// Why Discord's step failed, while still `linking` (#2545). An older DS sends none.
    #[serde(default)]
    pub link_error: Option<LinkError>,
}

/// Undo a move: every record and file reference of the group goes, the writer is revoked,
/// the gated invite link is revoked and the group's ingest reset counter moves on, so every
/// member's device deletes its imported messages. Admins only; refused once finished.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveUndoBody {
    pub group_id: String,
    #[serde(default)]
    pub actor_id: Option<String>,
}

/// Record that the group's gated invite link is `invite_link_id` (made by the admin's device
/// just before, with `discord_gated`). Admins only, while the move is in review or later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveInviteBody {
    pub group_id: String,
    pub invite_link_id: String,
    #[serde(default)]
    pub actor_id: Option<String>,
}

// --- Clients: records --------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IngestKind {
    Message,
    Edit,
    Delete,
    /// A Discord pin or unpin of `target_id`: sealed `{ v, discord_message_id, pinned }`. Never
    /// in the record stream (`/v1/read/ingest`), so an older app never meets one: the DS keeps
    /// the newest per message apart (`ingest_pin`) until a member's device applies it as a
    /// Pollis pin ([`IngestPinsBody`]).
    Pin,
    /// The reaction counts a Discord message has now (#1180): sealed `{ v, discord_message_id,
    /// reactions: [{ emoji, count }] }`, a whole snapshot (an empty list: none left). Never in
    /// the record stream either: the DS keeps the newest per message apart (`ingest_reaction`),
    /// on a stream of its own that every member's device reads ([`IngestReactionsBody`]).
    Reactions,
}

impl IngestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IngestKind::Message => "message",
            IngestKind::Edit => "edit",
            IngestKind::Delete => "delete",
            IngestKind::Pin => "pin",
            IngestKind::Reactions => "reactions",
        }
    }

    pub fn parse(s: &str) -> Option<IngestKind> {
        Some(match s {
            "message" => IngestKind::Message,
            "edit" => IngestKind::Edit,
            "delete" => IngestKind::Delete,
            "pin" => IngestKind::Pin,
            "reactions" => IngestKind::Reactions,
            _ => return None,
        })
    }
}

/// The group's records past `after_seq`, oldest first. Members only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestFetchBody {
    pub group_id: String,
    pub after_seq: i64,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestFetchResponse {
    /// The group's reset counter: a device that saw a smaller one deletes its imported
    /// messages and reads again from `after_seq = 0`.
    pub reset: i64,
    pub records: Vec<IngestRecordWire>,
    /// The newest seq the group has.
    pub head: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestRecordWire {
    pub id: String,
    pub conversation_id: String,
    pub seq: i64,
    pub kind: IngestKind,
    #[serde(default)]
    pub target_id: Option<String>,
    pub key_id: i64,
    /// base64 of the sealed record.
    pub ciphertext: String,
    /// Backfilled (no unread count, no notification).
    pub quiet: bool,
    /// The original Discord time, unix ms (also the id's ULID time).
    pub sent_at_ms: i64,
    /// The relay's signature over the record ([`crate::discord_claim::record_sig_message`]),
    /// base64url, and the key that made it. Clients drop a record without a valid one.
    #[serde(default)]
    pub sig: Option<String>,
    #[serde(default)]
    pub sig_kid: Option<String>,
    /// Sealed to its secret channel's own ingest key (#2555), version `key_id` of that
    /// channel's file key ring, not to the group's ring. Absent from an older DS.
    #[serde(default)]
    pub channel_key: bool,
}

/// `POST /v1/ingest/channel-key` — register a Discord move's secret channel's own ingest public
/// key (#2555), once: the admin who made it, while the move is in review. Its records must be
/// sealed to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterChannelKeyBody {
    pub group_id: String,
    pub channel_id: String,
    /// The channel's file key ring version the key derives from.
    pub key_id: i64,
    /// base64 ([`INGEST_PUBLIC_KEY_LEN`] bytes).
    pub public_key: String,
    #[serde(default)]
    pub actor_id: Option<String>,
}

/// Where a group's ingest records stand, on the catch-up read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestHead {
    pub seq: i64,
    pub reset: i64,
    /// Discord pins this member's device should apply ([`IngestPinsBody`]): unapplied ones of
    /// the group's public channels for an admin, of a secret channel for its members. An
    /// older DS sends none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pins: bool,
    /// The newest seq of the group's Discord reaction snapshots this member may read
    /// ([`IngestReactionsBody`]); a device behind it reads them. An older DS sends none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reactions: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// The group's Discord reaction snapshots (#1180) past `after_seq` that the caller may read
/// (as its records: a secret channel's for its members only), oldest first. Each is a signed,
/// sealed [`IngestKind::Reactions`] record, the newest of its message; a newer snapshot of a
/// message replaces the older one and takes a new seq. Members only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestReactionsBody {
    pub group_id: String,
    pub after_seq: i64,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestReactionsResponse {
    /// The group's reset counter (as [`IngestFetchResponse::reset`]).
    pub reset: i64,
    pub records: Vec<IngestRecordWire>,
    /// Where the caller's cursor goes next: the last record's seq when the answer is full,
    /// else the newest seq it may read (snapshots it may not read are passed over).
    pub next_seq: i64,
}

/// At most this many snapshots per [`IngestReactionsBody`] answer.
pub const MAX_REACTIONS_FETCH: u32 = 200;
/// At most this many distinct emoji in one snapshot (Discord allows 20 a message).
pub const MAX_REACTION_EMOJI: usize = 64;

/// The group's Discord pins no device has applied yet, that the caller should apply: of its
/// public channels for an admin, of the secret channels the caller is in. Each is a signed,
/// sealed [`IngestKind::Pin`] record (`seq` 0), the newest of its message. Applying one is
/// `/v1/pins/pin` or `/v1/pins/unpin` with its `ingest_pin_id`: the first to apply it pins
/// or unpins, any later try changes nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestPinsBody {
    pub group_id: String,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestPinsResponse {
    /// The group's reset counter (as [`IngestFetchResponse::reset`]).
    pub reset: i64,
    pub pins: Vec<IngestRecordWire>,
}

/// At most this many pins per [`IngestPinsBody`] answer.
pub const MAX_PINS_FETCH: u32 = 100;

// --- Clients: claims ---------------------------------------------------------------------

/// A member's Discord claim made them a Pollis admin, when it proves they own the moving
/// server or hold Administrator or Manage Server there. Answers whether they are an admin now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscordClaimRoleBody {
    pub group_id: String,
    pub proof: crate::discord_claim::DiscordProof,
    #[serde(default)]
    pub actor_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum DiscordClaimRoleResponse {
    Ok { admin: bool },
}

/// What an invite link preview says about a Discord-gated link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordInviteWire {
    pub group_id: String,
    #[serde(default)]
    pub server_name: Option<String>,
    pub guild_id: String,
}

// --- The relay ---------------------------------------------------------------------------

/// Register the move's writer: a ticket from an admin, and the SHA-256 (hex) of the writer
/// secret the relay just generated. Starts the move in `linking`, or replaces the writer of a
/// move still in `linking`; refused (409) once a server is bound. No bearer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayRegisterWriterBody {
    pub group_id: String,
    pub ticket: String,
    pub writer_hash: String,
    /// The group was made for this move with a provisional name (#2545): binding the server
    /// renames it to the server's name, once. An older relay sends nothing: no rename.
    #[serde(default)]
    pub name_from_server: bool,
}

/// The writer is registered. `reset`: the group's Undo counter, which the relay signs into
/// every record, so a record from before an Undo does not verify after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayWriterRegistered {
    pub reset: i64,
}

/// The public halves the DS registered for one entry of the group's ingest ring, by the
/// member device that minted or rotated it. The relay takes a reported rotation only when it
/// matches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayIngestKeyBody {
    pub group_id: String,
    pub key_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayIngestKeyResponse {
    #[serde(default)]
    pub key: Option<RelayIngestKey>,
    /// The group's newest registered key id (0: none). The relay moves to a key only when it
    /// is this one.
    #[serde(default)]
    pub newest_key_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayIngestKey {
    pub key_id: i64,
    /// base64 ([`INGEST_PUBLIC_KEY_LEN`] bytes).
    pub public_key: String,
    /// base64 (32 bytes).
    pub signing_public: String,
}

/// Bind the Discord server the admin added the bot to. 409 `server_taken` when that server is
/// another group's (moving or moved).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayBindServerBody {
    pub group_id: String,
    pub guild_id: String,
    pub server_name: String,
}

/// How Discord's Add to server failed, while the move is still `linking` (#2545): the apps
/// read it from the move's status instead of catching the browser's redirect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayLinkErrorBody {
    pub group_id: String,
    pub error: LinkError,
}

/// Why Discord's Add to server did not bind a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkError {
    /// The admin cancelled on Discord's screen.
    AccessDenied,
    /// The Discord account is not the server's owner and has neither Administrator nor
    /// Manage Server.
    NotAllowed,
    /// That server is moving, or moved, into another Pollis group.
    ServerTaken,
    /// The Add to server link ran out (15 minutes) or a newer one replaced it.
    Expired,
    /// Discord is rate limiting the relay.
    Busy,
    Failed,
}

impl LinkError {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkError::AccessDenied => "access_denied",
            LinkError::NotAllowed => "not_allowed",
            LinkError::ServerTaken => "server_taken",
            LinkError::Expired => "expired",
            LinkError::Busy => "busy",
            LinkError::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<LinkError> {
        Some(match s {
            "access_denied" => LinkError::AccessDenied,
            "not_allowed" => LinkError::NotAllowed,
            "server_taken" => LinkError::ServerTaken,
            "expired" => LinkError::Expired,
            "busy" => LinkError::Busy,
            "failed" => LinkError::Failed,
            _ => return None,
        })
    }
}

/// Store records. Each must be sealed to the newest key (409 `stale_key` otherwise) and name a
/// channel of the group. A record id already stored is skipped, so a retried post is harmless.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayPostRecordsBody {
    pub group_id: String,
    /// SHA-256 (hex) of the public key the records are sealed to: the DS stores them only when
    /// it is the group's newest registered key (409 `stale_key` otherwise).
    pub key_sha256: String,
    pub records: Vec<RelayRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayRecord {
    pub id: String,
    pub conversation_id: String,
    pub kind: IngestKind,
    #[serde(default)]
    pub target_id: Option<String>,
    pub key_id: i64,
    pub ciphertext: String,
    pub quiet: bool,
    pub sent_at_ms: i64,
    /// Shared objects (`v2-…`) this record references; each must be stored.
    #[serde(default)]
    pub attachments: Vec<String>,
    /// For a record of a secret channel (#2555): the SHA-256 (hex) of the channel key it is
    /// sealed to; `key_id` is then that key's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_sha256: Option<String>,
    /// The relay's signature and its key id (see [`IngestRecordWire::sig`]).
    pub sig: String,
    pub sig_kid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum RelayPostRecordsResponse {
    Ok {
        stored: u32,
        /// Edits not stored because a newer edit of their message stands (#2545): a re-fetch
        /// notes their files again. An older DS sends none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        superseded: Vec<String>,
    },
}

/// Progress, for every member's status card. Absent fields keep their value.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RelayProgressBody {
    pub group_id: String,
    /// `copying` or `live` only.
    #[serde(default)]
    pub state: Option<MoveState>,
    #[serde(default)]
    pub channels_done: Option<i64>,
    #[serde(default)]
    pub channels_total: Option<i64>,
    #[serde(default)]
    pub messages_done: Option<i64>,
    #[serde(default)]
    pub messages_total: Option<i64>,
    #[serde(default)]
    pub files_done: Option<i64>,
    #[serde(default)]
    pub files_total: Option<i64>,
    #[serde(default)]
    pub eta_seconds: Option<i64>,
    #[serde(default)]
    pub invite_pinned: Option<bool>,
}

/// Claim a shared object for an imported file, as a device's claim does (#2109); `Upload`
/// comes with a presigned PUT for exactly `size` bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayAttachmentClaimBody {
    pub group_id: String,
    pub content_hash: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayAttachmentClaimResponse {
    pub status: crate::messages::AttachmentClaimStatus,
    #[serde(default)]
    pub put_url: Option<String>,
    /// Headers the PUT must send exactly (the checksum and create-only guard).
    #[serde(default)]
    pub put_headers: Vec<(String, String)>,
}

/// The bytes of a claimed object are uploaded: record the object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayAttachmentRegisterBody {
    pub group_id: String,
    pub content_hash: String,
}

/// Finish the move: the writer is revoked and the state is `finished`. `lock_channels` says
/// whether the relay locked the Discord channels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayFinishBody {
    pub group_id: String,
    pub lock_channels: bool,
}

/// Every server a ticket or writer may address answers this when nothing is configured.
pub const NOT_CONFIGURED: &str = "discord moves are not configured on this server";
