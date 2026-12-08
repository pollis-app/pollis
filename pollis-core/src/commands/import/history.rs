//! Posting an export's message history into the channels its structure import
//! made: one path for every source whose reader keeps message content
//! ([`SourceKind::imports_history`]; Slack, #1179).
//!
//! Each message is posted by the importing admin's device, through the
//! ordinary durable send, with an **origin** in the sealed frame: the source
//! author, the message's id there, its original and edit times, its reply and
//! thread links and its reaction counts. Every client draws it as that author
//! with the source's badge (an unclaimed message), and the kept source user id
//! lets a later claim re-attribute it without posting it again.
//!
//! - **Batches.** [`import_channel_history`] posts at most `limit` messages of
//!   one channel and returns where it got to, so the page shows progress and a
//!   closed app resumes where it stopped.
//! - **Resumable and idempotent.** The cursor is per channel, the last handled
//!   message's (time, source id), in the encrypted local store. Each message's
//!   Pollis id is derived from the source, the group, the channel and its
//!   source id, so a message posted just before a crash (cursor not yet moved),
//!   or by a run on another of the admin's devices that this one has since
//!   received, is found and never posted twice.
//! - **Threads and replies.** A reply in a thread goes under its root's derived
//!   id, whether the source keeps threads inline (Slack's `thread_ts`) or as
//!   their own thread channel. A reply link points at the derived id of the
//!   message it answers. A Slack reply also broadcast to the channel is one
//!   message in the export, posted once, in the thread.
//! - **Files** come from the export when it holds them or, for a source whose
//!   exports carry links (Slack), are fetched over https from that source's own
//!   file hosts only (bounded, no other host, redirects included). They go up
//!   as ordinary attachments (sealed under the group's file key ring, shared
//!   objects), within the attachment cap. Every file that could not be brought
//!   is listed on the channel's report and named in the message's text.
//! - **Pins** become Pollis pins. **Reactions** travel as read-only counts in
//!   the origin.
//!
//! Visibility is Pollis's normal one: a member who joins later does not see
//! these messages unless history is copied to them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use pollis_app_manifest::origin::{is_source_id, IdKind};
use pollis_import::model::{Channel, ChannelKind, Export, Media, Message as SourceMessage, MessageKind};
use pollis_import::SourceKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{admin_group, failure, ImportFailure};
use crate::commands::groups::{self, GroupWithChannels};
use crate::commands::messages::{MessageOrigin, OutgoingAttachment};
use crate::error::{Error, Result};
use crate::state::AppState;

/// Messages posted per call when the renderer does not say.
const DEFAULT_BATCH: u32 = 25;
/// The most one call posts.
const MAX_BATCH: u32 = 200;
/// The most one message's files add up to (the outbox's own per-message cap).
const MAX_FILES_PER_MESSAGE: u64 = 4 * pollis_api::broker::R2_MEDIA_MAX_BYTES;
/// Unfetched files kept on one channel's report; past this only counted.
const MAX_MISSING_LISTED: usize = 2000;
/// One file's whole download, connection included.
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
/// Redirects followed from one file link (all within the source's hosts).
const MAX_REDIRECTS: usize = 5;
const CURSOR_PREFIX: &str = "import_history_cursor:";
const MISSING_PREFIX: &str = "import_history_missing:";

/// One file the import could not bring.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MissingFile {
    pub name: String,
    pub size_bytes: u64,
    /// The source id of the message it was attached to.
    pub message_id: String,
    pub reason: MissingReason,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    /// The export doesn't hold it: no link (deleted at the source, or past
    /// Slack's Free plan window), or a file left out of the export.
    NotInExport,
    /// The link no longer answers with the file (expired, removed, or offline).
    LinkFailed,
    /// Larger than the attachment size cap.
    TooLarge,
    /// The link points somewhere other than the source's own file hosts.
    NotAllowedHost,
}

/// What one call did, and where the channel's import now stands.
#[derive(Debug, Serialize)]
pub struct HistoryBatch {
    /// The source channel id.
    pub channel: String,
    pub channel_id: String,
    pub channel_name: String,
    /// Messages this channel imports in all, its threads' included (notices
    /// and empty messages excluded).
    pub total: u64,
    /// How many of them are behind the cursor now, this call's included.
    pub handled: u64,
    /// Posted by this call.
    pub posted: u32,
    /// Found already posted by an earlier run (the cursor had not moved).
    pub already_posted: u32,
    pub pinned: u32,
    pub files_uploaded: u32,
    /// Every file of this channel not brought so far, oldest first.
    pub files_missing: Vec<MissingFile>,
    /// Missing files past the listed ones.
    pub files_missing_unlisted: u64,
    /// Each write that failed. A failed post stops the call with the cursor
    /// before it, so the next call retries it; a failed pin is only reported.
    pub failures: Vec<ImportFailure>,
    pub done: bool,
}

/// One message in a channel's posting order, with the thread it belongs to.
struct Item<'a> {
    m: &'a SourceMessage,
    /// The source id of its thread's root, for a reply in a thread.
    thread_root: Option<&'a str>,
}

