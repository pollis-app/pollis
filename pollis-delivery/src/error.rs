//! HTTP error mapping. Any internal failure becomes a 500 with a terse JSON body.
//! A transient database failure is a 503 `{"error":"unavailable"}` instead (#1500).
//!
//! [`AuthRejection`] is the one *expected* auth refusal; it never fails open. Every error body,
//! auth or not, is a [`Refusal`]: `{"error": <English>, "code": <stable code>}` (#2331).

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};

/// `Debug` forwards to `anyhow::Error`'s, which prints the whole cause chain.
#[derive(Debug)]
pub struct AppError(pub anyhow::Error);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        // Logged at error level either way: `error_log::record` stores it as the
        // failed request's detail.
        tracing::error!("delivery error: {:#}", self.0);
        if is_transient_db_error(&self.0) {
            return Refusal::Unavailable.into_response();
        }
        Refusal::Internal.into_response()
    }
}

impl<E> From<E> for AppError
where
    E: Into<anyhow::Error>,
{
    fn from(err: E) -> Self {
        let err = err.into();
        // Here, not in `into_response`: the pool must hear of the fault before connections are released.
        note_transient(&err);
        Self(err)
    }
}

/// Whether `err` is a database failure that says nothing about the request.
pub fn is_transient_db_error(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<libsql::Error>())
        .any(is_transient_libsql_error)
}

/// [`is_transient_db_error`], also telling the pool not to reuse checked-out connections.
pub fn note_transient(err: &anyhow::Error) -> bool {
    let transient = is_transient_db_error(err);
    if transient {
        crate::db::note_transport_fault();
    }
    transient
}

/// SQLite's primary result codes for "busy" and "locked".
const SQLITE_BUSY: i32 = 5;
const SQLITE_LOCKED: i32 = 6;

fn is_transient_libsql_error(err: &libsql::Error) -> bool {
    match err {
        libsql::Error::ConnectionFailed(_) => true,
        libsql::Error::SqliteFailure(code, _) | libsql::Error::RemoteSqliteFailure(code, _, _) => {
            matches!(code & 0xff, SQLITE_BUSY | SQLITE_LOCKED)
        }
        // libsql's hrana error type is private, so its rendering is all there is to go on.
        libsql::Error::Hrana(inner) => {
            let text = inner.to_string();
            text.starts_with("http error")
                || text.starts_with("stream closed")
                || text.contains("cursor stream ended prematurely")
                || text.contains("stream not found")
                || text.contains("SQLITE_BUSY")
                || text.contains("SQLITE_LOCKED")
                || text.starts_with("api error: `status=5")
        }
        _ => false,
    }
}

