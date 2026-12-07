//! Telegram as an import source (#2416).
//!
//! **The Telegram Desktop export is the only path.** Any member of a group
//! opens it in Telegram Desktop, ⋮ → Export chat history, and picks
//! "Machine-readable JSON", the media types to include and a size limit.
//! The result is a folder (schema: <https://core.telegram.org/import-export>):
//!
//! ```text
//! result.json          the chat: name, type, id, messages
//! photos/, files/,     the media chosen, by relative path from each message
//! video_files/, voice_messages/, stickers/, …
//! ```
//!
//! What maps where:
//!
//! - The group becomes one Pollis group. A group with Topics becomes one
//!   channel per topic in creation order (from `topic_created` service
//!   messages), after a `general` channel for the General topic; a group
//!   without Topics is the `general` channel alone.
//! - Messages keep their text (entities as Pollis formatting, [`text`]),
//!   replies, edit times and pins (`pin_message` service messages). Polls,
//!   places, contacts and games become a plain-text summary; a forwarded
//!   message says who it was forwarded from; a sticker is its image, or its
//!   emoji when the image is animated or not exported.
//! - Every other service message (joins, leaves, renames, calls) is kept as
//!   a system message: counted in the plan, never posted.
//!
//! **Assumptions not yet checked against a real export**, each read leniently:
//!
//! - *Topic of a message.* The schema gives none. A message's topic is a
//!   topic field if the export has one (`topic_id`, `message_thread_id`,
//!   `reply_to_top_message_id`, `thread_id`), else the topic of the message
//!   it replies to, as Telegram threads a topic's messages under its
//!   `topic_created` message; a message replying to nothing is in General.
//! - *Reactions* are read from a `reactions` list of `{type, emoji |
//!   document_id, count}` when present, and carried as read-only counts in
//!   the imported message's origin.
//! - *A file not exported* has a bracketed sentence in place of its path
//!   ("(File not included. …)"); any bracketed value counts as one.
//! - *Unpins* are not in the export, so a message pinned and later unpinned
//!   is imported pinned.

mod export;
mod text;

use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

pub use export::{GENERAL_ID, NOT_EXPORTED_DIR};

/// The export's JSON file, in the folder Telegram Desktop writes.
pub const RESULT_FILE: &str = "result.json";

/// Read a Telegram Desktop JSON export: its folder, or its `result.json`.
/// A message that can't be read is a warning on the export; an `Err` means
/// this is not a group's export at all.
pub fn read_export(path: &Path) -> io::Result<crate::model::Export> {
    let (file, base) = locate(path)?;
    let reader = BufReader::with_capacity(1 << 20, File::open(&file)?);
    let mut walk = export::Reader::new(base);
    walk.read(reader).map_err(|e| {
        io::Error::new(io::ErrorKind::InvalidData, format!("{}: not a Telegram JSON export ({e})", file.display()))
    })?;
    walk.finish()
}

/// `(result.json, the folder its media paths are relative to)`.
fn locate(path: &Path) -> io::Result<(PathBuf, PathBuf)> {
    if path.is_dir() {
        let file = path.join(RESULT_FILE);
        if !file.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no {RESULT_FILE} in {} (export with \"Machine-readable JSON\")", path.display()),
            ));
        }
        return Ok((file, path.to_path_buf()));
    }
    let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok((path.to_path_buf(), base))
}
