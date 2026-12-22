use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("Keystore error: {0}")]
    Keystore(String),

    #[error("Accounts index was corrupt. Backed up to {backup_path}. Please sign in again.")]
    AccountsIndexCorrupt { backup_path: String },

    #[error("Crypto error: {0}")]
    Crypto(String),

    #[error("Signal error: {0}")]
    Signal(String),

    #[error("Config error: {0}")]
    Config(String),

    #[error("Not initialized: identity key not found")]
    NotInitialized,

    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),

    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("client_outdated")]
    ClientOutdated,

    /// The DS refused this device as revoked (#1338); later signed calls fail locally.
    #[error("device_revoked")]
    DeviceRevoked,

    /// This build is below the published minimum (#1611): the launch check, its cache or a DS 426.
    /// Renderers match the exact text, like `device_revoked`.
    #[error("upgrade_required")]
    UpgradeRequired,

    /// The operator removed this stored file (#2109); it cannot be fetched or
    /// sent again. Renderers match the exact text and show "File removed".
    #[error("attachment_removed")]
    AttachmentRemoved,

    /// A voice join failed; `Display` is the `voice_join:<kind>` wire form the renderer matches.
    #[error("{0}")]
    VoiceJoin(crate::commands::voice_join_error::VoiceJoinError),

    /// A failure the user reads, with a code the apps translate (#2340). `Display` is the
    /// English; a renderer gets [`Error::wire`].
    #[error("{}", .0.english())]
    User(UserError),

    /// A [`UserError`] whose English says more than the code (the action an admin may take,
    /// which of several "not found" cases). `Display` is the English, unchanged from before
    /// the code existed; the apps word the code.
    #[error("{1}")]
    UserDetail(UserError, String),

    #[error("{0}")]
    Other(#[from] anyhow::Error),
}

impl From<pollis_device_cert::DeviceCertError> for Error {
    fn from(e: pollis_device_cert::DeviceCertError) -> Self {
        Error::Crypto(e.to_string())
    }
}

impl Error {
    /// The text a renderer receives (Tauri's serialization and the mobile bridge alike): the
    /// English `Display`, except a [`UserError`], which goes as `core_error:<code>: <English>`.
    pub fn wire(&self) -> String {
        match self {
            Error::User(e) => format!("{USER_ERROR_PREFIX}{}: {}", e.code(), e.english()),
            Error::UserDetail(e, english) => format!("{USER_ERROR_PREFIX}{}: {english}", e.code()),
            other => other.to_string(),
        }
    }
}

impl Serialize for Error {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.wire())
    }
}

/// What crosses to a renderer ahead of a [`UserError`]'s code: `core_error:<code>: <English>`.
pub const USER_ERROR_PREFIX: &str = "core_error:";

