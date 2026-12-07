//! Importing a Slack workspace's message history (#1179), after its structure.
//!
//! Every message a person (or bot) wrote in a mapped channel is posted into
//! its Pollis channel by the importing admin's device, through the ordinary
//! durable send path, with an **origin** (`source: "slack"`) in the sealed
//! frame: the Slack author, the message `ts`, the original and edit times, the
//! thread parent and the reaction counts. Clients draw it as that Slack
//! author with a Slack badge (an unclaimed message), and the kept Slack user
//! id lets a later claim re-attribute it without posting it again.
//!
//! - **Batches.** [`import_channel_history`] posts at most `limit` messages of one
//!   channel and returns where it got to, so the page shows progress and a
//!   closed app resumes where it stopped.
//! - **Resumable and idempotent.** The cursor is per channel, keyed on the
//!   Slack `ts`, in the encrypted local store. Each message's Pollis id is
//!   derived from the group, the channel and its `ts`, so a message posted
//!   just before a crash (cursor not yet moved) answers its earlier delivery
//!   instead of posting twice.
//! - **Threads.** A reply's thread is its parent's derived id. A reply also
//!   broadcast to the channel is one message in the export, posted once, in
//!   the thread.
//! - **Files** whose links still work are fetched from Slack's file hosts
//!   only (https, bounded, no other host) and uploaded as ordinary
//!   attachments (sealed under the group's file key ring, #1382), subject to
//!   the attachment size cap. Every file that could not be fetched is listed
//!   on the channel's report and named in the message's text.
//! - **Pins** become Pollis pins. **Reactions** travel as read-only counts in
//!   the origin.
//!
//! Visibility is Pollis's normal one: a member who joins later does not see
//! these messages unless history is copied to them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use pollis_import::model::{Export, Media, Message as SourceMessage, MessageKind};
use pollis_import::SourceKind;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{admin_group, failure, ImportFailure};
use crate::commands::groups;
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
/// Redirects followed from one file link (all within Slack's hosts).
const MAX_REDIRECTS: usize = 5;
const CURSOR_PREFIX: &str = "import_history_cursor:";
const MISSING_PREFIX: &str = "import_history_missing:";

/// One file the import could not bring.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MissingFile {
    pub name: String,
    pub size_bytes: u64,
    /// The Slack `ts` of the message it was attached to.
    pub message_ts: String,
    pub reason: MissingReason,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    /// The export has no link for it: deleted on Slack, or past the Free plan's window.
    NoLink,
    /// The link no longer answers with the file (expired, removed, or offline).
    LinkFailed,
    /// Larger than the attachment size cap.
    TooLarge,
    /// The link points somewhere other than Slack's file hosts.
    NotSlack,
}

