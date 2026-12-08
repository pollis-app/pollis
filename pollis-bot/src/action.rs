//! What a handler asks for, and the grants that decide whether it happens
//! (#1182, job loop step 6).
//!
//! A handler never acts. It returns [`Action`]s; the loop checks each against
//! the installation's [`Grants`] and applies only what passes, through the
//! normal send path. This check is the outer bound, the bot's own group's text
//! channels; the App sandbox has already held every action to the grants the
//! admin approved (#2004, #2005).

pub use pollis_app_host::{FileUpload, KeptFile};
use pollis_app_manifest::MessageOrigin;
use serde::Serialize;

/// The most text one `post` carries, in characters.
pub const MAX_POST_CHARS: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Post `text` into `channel` (an id, or a name with or without `#`).
    Post { channel: String, text: String },
    /// #2004 App actions. Each was already checked by the App sandbox against
    /// the installation's App grants; `channel` is the target message's
    /// channel id, checked again here against the bot's group.
    Reply { channel: String, message: String, text: String },
    React { channel: String, message: String, emoji: String },
    EditOwn { channel: String, message: String, text: String },
    DeleteOwn { channel: String, message: String },
    /// #1180: post `text` as written by `origin`'s author, forwarded by the bot,
    /// with `files` (#2462) uploaded as a member's are. With files, `text` is
    /// the caption and may be empty.
    Forward { channel: String, text: String, origin: MessageOrigin, files: Vec<FileUpload> },
    /// #1180: edit or delete the message the bot forwarded from
    /// `source_message_id` (an origin's `message_id`) into `channel`. An edit
    /// keeps the message's files, or only `keep_files` (#2462).
    EditForwarded { channel: String, source_message_id: String, text: String, keep_files: Option<Vec<KeptFile>> },
    DeleteForwarded { channel: String, source_message_id: String },
}

/// An action that passed the grant check, with its channel resolved to an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckedAction {
    Post { channel_id: String, text: String },
    Reply { channel_id: String, message_id: String, text: String },
    React { channel_id: String, message_id: String, emoji: String },
    EditOwn { channel_id: String, message_id: String, text: String },
    DeleteOwn { channel_id: String, message_id: String },
    /// #1180: applied through the client's `send_message_with_origin`, or with
    /// `files` (#2462) through the same durable send a member's files take.
    Forward { channel_id: String, text: String, origin: MessageOrigin, files: Vec<FileUpload> },
    /// #1180: the job loop resolves these to [`CheckedAction::EditOwnForward`]
    /// and [`CheckedAction::DeleteOwn`] through the bot's own store before
    /// applying them; one whose message is not found is a
    /// [`Refusal::ForwardNotFound`].
    EditForwarded { channel_id: String, source_message_id: String, text: String, keep_files: Option<Vec<KeptFile>> },
    /// #2462: a resolved `edit-forwarded`: the bot's own message, whose files
    /// it keeps (all, or `keep_files`).
    EditOwnForward { channel_id: String, message_id: String, text: String, keep_files: Option<Vec<KeptFile>> },
    DeleteForwarded { channel_id: String, source_message_id: String },
}

impl CheckedAction {
    /// The App's name for the action, and its channel id.
    pub fn describe(&self) -> (&'static str, &str) {
        match self {
            CheckedAction::Post { channel_id, .. } => ("post", channel_id),
            CheckedAction::Reply { channel_id, .. } => ("reply", channel_id),
            CheckedAction::React { channel_id, .. } => ("react", channel_id),
            CheckedAction::EditOwn { channel_id, .. } => ("edit-own", channel_id),
            CheckedAction::DeleteOwn { channel_id, .. } => ("delete-own", channel_id),
            CheckedAction::Forward { channel_id, .. } => ("post-forwarded", channel_id),
            CheckedAction::EditForwarded { channel_id, .. } | CheckedAction::EditOwnForward { channel_id, .. } => {
                ("edit-forwarded", channel_id)
            }
            CheckedAction::DeleteForwarded { channel_id, .. } => ("delete-forwarded", channel_id),
        }
    }
}