/// Post the next messages of one channel's history. `channel` is the source
/// channel id; its Pollis channel is the one the structure import created
/// (matched by category and name). Admins only, like the structure import.
/// `standard_emoji` maps standard shortcodes (`tada`) to the emoji, from the
/// renderer's emoji table, so Slack's `:tada:` and its reactions arrive as the emoji.
#[allow(clippy::too_many_arguments)]
pub async fn import_channel_history(
    source: SourceKind,
    path: String,
    user_id: String,
    group_id: String,
    channel: String,
    limit: Option<u32>,
    standard_emoji: Option<BTreeMap<String, String>>,
    state: &Arc<AppState>,
) -> Result<HistoryBatch> {
    if !source.imports_history() {
        return Err(Error::Other(anyhow::anyhow!("{} history is not imported", source.name())));
    }
    let limit = limit.unwrap_or(DEFAULT_BATCH).clamp(1, MAX_BATCH) as usize;
    let export = cached_export(source, &path).await?;
    let groups = groups::list_user_groups_with_channels(user_id.clone(), state).await?;
    let g = admin_group(&groups, &group_id)?;

    let options = pollis_import::plan::ImportOptions { include_archived: true, ..Default::default() };
    let plan = pollis_import::plan::plan(&export, &options);
    let planned = plan
        .channels
        .iter()
        .find(|c| c.source_id == channel)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("that channel is not in the export")))?;
    let conversation_id = target_channel(g, planned.category.as_deref(), &planned.name)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("import the channels first: #{} is not in the group", planned.name)))?;
    let source_channel = export
        .channels
        .iter()
        .find(|c| c.id == channel)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("that channel is not in the export")))?;

    let emoji = EmojiNames {
        custom: custom_emoji_tokens(&plan, &g.id, &user_id, state).await,
        standard: standard_emoji.unwrap_or_default(),
    };
    let origin_source = source.origin_source();
    let line = posting_order(&export, source_channel, origin_source);
    let in_line: BTreeMap<&str, u64> = line.iter().map(|i| (i.m.id.as_str(), i.m.sent_at_ms)).collect();
    let local_id = |source_id: &str| -> Option<String> {
        in_line
            .get(source_id)
            .map(|at| derived_message_id(origin_source, &group_id, &conversation_id, source_id, *at))
    };

    let scope = format!("{origin_source}:{group_id}:{conversation_id}");
    let cursor_key = format!("{CURSOR_PREFIX}{scope}");
    let missing_key = format!("{MISSING_PREFIX}{scope}");
    let cursor = kv_get(state, &cursor_key).await?.and_then(|c| parse_cursor(&c));
    let mut report: MissingReport = kv_get(state, &missing_key)
        .await?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let start = match &cursor {
        Some((at, id)) => line.partition_point(|i| (i.m.sent_at_ms, i.m.id.as_str()) <= (*at, id.as_str())),
        None => 0,
    };

    let mut batch = HistoryBatch {
        channel: channel.clone(),
        channel_id: conversation_id.clone(),
        channel_name: planned.name.clone(),
        total: line.len() as u64,
        handled: start as u64,
        posted: 0,
        already_posted: 0,
        pinned: 0,
        files_uploaded: 0,
        files_missing: Vec::new(),
        files_missing_unlisted: 0,
        failures: Vec::new(),
        done: false,
    };

    for item in line.iter().skip(start).take(limit) {
        let m = item.m;
        let id = derived_message_id(origin_source, &group_id, &conversation_id, &m.id, m.sent_at_ms);
        let thread_id = item.thread_root.filter(|root| *root != m.id).and_then(local_id);
        let reply_to_id = m.reply_to.as_deref().filter(|r| *r != m.id).and_then(local_id);

        match crate::commands::messages::send_state_of(state, &id).await? {
            // Delivered by an earlier run that stopped before moving the cursor,
            // or received from another of the admin's devices that posted it.
            Some(None) => batch.already_posted += 1,
            stored => {
                // A row already stored holds its files; only a new one gathers them.
                let (attachments, missing, staged) = if stored.is_some() {
                    (Vec::new(), Vec::new(), Vec::new())
                } else {
                    gather_files(source, m).await
                };
                let content = message_text(source, m, &missing, &emoji);
                let origin = origin_of(origin_source, m, item.thread_root, &export, &emoji);
                let uploaded = attachments.len() as u32;
                let sent = crate::commands::messages::send_imported_message(
                    id.clone(),
                    conversation_id.clone(),
                    user_id.clone(),
                    content,
                    attachments,
                    reply_to_id,
                    thread_id,
                    origin,
                    state,
                )
                .await;
                for path in staged {
                    let _ = tokio::fs::remove_file(path).await;
                }
                if let Err(e) = sent {
                    batch.failures.push(failure("message", &m.id, e));
                    break;
                }
                batch.posted += 1;
                batch.files_uploaded += uploaded;
                report.add(missing);
            }
        }
        // Pinning is idempotent: a message an earlier run posted but did not pin is pinned now.
        if m.pinned {
            match crate::commands::pinned_messages::pin_message(conversation_id.clone(), id.clone(), user_id.clone(), state)
                .await
            {
                Ok(()) => batch.pinned += 1,
                Err(e) => batch.failures.push(failure("pin", &m.id, e)),
            }
        }
        kv_set(state, &cursor_key, &format!("{}:{}", m.sent_at_ms, m.id)).await?;
        kv_set(state, &missing_key, &serde_json::to_string(&report)?).await?;
        batch.handled += 1;
    }

    batch.done = batch.handled >= batch.total;
    batch.files_missing = report.listed;
    batch.files_missing_unlisted = report.unlisted;
    crate::diag!(
        "[import] {origin_source} history {}: +{} posted, {} already, {}/{} handled, {} failures",
        batch.channel_name,
        batch.posted,
        batch.already_posted,
        batch.handled,
        batch.total,
        batch.failures.len()
    );
    Ok(batch)
}

