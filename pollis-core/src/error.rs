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
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod user_error_tests {
    use super::*;

    const ALL: [UserError; 16] = [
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
}