/// A write rejected by device-certificate-signature auth.
///
/// `Unauthorized` (401): not tied to a live device key; also the catch-all, so never fail open.
///
/// `Forbidden` (403): the signature verified, but `sender_id` is another user.
///
/// `Unavailable` (503): the key lookup failed on the database (#1500).
#[derive(Debug, PartialEq, Eq)]
pub enum AuthRejection {
    Unauthorized,
    Forbidden,
    /// Signed by a revoked device's own key (#1338), so it can sign out instead of retrying.
    DeviceRevoked,
    /// The device-key lookup failed on the database (#1500).
    Unavailable,
    /// A bot's request budget is spent (#2387).
    RateLimited,
    /// A bot's request is larger than a bot may send (#2387).
    TooLarge,
    /// A bot's message write outside its current approved App grant (#2394); says why.
    OutsideAppGrant(&'static str),
}

/// Header on a [`AuthRejection::DeviceRevoked`] answer, readable without the body.
pub const AUTH_ERROR_HEADER: &str = "x-pollis-auth-error";

impl IntoResponse for AuthRejection {
    fn into_response(self) -> Response {
        match self {
            AuthRejection::Unauthorized => Refusal::Unauthorized,
            AuthRejection::Forbidden => Refusal::Forbidden,
            AuthRejection::DeviceRevoked => Refusal::DeviceRevoked,
            // "Try again", never "you are not signed in" (#1500).
            AuthRejection::Unavailable => Refusal::Unavailable,
            AuthRejection::RateLimited => Refusal::RateLimited,
            AuthRejection::TooLarge => Refusal::InvalidRequest("request too large".to_string()),
            AuthRejection::OutsideAppGrant(why) => Refusal::OutsideAppGrant(why),
        }
        .into_response()
    }
}

/// Every refusal the DS answers with: its status, a stable `code` and the English `error`.
///
/// The body is `{"error": <English>, "code": <code>}` (#2331). `error` is what clients built
/// before the code existed show (and what the DS error log records); current clients map `code`
/// to their catalogue (`frontend/src/i18n/coreErrors.ts`, `errors:server.*`) and never show
/// `error`. A refusal with no meaning of its own to a user (a malformed request, a missing row)
/// shares a generic code, and the client says "the server didn't accept that request".
///
/// Pairing status, code and text in one type is what keeps a site from answering a 401 that
/// says "rate limited", or a code no client knows; every error body is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// 400: the request is malformed. The text says how, for developers.
    InvalidRequest(String),
    /// 401: not tied to a live device key (also the catch-all, so never fail open).
    Unauthorized,
    /// 403: the signature verified, but the caller may not do this.
    Forbidden,
    /// 401 + [`AUTH_ERROR_HEADER`]: signed by a revoked device's own key (#1338).
    DeviceRevoked,
    /// 503: try again; never "you are not signed in" (#1500).
    Unavailable,
    /// 503 with its own text: a dependency the DS was not configured with, a policy not loaded yet.
    UnavailableBecause(String),
    /// 502 / 504: an upstream (LiveKit) failed; the text is the upstream's, already logged.
    Upstream { timeout: bool, error: String },
    /// 500.
    Internal,
    /// 429: the per-IP / per-account request budget is spent.
    RateLimited,
    /// 404: nothing by that id for this caller.
    NotFound,
    /// 409: the request conflicts with the current state. The text says how.
    Conflict(String),
    /// 401: a wrong or expired emailed code.
    InvalidCode,
    /// 401: the code sent to the address an account is moving OFF did not match (#1161).
    InvalidCurrentCode,
    /// 429: too many wrong emailed codes; a new one is needed.
    TooManyAttempts,
    /// 409: the address already belongs to another account.
    EmailTaken,
    /// 429: this account has too many device-link sessions open.
    LinkLimit,
    /// 429: the DS holds as many sign-in-by-code offers as it will.
    LinkBusy,
    /// 401: the device link is unknown, expired or used.
    LinkInvalid,
    /// 401: the bot pairing request is unknown, expired or used.
    PairingInvalid,
    /// 429: the DS holds as many bot pairing requests as it will.
    PairingBusy,
    /// 409: the account owns as many custom emoji as it may.
    EmojiQuota { limit: i64 },
    /// 409: another emoji in the group has that shortcode.
    EmojiShortcodeTaken,
    /// 429: the account's history-transfer budget is spent.
    HistoryTransferLimit,
    /// 409: the transfer window is full; retry after the receiver acknowledges.
    HistoryWindowFull,
    /// 403: an invite token that is not live, for any reason.
    InviteInvalid,
    /// 429: too many invite redemptions.
    InviteTooManyAttempts,
    /// 404: the device has no key package to claim.
    NoKeyPackage,
    /// 429: too many key-package claims.
    TooManyClaims,
    /// 410: the operator removed this stored file (#2109).
    AttachmentRemoved,
    /// 403 for a bot only (#2394): its message write is outside its current approved App
    /// grant. The code is `forbidden` (no person ever sees it); the body's `reason` is
    /// [`pollis_api::bot_apps::OUTSIDE_APP_GRANT`] and `error` says why, for the bot's log.
    OutsideAppGrant(&'static str),
    /// 409 for the Discord relay (#1180): a move's state refuses the write; the code says
    /// which (`stale_key`, `server_taken`, `in_progress`, `not_writing`, …).
    MoveConflict(&'static str),
    /// 409 (#2555): people a secret channel would take have no device that can show one yet.
    NeedsUpdate { user_ids: Vec<String> },
    /// 409 (#2581): the leaver is in the secret channel through one of its roles.
    ThroughRole,
}

impl Refusal {
    /// The stable code clients map; never reworded once shipped.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::InvalidRequest(_) => "invalid_request",
            Refusal::Unauthorized => "unauthorized",
            Refusal::Forbidden | Refusal::OutsideAppGrant(_) => "forbidden",
            Refusal::DeviceRevoked => "device_revoked",
            Refusal::Unavailable | Refusal::UnavailableBecause(_) | Refusal::Upstream { .. } => "unavailable",
            Refusal::Internal => "internal",
            Refusal::RateLimited => "rate_limited",
            Refusal::NotFound => "not_found",
            Refusal::Conflict(_) => "conflict",
            Refusal::InvalidCode => "invalid_code",
            Refusal::InvalidCurrentCode => "invalid_current_code",
            Refusal::TooManyAttempts | Refusal::InviteTooManyAttempts => "too_many_attempts",
            Refusal::EmailTaken => "email_taken",
            Refusal::LinkLimit => "link_limit",
            Refusal::LinkBusy => "link_busy",
            Refusal::LinkInvalid => "link_invalid",
            Refusal::PairingInvalid => "pairing_invalid",
            Refusal::PairingBusy => "pairing_busy",
            Refusal::EmojiQuota { .. } => "emoji_quota",
            Refusal::EmojiShortcodeTaken => "emoji_shortcode_taken",
            Refusal::HistoryTransferLimit => "history_transfer_limit",
            Refusal::HistoryWindowFull => "window_full",
            Refusal::InviteInvalid => "invite_invalid",
            Refusal::NoKeyPackage => "no_key_package",
            Refusal::TooManyClaims => "too_many_claims",
            Refusal::AttachmentRemoved => "attachment_removed",
            Refusal::MoveConflict(code) => code,
            Refusal::NeedsUpdate { .. } => pollis_api::groups::SECRET_CHANNEL_NEEDS_UPDATE,
            Refusal::ThroughRole => pollis_api::groups::SECRET_CHANNEL_THROUGH_ROLE,
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Refusal::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            Refusal::Unauthorized
            | Refusal::DeviceRevoked
            | Refusal::InvalidCode
            | Refusal::InvalidCurrentCode
            | Refusal::LinkInvalid
            | Refusal::PairingInvalid => StatusCode::UNAUTHORIZED,
            Refusal::Forbidden | Refusal::InviteInvalid | Refusal::OutsideAppGrant(_) => StatusCode::FORBIDDEN,
            Refusal::Unavailable | Refusal::UnavailableBecause(_) => StatusCode::SERVICE_UNAVAILABLE,
            Refusal::Upstream { timeout: true, .. } => StatusCode::GATEWAY_TIMEOUT,
            Refusal::Upstream { timeout: false, .. } => StatusCode::BAD_GATEWAY,
            Refusal::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            Refusal::RateLimited
            | Refusal::TooManyAttempts
            | Refusal::InviteTooManyAttempts
            | Refusal::LinkLimit
            | Refusal::LinkBusy
            | Refusal::PairingBusy
            | Refusal::HistoryTransferLimit
            | Refusal::TooManyClaims => StatusCode::TOO_MANY_REQUESTS,
            Refusal::NotFound | Refusal::NoKeyPackage => StatusCode::NOT_FOUND,
            Refusal::Conflict(_)
            | Refusal::EmailTaken
            | Refusal::EmojiQuota { .. }
            | Refusal::EmojiShortcodeTaken
            | Refusal::HistoryWindowFull
            | Refusal::MoveConflict(_)
            | Refusal::NeedsUpdate { .. }
            | Refusal::ThroughRole => StatusCode::CONFLICT,
            Refusal::AttachmentRemoved => StatusCode::GONE,
        }
    }