/// The Pollis text channel the structure import made for a planned one: the
/// same category and name, else the same name (uncategorised first).
fn target_channel(g: &GroupWithChannels, category: Option<&str>, name: &str) -> Option<String> {
    let category_of = |id: Option<&str>| -> Option<&str> {
        let id = id?;
        g.categories.iter().find(|k| k.id == id).map(|k| k.name.as_str())
    };
    let named: Vec<_> = g
        .channels
        .iter()
        .filter(|c| c.channel_type == "text" && c.name.eq_ignore_ascii_case(name))
        .collect();
    let same_category = named.iter().find(|c| match (category_of(c.category_id.as_deref()), category) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => true,
        _ => false,
    });
    same_category
        .or_else(|| named.iter().min_by_key(|c| c.category_id.is_some()))
        .map(|c| c.id.clone())
}

/// A channel's messages in posting order: the channel's own and its thread
/// channels' (each tagged with its thread's root), oldest first, so a reply's
/// original and a thread's root always come before it. Only what [`postable`] keeps.
fn posting_order<'a>(export: &'a Export, channel: &'a Channel, origin_source: &str) -> Vec<Item<'a>> {
    let mut line: Vec<Item<'a>> = channel
        .messages
        .iter()
        .map(|m| Item { m, thread_root: m.thread_root.as_deref() })
        .collect();
    for t in export
        .channels
        .iter()
        .filter(|t| t.kind == ChannelKind::Thread && t.parent_id.as_deref() == Some(channel.id.as_str()))
    {
        line.extend(t.messages.iter().map(|m| Item { m, thread_root: Some(t.id.as_str()) }));
    }
    line.retain(|i| postable(i.m, origin_source));
    line.sort_by(|a, b| a.m.sent_at_ms.cmp(&b.m.sent_at_ms).then_with(|| a.m.id.cmp(&b.m.id)));
    line.dedup_by(|a, b| a.m.id == b.m.id);
    line
}

/// `"{sent_at_ms}:{source id}"` back to its parts.
fn parse_cursor(raw: &str) -> Option<(u64, String)> {
    let (at, id) = raw.split_once(':')?;
    Some((at.parse().ok()?, id.to_string()))
}

/// The channel's report of unfetched files, kept in the local store between calls.
#[derive(Debug, Default, Serialize, Deserialize)]
struct MissingReport {
    listed: Vec<MissingFile>,
    unlisted: u64,
}

impl MissingReport {
    fn add(&mut self, missing: Vec<MissingFile>) {
        for f in missing {
            if self.listed.len() < MAX_MISSING_LISTED {
                self.listed.push(f);
            } else {
                self.unlisted += 1;
            }
        }
    }
}

/// A message the import posts: something a person or bot wrote, with text or
/// files, whose id is one the source uses (an origin must carry it).
pub(crate) fn postable(m: &SourceMessage, origin_source: &str) -> bool {
    m.kind == MessageKind::Normal
        && (!m.content.trim().is_empty() || !m.attachments.is_empty())
        && is_source_id(origin_source, IdKind::Message, &m.id)
}

/// The Pollis id of an imported message: a ULID with the source message's
/// time and 80 bits of `SHA-256(source, group, channel, source id)`. The same
/// message always gets the same id in the same channel, and two channels never share one.
pub(crate) fn derived_message_id(
    origin_source: &str,
    group_id: &str,
    conversation_id: &str,
    source_id: &str,
    sent_at_ms: u64,
) -> String {
    crate::commands::messages::derived_message_id(
        b"pollis-import-history-v1",
        &[origin_source, group_id, conversation_id, source_id],
        sent_at_ms,
    )
}

/// The author id an origin carries when the export's is not one the source
/// uses (a deleted account, a malformed file): still valid, never anyone's.
fn unknown_author(origin_source: &str) -> &'static str {
    match origin_source {
        "slack" => "UNKNOWN",
        "matrix" => "@unknown:invalid",
        _ => "0",
    }
}