/// Why an action was refused. Each names what to change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Refusal {
    /// The channel is not a text channel of the bot's group.
    ChannelNotGranted { channel: String },
    EmptyText,
    TextTooLong { chars: usize, max: usize },
    /// An App action on a channel that is not a text channel of the bot's group.
    NotInGroup { action: &'static str, channel: String },
    /// #1180: a forwarded message's origin that does not pass its checks.
    BadOrigin { detail: String },
    /// #2462: a forward's files over a member's upload limits.
    FilesTooLarge { detail: String },
    /// #1180: no message this bot forwarded from `source_message_id` into
    /// `channel` (never forwarded, already deleted, or older than this host's
    /// store). Final: a retry would find nothing either.
    ForwardNotFound { action: &'static str, channel: String, source_message_id: String },
    /// The Delivery Service refused it as outside the installation's current
    /// approved App grant (#2394): typically an admin narrowed the approval
    /// after this job checked it. Final, never retried.
    ServerRefused { action: &'static str, channel: String, why: String },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::ChannelNotGranted { channel } => write!(
                f,
                "`post` to `{channel}` refused: not a text channel of this bot's group (use a channel id or name from the group)"
            ),
            Refusal::EmptyText => f.write_str("`post` refused: the text is empty"),
            Refusal::TextTooLong { chars, max } => {
                write!(f, "`post` refused: the text is {chars} characters, the limit is {max}")
            }
            Refusal::NotInGroup { action, channel } => {
                write!(f, "`{action}` in `{channel}` refused: not a text channel of this bot's group")
            }
            Refusal::BadOrigin { detail } => write!(f, "`post-forwarded` refused: {detail}"),
            Refusal::FilesTooLarge { detail } => write!(f, "`post-forwarded-files` refused: {detail}"),
            Refusal::ForwardNotFound { action, channel, source_message_id } => write!(
                f,
                "`{action}` of `{source_message_id}` in `{channel}` refused: this bot forwarded no such message (or it was deleted)"
            ),
            Refusal::ServerRefused { action, channel, why } => {
                write!(f, "`{action}` in `{channel}` refused by the server ({why}); it is not retried")
            }
        }
    }
}

fn check_text(text: &str) -> Result<(), Refusal> {
    if text.trim().is_empty() {
        return Err(Refusal::EmptyText);
    }
    check_length(text)
}

fn check_length(text: &str) -> Result<(), Refusal> {
    let chars = text.chars().count();
    if chars > MAX_POST_CHARS {
        return Err(Refusal::TextTooLong { chars, max: MAX_POST_CHARS });
    }
    Ok(())
}

/// #2462: a forward's files within a member's upload limits, checked again
/// here against the client's own bounds (the sandbox already held them to its).
fn check_files(files: &[FileUpload]) -> Result<(), Refusal> {
    let max = pollis_api::broker::R2_MEDIA_MAX_BYTES;
    let mut total: u64 = 0;
    for f in files {
        let size = f.bytes.len() as u64;
        if size > max {
            return Err(Refusal::FilesTooLarge {
                detail: format!("`{}` is {size} bytes, the limit is {max}", f.name),
            });
        }
        total = total.saturating_add(size);
    }
    let max_total = pollis_app_host::MAX_POST_FILE_BYTES;
    if total > max_total {
        return Err(Refusal::FilesTooLarge {
            detail: format!("the files add up to {total} bytes, the limit for one message is {max_total}"),
        });
    }
    Ok(())
}

/// A channel of the bot's group, as the grant check sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelInfo {
    pub id: String,
    pub name: String,
    /// Only text channels can be posted to.
    pub is_text: bool,
}

/// The outer bound on what an installation may do: its own group's text channels.
#[derive(Debug, Clone)]
pub struct Grants {
    channels: Vec<ChannelInfo>,
}

impl Grants {
    /// The bound over the bot's group's current channels.
    pub fn own_group(channels: Vec<ChannelInfo>) -> Self {
        Self { channels }
    }

