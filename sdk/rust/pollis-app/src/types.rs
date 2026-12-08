//! What the runtime hands to a handler.

use serde::de::DeserializeOwned;

use crate::error::Result;

/// Who sent a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    /// Opaque user id.
    pub id: String,
    pub display_name: String,
    /// True for bots, including this one.
    pub is_bot: bool,
}

/// Attachment metadata. Apps never receive attachment bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub mime_type: String,
    /// Bytes.
    pub size: u64,
}

/// A message in a channel the App was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Opaque message id.
    pub id: String,
    /// Opaque channel id. Pass it to `ctx.post` to answer in the same channel.
    pub channel: String,
    pub author: Author,
    pub text: String,
    pub attachments: Vec<Attachment>,
    /// The message this one replies to, if any.
    pub reply_to: Option<String>,
    /// The thread root this message belongs to, if any.
    pub thread: Option<String>,
    /// Unix milliseconds.
    pub sent_at: u64,
    /// Unix milliseconds of the last edit, if edited.
    pub edited_at: Option<u64>,
}

/// Who wrote a message the App forwards from outside Pollis (`ctx.forward`).
/// Members see this author, marked with the source, instead of the bot. The
/// runtime checks it: `source` is one of the origin sources (`"discord"`, `"slack"`, `"telegram"`), ids follow that source's rules (Discord's are 1 to 32 digits), names
/// at most 100 characters.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Origin {
    /// The platform it came from, e.g. `"discord"`.
    pub source: String,
    /// The author's id there.
    pub author_id: String,
    /// The author's display name at the time.
    pub author_name: String,
    pub author_username: Option<String>,
    pub author_is_bot: bool,
    /// The message's id there; `ctx.edit_forwarded` and `ctx.delete_forwarded` find it by this.
    pub message_id: String,
    /// Unix milliseconds, when it was written there.
    pub sent_at: u64,
    /// Unix milliseconds of its last edit there.
    pub edited_at: Option<u64>,
    /// The id there of the message it replied to.
    pub reply_to: Option<String>,
}

/// The most one file may hold, as for a member's upload (104 MiB).
pub const MAX_FILE_BYTES: u64 = 104 * 1024 * 1024;
/// The most one forwarded message's files may hold together.
pub const MAX_MESSAGE_FILE_BYTES: u64 = 4 * MAX_FILE_BYTES;

/// A file the runtime holds for this job, from [`crate::Context::fetch_file`]
/// or [`crate::Context::stage_file`]; attached by one
/// [`crate::Context::forward_with_files`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub id: String,
    /// Bytes.
    pub size: u64,
}

/// A file an edited forwarded message keeps, by its name and size.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct KeptFile {
    pub name: String,
    pub size: u64,
}

/// A slash command addressed to this App: `/name args`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// The command name, without the slash.
    pub name: String,
    /// Everything after the name (and after `@bot`, if the member addressed one), trimmed.
    pub args: String,
    /// The message that carried the command. Reply to it to answer.
    pub message: Message,
}

/// A schedule firing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub name: String,
    /// The slot this firing is for, Unix milliseconds.
    pub slot: u64,
}

/// A request a member sent to this App.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub requester: Author,
    pub body: String,
}

/// An inbound webhook delivery: the request body as sent, and its
/// `content-type`, `user-agent` and `x-*` headers (never `authorization`,
/// cookies or the signature).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Webhook {
    pub delivery_id: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Webhook {
    /// The body as UTF-8 text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body parsed as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    /// A header's value, by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A message, or a message's id: what `ctx.reply`, `ctx.react`, `ctx.edit_own`
/// and `ctx.delete_own` accept.
pub trait MessageRef {
    /// The message's id.
    fn message_id(&self) -> &str;
}

impl MessageRef for Message {
    fn message_id(&self) -> &str {
        &self.id
    }
}

impl MessageRef for str {
    fn message_id(&self) -> &str {
        self
    }
}

impl MessageRef for String {
    fn message_id(&self) -> &str {
        self
    }
}

impl<T: MessageRef + ?Sized> MessageRef for &T {
    fn message_id(&self) -> &str {
        (**self).message_id()
    }
}