/// The origin a message carries: who wrote it at the source, and when.
pub(crate) fn origin_of(
    origin_source: &str,
    m: &SourceMessage,
    thread_root: Option<&str>,
    export: &Export,
    emoji: &EmojiNames,
) -> MessageOrigin {
    let person = export.people.get(&m.author_id);
    let author_id = if is_source_id(origin_source, IdKind::User, &m.author_id) {
        m.author_id.clone()
    } else {
        unknown_author(origin_source).to_string()
    };
    let name = person
        .map(|p| clean_name(p.display_name()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("{} user", SourceKind::of(export.source).name()));
    let username = person.map(|p| clean_name(&p.username)).filter(|u| !u.is_empty() && *u != name);
    let link = |id: Option<&str>| {
        id.filter(|id| *id != m.id && is_source_id(origin_source, IdKind::Message, id))
            .map(str::to_string)
    };
    let mut reactions: Vec<_> = m
        .reactions
        .iter()
        .filter_map(|r| {
            // A standard emoji shows as itself; a custom one by its name.
            let raw = emoji.standard.get(&r.emoji).unwrap_or(&r.emoji);
            let name: String = raw
                .chars()
                .filter(|c| !c.is_control() && *c != ':')
                .take(pollis_app_manifest::origin::MAX_ORIGIN_REACTION_CHARS)
                .collect();
            let count = u32::try_from(r.count).unwrap_or(u32::MAX);
            (!name.trim().is_empty() && count > 0).then_some(pollis_app_manifest::OriginReaction { name, count })
        })
        .collect();
    // The most chosen first; the origin carries a bounded few.
    reactions.sort_by_key(|r| std::cmp::Reverse(r.count));
    reactions.truncate(pollis_app_manifest::origin::MAX_ORIGIN_REACTIONS);
    let mut origin = MessageOrigin {
        source: origin_source.to_string(),
        author_id,
        author_name: name,
        author_username: username,
        author_is_bot: person.is_some_and(|p| p.is_bot),
        message_id: m.id.clone(),
        sent_at: i64::try_from(m.sent_at_ms).unwrap_or(i64::MAX),
        edited_at: m.edited_at_ms().and_then(|ms| i64::try_from(ms).ok()),
        reply_to: link(m.reply_to.as_deref()),
        thread_parent: link(thread_root),
        reactions,
    };
    origin.fit_to_bound();
    origin
}

/// A name as an origin may carry it: no control characters, bounded.
fn clean_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(pollis_app_manifest::origin::MAX_ORIGIN_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// What `:name:` in a source's text becomes in Pollis.
#[derive(Debug, Default)]
pub(crate) struct EmojiNames {
    /// A custom emoji's source name → its group emoji token (`<:code:hash>`).
    pub custom: BTreeMap<String, String>,
    /// A standard emoji's shortcode (`tada`) → the emoji itself, as the renderer's
    /// emoji table has it. The import page passes it; without it they stay text.
    pub standard: BTreeMap<String, String>,
}

impl EmojiNames {
    fn get(&self, name: &str) -> Option<&String> {
        self.custom.get(name).or_else(|| self.standard.get(name))
    }
}

/// The message's text as posted: a source's `:shortcode:` emoji as Pollis emoji
/// (Slack writes emoji that way), then a line naming each file that could not
/// be brought, so a file-only message is not lost.
pub(crate) fn message_text(source: SourceKind, m: &SourceMessage, missing: &[MissingFile], emoji: &EmojiNames) -> String {
    let mut text = match source {
        SourceKind::Slack => rename_emoji(&m.content, emoji),
        _ => m.content.clone(),
    };
    for f in missing {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("[file not imported: {}]", pollis_import::text::escape(&f.name)));
    }
    text
}

/// `:party-parrot:` → the group's emoji token, `:tada:` → the emoji; a Slack
/// skin tone (`:+1::skin-tone-2:`) is dropped. Anything else stays as written.
fn rename_emoji(text: &str, emoji: &EmojiNames) -> String {
    if !text.contains(':') {
        return text.to_string();
    }
    let text = strip_skin_tones(text);
    let parts: Vec<&str> = text.split(':').collect();
    let mut out = String::with_capacity(text.len());
    out.push_str(parts[0]);
    let mut i = 1;
    while i < parts.len() {
        // `parts[i]` follows a colon; it is a name only if another colon closes it.
        if i + 1 < parts.len() {
            if let Some(replacement) = emoji.get(parts[i]) {
                out.push_str(replacement);
                out.push_str(parts[i + 1]);
                i += 2;
                continue;
            }
        }
        out.push(':');
        out.push_str(parts[i]);
        i += 1;
    }
    out
}

/// `::skin-tone-2:` → `:`, so the emoji before it closes.
fn strip_skin_tones(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("::skin-tone-") {
        let after = &rest[at + "::skin-tone-".len()..];
        let tone = after.chars().next().filter(|c| ('2'..='6').contains(c));
        if tone.is_some() && after.get(1..2) == Some(":") {
            out.push_str(&rest[..at]);
            out.push(':');
            rest = &after[2..];
        } else {
            out.push_str(&rest[..at + 1]);
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// Source emoji name → the group emoji token the import gave it (`<:code:hash>`),
/// for the custom emoji the group holds now.
async fn custom_emoji_tokens(
    plan: &pollis_import::plan::ImportPlan,
    group_id: &str,
    user_id: &str,
    state: &Arc<AppState>,
) -> BTreeMap<String, String> {
    let hashes: BTreeMap<String, String> =
        match crate::commands::emoji::list_group_emoji(group_id.to_string(), user_id.to_string(), state).await {
            Ok(list) => list.into_iter().map(|e| (e.shortcode, e.content_hash)).collect(),
            Err(_) => return BTreeMap::new(),
        };
    plan.emoji
        .iter()
        .filter_map(|e| {
            let code = e.shortcode.as_ref()?;
            let hash = hashes.get(code)?;
            Some((e.source_name.clone(), format!("<:{code}:{hash}>")))
        })
        .collect()
}

/// Gather a message's files: the attachments to send, the files left behind,
/// and the temporary copies to remove once the outbox holds its own.
async fn gather_files(source: SourceKind, m: &SourceMessage) -> (Vec<OutgoingAttachment>, Vec<MissingFile>, Vec<PathBuf>) {
    let mut attachments = Vec::new();
    let mut missing = Vec::new();
    let mut staged = Vec::new();
    let mut total: u64 = 0;
    for a in &m.attachments {
        let miss = |reason| MissingFile {
            name: a.file_name.clone(),
            size_bytes: a.size_bytes,
            message_id: m.id.clone(),
            reason,
        };
        // A file the export does not hold is reported as such, whatever size it had.
        let held = match &a.media {
            Media::Local(p) => p.is_file(),
            Media::InArchive { .. } => true,
            Media::Remote(u) => !u.is_empty() && source.fetches_file_links(),
        };
        if !held {
            missing.push(miss(MissingReason::NotInExport));
            continue;
        }
        if a.size_bytes > pollis_api::broker::R2_MEDIA_MAX_BYTES
            || total.saturating_add(a.size_bytes) > MAX_FILES_PER_MESSAGE
        {
            missing.push(miss(MissingReason::TooLarge));
            continue;
        }
        let (path, size, temporary) = match &a.media {
            Media::Local(p) => match tokio::fs::metadata(p).await {
                Ok(meta) if meta.is_file() => (p.clone(), meta.len(), false),
                _ => {
                    missing.push(miss(MissingReason::NotInExport));
                    continue;
                }
            },
            Media::InArchive { archive, entry } => match copy_archived(archive, entry, &a.id).await {
                Ok((path, size)) => (path, size, true),
                Err(_) => {
                    missing.push(miss(MissingReason::NotInExport));
                    continue;
                }
            },
            Media::Remote(u) if !u.is_empty() && source.fetches_file_links() => {
                let Some(start) = allowed_file_url(source, u) else {
                    missing.push(miss(MissingReason::NotAllowedHost));
                    continue;
                };
                match download(source, start, &a.id, &a.file_name).await {
                    Ok((path, size)) => (path, size, true),
                    Err(Fetch::TooLarge) => {
                        missing.push(miss(MissingReason::TooLarge));
                        continue;
                    }
                    Err(Fetch::Failed) => {
                        missing.push(miss(MissingReason::LinkFailed));
                        continue;
                    }
                }
            }
            Media::Remote(_) => {
                missing.push(miss(MissingReason::NotInExport));
                continue;
            }
        };
        if temporary {
            staged.push(path.clone());
        }
        if size > pollis_api::broker::R2_MEDIA_MAX_BYTES || total.saturating_add(size) > MAX_FILES_PER_MESSAGE {
            missing.push(miss(MissingReason::TooLarge));
            continue;
        }
        total = total.saturating_add(size);
        attachments.push(attachment(path, &a.file_name));
    }
    (attachments, missing, staged)
}

/// An outbox attachment for a file on disk, typed by its name.
fn attachment(path: PathBuf, file_name: &str) -> OutgoingAttachment {
    let ext = std::path::Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    OutgoingAttachment {
        path: Some(path.to_string_lossy().into_owned()),
        staged_id: None,
        filename: file_name.to_string(),
        content_type: crate::commands::r2::content_type_for_ext(&ext).to_string(),
        blurhash: None,
        width: None,
        height: None,
        sensitive: false,
        poster: None,
    }
}

/// An https URL on one of `source`'s own file hosts, or `None`. Only these are
/// ever fetched: an export is a file anyone could have edited, and its links
/// must not reach anywhere else. A source whose exports hold their files has none.
pub(crate) fn allowed_file_url(source: SourceKind, raw: &str) -> Option<url::Url> {
    let hosts: &[&str] = match source {
        SourceKind::Slack => &["slack.com", "slack-edge.com", "slack-files.com"],
        _ => &[],
    };
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let allowed = hosts.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")));
    allowed.then_some(url)
}

enum Fetch {
    TooLarge,
    Failed,
}

/// The flows harness runs offline: every file link fails, as an expired one does.
#[cfg(feature = "test-harness")]
pub mod test_hooks {
    pub static OFFLINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
}

/// A fresh temporary path for one file on its way into the outbox.
async fn staging_path(file_id: &str) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("pollis-import").join("files");
    tokio::fs::create_dir_all(&dir).await?;
    let mut h = Sha256::new();
    h.update(file_id.as_bytes());
    h.update(ulid::Ulid::new().to_string().as_bytes());
    Ok(dir.join(hex::encode(&h.finalize()[..12])))
}

/// Copy one file out of a ZIP export to a temporary path, bounded by the
/// attachment cap (a larger entry is an error, never a truncation).
async fn copy_archived(archive: &std::path::Path, entry: &str, file_id: &str) -> std::io::Result<(PathBuf, u64)> {
    let dest = staging_path(file_id).await?;
    let (archive, entry, out) = (archive.to_path_buf(), entry.to_string(), dest.clone());
    let copied = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
        let mut file = std::fs::File::create(&out)?;
        pollis_import::matrix::copy_archived(&archive, &entry, pollis_api::broker::R2_MEDIA_MAX_BYTES, &mut file)
    })
    .await
    .map_err(std::io::Error::other)?;
    match copied {
        Ok(size) => Ok((dest, size)),
        Err(e) => {
            let _ = tokio::fs::remove_file(&dest).await;
            Err(e)
        }
    }
}

/// One client for every download, so an import's files share its connection pool.
/// Redirects are followed by hand in [`download`], to keep them within the source's hosts.
fn download_client() -> Option<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<Option<reqwest::Client>> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            pollis_relay::tls::ensure_crypto_provider();
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .https_only(true)
                .timeout(FETCH_TIMEOUT)
                .build()
                .ok()
        })
        .as_ref()
}