    /// The English `error` text, word for word what the DS sent before codes existed.
    pub fn error(&self) -> String {
        let fixed = match self {
            Refusal::InvalidRequest(why) | Refusal::Conflict(why) => return why.clone(),
            Refusal::UnavailableBecause(why) | Refusal::Upstream { error: why, .. } => return why.clone(),
            Refusal::Unauthorized => "unauthorized",
            Refusal::Forbidden => "forbidden",
            Refusal::DeviceRevoked => "device_revoked",
            Refusal::Unavailable => "unavailable",
            Refusal::Internal => "internal error",
            Refusal::RateLimited => "too many requests",
            Refusal::NotFound => "not found",
            Refusal::InvalidCode => "invalid code",
            Refusal::InvalidCurrentCode => "invalid current-address code",
            Refusal::TooManyAttempts => "too many attempts",
            Refusal::InviteTooManyAttempts => "too_many_attempts",
            Refusal::EmailTaken => "email already in use",
            Refusal::LinkLimit => "too many open links",
            Refusal::LinkBusy => "cannot hold another sign-in code right now",
            Refusal::LinkInvalid => "invalid or expired link",
            Refusal::PairingInvalid => "invalid or expired pairing request",
            Refusal::PairingBusy => "cannot hold another pairing request right now",
            Refusal::EmojiQuota { .. } => "emoji quota exceeded",
            Refusal::EmojiShortcodeTaken => "shortcode already used in this group",
            Refusal::HistoryTransferLimit => "too many history transfer requests",
            Refusal::HistoryWindowFull => "window_full",
            Refusal::InviteInvalid => "invite_invalid",
            Refusal::NoKeyPackage => "no_key_package",
            Refusal::TooManyClaims => "too_many_claims",
            Refusal::AttachmentRemoved => pollis_api::messages::ATTACHMENT_REMOVED,
            Refusal::OutsideAppGrant(why) => why,
            Refusal::MoveConflict(code) => code,
            Refusal::NeedsUpdate { .. } => "needs_update",
            Refusal::ThroughRole => "through_role",
        };
        fixed.to_string()
    }

