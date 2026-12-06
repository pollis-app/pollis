//! A forwarded message's origin (#1180): "this was written on Discord by Ash at
//! 10:02", carried by a message a bot posts for someone outside Pollis.
//!
//! One type and one validation for every party that touches it: the App host
//! refuses a bad origin when the App calls `post-forwarded`, the client checks
//! it again before sealing it into the message's origin trailer, and every
//! receiving client checks it once more on ingest (a malformed one is dropped,
//! the message still shows as the bot's). It travels only inside the MLS
//! ciphertext; the Delivery Service never sees it.

use serde::{Deserialize, Serialize};

/// Where forwarded messages may come from. Only these are accepted.
pub const ORIGIN_SOURCES: &[&str] = &["discord"];

/// The longest display name or username kept, in characters.
pub const MAX_ORIGIN_NAME_CHARS: usize = 100;

/// The longest source id (a Discord snowflake is 17 to 20 digits), in digits.
pub const MAX_ORIGIN_ID_DIGITS: usize = 32;

/// The JSON body of an origin trailer is never larger than this; a longer one
/// is not an origin (names are bounded, so a real one is a few hundred bytes).
pub const MAX_ORIGIN_JSON_BYTES: usize = 2048;

/// Who wrote a forwarded message, where, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MessageOrigin {
    /// The platform it came from; only [`ORIGIN_SOURCES`].
    pub source: String,
    /// The author's id there (a Discord user id).
    pub author_id: String,
    /// The author's display name at the time (Discord `global_name`, else username).
    pub author_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_username: Option<String>,
    #[serde(default)]
    pub author_is_bot: bool,
    /// The message's id there (a Discord message id).
    pub message_id: String,
    /// When it was written, unix milliseconds.
    pub sent_at: i64,
    /// When it was last edited there, unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    /// The id there of the message it replied to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

/// Why an origin was refused. The text names the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginError(pub String);

impl std::fmt::Display for OriginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OriginError {}

/// 1 to [`MAX_ORIGIN_ID_DIGITS`] ASCII digits.
pub fn is_origin_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ORIGIN_ID_DIGITS && id.bytes().all(|b| b.is_ascii_digit())
}

fn check_id(field: &str, id: &str) -> Result<(), OriginError> {
    if is_origin_id(id) {
        Ok(())
    } else {
        Err(OriginError(format!(
            "origin `{field}` must be 1 to {MAX_ORIGIN_ID_DIGITS} digits"
        )))
    }
}