/// What one call did, and where the channel's import now stands.
#[derive(Debug, Serialize)]
pub struct HistoryBatch {
    /// The Slack channel id.
    pub channel: String,
    pub channel_id: String,
    pub channel_name: String,
    /// Messages this channel imports in all (notices and empty messages excluded).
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

/// Post the next messages of one channel's history. `channel` is the Slack
/// channel id; its Pollis channel is the one the structure import created
/// (matched by name). Admins only, like the structure import.
/// `standard_emoji` maps standard shortcodes (`tada`) to the emoji, from the
/// renderer's emoji table, so `:tada:` and its reactions arrive as the emoji.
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
    if source != SourceKind::Slack {
        return Err(Error::Other(anyhow::anyhow!("history import reads Slack workspace exports only")));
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
    let target = g
        .channels
        .iter()
        .filter(|c| c.name.eq_ignore_ascii_case(&planned.name))
        .min_by_key(|c| c.category_id.is_some())
        .ok_or_else(|| Error::Other(anyhow::anyhow!("import the channels first: #{} is not in the group", planned.name)))?;
    let conversation_id = target.id.clone();
    let source_channel = export
        .channels
        .iter()
        .find(|c| c.id == channel)
        .ok_or_else(|| Error::Other(anyhow::anyhow!("that channel is not in the export")))?;

    let emoji = EmojiNames {
        custom: custom_emoji_tokens(&plan, &g.id, &user_id, state).await,
        standard: standard_emoji.unwrap_or_default(),
    };
    let messages: Vec<&SourceMessage> = source_channel.messages.iter().filter(|m| postable(m)).collect();
    let posted_ids: BTreeSet<&str> = messages.iter().map(|m| m.id.as_str()).collect();

    let cursor_key = format!("{CURSOR_PREFIX}slack:{group_id}:{conversation_id}");
    let missing_key = format!("{MISSING_PREFIX}slack:{group_id}:{conversation_id}");
    let cursor = kv_get(state, &cursor_key).await?;
    let mut report: MissingReport = kv_get(state, &missing_key)
        .await?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let start = match &cursor {
        Some(ts) => {
            let at = pollis_import::slack::ts_ms(ts).unwrap_or(0);
            messages.partition_point(|m| (m.sent_at_ms, m.id.as_str()) <= (at, ts.as_str()))
        }
        None => 0,
    };

    let mut batch = HistoryBatch {
        channel: channel.clone(),
        channel_id: conversation_id.clone(),
        channel_name: planned.name.clone(),
        total: messages.len() as u64,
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

    for m in messages.iter().skip(start).take(limit) {
        let id = derived_message_id(&group_id, &conversation_id, &m.id, m.sent_at_ms);
        let thread_id = m
            .reply_to
            .as_deref()
            .filter(|parent| posted_ids.contains(parent))
            .and_then(|parent| messages.iter().find(|p| p.id == parent))
            .map(|p| derived_message_id(&group_id, &conversation_id, &p.id, p.sent_at_ms));

        match stored_state(state, &id).await? {
            // Delivered by an earlier run that stopped before moving the cursor.
            Some(None) => batch.already_posted += 1,
            stored => {
                // A row already stored holds its files; only a new one fetches them.
                let (attachments, missing, staged) = if stored.is_some() {
                    (Vec::new(), Vec::new(), Vec::new())
                } else {
                    fetch_files(m).await
                };
                let content = message_text(m, &missing, &emoji);
                let origin = origin_of(m, &export, &emoji);
                let uploaded = attachments.len() as u32;
                let sent = crate::commands::messages::send_imported_message(
                    id.clone(),
                    conversation_id.clone(),
                    user_id.clone(),
                    content,
                    attachments,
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
                if m.pinned {
                    match crate::commands::pinned_messages::pin_message(
                        conversation_id.clone(),
                        id.clone(),
                        user_id.clone(),
                        state,
                    )
                    .await
                    {
                        Ok(()) => batch.pinned += 1,
                        Err(e) => batch.failures.push(failure("pin", &m.id, e)),
                    }
                }
            }
        }
        kv_set(state, &cursor_key, &m.id).await?;
        kv_set(state, &missing_key, &serde_json::to_string(&report)?).await?;
        batch.handled += 1;
    }

    batch.done = batch.handled >= batch.total;
    batch.files_missing = report.listed;
    batch.files_missing_unlisted = report.unlisted;
    crate::diag!(
        "[import] slack history {}: +{} posted, {} already, {}/{} handled, {} failures",
        batch.channel_name,
        batch.posted,
        batch.already_posted,
        batch.handled,
        batch.total,
        batch.failures.len()
    );
    Ok(batch)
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

/// A message the import posts: something a person or bot wrote, with text or files.
pub(crate) fn postable(m: &SourceMessage) -> bool {
    m.kind == MessageKind::Normal && (!m.content.trim().is_empty() || !m.attachments.is_empty())
}

/// The Pollis id of an imported message: a ULID with the Slack message's time
/// and 80 bits of `SHA-256(group, channel, ts)`. The same message always gets
/// the same id in the same channel, and two channels never share one.
pub(crate) fn derived_message_id(group_id: &str, conversation_id: &str, ts: &str, sent_at_ms: u64) -> String {
    let mut h = Sha256::new();
    h.update(b"pollis-import-slack-v1");
    for part in [group_id, conversation_id, ts] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    let digest = h.finalize();
    let mut random = [0u8; 16];
    random[6..].copy_from_slice(&digest[..10]);
    // A ULID's time is 48 bits; Slack's times are far inside it.
    let ms = sent_at_ms.min((1 << 48) - 1);
    ulid::Ulid::from_parts(ms, u128::from_be_bytes(random)).to_string()
}

/// The origin a message carries: who wrote it on Slack, and when.
pub(crate) fn origin_of(m: &SourceMessage, export: &Export, emoji: &EmojiNames) -> MessageOrigin {
    let person = export.people.get(&m.author_id);
    let author_id = if pollis_app_manifest::origin::is_slack_user_id(&m.author_id) {
        m.author_id.clone()
    } else {
        "UNKNOWN".to_string()
    };
    let name = person
        .map(|p| clean_name(p.display_name()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Slack user".to_string());
    let username = person.map(|p| clean_name(&p.username)).filter(|u| !u.is_empty() && *u != name);
    let ts = |s: &str| pollis_import::slack::ts_ms(s).and_then(|ms| i64::try_from(ms).ok());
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
            (!name.trim().is_empty() && count > 0)
                .then_some(pollis_app_manifest::OriginReaction { name, count })
        })
        .collect();
    // The most chosen first; the origin carries a bounded few.
    reactions.sort_by_key(|r| std::cmp::Reverse(r.count));
    reactions.truncate(pollis_app_manifest::origin::MAX_ORIGIN_REACTIONS);
    MessageOrigin {
        source: "slack".to_string(),
        author_id,
        author_name: name,
        author_username: username,
        author_is_bot: person.is_some_and(|p| p.is_bot),
        message_id: m.id.clone(),
        sent_at: i64::try_from(m.sent_at_ms).unwrap_or(i64::MAX),
        edited_at: m.edited_at.as_deref().and_then(ts),
        reply_to: None,
        thread_parent: m.reply_to.clone().filter(|p| pollis_app_manifest::origin::is_slack_ts(p)),
        reactions,
    }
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

/// What `:name:` in Slack text becomes in Pollis.
#[derive(Debug, Default)]
pub(crate) struct EmojiNames {
    /// A custom emoji's Slack name → its group emoji token (`<:code:hash>`).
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

/// The message's text as posted: Slack's emoji as Pollis emoji, then a line
/// naming each file that could not be brought.
pub(crate) fn message_text(m: &SourceMessage, missing: &[MissingFile], emoji: &EmojiNames) -> String {
    let mut text = rename_emoji(&m.content, emoji);
    for f in missing {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("[file not imported: {}]", f.name));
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

/// Fetch a message's files: the attachments to send, the files left behind,
/// and the temporary copies to remove once the outbox holds its own.
async fn fetch_files(m: &SourceMessage) -> (Vec<OutgoingAttachment>, Vec<MissingFile>, Vec<PathBuf>) {
    let mut attachments = Vec::new();
    let mut missing = Vec::new();
    let mut staged = Vec::new();
    let mut total: u64 = 0;
    for a in &m.attachments {
        let miss = |reason| MissingFile {
            name: a.file_name.clone(),
            size_bytes: a.size_bytes,
            message_ts: m.id.clone(),
            reason,
        };
        let url = match &a.media {
            Media::Remote(u) if !u.is_empty() => u.clone(),
            _ => {
                missing.push(miss(MissingReason::NoLink));
                continue;
            }
        };
        if a.size_bytes > pollis_api::broker::R2_MEDIA_MAX_BYTES
            || total.saturating_add(a.size_bytes) > MAX_FILES_PER_MESSAGE
        {
            missing.push(miss(MissingReason::TooLarge));
            continue;
        }
        let Some(start) = slack_file_url(&url) else {
            missing.push(miss(MissingReason::NotSlack));
            continue;
        };
        match download(start, &a.id, &a.file_name).await {
            Ok((path, size)) => {
                total = total.saturating_add(size);
                let ext = std::path::Path::new(&a.file_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                attachments.push(OutgoingAttachment {
                    path: Some(path.to_string_lossy().into_owned()),
                    staged_id: None,
                    filename: a.file_name.clone(),
                    content_type: crate::commands::r2::content_type_for_ext(&ext).to_string(),
                    blurhash: None,
                    width: None,
                    height: None,
                    sensitive: false,
                    poster: None,
                });
                staged.push(path);
            }
            Err(Fetch::TooLarge) => missing.push(miss(MissingReason::TooLarge)),
            Err(Fetch::Failed) => missing.push(miss(MissingReason::LinkFailed)),
        }
    }
    (attachments, missing, staged)
}

/// An https URL on one of Slack's file hosts, or `None`. Only these are ever fetched:
/// an export is a file anyone could have edited, and its links must not reach anywhere else.
pub(crate) fn slack_file_url(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let slack = ["slack.com", "slack-edge.com", "slack-files.com"]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")));
    slack.then_some(url)
}

enum Fetch {
    TooLarge,
    Failed,
}

/// The flows harness runs without Slack: every file link fails, as an expired one does.
#[cfg(feature = "test-harness")]
pub mod test_hooks {
    pub static OFFLINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
}

/// Download one file to a temporary path, following redirects only within Slack's hosts.
async fn download(start: url::Url, file_id: &str, name: &str) -> std::result::Result<(PathBuf, u64), Fetch> {
    use tokio::io::AsyncWriteExt;
    #[cfg(feature = "test-harness")]
    if test_hooks::OFFLINE.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Fetch::Failed);
    }
    pollis_relay::tls::ensure_crypto_provider();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|_| Fetch::Failed)?;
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
                .and_then(|u| slack_file_url(u.as_str()))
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
    let dir = std::env::temp_dir().join("pollis-import").join("files");
    tokio::fs::create_dir_all(&dir).await.map_err(|_| Fetch::Failed)?;
    let mut h = Sha256::new();
    h.update(file_id.as_bytes());
    h.update(ulid::Ulid::new().to_string().as_bytes());
    let path = dir.join(hex::encode(&h.finalize()[..12]));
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

/// `Some(None)` = stored and delivered, `Some(Some(state))` = stored, not yet
/// delivered, `None` = not stored on this device.
async fn stored_state(state: &Arc<AppState>, id: &str) -> Result<Option<Option<String>>> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(crate::error::UserError::NotSignedIn))?;
    Ok(db
        .conn()
        .query_row("SELECT send_state FROM message WHERE id = ?1", rusqlite::params![id], |r| r.get(0))
        .optional()?)
}

async fn kv_get(state: &Arc<AppState>, key: &str) -> Result<Option<String>> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(crate::error::UserError::NotSignedIn))?;
    Ok(db
        .conn()
        .query_row("SELECT value FROM kv WHERE key = ?1", rusqlite::params![key], |r| r.get(0))
        .optional()?)
}

async fn kv_set(state: &Arc<AppState>, key: &str, value: &str) -> Result<()> {
    let guard = state.local_db.lock().await;
    let db = guard.as_ref().ok_or(Error::User(crate::error::UserError::NotSignedIn))?;
    db.conn().execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

/// The last export read, kept while the history import walks it batch by batch:
/// re-reading a large ZIP for every batch would cost more than the posts.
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
            pinned: false,
            attachments: Vec::new(),
            reactions: Vec::new(),
            mention_ids: Vec::new(),
            embed_count: 0,
            stickers: Vec::new(),
        }
    }