/// Download one file to a temporary path, following redirects only within the source's hosts.
async fn download(
    source: SourceKind,
    start: url::Url,
    file_id: &str,
    name: &str,
) -> std::result::Result<(PathBuf, u64), Fetch> {
    use tokio::io::AsyncWriteExt;
    #[cfg(feature = "test-harness")]
    if test_hooks::OFFLINE.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Fetch::Failed);
    }
    let client = download_client().ok_or(Fetch::Failed)?;
    let mut current = start;
    let mut response = None;
    for _ in 0..=MAX_REDIRECTS {
        let r = client.get(current.clone()).send().await.map_err(|_| Fetch::Failed)?;
        if r.status().is_redirection() {
            let next = r
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|l| current.join(l).ok())
                .and_then(|u| allowed_file_url(source, u.as_str()))
                .ok_or(Fetch::Failed)?;
            current = next;
            continue;
        }
        response = Some(r);
        break;
    }
    let mut response = response.ok_or(Fetch::Failed)?;
    if !response.status().is_success() {
        return Err(Fetch::Failed);
    }
    // Slack answers an expired or unauthorised link with its sign-in page, not the file.
    let html = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"));
    if html && !name.to_ascii_lowercase().ends_with(".html") {
        return Err(Fetch::Failed);
    }
    if response.content_length().is_some_and(|n| n > pollis_api::broker::R2_MEDIA_MAX_BYTES) {
        return Err(Fetch::TooLarge);
    }
    let path = staging_path(file_id).await.map_err(|_| Fetch::Failed)?;
    let mut file = tokio::fs::File::create(&path).await.map_err(|_| Fetch::Failed)?;
    let mut size: u64 = 0;
    let result = async {
        while let Some(chunk) = response.chunk().await.map_err(|_| Fetch::Failed)? {
            size += chunk.len() as u64;
            if size > pollis_api::broker::R2_MEDIA_MAX_BYTES {
                return Err(Fetch::TooLarge);
            }
            file.write_all(&chunk).await.map_err(|_| Fetch::Failed)?;
        }
        file.flush().await.map_err(|_| Fetch::Failed)
    }
    .await;
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e);
    }
    Ok((path, size))
}