/// A failure the user reads, with a stable code the apps translate (#2340).
///
/// `Display` is the English: the TUI, logs and diagnostics read it, and so does an app built
/// before the code existed. A renderer gets [`Error::wire`] instead, `core_error:<code>:
/// <English>`, which `frontend/src/i18n/coreErrors.ts` (mobile: a byte copy) maps to its
/// catalogue by code, showing the English after the prefix for a code it does not know.
/// `mobile/tests/core-errors.test.ts` holds every code here to a mapping there.
///
/// Codes are never reworded once shipped; add a variant rather than repurpose one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserError {
    /// The emailed sign-in code was wrong or expired (verify-otp 401).
    OtpInvalid,
    /// Too many wrong emailed codes; a new one is needed (429).
    OtpTooManyAttempts,
    /// An email change with no new address.
    EmailRequired,
    /// #1161: the code sent to the address being left did not match.
    EmailCurrentCodeMismatch,
    /// Another account (or device) asked for this change, not this one (403).
    EmailChangeNotRequested,
    /// The new address belongs to another account (409).
    EmailTaken,
    /// The scanned or pasted text is not a Pollis sign-in code at all.
    LinkCodeNotPollis,
    LinkCodeIncomplete,
    LinkCodeDamaged,
    /// A new device's v2 code, scanned where a signed-in device's v1 code belongs.
    LinkCodeIsOffer,
    /// A signed-in device's v1 code, entered where a new device's v2 code belongs.
    LinkCodeIsLink,
    /// The new device's v2 code expired or was used (accept, 401).
    LinkOfferExpired,
    /// The signed-in device's v1 code expired or was used (claim, 401).
    LinkCodeExpired,
    /// The DS holds as many sign-in-by-code offers as it will (offer, 429).
    LinkOfferLimit,
    /// Too many claims of a sign-in code (claim, 429).
    LinkTooManyAttempts,
    /// A command that needs a signed-in user ran without one.
    NotSignedIn,
    /// Copying history: the source and the destination are the same device.
    HistorySelfCopy,
    /// Copying history: the other device is not a verified device of this account.
    HistoryDeviceUnverified,
    /// Copying history: a copy to this device is already under way.
    HistoryAlreadyCopying,
    /// Copying history: the other device is gone (revoked or signed out).
    HistoryDeviceGone,
    /// Copying history: the source device refused the request.
    HistoryRefused,
    /// Copying history: the request was already approved, refused or withdrawn.
    HistoryNotWaiting,
    /// Copying history: approving needs the PIN.
    HistoryPinRequired,
    /// Copying history: the request expired.
    HistoryExpired,
    /// Copying history: the account's request budget is spent.
    HistoryTooMany,
    /// Copying history: no transfer with that id on this device.
    HistoryNotFound,
    /// The caller is not (or no longer) in the group.
    NotGroupMember,
    /// The person an action targets is not in the group.
    TargetNotGroupMember,
    /// An admin-only action by a member; the English names the action.
    GroupAdminOnly,
    /// Deleting someone else's message in a DM.
    SenderOnlyDelete,
    /// The message is gone, deleted, or not the caller's to change.
    MessageUnavailable,
    /// A DM with no one but the caller.
    DmWithSelf,
    /// The channel no longer exists.
    ChannelGone,
    /// #2525: another channel of the group already has the slug this name derives to. Sent as
    /// [`Error::UserDetail`] with [`channel_name_taken_english`], which the apps read the
    /// existing channel's name back out of.
    ChannelNameTaken,
    /// #2555: someone a secret channel would take has no device whose build can show one. Sent
    /// as [`Error::UserDetail`] with [`secret_channel_needs_update_english`], which the apps
    /// read the names back out of.
    SecretChannelNeedsUpdate,
    /// #2581: the leaver is in the secret channel through one of its roles, which only an admin
    /// changes.
    SecretChannelThroughRole,
    /// #294: a role name has no letter or digit to keep.
    RoleNameInvalid,
    /// #294: another role of the group already has that name.
    RoleNameTaken,
    /// #294: the name is reserved: `admin` (the built-in Admin role, and `admins`), or `all`,
    /// `everyone` and `here`, which already mean everyone.
    RoleNameReserved,
    /// #294: the built-in Admin role keeps its name and cannot be deleted.
    RoleBuiltIn,
    /// #2580: the only admin of a group can't stop being one; a group always has an admin.
    LastAdmin,
    /// The group no longer exists.
    GroupGone,
    /// A group-alias update that changes nothing.
    NothingToChange,
    /// Editing a message still in the outbox.
    MessageNotSentYet,
    /// Pinning a message this device cannot read (yet).
    PinUnavailable,
    /// Saving a Vault entry with no text and no file.
    VaultEntryEmpty,
    /// The Vault entry no longer exists.
    VaultEntryGone,
    /// The bot is gone from the group (or the caller does not administer it).
    BotGone,
    /// The bot host is gone.
    BotHostGone,
    /// The bot's installation in this group is not active.
    BotInactive,
    /// An empty image file (profile picture, custom emoji).
    ImageEmpty,
    /// An image over the size limit (profile picture, custom emoji).
    ImageTooLarge,
    /// An image that cannot be read: unknown or unsupported format, no frames, zero size.
    ImageUnreadable,
    /// Discord forwarding: the relay could not be reached or answered with an error.
    DiscordRelayUnreachable,
    /// Moving from Discord: the group's move already has a server, or is past the step asked for.
    DiscordMoveInProgress,
    /// Moving from Discord: the group has no move, or not in the state this needs.
    DiscordMoveNotStarted,
    /// Moving from Discord: the admin cancelled Discord's Add to server.
    DiscordMoveCancelled,
    /// Moving from Discord: the Discord account may not manage that server.
    DiscordMoveNotAllowed,
    /// Moving from Discord: the server belongs to another group's move.
    DiscordMoveServerTaken,
    /// Moving from Discord: the relay or Discord answered with an error.
    DiscordMoveFailed,
    /// Moving from Discord: a reminder is at most once an hour.
    DiscordMoveRemindTooSoon,
    /// Joining a moved group: its invite link admits only through Connect Discord.
    DiscordProofRequired,
    /// Claiming Discord messages (#2465): Discord's step was cancelled or never finished.
    DiscordClaimCancelled,
    /// Claiming: the attestation did not verify, expired, or matched no claim started here.
    DiscordClaimFailed,
    /// Claiming: another member already holds an earlier claim of this Discord account.
    DiscordClaimTaken,
    /// Choosing a server (#2399): the address is not a server address.
    ServerAddressInvalid,
    /// Choosing a server: nothing answered at the address.
    ServerUnreachable,
    /// Choosing a server: something answered, but not a Pollis server.
    ServerNotPollis,
    /// Choosing a server while signed in; switching server means signing out first.
    ServerSwitchSignedIn,
    /// Choosing a server (#2400): the certificate fingerprint is not a SHA-256 in hex.
    ServerCertificateFingerprintInvalid,
    /// Choosing a server: its certificate is neither trusted by this device nor the pinned one.
    ServerCertificateUntrusted,
    /// The self-hosted server no longer proves the identity pinned at first contact: a different
    /// server at the same address. A hard stop until the user signs out and joins again.
    ServerIdentityChanged,
    /// Joining (#2401): the text is not a join link.
    JoinLinkInvalid,
    /// Joining: the server at the link's address is not the one the link was made for (it
    /// proves no identity key, or another one).
    JoinLinkServerMismatch,
}