    pub fn check(&self, action: &Action) -> Result<CheckedAction, Refusal> {
        match action {
            Action::Post { channel, text } => {
                let channel_id = self
                    .resolve(channel)
                    .ok_or_else(|| Refusal::ChannelNotGranted { channel: channel.clone() })?;
                check_text(text)?;
                Ok(CheckedAction::Post { channel_id, text: text.clone() })
            }
            Action::Reply { channel, message, text } => {
                let channel_id = self.exact(channel, "reply")?;
                check_text(text)?;
                Ok(CheckedAction::Reply { channel_id, message_id: message.clone(), text: text.clone() })
            }
            Action::React { channel, message, emoji } => {
                let channel_id = self.exact(channel, "react")?;
                if emoji.trim().is_empty() {
                    return Err(Refusal::EmptyText);
                }
                Ok(CheckedAction::React { channel_id, message_id: message.clone(), emoji: emoji.clone() })
            }
            Action::EditOwn { channel, message, text } => {
                let channel_id = self.exact(channel, "edit-own")?;
                check_text(text)?;
                Ok(CheckedAction::EditOwn { channel_id, message_id: message.clone(), text: text.clone() })
            }
            Action::DeleteOwn { channel, message } => {
                let channel_id = self.exact(channel, "delete-own")?;
                Ok(CheckedAction::DeleteOwn { channel_id, message_id: message.clone() })
            }
            Action::Forward { channel, text, origin, files } => {
                let channel_id = self.exact(channel, "post-forwarded")?;
                // #2462: with files the text is a caption, and may be empty.
                if files.is_empty() {
                    check_text(text)?;
                } else {
                    check_length(text)?;
                    check_files(files)?;
                }
                origin.validate().map_err(|e| Refusal::BadOrigin { detail: e.0 })?;
                Ok(CheckedAction::Forward {
                    channel_id,
                    text: text.clone(),
                    origin: origin.clone(),
                    files: files.clone(),
                })
            }
            Action::EditForwarded { channel, source_message_id, text, keep_files } => {
                let channel_id = self.exact(channel, "edit-forwarded")?;
                // #2462: a message that keeps files may lose its words; one
                // that keeps none needs them (the core refuses an edit that
                // would leave nothing).
                match keep_files {
                    Some(kept) if kept.is_empty() => check_text(text)?,
                    _ => check_length(text)?,
                }
                Ok(CheckedAction::EditForwarded {
                    channel_id,
                    source_message_id: source_message_id.clone(),
                    text: text.clone(),
                    keep_files: keep_files.clone(),
                })
            }
            Action::DeleteForwarded { channel, source_message_id } => {
                let channel_id = self.exact(channel, "delete-forwarded")?;
                Ok(CheckedAction::DeleteForwarded { channel_id, source_message_id: source_message_id.clone() })
            }
        }
    }

    /// An App action names its channel by id only.
    fn exact(&self, channel: &str, action: &'static str) -> Result<String, Refusal> {
        self.channels
            .iter()
            .find(|c| c.is_text && c.id == channel)
            .map(|c| c.id.clone())
            .ok_or_else(|| Refusal::NotInGroup { action, channel: channel.to_string() })
    }

