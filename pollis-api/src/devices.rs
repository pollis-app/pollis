//! Device and key-package lifecycle: publish/claim/replenish key packages,
//! re-sign device certs, register push tokens.
//!
//! Wire types only; see `pollis-delivery` for handling.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct PublishKeyPackagesBody {
    /// The publishing device. Must be one of the actor's own devices; the rows
    /// are written with `user_id = actor` regardless, so this only labels which
    /// device produced them.
    pub device_id: String,
    pub packages: Vec<KeyPackageEntry>,
    /// What this device's build can do ([`DEVICE_CAP_SECRET_CHANNELS`], #2555), recorded on
    /// its `user_device` row each time it publishes. An older build sends none.
    #[serde(default)]
    pub caps: Vec<String>,
    /// No-auth fallback for the actor; when signed it must equal the
    /// authenticated user.
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ReplenishKeyPackagesBody {
    pub device_id: String,
    pub packages: Vec<KeyPackageEntry>,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ClaimKeyPackageBody {
    /// The user whose published key package is being claimed (the device being
    /// added to the MLS group). NOT the caller — claiming a *peer's* package is
    /// how you add them, so this is intentionally not bound to the signer.
    pub target_user_id: String,
    /// Narrow the claim to one of the target's devices; absent → any unclaimed package.
    #[serde(default)]
    pub target_device_id: Option<String>,
    /// Narrow the claim to packages published in this MLS ciphersuite. Optional:
    /// absent means [`CIPHERSUITE_PQ`], the only suite in use.
    ///
    /// A suite with no unclaimed package yields `NoKeyPackage`, never a wrong-suite package.
    #[serde(default)]
    pub ciphersuite: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct ResignDeviceCertsBody {
    pub certs: Vec<ResignedCert>,
    #[serde(default)]
    pub user_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct PushTokenBody {
    pub token: String,
    pub platform: String,
    /// RFC3339 timestamp the client stamped. Plain text (never parsed here).
    pub updated_at: String,
    #[serde(default)]
    pub user_id: Option<String>,
    /// What this install can do with a push (#1599), e.g. [`PUSH_CAP_RICH`].
    ///
    /// Missing = none: every client before #1599 gets exactly the payload it always did.
    /// Unknown values are ignored by the DS. Omitted on the wire when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    /// #2219: a random secret the install keeps beside its push token, outliving every account
    /// that signs in on it. The DS stores only its hash, and moves a token to another account
    /// only for the install that presents it. Missing = the pre-#2219 device binding applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_secret: Option<String>,
}

/// #2259: sign-out releases this install's push token, so the signed-out account's pushes stop
/// reaching the phone. The DS deletes the row only when it is `token` AND held by the caller.
#[derive(Serialize, Deserialize)]
pub struct ReleasePushTokenBody {
    pub token: String,
    #[serde(default)]
    pub user_id: Option<String>,
}

/// #2219: length bounds of [`PushTokenBody::install_secret`]; the DS refuses anything outside
/// them, or with characters other than base64url's.
pub const PUSH_INSTALL_SECRET_MIN_LEN: usize = 32;
pub const PUSH_INSTALL_SECRET_MAX_LEN: usize = 128;

/// #1599: the client rewrites the notification itself after decrypting on device.
///
/// iOS: a Notification Service Extension, so the DS adds `mutableContent`.
/// Android: a data-push handler, so the DS sends a data-only `{h}` message.
pub const PUSH_CAP_RICH: &str = "rich";

/// #1734: the client knows the `dm_request` push kind. A handle of that kind
/// resolves to a pending DM request: the client shows "Message request" and the
/// requester's name (never a preview) and a tap opens the request list.
///
/// A token without it keeps the pre-#1734 behaviour: no push when a request is
/// created, and the request's first message as an ordinary `dm` push.
pub const PUSH_CAP_DM_REQUEST: &str = "dm_request";

/// #1734: the push kind of a pending DM request, as minted in `push_handle.kind`
/// and returned by `/v1/push/resolve`. Only ever minted for a token with
/// [`PUSH_CAP_DM_REQUEST`].
pub const PUSH_KIND_DM_REQUEST: &str = "dm_request";

/// #2531: the client knows the `reaction` push kind. Only a token with it is ever pushed for a
/// reaction: a build without it would show a reaction as "New message" and open the chat at its
/// newest message.
pub const PUSH_CAP_REACTION: &str = "reaction";

/// #2555: the device's build can show secret channels. Only such a device is put in a secret
/// channel's MLS group, given its room or pushed for it.
pub const DEVICE_CAP_SECRET_CHANNELS: &str = "secret_channels";

/// #2531: the push kind of a reaction to one of the user's messages, as minted in
/// `push_handle.kind` and returned by `/v1/push/resolve` and `/v1/push/fetch`. Only ever minted
/// for a token with [`PUSH_CAP_REACTION`].
pub const PUSH_KIND_REACTION: &str = "reaction";

/// #2531: what a `reaction` push handle names, answered by `/v1/push/fetch` to its owner only.
/// Lives exactly as long as the handle (`PUSH_HANDLE_TTL_DAYS`); nothing else on the DS links
/// the author to the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushReaction {
    /// The verified reactor (the signer of the add), never a body field.
    pub reactor_id: String,
    pub emoji: String,
    /// The reacted message: the notified user's own message.
    pub message_id: String,
    /// The conversation is a DM (true) or a group channel (false), as the DS knows it.
    #[serde(default)]
    pub is_dm: bool,
    /// A DM of exactly two members: the reacted message can only be the notified user's, so a
    /// device that does not hold it may still say "your message". Anywhere else the author
    /// cannot be checked without the local copy, so nothing is shown.
    #[serde(default)]
    pub one_to_one: bool,
    /// The handle was already dismissed: the conversation was read on one of the user's
    /// devices after the reaction, so a phone should not show it.
    #[serde(default)]
    pub dismissed: bool,
}

/// The MLS code point of `MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44`
/// — the post-quantum suite, and since #669 the only suite Pollis uses. It is
/// also the default for any request that does not name one.
///
/// The DS routes claims by this value and, since #1851, refuses a published
/// package whose own suite differs from the one it is filed under.
///
/// Provisional draft code point (#668); must move together with `CS_PQ` in `pollis-core`.
pub const CIPHERSUITE_PQ: i64 = 0x0052;

/// One published key package: its hex hash-ref and the TLS-serialized
/// `KeyPackage` bytes, base64 (STANDARD) since they are binary.
#[derive(Serialize, Deserialize)]
pub struct KeyPackageEntry {
    pub ref_hash: String,
    /// base64 (STANDARD) of the TLS-serialized `KeyPackage`.
    pub key_package: String,
    /// MLS ciphersuite code point this package was built with. Optional: absent
    /// means [`CIPHERSUITE_PQ`], the only suite in use.
    ///
    /// Must be the package's own suite: the DS refuses a mismatch (#1851).
    #[serde(default)]
    pub ciphersuite: Option<i64>,
    /// This is the device's LAST-RESORT package in its suite (#1571, RFC 9420
    /// §16.8): handed out only when the device has no unclaimed regular package
    /// left, and never consumed, so a registered device can always be added.
    ///
    /// Additive: omitted on the wire when false, so old clients and DSes are unaffected.
    #[serde(default, skip_serializing_if = "is_false")]
    pub last_resort: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One re-signed cross-signing cert for a device of the actor's account.
#[derive(Serialize, Deserialize)]
pub struct ResignedCert {
    pub device_id: String,
    /// base64 (STANDARD) of the signed cert bytes.
    pub device_cert: String,
    /// Unix seconds, decimal ASCII (stored as TEXT for lossless round-trip).
    pub cert_issued_at: String,
    pub cert_identity_version: i64,
}

impl KeyPackageEntry {
    /// The suite to persist for this package, defaulting to the current one.
    pub fn suite(&self) -> i64 {
        self.ciphersuite.unwrap_or(CIPHERSUITE_PQ)
    }
}

/// `POST /v1/key-packages/claim` — the claimed KeyPackage.
///
/// A 404 (nothing to claim) carries no body: the add path's skip signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimKeyPackageResponse {
    /// The claimed row's hash-ref, so a caller can correlate the claim with the
    /// `mls_key_package` row it consumed.
    pub ref_hash: String,
    /// TLS-serialized MLS KeyPackage, base64 (STANDARD).
    pub key_package: String,
}

/// Resolve an opaque push handle to the conversation it was minted for (#1122).
///
/// The push payload carries only `h`, so providers never see the conversation.
///
/// Scoped to the caller: someone else's handle answers not found, never forbidden.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvePushHandleBody {
    pub handle: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvePushHandleResponse {
    /// `None` when the handle is unknown, expired, swept, or not this user's.
    /// The caller degrades to opening the app rather than the conversation.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// `"dm"` or `"channel"`. Moved out of the payload with the id — it is
    /// low-entropy, but it still told the provider DM-vs-channel every time.
    #[serde(default)]
    pub kind: Option<String>,
    /// #2531: for a [`PUSH_KIND_REACTION`] handle, the reacted message, so a tap opens the
    /// conversation at it. Absent for every other kind and from an older DS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// #2531: whether the conversation is a DM (true) or a group channel (false), so a tap can
    /// route before any list is loaded. Set for every kind by a DS that knows it; absent from
    /// an older DS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_dm: Option<bool>,
}

/// Everything a push notification's fetch needs, in one round trip (#1804).
///
/// The rich-push fetch used to run resolve, Welcome drain and catch-up one after
/// another; on a slow mobile network those serial round trips were most of the
/// time it had. This answers all three at once, plus the DM peers' account keys
/// the ingest re-verifies. The device is the VERIFIED signing device, never a
/// body field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushFetchBody {
    pub handle: String,
    /// No-auth fallback only (a DS with auth off); signed, the DS uses the
    /// verified identity and a body naming another user is a 403.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// Also count this device's unclaimed KeyPackages in this suite, as
    /// [`crate::reads::FetchWelcomesBody::count_key_packages_in_suite`] does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_key_packages_in_suite: Option<i64>,
    /// This device's owed delivery cursors (#2160), applied as
    /// [`crate::directory::CatchUpBody::advance`] before the catch-up is read; acknowledged on
    /// the catch-up's `advanced`. Ignored by a DS that predates it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advance: Vec<crate::directory::WatermarkAdvance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushFetchResponse {
    /// `None` when the handle is unknown, expired or not this user's, exactly
    /// as [`ResolvePushHandleResponse`]; every other field is then empty.
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// `"dm"`, `"channel"` or [`PUSH_KIND_DM_REQUEST`].
    #[serde(default)]
    pub kind: Option<String>,
    /// This device's undelivered Welcomes (the `/v1/welcomes/fetch` answer).
    /// Read, never acked: the client acks after applying, as it always does.
    /// `None` for a DM request, which fetches nothing.
    #[serde(default)]
    pub welcomes: Option<crate::reads::FetchWelcomesResponse>,
    /// The `/v1/conversations/catch-up` answer for the conversation: envelopes
    /// for a DM or channel, the DM's members for a DM or a DM request.
    #[serde(default)]
    pub catch_up: Option<crate::directory::CatchUpResponse>,
    /// `account_id_pub` of every other member of a DM, as `/v1/read/account-keys`
    /// answers it (a user with no key is omitted).
    #[serde(default)]
    pub account_keys: Vec<crate::account_reads::AccountKeyRow>,
    /// The user ids `account_keys` was read for, so the client can tell an
    /// omitted key from one it never asked about.
    #[serde(default)]
    pub account_keys_for: Vec<String>,
    /// The handle was already dismissed: the conversation was read on one of the user's
    /// devices since it was minted (#1508). A host may then post nothing. False for a live
    /// handle, an unknown one, and from a DS that predates it.
    #[serde(default)]
    pub dismissed: bool,
    /// The message the handle was minted for (`push_handle.message_id`, #2056), so a device can
    /// tell a push whose message it already showed from one it never did. Absent for a handle
    /// minted without one (a DM request, one older than #2056) and from an older DS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// #2531: for a [`PUSH_KIND_REACTION`] handle, who reacted with what to which message.
    /// Nothing else is fetched for a reaction (no envelopes, no Welcomes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<PushReaction>,
}

/// Most conversations one dismiss request may name. A client sends the
/// conversations whose read cursor moved in one short debounce window, which
/// is a handful; anything past this is refused as a bad request.
pub const DISMISS_MAX_CONVERSATIONS: usize = 64;

/// Most handles one `/v1/push/dismissed` query may ask about — a phone's tray,
/// which Android caps at about fifty notifications per app.
pub const DISMISSED_QUERY_MAX_HANDLES: usize = 100;

/// One conversation a client read, and how long ago.
///
/// An age, not a timestamp, so the clocks never have to agree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissEntry {
    pub conversation_id: String,
    /// Whole seconds since the cursor moved, rounded UP (so the DS's cutoff can
    /// only fall before the read, never after it).
    pub read_secs_ago: u32,
    /// The read position the cursor moved to (#2056): the newest message read, as
    /// `(sent_at, message_id)`, the order the cursor uses. The DS clears every push
    /// for a message at or before it, whatever the clocks say. Absent from a client
    /// before #2056, which keeps the time cutoff alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<ReadPosition>,
}