impl UserError {
    pub fn code(self) -> &'static str {
        match self {
            UserError::OtpInvalid => "otp_invalid",
            UserError::OtpTooManyAttempts => "otp_too_many_attempts",
            UserError::EmailRequired => "email_required",
            UserError::EmailCurrentCodeMismatch => "email_current_code_mismatch",
            UserError::EmailChangeNotRequested => "email_change_not_requested",
            UserError::EmailTaken => "email_taken",
            UserError::LinkCodeNotPollis => "link_code_not_pollis",
            UserError::LinkCodeIncomplete => "link_code_incomplete",
            UserError::LinkCodeDamaged => "link_code_damaged",
            UserError::LinkCodeIsOffer => "link_code_is_offer",
            UserError::LinkCodeIsLink => "link_code_is_link",
            UserError::LinkOfferExpired => "link_offer_expired",
            UserError::LinkCodeExpired => "link_code_expired",
            UserError::LinkOfferLimit => "link_offer_limit",
            UserError::LinkTooManyAttempts => "link_too_many_attempts",
            UserError::NotSignedIn => "not_signed_in",
            UserError::HistorySelfCopy => "history_self_copy",
            UserError::HistoryDeviceUnverified => "history_device_unverified",
            UserError::HistoryAlreadyCopying => "history_already_copying",
            UserError::HistoryDeviceGone => "history_device_gone",
            UserError::HistoryRefused => "history_refused",
            UserError::HistoryNotWaiting => "history_not_waiting",
            UserError::HistoryPinRequired => "history_pin_required",
            UserError::HistoryExpired => "history_expired",
            UserError::HistoryTooMany => "history_too_many",
            UserError::HistoryNotFound => "history_not_found",
            UserError::NotGroupMember => "not_group_member",
            UserError::TargetNotGroupMember => "target_not_group_member",
            UserError::GroupAdminOnly => "group_admin_only",
            UserError::SenderOnlyDelete => "sender_only_delete",
            UserError::MessageUnavailable => "message_unavailable",
            UserError::DmWithSelf => "dm_with_self",
            UserError::ChannelGone => "channel_gone",
            UserError::ChannelNameTaken => "channel_name_taken",
            UserError::SecretChannelNeedsUpdate => "secret_channel_needs_update",
            UserError::SecretChannelThroughRole => "secret_channel_through_role",
            UserError::RoleNameInvalid => "role_name_invalid",
            UserError::RoleNameTaken => "role_name_taken",
            UserError::RoleNameReserved => "role_name_reserved",
            UserError::RoleBuiltIn => "role_built_in",
            UserError::LastAdmin => "last_admin",
            UserError::GroupGone => "group_gone",
            UserError::NothingToChange => "nothing_to_change",
            UserError::MessageNotSentYet => "message_not_sent_yet",
            UserError::PinUnavailable => "pin_unavailable",
            UserError::VaultEntryEmpty => "vault_entry_empty",
            UserError::VaultEntryGone => "vault_entry_gone",
            UserError::BotGone => "bot_gone",
            UserError::BotHostGone => "bot_host_gone",
            UserError::BotInactive => "bot_inactive",
            UserError::ImageEmpty => "image_empty",
            UserError::ImageTooLarge => "image_too_large",
            UserError::ImageUnreadable => "image_unreadable",
            UserError::DiscordRelayUnreachable => "discord_relay_unreachable",
            UserError::DiscordMoveInProgress => "discord_move_in_progress",
            UserError::DiscordMoveNotStarted => "discord_move_not_started",
            UserError::DiscordMoveCancelled => "discord_move_cancelled",
            UserError::DiscordMoveNotAllowed => "discord_move_not_allowed",
            UserError::DiscordMoveServerTaken => "discord_move_server_taken",
            UserError::DiscordMoveFailed => "discord_move_failed",
            UserError::DiscordMoveRemindTooSoon => "discord_move_remind_too_soon",
            UserError::DiscordProofRequired => "discord_proof_required",
            UserError::DiscordClaimCancelled => "discord_claim_cancelled",
            UserError::DiscordClaimFailed => "discord_claim_failed",
            UserError::DiscordClaimTaken => "discord_claim_taken",
            UserError::ServerAddressInvalid => "server_address_invalid",
            UserError::ServerUnreachable => "server_unreachable",
            UserError::ServerNotPollis => "server_not_pollis",
            UserError::ServerSwitchSignedIn => "server_switch_signed_in",
            UserError::ServerCertificateFingerprintInvalid => "server_certificate_fingerprint_invalid",
            UserError::ServerCertificateUntrusted => "server_certificate_untrusted",
            UserError::ServerIdentityChanged => "server_identity_changed",
            UserError::JoinLinkInvalid => "join_link_invalid",
            UserError::JoinLinkServerMismatch => "join_link_server_mismatch",
        }
    }

    /// The English text, word for word what the core said before codes existed.
    pub fn english(self) -> &'static str {
        match self {
            UserError::OtpInvalid => "Invalid code. Please check and try again.",
            UserError::OtpTooManyAttempts => "Too many attempts. Please request a new code.",
            UserError::EmailRequired => "Email is required.",
            UserError::EmailCurrentCodeMismatch => {
                "The code sent to your current email address didn't match. Check it and try again."
            }
            UserError::EmailChangeNotRequested => {
                "This change wasn't requested from this account. Request a new code."
            }
            UserError::EmailTaken => "That email was just claimed by another account.",
            UserError::LinkCodeNotPollis => "That isn't a Pollis sign-in code.",
            UserError::LinkCodeIncomplete => "That sign-in code is incomplete.",
            UserError::LinkCodeDamaged => "That sign-in code is damaged.",
            UserError::LinkCodeIsOffer => {
                "That code is shown by a device that wants to sign in. Scan it with Pollis on your signed-in phone instead."
            }
            UserError::LinkCodeIsLink => {
                "That code signs in a new device. Enter it on the device you're signing in instead."
            }
            UserError::LinkOfferExpired => {
                "That code has expired or was already used. Ask the other device to show a new one."
            }
            UserError::LinkCodeExpired => {
                "That code has expired or was already used. Show a new one on your other device."
            }
            UserError::LinkOfferLimit => "Too many sign-in codes. Wait a minute and try again.",
            UserError::LinkTooManyAttempts => "Too many attempts. Wait a minute and try again.",
            UserError::NotSignedIn => "Not signed in",
            UserError::HistorySelfCopy => "A device can't copy history from itself.",
            UserError::HistoryDeviceUnverified => "That device can't be verified as one of yours.",
            UserError::HistoryAlreadyCopying => "History is already being copied to this device.",
            UserError::HistoryDeviceGone => "That device is no longer available.",
            UserError::HistoryRefused => "The request was refused.",
            UserError::HistoryNotWaiting => "This request is no longer waiting for approval.",
            UserError::HistoryPinRequired => "Enter your PIN to approve.",
            UserError::HistoryExpired => "This request expired.",
            UserError::HistoryTooMany => "Too many requests — try again.",
            UserError::HistoryNotFound => "No such transfer.",
            UserError::NotGroupMember => "you are not a member of this group",
            UserError::TargetNotGroupMember => "user is not a member of this group",
            UserError::GroupAdminOnly => "only group admins can do that",
            UserError::SenderOnlyDelete => "only the sender can delete this message",
            UserError::MessageUnavailable => "Message not found",
            UserError::DmWithSelf => "cannot create a DM with only yourself",
            UserError::ChannelGone => "channel not found",
            UserError::ChannelNameTaken => "There's already a channel with that name.",
            UserError::SecretChannelNeedsUpdate => "Someone needs to update Pollis first.",
            UserError::SecretChannelThroughRole => {
                "You're in this channel through a role. An admin can take you out of the role."
            }
            UserError::RoleNameInvalid => "A role name needs a letter or a number.",
            UserError::RoleNameTaken => "There's already a role with that name.",
            UserError::RoleNameReserved => {
                "That name is taken by Pollis: Admin is built in, and @all, @everyone and @here mean everyone."
            }
            UserError::RoleBuiltIn => "The Admin role is built in: it keeps its name and can't be deleted.",
            UserError::LastAdmin => "A group needs at least one admin. Make someone else an admin first.",
            UserError::GroupGone => "group not found",
            UserError::NothingToChange => "nothing to change",
            UserError::MessageNotSentYet => "message has not been sent yet",
            UserError::PinUnavailable => "message not available to pin",
            UserError::VaultEntryEmpty => "vault entry is empty",
            UserError::VaultEntryGone => "vault entry not found",
            UserError::BotGone => "no bot with that id in this group",
            UserError::BotHostGone => "no such host for this bot",
            UserError::BotInactive => "bot installation is not active",
            UserError::ImageEmpty => "image file is empty",
            UserError::ImageTooLarge => "that image is too large",
            UserError::ImageUnreadable => "could not decode that image",
            UserError::DiscordRelayUnreachable => "Couldn't reach the Discord relay. Try again.",
            UserError::DiscordMoveInProgress => "This group is already moving a Discord server",
            UserError::DiscordMoveNotStarted => "This group is not moving a Discord server",
            UserError::DiscordMoveCancelled => "Adding the bot to Discord was cancelled",
            UserError::DiscordMoveNotAllowed => "Only the server's owner, or someone with Administrator or Manage Server, can move it",
            UserError::DiscordMoveServerTaken => "That Discord server is moving, or has moved, into another Pollis group",
            UserError::DiscordMoveFailed => "Moving from Discord did not work; try again",
            UserError::DiscordMoveRemindTooSoon => "A reminder was posted less than an hour ago",
            UserError::DiscordProofRequired => "Connect Discord to join this group",
            UserError::DiscordClaimCancelled => "Signing in with Discord was cancelled",
            UserError::DiscordClaimFailed => "The Discord sign-in could not be confirmed; try again",
            UserError::DiscordClaimTaken => "Another member has already claimed this Discord account",
            UserError::ServerAddressInvalid => "That isn't a server address. Check it and try again.",
            UserError::ServerUnreachable => "Couldn't reach that server. Check the address and your connection.",
            UserError::ServerNotPollis => "That address isn't a Pollis server.",
            UserError::ServerSwitchSignedIn => "Sign out before changing servers.",
            UserError::ServerCertificateFingerprintInvalid => {
                "That certificate fingerprint isn't valid. Check the join link and try again."
            }
            UserError::ServerCertificateUntrusted => {
                "This device doesn't trust that server's certificate. Use the server's join link, or ask your administrator."
            }
            UserError::ServerIdentityChanged => {
                "This server isn't the one you joined, so Pollis has stopped connecting to it. Ask your administrator."
            }
            UserError::JoinLinkInvalid => "That isn't a Pollis join link. Check it, or ask for a new one.",
            UserError::JoinLinkServerMismatch => {
                "The server at that address isn't the one the join link was made for. Ask your administrator for a new link."
            }
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The English for [`UserError::ChannelNameTaken`], naming the channel already there (#2525).
/// `frontend/src/i18n/coreErrors.ts` parses `name` back out of exactly this shape, and
/// `mobile/tests/core-errors.test.ts` pins it; it is also `errors:core.channelNameTaken`.
pub fn channel_name_taken_english(name: &str) -> String {
    format!("There's already a channel called {name}.")
}

/// The English for [`UserError::SecretChannelNeedsUpdate`] (#2555), naming who must update.
/// The apps parse `names` back out of exactly this shape (`errors:core.secretChannelNeedsUpdate`).
pub fn secret_channel_needs_update_english(names: &str) -> String {
    format!("{names} needs to update Pollis first.")
}

#[cfg(test)]
mod user_error_tests {
    use super::*;

    const ALL: [UserError; 73] = [
        UserError::OtpInvalid,
        UserError::OtpTooManyAttempts,
        UserError::EmailRequired,
        UserError::EmailCurrentCodeMismatch,
        UserError::EmailChangeNotRequested,
        UserError::EmailTaken,
        UserError::LinkCodeNotPollis,
        UserError::LinkCodeIncomplete,
        UserError::LinkCodeDamaged,
        UserError::LinkCodeIsOffer,
        UserError::LinkCodeIsLink,
        UserError::LinkOfferExpired,
        UserError::LinkCodeExpired,
        UserError::LinkOfferLimit,
        UserError::LinkTooManyAttempts,
        UserError::NotSignedIn,
        UserError::HistorySelfCopy,
        UserError::HistoryDeviceUnverified,
        UserError::HistoryAlreadyCopying,
        UserError::HistoryDeviceGone,
        UserError::HistoryRefused,
        UserError::HistoryNotWaiting,
        UserError::HistoryPinRequired,
        UserError::HistoryExpired,
        UserError::HistoryTooMany,
        UserError::HistoryNotFound,
        UserError::NotGroupMember,
        UserError::TargetNotGroupMember,
        UserError::GroupAdminOnly,
        UserError::SenderOnlyDelete,
        UserError::MessageUnavailable,
        UserError::DmWithSelf,
        UserError::ChannelGone,
        UserError::ChannelNameTaken,
        UserError::SecretChannelNeedsUpdate,
        UserError::SecretChannelThroughRole,
        UserError::RoleNameInvalid,
        UserError::RoleNameTaken,
        UserError::RoleNameReserved,
        UserError::RoleBuiltIn,
        UserError::LastAdmin,
        UserError::GroupGone,
        UserError::NothingToChange,
        UserError::MessageNotSentYet,
        UserError::PinUnavailable,
        UserError::VaultEntryEmpty,
        UserError::VaultEntryGone,
        UserError::BotGone,
        UserError::BotHostGone,
        UserError::BotInactive,
        UserError::ImageEmpty,
        UserError::ImageTooLarge,
        UserError::ImageUnreadable,
        UserError::DiscordRelayUnreachable,
        UserError::DiscordMoveInProgress,
        UserError::DiscordMoveNotStarted,
        UserError::DiscordMoveCancelled,
        UserError::DiscordMoveNotAllowed,
        UserError::DiscordMoveServerTaken,
        UserError::DiscordMoveFailed,
        UserError::DiscordMoveRemindTooSoon,
        UserError::DiscordProofRequired,
        UserError::DiscordClaimCancelled,
        UserError::DiscordClaimFailed,
        UserError::DiscordClaimTaken,
        UserError::ServerAddressInvalid,
        UserError::ServerUnreachable,
        UserError::ServerNotPollis,
        UserError::ServerSwitchSignedIn,
        UserError::ServerCertificateFingerprintInvalid,
        UserError::ServerCertificateUntrusted,
        UserError::ServerIdentityChanged,
        UserError::JoinLinkInvalid,
        UserError::JoinLinkServerMismatch,
    ];

    /// The renderer gets the code; the TUI and logs keep the English, unchanged.
    #[test]
    fn a_user_error_crosses_with_its_code_and_displays_in_english() {
        let e = Error::User(UserError::OtpInvalid);
        assert_eq!(e.to_string(), "Invalid code. Please check and try again.");
        assert_eq!(e.wire(), "core_error:otp_invalid: Invalid code. Please check and try again.");
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            "\"core_error:otp_invalid: Invalid code. Please check and try again.\""
        );
        let detail = Error::UserDetail(UserError::GroupAdminOnly, "only group admins can delete channels".into());
        assert_eq!(detail.to_string(), "only group admins can delete channels");
        assert_eq!(detail.wire(), "core_error:group_admin_only: only group admins can delete channels");
        let other = Error::Other(anyhow::anyhow!("boom"));
        assert_eq!(other.wire(), "boom");
    }

    #[test]
    fn codes_are_distinct_and_shaped_for_the_renderer_pattern() {
        let mut seen = std::collections::HashSet::new();
        for e in ALL {
            assert!(seen.insert(e.code()), "duplicate code {}", e.code());
            assert!(e.code().bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{}", e.code());
            assert!(!e.english().is_empty());
        }
    }

    /// The English the TUI shows is the catalogue's, so the terminal and the apps say the same.
    #[test]
    fn channel_name_taken_matches_the_catalogue() {
        let catalogue: serde_json::Value =
            serde_json::from_str(include_str!("../../frontend/src/i18n/locales/en/errors.json")).unwrap();
        let template = catalogue["core"]["channelNameTaken"].as_str().expect("errors:core.channelNameTaken");
        assert_eq!(channel_name_taken_english("general"), template.replace("{{name}}", "general"));
    }
}