    #[test]
    fn a_message_id_is_stable_per_channel_and_sorts_at_its_slack_time() {
        let a = derived_message_id("G1", "C1", "1704704400.000200", 1_704_704_400_000);
        assert_eq!(a, derived_message_id("G1", "C1", "1704704400.000200", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("G1", "C2", "1704704400.000200", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("G2", "C1", "1704704400.000200", 1_704_704_400_000));
        assert_ne!(a, derived_message_id("G1", "C1", "1704704400.000201", 1_704_704_400_000));
        let parsed = ulid::Ulid::from_string(&a).expect("a ULID the outbox accepts");
        assert_eq!(parsed.timestamp_ms(), 1_704_704_400_000);
    }

    #[test]
    fn only_slack_file_hosts_over_https_are_fetched() {
        for ok in [
            "https://files.slack.com/files-pri/T0-F01/agenda.pdf",
            "https://files.slack.com/files-pri/T0-F01/download/agenda.pdf?t=xoxe-1",
            "https://a.slack-edge.com/x.png",
        ] {
            assert!(slack_file_url(ok).is_some(), "{ok}");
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
            assert!(slack_file_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_origin_names_the_slack_author_and_carries_reactions_and_thread() {
        let mut export = pollis_import::slack::read_export(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../pollis-import/tests/fixtures/northwind"),
        )
        .unwrap();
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
        m.reply_to = Some("1704708000.000300".into());
        m.edited_at = Some("1704711700.000000".into());
        m.reactions = (0..20)
            .map(|i| Reaction { emoji_id: None, emoji: format!("r{i}"), count: i })
            .collect();
        let o = origin_of(&m, &export, &EmojiNames::default());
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
        assert_eq!(origin_of(&m, &export, &EmojiNames::default()).validate(), Ok(()));
        m.author_id = "U0BAD".into();
        let o = origin_of(&m, &export, &EmojiNames::default());
        assert_eq!(o.validate(), Ok(()));
        assert_eq!(o.author_name, "badname");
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
        let missing =
            vec![MissingFile { name: "agenda.pdf".into(), size_bytes: 1, message_ts: m.id.clone(), reason: MissingReason::NoLink }];
        assert_eq!(
            message_text(&m, &missing, &codes),
            "logo <:party_parrot:abc> at 10:30 :ok: \u{1f389} \u{1f44d} ::\n[file not imported: agenda.pdf]"
        );
        m.content.clear();
        assert_eq!(message_text(&m, &missing, &codes), "[file not imported: agenda.pdf]");
        // Text or a file makes a message worth posting; neither does not.
        assert!(postable(&m));
        m.attachments.clear();
        assert!(!postable(&m));
    }
}
