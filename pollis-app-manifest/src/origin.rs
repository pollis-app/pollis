//! A forwarded or imported message's origin (#1180, #1179): "this was written on
//! Discord by Ash at 10:02", carried by a message posted for someone outside
//! Pollis (a bot's forward, or an admin's history import).
//!
//! One type and one validation for every party that touches it: the App host
//! refuses a bad origin when the App calls `post-forwarded`, the client checks
//! it again before sealing it into the message's origin trailer, and every
//! receiving client checks it once more on ingest (a malformed one is dropped,
//! the message still shows as the bot's). It travels only inside the MLS
//! ciphertext; the Delivery Service never sees it.

use serde::{Deserialize, Serialize};

/// Where forwarded messages may come from. Only these are accepted.
pub const ORIGIN_SOURCES: &[&str] = &["discord", "slack", "telegram", "matrix"];

/// The most read-only reaction counts an origin carries (#1179).
pub const MAX_ORIGIN_REACTIONS: usize = 12;

/// The longest reaction name kept (a shortcode or an emoji), in characters.
pub const MAX_ORIGIN_REACTION_CHARS: usize = 48;

/// The longest display name or username kept, in characters.
pub const MAX_ORIGIN_NAME_CHARS: usize = 100;

/// The longest source id (a Discord snowflake is 17 to 20 digits), in digits.
pub const MAX_ORIGIN_ID_DIGITS: usize = 32;

/// The longest Matrix id (a user id `@name:server` or an event id `$…`), in
/// bytes: the Matrix spec's own limit.
pub const MAX_MATRIX_ID_BYTES: usize = 255;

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
    /// The id there of the thread's parent message, for a reply in a thread
    /// (Slack's `thread_ts`, #1179).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_parent: Option<String>,
    /// Reactions it had there, shown as read-only counts (#1179).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<OriginReaction>,
}

/// One reaction on the source message: its name there and how many people chose it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginReaction {
    /// A shortcode without colons (Slack's `thumbsup`) or the emoji itself.
    pub name: String,
    pub count: u32,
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

/// A Slack user or bot id (`U024BE7LH`, `W0123`, `B0456`): 1 to
/// [`MAX_ORIGIN_ID_DIGITS`] upper-case letters and digits.
pub fn is_slack_user_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ORIGIN_ID_DIGITS
        && id.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// A Slack message timestamp (`1673000000.000100`): digits, a dot, digits.
pub fn is_slack_ts(id: &str) -> bool {
    let Some((secs, frac)) = id.split_once('.') else {
        return false;
    };
    id.len() <= MAX_ORIGIN_ID_DIGITS
        && !secs.is_empty()
        && !frac.is_empty()
        && secs.bytes().all(|b| b.is_ascii_digit())
        && frac.bytes().all(|b| b.is_ascii_digit())
}

/// A Matrix id: 1 to [`MAX_MATRIX_ID_BYTES`] bytes of printable ASCII, no
/// spaces. Event ids are opaque beyond that (their shape changed across room
/// versions).
pub fn is_matrix_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_MATRIX_ID_BYTES && id.bytes().all(|b| b.is_ascii_graphic())
}

/// A Matrix user id: a Matrix id starting with `@` (`@name:server`).
pub fn is_matrix_user_id(id: &str) -> bool {
    id.starts_with('@') && id.contains(':') && is_matrix_id(id)
}

/// Which of a source's ids a field holds: a person's, or a message's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    User,
    Message,
}

/// The rule an id of `kind` follows on `source`, and how a refusal names it.
/// Each source has its own: Discord's and Telegram's are digits, Slack's
/// user ids are `[A-Z0-9]` and its message ids a `ts`, Matrix's are
/// `@name:server` user ids and opaque event ids.
fn id_rule(source: &str, kind: IdKind) -> (fn(&str) -> bool, &'static str) {
    match (source, kind) {
        ("slack", IdKind::User) => (is_slack_user_id, "a Slack user id"),
        ("slack", IdKind::Message) => (is_slack_ts, "a Slack message timestamp"),
        ("matrix", IdKind::User) => (is_matrix_user_id, "a Matrix user id (`@name:server`)"),
        ("matrix", IdKind::Message) => (is_matrix_id, "a Matrix id of 1 to 255 printable characters"),
        _ => (is_origin_id, "1 to 32 digits"),
    }
}

/// Whether `id` is a valid id of `kind` on `source`.
pub fn is_source_id(source: &str, kind: IdKind, id: &str) -> bool {
    (id_rule(source, kind).0)(id)
}