    /// An exact id wins; otherwise a case-insensitive name, `#` optional. A
    /// name two channels share is ambiguous and resolves to nothing.
    fn resolve(&self, channel: &str) -> Option<String> {
        let text_channels = self.channels.iter().filter(|c| c.is_text);
        if let Some(c) = text_channels.clone().find(|c| c.id == channel) {
            return Some(c.id.clone());
        }
        let wanted = channel.trim().trim_start_matches('#');
        let mut by_name = text_channels.filter(|c| c.name.eq_ignore_ascii_case(wanted));
        let first = by_name.next()?;
        if by_name.next().is_some() {
            return None;
        }
        Some(first.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grants() -> Grants {
        Grants::own_group(vec![
            ChannelInfo { id: "01CHAN".into(), name: "alerts".into(), is_text: true },
            ChannelInfo { id: "01VOICE".into(), name: "standup".into(), is_text: false },
            ChannelInfo { id: "01DUP1".into(), name: "dup".into(), is_text: true },
            ChannelInfo { id: "01DUP2".into(), name: "Dup".into(), is_text: true },
        ])
    }

    fn post(channel: &str, text: &str) -> Action {
        Action::Post { channel: channel.into(), text: text.into() }
    }

    #[test]
    fn a_channel_of_the_group_resolves_by_id_or_name() {
        let g = grants();
        for name in ["01CHAN", "alerts", "#alerts", "ALERTS"] {
            assert_eq!(
                g.check(&post(name, "hi")),
                Ok(CheckedAction::Post { channel_id: "01CHAN".into(), text: "hi".into() }),
                "{name}"
            );
        }
    }

    #[test]
    fn a_channel_outside_the_group_is_refused() {
        let g = grants();
        assert_eq!(
            g.check(&post("01ELSEWHERE", "hi")),
            Err(Refusal::ChannelNotGranted { channel: "01ELSEWHERE".into() })
        );
    }

    #[test]
    fn a_voice_channel_and_an_ambiguous_name_are_refused() {
        let g = grants();
        assert!(matches!(g.check(&post("standup", "hi")), Err(Refusal::ChannelNotGranted { .. })));
        assert!(matches!(g.check(&post("01VOICE", "hi")), Err(Refusal::ChannelNotGranted { .. })));
        assert!(matches!(g.check(&post("dup", "hi")), Err(Refusal::ChannelNotGranted { .. })));
    }

    #[test]
    fn a_forward_is_checked_like_an_app_post_and_its_origin_again() {
        let g = grants();
        let origin = MessageOrigin {
            source: "discord".into(),
            author_id: "1".into(),
            author_name: "Ash".into(),
            author_username: None,
            author_is_bot: false,
            message_id: "2".into(),
            sent_at: 0,
            edited_at: None,
            reply_to: None,
            thread_parent: None,
            reactions: Vec::new(),
        };
        let forward = |channel: &str, origin: &MessageOrigin| Action::Forward {
            channel: channel.into(),
            text: "hi".into(),
            origin: origin.clone(),
            files: Vec::new(),
        };
        assert_eq!(
            g.check(&forward("01CHAN", &origin)),
            Ok(CheckedAction::Forward {
                channel_id: "01CHAN".into(),
                text: "hi".into(),
                origin: origin.clone(),
                files: Vec::new()
            })
        );
        // By id only, as every App action.
        assert!(matches!(g.check(&forward("alerts", &origin)), Err(Refusal::NotInGroup { .. })));
        let mut bad = origin.clone();
        bad.source = "irc".into();
        assert!(matches!(g.check(&forward("01CHAN", &bad)), Err(Refusal::BadOrigin { .. })));
        let edit = Action::EditForwarded {
            channel: "01CHAN".into(),
            source_message_id: "2".into(),
            text: " ".into(),
            keep_files: Some(Vec::new()),
        };
        assert_eq!(g.check(&edit), Err(Refusal::EmptyText));
        // #2462: an edit that keeps files may leave no words.
        let keeps = Action::EditForwarded {
            channel: "01CHAN".into(),
            source_message_id: "2".into(),
            text: String::new(),
            keep_files: Some(vec![KeptFile { name: "a.png".into(), size: 4 }]),
        };
        assert!(g.check(&keeps).is_ok());
        // A forward with files may have no words; without, it needs them.
        let file = FileUpload { name: "a.png".into(), mime_type: String::new(), bytes: std::sync::Arc::new(vec![1, 2]) };
        let with_files = Action::Forward { channel: "01CHAN".into(), text: String::new(), origin: origin.clone(), files: vec![file] };
        assert!(g.check(&with_files).is_ok());
        let bare = Action::Forward { channel: "01CHAN".into(), text: String::new(), origin: origin.clone(), files: Vec::new() };
        assert_eq!(g.check(&bare), Err(Refusal::EmptyText));
        // A file over a member's upload limit is refused here too.
        let huge = FileUpload {
            name: "huge.bin".into(),
            mime_type: String::new(),
            bytes: std::sync::Arc::new(vec![0; pollis_api::broker::R2_MEDIA_MAX_BYTES as usize + 1]),
        };
        let too_big = Action::Forward { channel: "01CHAN".into(), text: String::new(), origin: origin.clone(), files: vec![huge] };
        assert!(matches!(g.check(&too_big), Err(Refusal::FilesTooLarge { .. })));
        let delete = Action::DeleteForwarded { channel: "01VOICE".into(), source_message_id: "2".into() };
        assert!(matches!(g.check(&delete), Err(Refusal::NotInGroup { .. })));
    }

    #[test]
    fn the_sandbox_file_limits_are_a_members_upload_limits() {
        assert_eq!(pollis_app_host::MAX_FILE_BYTES, pollis_api::broker::R2_MEDIA_MAX_BYTES);
        assert_eq!(
            pollis_app_host::MAX_POST_FILE_BYTES,
            pollis_core::commands::messages::MAX_OUTBOX_BYTES_PER_MESSAGE
        );
    }

    #[test]
    fn empty_and_oversized_text_is_refused() {
        let g = grants();
        assert_eq!(g.check(&post("alerts", "   ")), Err(Refusal::EmptyText));
        let long = "x".repeat(MAX_POST_CHARS + 1);
        assert!(matches!(g.check(&post("alerts", &long)), Err(Refusal::TextTooLong { .. })));
    }
}