async fn kv_get(state: &Arc<AppState>, key: &str) -> Result<Option<String>> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(crate::error::UserError::NotSignedIn))?;
    crate::db::local::kv_get(db.conn(), key)
}

async fn kv_set(state: &Arc<AppState>, key: &str, value: &str) -> Result<()> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(crate::error::UserError::NotSignedIn))?;
    crate::db::local::kv_set(db.conn(), key, value)
}

/// The last export read, kept while the history import walks it batch by batch:
/// re-reading a large export for every batch would cost more than the posts.
struct Cached {
    source: SourceKind,
    path: String,
    len: u64,
    modified: Option<SystemTime>,
    export: Arc<Export>,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

async fn cached_export(source: SourceKind, path: &str) -> Result<Arc<Export>> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| Error::Other(anyhow::anyhow!("could not read {path}: {e}")))?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = cache.as_ref() {
            if c.source == source && c.path == path && c.len == len && c.modified == modified {
                return Ok(c.export.clone());
            }
        }
    }
    let export = Arc::new(super::read_export(source, path).await?);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Cached { source, path: path.to_string(), len, modified, export: export.clone() });
    Ok(export)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pollis_import::model::{Attachment, Person, Reaction};

    fn message(id: &str, text: &str) -> SourceMessage {
        SourceMessage {
            id: id.into(),
            sent_at_ms: pollis_import::slack::ts_ms(id).unwrap(),
            timestamp: id.into(),
            edited_at: None,
            kind: MessageKind::Normal,
            author_id: "U01ANA".into(),
            content: text.into(),
            reply_to: None,
            thread_root: None,
            pinned: false,
            attachments: Vec::new(),
            reactions: Vec::new(),
            mention_ids: Vec::new(),
            embed_count: 0,
            stickers: Vec::new(),
        }
    }

    fn northwind() -> Export {
        pollis_import::slack::read_export(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pollis-import/tests/fixtures/northwind"),
        )
        .unwrap()
    }

    #[test]
    fn a_message_id_is_stable_per_source_and_channel_and_sorts_at_its_source_time() {
        let a = derived_message_id("slack", "G1", "C1", "1704704400.000200", 1_704_704_400_000);
        assert_eq!(a, derived_message_id("slack", "G1", "C1", "1704704400.000200", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("slack", "G1", "C2", "1704704400.000200", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("slack", "G2", "C1", "1704704400.000200", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("slack", "G1", "C1", "1704704400.000201", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("other", "G1", "C1", "1704704400.000200", 1_704_704_400_000));
        let parsed = ulid::Ulid::from_string(&a).expect("a ULID the outbox accepts");
        assert_eq!(parsed.timestamp_ms(), 1_704_704_400_000);
    }

    #[test]
    fn the_cursor_round_trips_with_a_source_id_holding_colons() {
        assert_eq!(parse_cursor("1704704400000:1704704400.000200"), Some((1_704_704_400_000, "1704704400.000200".into())));
        assert_eq!(parse_cursor("1:$ev:example.org"), Some((1, "$ev:example.org".into())));
        assert_eq!(parse_cursor("garbage"), None);
    }

    #[test]
    fn only_the_source_s_own_file_hosts_over_https_are_fetched() {
        for ok in [
            "https://files.slack.com/files-pri/T0-F01/agenda.pdf",
            "https://files.slack.com/files-pri/T0-F01/download/agenda.pdf?t=xoxe-1",
            "https://a.slack-edge.com/x.png",
        ] {
            assert!(allowed_file_url(SourceKind::Slack, ok).is_some(), "{ok}");
            assert!(allowed_file_url(SourceKind::Discord, ok).is_none(), "{ok}");
        }
        for bad in [
            "http://files.slack.com/x",
            "https://files.slack.com:8443/x",
            "https://user@files.slack.com/x",
            "https://slack.com.evil.example/x",
            "https://evilslack.com/x",
            "https://127.0.0.1/x",
            "file:///etc/passwd",
            "",
        ] {
            assert!(allowed_file_url(SourceKind::Slack, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_origin_names_the_source_author_and_carries_reactions_and_thread() {
        let mut export = northwind();
        export.people.insert(
            "U0BAD".into(),
            Person {
                id: "U0BAD".into(),
                username: "bad\u{0}name".into(),
                nickname: None,
                is_bot: false,
                avatar: None,
                role_ids: Vec::new(),
                listed_member: true,
                email: None,
                source_admin: false,
                deactivated: false,
            },
        );
        let mut m = message("1704711600.000400", "travel?");
        m.edited_at = Some("1704711700.000000".into());
        m.reactions = (0..20).map(|i| Reaction { emoji_id: None, emoji: format!("r{i}"), count: i }).collect();
        let o = origin_of("slack", &m, Some("1704708000.000300"), &export, &EmojiNames::default());
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(o.source, "slack");
        assert_eq!(o.author_id, "U01ANA");
        assert_eq!(o.message_id, "1704711600.000400");
        assert_eq!(o.sent_at, 1_704_711_600_000);
        assert_eq!(o.edited_at, Some(1_704_711_700_000));
        assert_eq!(o.thread_parent.as_deref(), Some("1704708000.000300"));
        assert_eq!(o.reactions.len(), pollis_app_manifest::origin::MAX_ORIGIN_REACTIONS);
        assert_eq!(o.reactions[0].name, "r19");
        assert!(o.reactions.iter().all(|r| r.count > 0));

        // An unknown or malformed author still makes a valid origin.
        m.author_id = "".into();
        let o = origin_of("slack", &m, None, &export, &EmojiNames::default());
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(o.author_name, "Slack user");
        m.author_id = "U0BAD".into();
        let o = origin_of("slack", &m, None, &export, &EmojiNames::default());
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(o.author_name, "badname");
    }

    #[test]
    fn a_matrix_origin_takes_matrix_ids_iso_edit_times_and_links() {
        let mut export = northwind();
        export.source = pollis_import::model::Source::MatrixExport;
        let mut m = message("1704711600.000400", "hi");
        m.id = "$abc:example.org".into();
        m.author_id = "@ash:example.org".into();
        m.edited_at = Some("2025-11-24T16:30:00.000Z".into());
        m.reply_to = Some("$earlier".into());
        m.reactions = vec![Reaction { emoji_id: None, emoji: "\u{1f44d}".into(), count: 2 }];
        let o = origin_of("matrix", &m, Some("$root"), &export, &EmojiNames::default());
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(o.author_id, "@ash:example.org");
        assert_eq!(o.author_name, "Matrix user", "no display name in the export");
        assert_eq!(o.edited_at, Some(1_764_001_800_000));
        assert_eq!(o.reply_to.as_deref(), Some("$earlier"));
        assert_eq!(o.thread_parent.as_deref(), Some("$root"));
        assert_eq!(o.reactions[0].name, "\u{1f44d}");
        // An author that is not a Matrix user id gets the source's unknown id, still valid.
        m.author_id = "ash".into();
        let o = origin_of("matrix", &m, None, &export, &EmojiNames::default());
        assert_eq!(o.author_id, "@unknown:invalid");
        assert_eq!(o.validate(), Ok(()));
        assert!(postable(&m, "matrix"));
    }

    #[test]
    fn long_reaction_names_are_shed_until_the_origin_fits_its_bound() {
        let export = northwind();
        let mut m = message("1704711600.000400", "x");
        m.reactions = (0..12)
            .map(|i| Reaction { emoji_id: None, emoji: format!("{i}{}", "\u{1f600}".repeat(46)), count: 1 })
            .collect();
        let o = origin_of("slack", &m, None, &export, &EmojiNames::default());
        assert!(o.to_json().len() <= pollis_app_manifest::origin::MAX_ORIGIN_JSON_BYTES);
        assert!(!o.reactions.is_empty() && o.reactions.len() < 12);
        assert!(MessageOrigin::from_json(o.to_json().as_bytes()).is_some(), "a receiver keeps it");
    }

    #[test]
    fn missing_files_are_named_in_the_text_and_emoji_take_the_group_shortcode() {
        let mut m = message("1704708000.000300", "logo :party-parrot: at 10:30 :ok: :tada: :+1::skin-tone-3: ::");
        m.attachments.push(Attachment {
            id: "F1".into(),
            file_name: "agenda.pdf".into(),
            size_bytes: 1,
            media: Media::Remote(String::new()),
        });
        let codes = EmojiNames {
            custom: BTreeMap::from([("party-parrot".to_string(), "<:party_parrot:abc>".to_string())]),
            standard: BTreeMap::from([
                ("tada".to_string(), "\u{1f389}".to_string()),
                ("+1".to_string(), "\u{1f44d}".to_string()),
            ]),
        };
        let missing = vec![MissingFile {
            name: "agenda.pdf".into(),
            size_bytes: 1,
            message_id: m.id.clone(),
            reason: MissingReason::NotInExport,
        }];
        assert_eq!(
            message_text(SourceKind::Slack, &m, &missing, &codes),
            "logo <:party_parrot:abc> at 10:30 :ok: \u{1f389} \u{1f44d} ::\n[file not imported: agenda.pdf]"
        );
        // Only a source that writes emoji as `:shortcodes:` has them renamed.
        assert!(message_text(SourceKind::Discord, &m, &[], &codes).contains(":tada:"));
        m.content.clear();
        assert_eq!(message_text(SourceKind::Slack, &m, &missing, &codes), "[file not imported: agenda.pdf]");
        // Text or a file makes a message worth posting; neither does not, nor an id the source never uses.
        assert!(postable(&m, "slack"));
        assert!(!postable(&m, "discord"), "a Slack ts is not a Discord id");
        m.attachments.clear();
        assert!(!postable(&m, "slack"));
    }

    #[test]
    fn threads_kept_as_their_own_channel_post_in_order_under_their_root() {
        let mut export = northwind();
        let parent = export.channels.iter().find(|c| c.kind == ChannelKind::Text).unwrap().clone();
        let root = parent.messages.iter().find(|m| postable(m, "slack")).unwrap().clone();
        let mut reply = message("1904704400.000100", "in the thread");
        reply.sent_at_ms = root.sent_at_ms + 1;
        export.channels.push(Channel {
            id: root.id.clone(),
            name: "thread".into(),
            kind: ChannelKind::Thread,
            topic: None,
            category: None,
            parent_id: Some(parent.id.clone()),
            position: None,
            overwrites: Vec::new(),
            private: false,
            archived: false,
            members: Vec::new(),
            messages: vec![reply],
            file: None,
        });
        let line = posting_order(&export, &parent, "slack");
        let at = line.iter().position(|i| i.m.id == "1904704400.000100").expect("the thread reply is in the line");
        assert_eq!(line[at].thread_root, Some(root.id.as_str()));
        assert!(line.iter().position(|i| i.m.id == root.id).unwrap() < at, "the root comes first");
    }
}
