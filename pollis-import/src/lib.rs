//! Import a community from another chat platform into Pollis.
//!
//! This crate is the pure half of an import: it reads an export from disk,
//! normalises it into [`model`], and turns that into a dry-run [`plan::ImportPlan`]
//! that says exactly what would be created, what would be dropped, and why.
//! It never touches the network, a key, or Pollis state. Applying a plan
//! (creating the group and channels, uploading emoji, inviting people) is
//! `pollis-core`'s job, because every write there is a device-signed DS call.
//!
//! One pipeline for every file source: a Slack workspace export ([`slack`]), a
//! Telegram Desktop export ([`telegram`]) and Element room exports ([`matrix`]).
//! A Discord server moves through the Pollis-run relay instead (#1180); [`discord`]
//! reads its structure from Discord's own responses for the move's review. Each reader produces the same
//! [`model::Export`]; everything after that is source-neutral.
//! See `.codesight/wiki/import.md` for the design and the open decisions.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub mod discord;
pub mod matrix;
pub mod model;
pub mod plan;
pub mod report;
pub mod shortcode;
pub mod slack;
pub mod snowflake;
pub mod telegram;
pub mod text;

/// Which platform an export comes from: what the apps pass to pick a reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Discord,
    Slack,
    Telegram,
    Matrix,
}

impl SourceKind {
    pub fn of(source: model::Source) -> Self {
        match source {
            model::Source::DiscordApi => SourceKind::Discord,
            model::Source::SlackExport => SourceKind::Slack,
            model::Source::TelegramExport => SourceKind::Telegram,
            model::Source::MatrixExport => SourceKind::Matrix,
        }
    }

    /// The platform's name, for messages.
    pub fn name(self) -> &'static str {
        match self {
            SourceKind::Discord => "Discord",
            SourceKind::Slack => "Slack",
            SourceKind::Telegram => "Telegram",
            SourceKind::Matrix => "Matrix",
        }
    }

    /// Whether this source's reader keeps message content, so its history can
    /// be posted as unclaimed messages after the structure. Discord's is only
    /// measured: its exports' file links expire and its live path is the bridge.
    pub fn imports_history(self) -> bool {
        matches!(self, SourceKind::Slack | SourceKind::Telegram | SourceKind::Matrix)
    }

    /// Whether this source's exports carry links to files rather than the
    /// files themselves (Slack), which the history import fetches from the
    /// source's own hosts. For every other source a file the export does not
    /// hold is simply not in the export.
    pub fn fetches_file_links(self) -> bool {
        matches!(self, SourceKind::Slack)
    }

    /// The `source` an imported message's origin names (`slack`).
    pub fn origin_source(self) -> &'static str {
        match self {
            SourceKind::Discord => "discord",
            SourceKind::Slack => "slack",
            SourceKind::Telegram => "telegram",
            SourceKind::Matrix => "matrix",
        }
    }
}

/// Read an export with the reader for `kind`. `path` is a folder (Discord,
/// Slack, Telegram, Matrix), a ZIP (Slack, Matrix), a `result.json` (Telegram)
/// or a room's `.json` (Matrix). A bad file inside is a warning on the export;
/// an `Err` means nothing could be read at all.
pub fn read_export(kind: SourceKind, path: &Path) -> std::io::Result<model::Export> {
    match kind {
        // A Discord server moves through Bring in history (#1180), never through a file.
        SourceKind::Discord => {
            let _ = path;
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "a Discord server moves through Bring in history, not an export file",
            ))
        }
        SourceKind::Slack => slack::read_export(path),
        SourceKind::Telegram => telegram::read_export(path),
        SourceKind::Matrix => matrix::read_export(path),
    }
}