/// A position in a conversation, ordered by `(sent_at, message_id)` exactly as the
/// read cursor is (#844).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadPosition {
    pub sent_at: String,
    pub message_id: String,
}

/// "This device is / is no longer in use" (#2056).
///
/// Sent by a desktop when it becomes active (focused, visible, not idle), at most
/// once a minute on input while it stays so, and when it stops (blur, hide, idle,
/// close). While any device of the user is active the DS holds their message
/// pushes; when none is, it sends what is still unread. An active report lapses
/// after [`ACTIVITY_TTL_SECS`] unless renewed, so a client that vanishes without
/// saying so stops holding pushes on its own.
///
/// Device-signed and self-scoped. Kept in DS memory only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushActivityBody {
    pub user_id: String,
    pub active: bool,
}

/// How long one active report counts for (#2056).
pub const ACTIVITY_TTL_SECS: u64 = 120;

/// "I read these conversations": clear their notifications on every device of
/// mine (#1508).
///
/// Device-signed and self-scoped; the silent push carries only handles, never conversation ids.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DismissPushBody {
    pub user_id: String,
    pub conversations: Vec<DismissEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissPushResponse {
    /// How many notifications were newly marked dismissed. Zero when there was
    /// nothing outstanding — the common case, which sends no push at all.
    #[serde(default)]
    pub dismissed: u32,
}

/// "Which of these notifications in my tray have been read since?" (#1508)
///
/// Catch-up for a missed silent push, asked on foreground; scoped to the signer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DismissedPushHandlesBody {
    pub user_id: String,
    pub handles: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DismissedPushHandlesResponse {
    /// The subset of the asked handles that are this user's and were read.
    #[serde(default)]
    pub dismissed: Vec<String>,
}