fn check_name(field: &str, name: &str, required: bool) -> Result<(), OriginError> {
    if required && name.trim().is_empty() {
        return Err(OriginError(format!("origin `{field}` is empty")));
    }
    if name.chars().count() > MAX_ORIGIN_NAME_CHARS {
        return Err(OriginError(format!(
            "origin `{field}` is longer than {MAX_ORIGIN_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(OriginError(format!("origin `{field}` contains control characters")));
    }
    Ok(())
}

impl MessageOrigin {
    /// Every rule an origin must pass, on send and on receive.
    pub fn validate(&self) -> Result<(), OriginError> {
        if !ORIGIN_SOURCES.contains(&self.source.as_str()) {
            return Err(OriginError(format!(
                "origin `source` must be one of: {}",
                ORIGIN_SOURCES.join(", ")
            )));
        }
        check_id("author_id", &self.author_id)?;
        check_name("author_name", &self.author_name, true)?;
        if let Some(username) = &self.author_username {
            check_name("author_username", username, false)?;
        }
        check_id("message_id", &self.message_id)?;
        if self.sent_at < 0 {
            return Err(OriginError("origin `sent_at` is negative".into()));
        }
        if self.edited_at.is_some_and(|e| e < 0) {
            return Err(OriginError("origin `edited_at` is negative".into()));
        }
        if let Some(reply_to) = &self.reply_to {
            check_id("reply_to", reply_to)?;
        }
        Ok(())
    }

    /// The trailer body: compact JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("an origin always serializes")
    }

    /// A trailer body back to an origin, `None` unless it is a bounded,
    /// well-formed, valid origin.
    pub fn from_json(bytes: &[u8]) -> Option<MessageOrigin> {
        if bytes.len() > MAX_ORIGIN_JSON_BYTES {
            return None;
        }
        let origin: MessageOrigin = serde_json::from_slice(bytes).ok()?;
        origin.validate().ok()?;
        Some(origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ash() -> MessageOrigin {
        MessageOrigin {
            source: "discord".into(),
            author_id: "80351110224678912".into(),
            author_name: "Ash".into(),
            author_username: Some("ash_k".into()),
            author_is_bot: false,
            message_id: "1180000000000000001".into(),
            sent_at: 1_764_000_000_000,
            edited_at: None,
            reply_to: Some("1180000000000000000".into()),
        }
    }

    #[test]
    fn a_valid_origin_round_trips_through_json() {
        let o = ash();
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(MessageOrigin::from_json(o.to_json().as_bytes()), Some(o));
    }

    #[test]
    fn the_json_is_snake_case_and_omits_absent_fields() {
        let mut o = ash();
        o.author_username = None;
        o.reply_to = None;
        let v: serde_json::Value = serde_json::from_str(&o.to_json()).unwrap();
        assert_eq!(v["author_id"], "80351110224678912");
        assert_eq!(v["sent_at"], 1_764_000_000_000i64);
        assert!(v.get("author_username").is_none());
        assert!(v.get("edited_at").is_none());
    }

    #[test]
    fn every_rule_refuses() {
        type Mutation = Box<dyn Fn(&mut MessageOrigin)>;
        let cases: Vec<(&str, Mutation)> = vec![
            ("source", Box::new(|o| o.source = "slack".into())),
            ("author_id", Box::new(|o| o.author_id = "".into())),
            ("author_id", Box::new(|o| o.author_id = "12a".into())),
            ("author_id", Box::new(|o| o.author_id = "1".repeat(33))),
            ("author_name", Box::new(|o| o.author_name = "  ".into())),
            ("author_name", Box::new(|o| o.author_name = "x".repeat(101))),
            ("author_name", Box::new(|o| o.author_name = "a\u{0}b".into())),
            ("author_username", Box::new(|o| o.author_username = Some("y".repeat(101)))),
            ("message_id", Box::new(|o| o.message_id = "-1".into())),
            ("sent_at", Box::new(|o| o.sent_at = -1)),
            ("edited_at", Box::new(|o| o.edited_at = Some(-5))),
            ("reply_to", Box::new(|o| o.reply_to = Some("abc".into()))),
        ];
        for (field, mutate) in cases {
            let mut o = ash();
            mutate(&mut o);
            let err = o.validate().expect_err(field);
            assert!(err.0.contains(field), "{field}: {err}");
            assert_eq!(MessageOrigin::from_json(o.to_json().as_bytes()), None, "{field}");
        }
        // A name of exactly the limit, in multi-byte characters, is fine.
        let mut o = ash();
        o.author_name = "é".repeat(MAX_ORIGIN_NAME_CHARS);
        assert_eq!(o.validate(), Ok(()));
    }

    #[test]
    fn malformed_or_oversized_json_is_no_origin() {
        assert_eq!(MessageOrigin::from_json(b""), None);
        assert_eq!(MessageOrigin::from_json(b"{"), None);
        assert_eq!(MessageOrigin::from_json(b"[]"), None);
        assert_eq!(MessageOrigin::from_json(br#"{"source":"discord"}"#), None);
        let mut padded = ash().to_json().into_bytes();
        padded.extend(std::iter::repeat_n(b' ', MAX_ORIGIN_JSON_BYTES));
        assert_eq!(MessageOrigin::from_json(&padded), None);
    }
}