fn check_id(source: &str, field: &str, id: &str, kind: IdKind) -> Result<(), OriginError> {
    let (ok, what) = id_rule(source, kind);
    if ok(id) {
        Ok(())
    } else {
        Err(OriginError(format!("origin `{field}` must be {what}")))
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
        let source = self.source.as_str();
        check_id(source, "author_id", &self.author_id, IdKind::User)?;
        check_name("author_name", &self.author_name, true)?;
        if let Some(username) = &self.author_username {
            check_name("author_username", username, false)?;
        }
        check_id(source, "message_id", &self.message_id, IdKind::Message)?;
        if self.sent_at < 0 {
            return Err(OriginError("origin `sent_at` is negative".into()));
        }
        if self.edited_at.is_some_and(|e| e < 0) {
            return Err(OriginError("origin `edited_at` is negative".into()));
        }
        if let Some(reply_to) = &self.reply_to {
            check_id(source, "reply_to", reply_to, IdKind::Message)?;
        }
        if let Some(parent) = &self.thread_parent {
            check_id(source, "thread_parent", parent, IdKind::Message)?;
        }
        if self.reactions.len() > MAX_ORIGIN_REACTIONS {
            return Err(OriginError(format!(
                "origin `reactions` holds more than {MAX_ORIGIN_REACTIONS}"
            )));
        }
        for r in &self.reactions {
            if r.name.trim().is_empty()
                || r.name.chars().count() > MAX_ORIGIN_REACTION_CHARS
                || r.name.chars().any(|c| c.is_control() || c == ':')
                || r.count == 0
            {
                return Err(OriginError("origin `reactions` holds an invalid reaction".into()));
            }
        }
        Ok(())
    }

    /// Shed what a receiver can do without until the trailer fits
    /// [`MAX_ORIGIN_JSON_BYTES`] (a receiver drops an origin over it): the
    /// least-chosen reaction counts first, then the reply and thread links.
    /// Names are bounded, so an origin without those always fits.
    pub fn fit_to_bound(&mut self) {
        while self.to_json().len() > MAX_ORIGIN_JSON_BYTES && self.reactions.pop().is_some() {}
        if self.to_json().len() > MAX_ORIGIN_JSON_BYTES {
            self.reply_to = None;
            self.thread_parent = None;
        }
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
            thread_parent: None,
            reactions: Vec::new(),
        }
    }

    fn ana() -> MessageOrigin {
        MessageOrigin {
            source: "slack".into(),
            author_id: "U01ANA".into(),
            author_name: "Ana Lima".into(),
            author_username: Some("ana".into()),
            author_is_bot: false,
            message_id: "1704711600.000400".into(),
            sent_at: 1_704_711_600_000,
            edited_at: Some(1_704_711_700_000),
            reply_to: None,
            thread_parent: Some("1704708000.000300".into()),
            reactions: vec![OriginReaction { name: "tada".into(), count: 3 }],
        }
    }

    #[test]
    fn a_slack_origin_takes_slack_ids() {
        let o = ana();
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(MessageOrigin::from_json(o.to_json().as_bytes()), Some(o.clone()));
        let mut bad = o.clone();
        bad.author_id = "u01ana".into();
        assert!(bad.validate().unwrap_err().0.contains("author_id"));
        let mut bad = o.clone();
        bad.message_id = "1704711600".into();
        assert!(bad.validate().unwrap_err().0.contains("message_id"));
        let mut bad = o.clone();
        bad.thread_parent = Some("x.1".into());
        assert!(bad.validate().unwrap_err().0.contains("thread_parent"));
        // A Slack id is not a Discord one.
        let mut discord = ash();
        discord.author_id = "U01ANA".into();
        assert!(discord.validate().is_err());
    }

    #[test]
    fn reactions_are_bounded() {
        let mut o = ana();
        o.reactions = (0..=MAX_ORIGIN_REACTIONS as u32)
            .map(|i| OriginReaction { name: format!("r{i}"), count: 1 })
            .collect();
        assert!(o.validate().unwrap_err().0.contains("reactions"));
        for bad in ["", " ", ":x:", "a\nb"] {
            let mut o = ana();
            o.reactions = vec![OriginReaction { name: bad.into(), count: 1 }];
            assert!(o.validate().is_err(), "{bad:?}");
        }
        let mut o = ana();
        o.reactions = vec![OriginReaction { name: "x".into(), count: 0 }];
        assert!(o.validate().is_err());
        // The fullest origin still fits the trailer.
        let mut o = ana();
        o.author_name = "\u{e9}".repeat(MAX_ORIGIN_NAME_CHARS);
        o.author_username = Some("u".repeat(MAX_ORIGIN_NAME_CHARS));
        o.reactions = (0..MAX_ORIGIN_REACTIONS)
            .map(|i| OriginReaction {
                name: format!("{i:02}{}", "r".repeat(MAX_ORIGIN_REACTION_CHARS - 2)),
                count: u32::MAX,
            })
            .collect();
        assert_eq!(o.validate(), Ok(()));
        assert!(o.to_json().len() <= MAX_ORIGIN_JSON_BYTES, "{}", o.to_json().len());
    }

    #[test]
    fn an_origin_from_before_slack_still_reads() {
        let json = br#"{"source":"discord","author_id":"1","author_name":"Ash","author_is_bot":false,"message_id":"2","sent_at":0}"#;
        let o = MessageOrigin::from_json(json).expect("old shape");
        assert_eq!(o.thread_parent, None);
        assert!(o.reactions.is_empty());
        assert!(!o.to_json().contains("reactions"));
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
            ("source", Box::new(|o| o.source = "irc".into())),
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