    /// `{"error", "code"}`, plus the quota's `limit` for an emoji refusal.
    pub fn body(&self) -> serde_json::Value {
        let mut body = serde_json::json!({ "error": self.error(), "code": self.code() });
        match self {
            Refusal::EmojiQuota { limit } => body["limit"] = serde_json::json!(limit),
            Refusal::NeedsUpdate { user_ids } => body["user_ids"] = serde_json::json!(user_ids),
            Refusal::Upstream { timeout: true, .. } => body["retryable"] = serde_json::json!(true),
            Refusal::OutsideAppGrant(_) => {
                body["reason"] = serde_json::json!(pollis_api::bot_apps::OUTSIDE_APP_GRANT)
            }
            _ => {}
        }
        body
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let mut resp = (self.status(), Json(self.body())).into_response();
        match self {
            Refusal::Unavailable => {
                resp.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from_static("1"),
                );
            }
            Refusal::DeviceRevoked => {
                resp.headers_mut().insert(
                    AUTH_ERROR_HEADER,
                    axum::http::HeaderValue::from_static("device_revoked"),
                );
            }
            _ => {}
        }
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hrana(text: &str) -> anyhow::Error {
        anyhow::Error::new(libsql::Error::Hrana(text.into()))
    }

    /// The renderings seen in the DS error log, and the local backend's codes.
    #[test]
    fn transient_database_failures_are_recognised() {
        for transient in [
            hrana("http error: `connection closed before message completed`"),
            hrana(r#"api error: `status=404 Not Found, body={"error":"stream not found: 4a:10"}`"#),
            hrana("api error: `status=502 Bad Gateway, body=`"),
            hrana(r#"stream error: `Error { message: "database is locked", code: "SQLITE_BUSY" }`"#),
            hrana("stream closed: `gone`"),
            anyhow::Error::new(libsql::Error::ConnectionFailed("refused".into())),
            anyhow::Error::new(libsql::Error::SqliteFailure(5, "database is locked".into())),
            anyhow::Error::new(libsql::Error::SqliteFailure(517, "busy snapshot".into())),
            anyhow::Error::new(libsql::Error::RemoteSqliteFailure(6, 6, "locked".into())),
            hrana("http error: `timed out`").context("claim key package"),
        ] {
            assert!(is_transient_db_error(&transient), "{transient:#}");
        }
    }

    #[test]
    fn real_failures_stay_500s() {
        for real in [
            hrana(r#"stream error: `Error { message: "UNIQUE constraint failed", code: "SQLITE_CONSTRAINT" }`"#),
            hrana("api error: `status=401 Unauthorized, body=`"),
            anyhow::Error::new(libsql::Error::SqliteFailure(19, "constraint".into())),
            anyhow::Error::new(libsql::Error::InvalidColumnType),
            anyhow::anyhow!("stream not found, but not from the database"),
        ] {
            assert!(!is_transient_db_error(&real), "{real:#}");
        }
    }

    async fn status_and_error(resp: Response) -> (StatusCode, String) {
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        (status, v["error"].as_str().unwrap().to_string())
    }

    #[tokio::test]
    async fn a_transient_failure_is_a_503_and_anything_else_a_500() {
        let transient =
            AppError::from(hrana("http error: `connection closed before message completed`"));
        assert_eq!(
            status_and_error(transient.into_response()).await,
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable".to_string())
        );
        let real = AppError::from(anyhow::anyhow!("no such column: x"));
        assert_eq!(
            status_and_error(real.into_response()).await,
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string())
        );
    }

    #[tokio::test]
    async fn an_unavailable_auth_lookup_is_a_503_not_a_401() {
        let resp = AuthRejection::Unavailable.into_response();
        assert!(resp.headers().get(AUTH_ERROR_HEADER).is_none());
        assert_eq!(
            status_and_error(resp).await,
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable".to_string())
        );
    }

    /// Every variant, with the status, code and English text it answers. The English is what
    /// clients from before codes (#2331) show, so it must not move; the code is what current
    /// clients map (`frontend/src/i18n/coreErrors.ts`, pinned against this list by
    /// `mobile/tests/core-errors.test.ts`).
    fn every_refusal() -> Vec<(Refusal, u16, &'static str, &'static str)> {
        vec![
            (Refusal::InvalidRequest("invalid body".into()), 400, "invalid_request", "invalid body"),
            (Refusal::Unauthorized, 401, "unauthorized", "unauthorized"),
            (Refusal::Forbidden, 403, "forbidden", "forbidden"),
            (Refusal::DeviceRevoked, 401, "device_revoked", "device_revoked"),
            (Refusal::Unavailable, 503, "unavailable", "unavailable"),
            (
                Refusal::UnavailableBecause("livekit broker not configured".into()),
                503,
                "unavailable",
                "livekit broker not configured",
            ),
            (Refusal::Upstream { timeout: true, error: "t".into() }, 504, "unavailable", "t"),
            (Refusal::Upstream { timeout: false, error: "b".into() }, 502, "unavailable", "b"),
            (Refusal::Internal, 500, "internal", "internal error"),
            (Refusal::RateLimited, 429, "rate_limited", "too many requests"),
            (Refusal::NotFound, 404, "not_found", "not found"),
            (Refusal::Conflict("not transferring".into()), 409, "conflict", "not transferring"),
            (Refusal::InvalidCode, 401, "invalid_code", "invalid code"),
            (Refusal::InvalidCurrentCode, 401, "invalid_current_code", "invalid current-address code"),
            (Refusal::TooManyAttempts, 429, "too_many_attempts", "too many attempts"),
            (Refusal::InviteTooManyAttempts, 429, "too_many_attempts", "too_many_attempts"),
            (Refusal::EmailTaken, 409, "email_taken", "email already in use"),
            (Refusal::LinkLimit, 429, "link_limit", "too many open links"),
            (Refusal::LinkBusy, 429, "link_busy", "cannot hold another sign-in code right now"),
            (Refusal::LinkInvalid, 401, "link_invalid", "invalid or expired link"),
            (Refusal::PairingInvalid, 401, "pairing_invalid", "invalid or expired pairing request"),
            (Refusal::PairingBusy, 429, "pairing_busy", "cannot hold another pairing request right now"),
            (Refusal::EmojiQuota { limit: 50 }, 409, "emoji_quota", "emoji quota exceeded"),
            (Refusal::EmojiShortcodeTaken, 409, "emoji_shortcode_taken", "shortcode already used in this group"),
            (Refusal::HistoryTransferLimit, 429, "history_transfer_limit", "too many history transfer requests"),
            (Refusal::HistoryWindowFull, 409, "window_full", "window_full"),
            (Refusal::InviteInvalid, 403, "invite_invalid", "invite_invalid"),
            (Refusal::NoKeyPackage, 404, "no_key_package", "no_key_package"),
            (Refusal::TooManyClaims, 429, "too_many_claims", "too_many_claims"),
            (Refusal::AttachmentRemoved, 410, "attachment_removed", pollis_api::messages::ATTACHMENT_REMOVED),
            (Refusal::OutsideAppGrant("channel not granted"), 403, "forbidden", "channel not granted"),
            (Refusal::NeedsUpdate { user_ids: vec!["u".into()] }, 409, "needs_update", "needs_update"),
            (Refusal::ThroughRole, 409, "through_role", "through_role"),
        ]
    }

    #[tokio::test]
    async fn every_refusal_answers_its_status_code_and_unchanged_english() {
        for (refusal, status, code, english) in every_refusal() {
            let resp = refusal.clone().into_response();
            assert_eq!(resp.status().as_u16(), status, "{refusal:?}");
            let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(v["code"], code, "{refusal:?}");
            assert_eq!(v["error"], english, "{refusal:?}");
        }
    }

    #[tokio::test]
    async fn extras_ride_along_where_clients_read_them() {
        let quota = Refusal::EmojiQuota { limit: 50 }.body();
        assert_eq!(quota["limit"], 50);
        let timeout = Refusal::Upstream { timeout: true, error: "t".into() }.body();
        assert_eq!(timeout["retryable"], true);
        let revoked = Refusal::DeviceRevoked.into_response();
        assert_eq!(revoked.headers().get(AUTH_ERROR_HEADER).unwrap(), "device_revoked");
        let unavailable = Refusal::Unavailable.into_response();
        assert_eq!(unavailable.headers().get(axum::http::header::RETRY_AFTER).unwrap(), "1");
    }

    /// No handler writes an error body by hand: every one is a [`Refusal`], so every one has a code.
    #[test]
    fn no_error_body_is_written_outside_refusal() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // error_log echoes stored rows, livekit's ops probe reports a check, push parses Expo's
        // answers: none is a refusal of the caller's request.
        let exempt = ["error.rs", "error_log.rs", "livekit.rs", "push.rs"];
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") || exempt.contains(&name.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (i, line) in text.lines().enumerate() {
                let code = line.trim_start();
                if !code.starts_with("//") && code.contains("\"error\":") {
                    offenders.push(format!("{name}:{}: {}", i + 1, code));
                }
            }
        }
        assert!(offenders.is_empty(), "write these through Refusal:\n{}", offenders.join("\n"));
    }
}
