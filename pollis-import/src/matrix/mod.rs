//! Matrix as an import source (#2417), from Element's room export.
//!
//! In Element (web or desktop): Room info → Export chat → JSON, "From the
//! beginning", with "Include attachments". One room at a time, so a space of
//! rooms is several exports; each becomes one channel. What an export holds
//! (Element's `JSONExport.ts` / `Exporter.ts`):
//!
//! ```text
//! <name>.json                   no attachments: the export itself
//! <name>.zip → <name>/export.json        with attachments, plus
//!              <name>/images|videos|audio|files|stickers/<event id, non-alphanumerics stripped><.ext>
//! export.json { room_name, room_creator, topic, export_date, exported_by,
//!               messages: [ Matrix events as the exporting device saw them ] }
//! ```
//!
//! Events are plain Matrix events, decrypted by the exporting device where it
//! held the keys; one it could not decrypt stays `m.room.encrypted` (or comes
//! out as `m.bad.encrypted`) and is counted, never imported. Element writes
//! an edited message with its latest text already in `content`; a separate
//! `m.replace` event (other exporters) is applied here too. Once the export's
//! attachment size limit is reached, later files are left out of it: those
//! stay links ([`Media::Remote`]) and the plan lists them.
//!
//! The reader takes one export (`.json`, `.zip`, or the folder a ZIP unpacks
//! to) or a folder holding several, and makes one [`Export`] with a channel
//! per room. No Matrix SDK: `serde_json` and `zip`, already in the tree.

pub mod html;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::model::{
    Attachment, Channel, ChannelKind, Community, Export, Media, Message, MessageKind, Person, Reaction, Source,
    UNDECRYPTABLE,
};
use crate::snowflake::utc_iso;

/// Largest `export.json` read. A busy room's years of history is tens of MB.
pub const JSON_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// The longest text kept for one message, in characters.
pub const TEXT_MAX_CHARS: usize = 32_000;

/// The folders Element puts attachments in.
const MEDIA_DIRS: [&str; 5] = ["images", "videos", "audio", "files", "stickers"];

const EXPORT_JSON: &str = "export.json";

/// Read one room export (a `.json`, a `.zip`, or the folder a ZIP unpacks
/// to), or a folder of them. A room that cannot be read is a warning on the
/// export; an `Err` means no room could be read at all.
pub fn read_export(path: &Path) -> io::Result<Export> {
    if path.is_dir() && !path.join(EXPORT_JSON).is_file() {
        let mut rooms: Vec<PathBuf> = fs::read_dir(path)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let ext = p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
                (p.is_file() && matches!(ext.as_deref(), Some("json" | "zip"))) || p.join(EXPORT_JSON).is_file()
            })
            .collect();
        rooms.sort();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        return read_rooms(&rooms, name);
    }
    read_rooms(&[path.to_path_buf()], None)
}

/// Several room exports into one [`Export`], one channel per room, in the
/// order given. The group is named `name`, else after the room when there is
/// one, else "Matrix".
pub fn read_rooms(paths: &[PathBuf], name: Option<String>) -> io::Result<Export> {
    let mut channels = Vec::new();
    let mut people: BTreeMap<String, Person> = BTreeMap::new();
    let mut warnings = Vec::new();
    for path in paths {
        let label = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        let room = match RoomFile::open(path).and_then(|mut f| read_room(&mut f, channels.len() as i64)) {
            Ok(r) => r,
            Err(e) => {
                warnings.push(format!("{label}: not a Matrix room export ({e})"));
                continue;
            }
        };
        if channels.iter().any(|c: &Channel| c.id == room.channel.id) {
            warnings.push(format!("{label}: the same room as an earlier export; left out"));
            continue;
        }
        warnings.extend(room.warnings.into_iter().map(|w| format!("{label}: {w}")));
        for (id, p) in room.people {
            match people.get_mut(&id) {
                Some(have) => {
                    have.listed_member |= p.listed_member;
                    have.source_admin |= p.source_admin;
                    if have.nickname.is_none() {
                        have.nickname = p.nickname;
                    }
                }
                None => {
                    people.insert(id, p);
                }
            }
        }
        channels.push(room.channel);
        channels.extend(room.threads);
    }
    let rooms: Vec<&Channel> = channels.iter().filter(|c| c.kind == ChannelKind::Text).collect();
    if rooms.is_empty() {
        let why = warnings.first().cloned().unwrap_or_else(|| "no Matrix room export found".into());
        return Err(io::Error::new(io::ErrorKind::InvalidData, why));
    }
    let (id, room_name) = (rooms[0].id.clone(), rooms[0].name.clone());
    let name = match (name, rooms.len()) {
        (_, 1) => room_name,
        (Some(n), _) if !n.trim().is_empty() => n,
        _ => "Matrix".to_string(),
    };
    Ok(Export {
        source: Source::MatrixExport,
        community: Community { id, name, icon: None },
        channels,
        categories: Vec::new(),
        people,
        emoji: BTreeMap::new(),
        roles: Vec::new(),
        owner_id: None,
        user_groups: Vec::new(),
        has_snapshot: true,
        warnings,
    })
}

/// Copy one file out of a ZIP export (a [`Media::InArchive`]) into `out`, at
/// most `limit` bytes (more is an error, not a truncation). Returns the size.
pub fn copy_archived(archive: &Path, entry: &str, limit: u64, out: &mut dyn Write) -> io::Result<u64> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?).map_err(invalid)?;
    let file = zip.by_name(entry).map_err(invalid)?;
    let copied = io::copy(&mut file.take(limit + 1), out)?;
    if copied > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{entry} is larger than {limit} bytes")));
    }
    Ok(copied)
}

fn invalid(e: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

// --- One room's export, wherever it is ---------------------------------------------------------

enum RoomFile {
    /// A `.json` export (no attachments).
    Json(PathBuf),
    /// A folder holding `export.json` and the media folders (an unpacked ZIP).
    Dir(PathBuf),
    /// The ZIP as Element saves it; `root` is the entry prefix `export.json` sits under.
    Zip { path: PathBuf, zip: Box<zip::ZipArchive<File>>, root: String },
}

impl RoomFile {
    fn open(path: &Path) -> io::Result<RoomFile> {
        if path.is_dir() {
            return Ok(RoomFile::Dir(path.to_path_buf()));
        }
        let mut head = [0u8; 4];
        let n = File::open(path)?.read(&mut head)?;
        if n < 4 || &head != b"PK\x03\x04" {
            return Ok(RoomFile::Json(path.to_path_buf()));
        }
        let zip = zip::ZipArchive::new(File::open(path)?).map_err(invalid)?;
        // Element nests everything in one folder named after the export; root
        // it where export.json is.
        let root = zip
            .file_names()
            .filter_map(|n| {
                let n = n.ok()?;
                n.strip_suffix(EXPORT_JSON).filter(|p| p.is_empty() || p.ends_with('/')).map(str::to_string)
            })
            .min_by_key(String::len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no export.json in the ZIP"))?;
        Ok(RoomFile::Zip { path: path.to_path_buf(), zip: Box::new(zip), root })
    }

    fn read_json(&mut self) -> io::Result<Vec<u8>> {
        let reader: Box<dyn Read + '_> = match self {
            RoomFile::Json(p) => Box::new(File::open(p)?),
            RoomFile::Dir(d) => Box::new(File::open(d.join(EXPORT_JSON))?),
            RoomFile::Zip { zip, root, .. } => Box::new(zip.by_name(&format!("{root}{EXPORT_JSON}")).map_err(invalid)?),
        };
        let mut buf = Vec::new();
        reader.take(JSON_MAX_BYTES + 1).read_to_end(&mut buf)?;
        if buf.len() as u64 > JSON_MAX_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("larger than {JSON_MAX_BYTES} bytes")));
        }
        Ok(buf)
    }

    fn path(&self) -> &Path {
        match self {
            RoomFile::Json(p) | RoomFile::Dir(p) | RoomFile::Zip { path: p, .. } => p,
        }
    }

    /// Every attachment in the export: the event id as Element writes it
    /// (alphanumerics only) → where the file is and its size.
    fn media(&mut self) -> BTreeMap<String, (Media, u64)> {
        let mut out = BTreeMap::new();
        match self {
            RoomFile::Json(_) => {}
            RoomFile::Dir(d) => {
                for dir in MEDIA_DIRS {
                    let Ok(read) = fs::read_dir(d.join(dir)) else {
                        continue;
                    };
                    for e in read.flatten() {
                        let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                        let name = e.file_name().to_string_lossy().into_owned();
                        if e.path().is_file() {
                            out.entry(stem(&name)).or_insert((Media::Local(e.path()), size));
                        }
                    }
                }
            }
            RoomFile::Zip { path, zip, root } => {
                for i in 0..zip.len() {
                    let Ok(entry) = zip.by_index_raw(i) else {
                        continue;
                    };
                    // Never a name that climbs out (it is only looked up, but
                    // such an entry is not Element's).
                    if entry.is_dir() || entry.enclosed_name().is_none() {
                        continue;
                    }
                    let Ok(name) = entry.name().map(|n| n.into_owned()) else {
                        continue;
                    };
                    let Some(rel) = name.strip_prefix(root.as_str()) else {
                        continue;
                    };
                    let Some((dir, file)) = rel.split_once('/') else {
                        continue;
                    };
                    if !MEDIA_DIRS.contains(&dir) || file.contains('/') {
                        continue;
                    }
                    let media = Media::InArchive { archive: path.clone(), entry: name.clone() };
                    out.entry(stem(file)).or_insert((media, entry.size()));
                }
            }
        }
        out
    }
}

/// `abc123.png` and `abc123_(1).png` → `abc123`.
fn stem(file: &str) -> String {
    let base = file.split('.').next().unwrap_or(file);
    base.split("_(").next().unwrap_or(base).to_string()
}

/// An event id as Element names its file: alphanumerics only.
fn safe_id(event_id: &str) -> String {
    event_id.chars().filter(char::is_ascii_alphanumeric).collect()
}

// --- Wire shapes ---------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ExportFile {
    room_name: String,
    topic: String,
    messages: Vec<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Event {
    event_id: String,
    room_id: String,
    sender: String,
    origin_server_ts: u64,
    #[serde(rename = "type")]
    kind: String,
    content: Value,
    unsigned: Value,
    state_key: Option<String>,
    redacts: Option<String>,
}

impl Event {
    fn relates(&self) -> &Value {
        &self.content["m.relates_to"]
    }

    fn rel_type(&self) -> Option<&str> {
        self.relates()["rel_type"].as_str()
    }

    fn is_redacted(&self) -> bool {
        !self.unsigned["redacted_because"].is_null()
    }
}

fn str_of(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

// --- One room ------------------------------------------------------------------------------------

struct Room {
    channel: Channel,
    threads: Vec<Channel>,
    people: BTreeMap<String, Person>,
    warnings: Vec<String>,
}

/// One edit (`m.replace`): the newest by the original's sender wins.
struct Edit {
    at_ms: u64,
    content: Value,
}

fn read_room(file: &mut RoomFile, position: i64) -> io::Result<Room> {
    let bytes = file.read_json()?;
    let export: ExportFile = serde_json::from_slice(&bytes).map_err(invalid)?;
    let media = file.media();
    let mut warnings = Vec::new();

    let mut events: Vec<Event> = Vec::with_capacity(export.messages.len());
    let mut unreadable = 0usize;
    for raw in export.messages {
        match serde_json::from_value::<Event>(raw) {
            Ok(e) if !e.event_id.is_empty() && !e.sender.is_empty() && !e.kind.is_empty() => events.push(e),
            _ => unreadable += 1,
        }
    }
    if unreadable > 0 {
        warnings.push(format!("{unreadable} event(s) without an id, sender or type were left out"));
    }
    // Element writes them oldest first; keep that, and put any stragglers in place.
    events.sort_by_key(|e| e.origin_server_ts);
    let room_id = events.iter().map(|e| e.room_id.clone()).find(|r| !r.is_empty());
    let room_id = room_id.unwrap_or_else(|| {
        let stem = file.path().file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        format!("!{}", safe_id(&stem))
    });

    // State and relations first: who is who, what was removed, edited, reacted to, pinned.
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    let mut membership: BTreeMap<String, String> = BTreeMap::new();
    let mut admins: BTreeSet<String> = BTreeSet::new();
    let mut redacted: BTreeSet<String> = BTreeSet::new();
    let mut pinned: BTreeSet<String> = BTreeSet::new();
    let mut private = false;
    for e in &events {
        match e.kind.as_str() {
            "m.room.redaction" => {
                if let Some(target) = e.redacts.clone().or_else(|| str_of(&e.content["redacts"]).map(str::to_string)) {
                    redacted.insert(target);
                }
            }
            "m.room.member" => {
                let who = e.state_key.clone().unwrap_or_else(|| e.sender.clone());
                if let Some(name) = str_of(&e.content["displayname"]) {
                    names.insert(who.clone(), name.trim().to_string());
                }
                if let Some(m) = str_of(&e.content["membership"]) {
                    membership.insert(who, m.to_string());
                }
            }
            "m.room.power_levels" => {
                admins.clear();
                if let Some(users) = e.content["users"].as_object() {
                    admins.extend(users.iter().filter(|(_, l)| l.as_i64().is_some_and(|l| l >= 100)).map(|(u, _)| u.clone()));
                }
            }
            "m.room.pinned_events" => {
                pinned = e.content["pinned"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
            }
            "m.room.join_rules" => private = str_of(&e.content["join_rule"]).is_some_and(|r| r != "public"),
            _ => {}
        }
    }
    let mut edits: BTreeMap<String, Edit> = BTreeMap::new();
    let senders: BTreeMap<&str, &str> = events.iter().map(|e| (e.event_id.as_str(), e.sender.as_str())).collect();
    // target → key → who reacted (one each).
    let mut reacted: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for e in &events {
        if redacted.contains(&e.event_id) || e.is_redacted() {
            continue;
        }
        let Some(target) = str_of(&e.relates()["event_id"]).map(str::to_string) else {
            continue;
        };
        match (e.kind.as_str(), e.rel_type()) {
            ("m.reaction", Some("m.annotation")) => {
                if let Some(key) = str_of(&e.relates()["key"]) {
                    reacted.entry(target).or_default().entry(key.to_string()).or_default().insert(e.sender.clone());
                }
            }
            (_, Some("m.replace")) => {
                // Only the original's sender may edit it.
                if senders.get(target.as_str()) != Some(&e.sender.as_str()) {
                    continue;
                }
                let content = e.content["m.new_content"].clone();
                if !content.is_object() {
                    continue;
                }
                let newer = edits.get(&target).is_none_or(|have| e.origin_server_ts >= have.at_ms);
                if newer {
                    edits.insert(target, Edit { at_ms: e.origin_server_ts, content });
                }
            }
            _ => {}
        }
    }

    let room_name = Some(export.room_name.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| room_id.clone());
    let mut room_messages: Vec<Message> = Vec::new();
    let mut threads: BTreeMap<String, Vec<Message>> = BTreeMap::new();
    for e in &events {
        let removed = redacted.contains(&e.event_id) || e.is_redacted();
        let message = match e.kind.as_str() {
            // Relations and removals were applied above; a redacted message is skipped.
            "m.room.redaction" | "m.reaction" => continue,
            _ if removed => continue,
            _ if e.rel_type() == Some("m.replace") => continue,
            "m.room.encrypted" => system(e, UNDECRYPTABLE),
            "m.room.message" | "m.sticker" | "m.poll.start" | "org.matrix.msc3381.poll.start" => {
                let edit = edits.get(&e.event_id);
                let content = edit.map_or(&e.content, |ed| &ed.content);
                if e.content["msgtype"] == "m.bad.encrypted" || content["msgtype"] == "m.bad.encrypted" {
                    system(e, UNDECRYPTABLE)
                } else {
                    match message(e, content, edit, &names, &media) {
                        Some(m) => m,
                        None => continue,
                    }
                }
            }
            // Membership, names, topics, calls, widgets and every other notice:
            // counted as notices, never imported.
            other => system(e, other),
        };
        let mut message = message;
        message.pinned = pinned.contains(&e.event_id);
        message.reactions = reactions(e, reacted.get(&e.event_id));
        let thread = (e.rel_type() == Some("m.thread")).then(|| str_of(&e.relates()["event_id"])).flatten();
        match thread {
            Some(root) if message.kind == MessageKind::Normal => threads.entry(root.to_string()).or_default().push(message),
            _ => room_messages.push(message),
        }
    }

    // People: everyone who wrote, and everyone the room lists as joined.
    let mut people: BTreeMap<String, Person> = BTreeMap::new();
    let writers = room_messages.iter().chain(threads.values().flatten()).map(|m| m.author_id.clone());
    let joined = membership.iter().filter(|(_, m)| *m == "join").map(|(u, _)| u.clone());
    for id in writers.chain(joined) {
        if people.contains_key(&id) || !id.starts_with('@') {
            continue;
        }
        let nickname = names.get(&id).filter(|n| !n.is_empty() && **n != id).cloned();
        people.insert(
            id.clone(),
            Person {
                username: id.clone(),
                nickname,
                is_bot: false,
                avatar: None,
                role_ids: Vec::new(),
                listed_member: membership.get(&id).is_some_and(|m| m == "join"),
                email: None,
                source_admin: admins.contains(&id),
                deactivated: false,
                id,
            },
        );
    }

    let roots: BTreeMap<&str, &Message> = room_messages.iter().map(|m| (m.id.as_str(), m)).collect();
    let thread_channels: Vec<Channel> = threads
        .into_iter()
        .map(|(root, messages)| {
            let title: String = roots
                .get(root.as_str())
                .map(|m| m.content.lines().next().unwrap_or_default().replace('\\', ""))
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.chars().take(40).collect())
                .unwrap_or_else(|| "Thread".to_string());
            Channel {
                id: root,
                name: title,
                kind: ChannelKind::Thread,
                topic: None,
                category: None,
                parent_id: Some(room_id.clone()),
                position: None,
                overwrites: Vec::new(),
                private: false,
                archived: false,
                members: Vec::new(),
                messages,
                file: None,
            }
        })
        .collect();

    let members: Vec<String> = membership.iter().filter(|(_, m)| *m == "join").map(|(u, _)| u.clone()).collect();
    let topic = Some(export.topic.trim().to_string()).filter(|t| !t.is_empty());
    Ok(Room {
        channel: Channel {
            id: room_id,
            name: room_name,
            kind: ChannelKind::Text,
            topic,
            category: None,
            parent_id: None,
            position: Some(position),
            overwrites: Vec::new(),
            private,
            archived: false,
            members,
            messages: room_messages,
            file: Some(file.path().to_path_buf()),
        },
        threads: thread_channels,
        people,
        warnings,
    })
}

fn base(e: &Event, kind: MessageKind) -> Message {
    Message {
        id: e.event_id.clone(),
        sent_at_ms: e.origin_server_ts,
        timestamp: utc_iso(e.origin_server_ts),
        edited_at: None,
        kind,
        author_id: e.sender.clone(),
        content: String::new(),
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

fn system(e: &Event, kind: &str) -> Message {
    base(e, MessageKind::System(kind.to_string()))
}

/// What someone wrote, or `None` for an event with nothing to show.
fn message(
    e: &Event,
    content: &Value,
    edit: Option<&Edit>,
    names: &BTreeMap<String, String>,
    media: &BTreeMap<String, (Media, u64)>,
) -> Option<Message> {
    let msgtype = content["msgtype"].as_str().unwrap_or_default();
    if msgtype.starts_with("m.key.verification") {
        return Some(system(e, msgtype));
    }
    let mut m = base(e, MessageKind::Normal);
    let reply = e.relates()["m.in_reply_to"]["event_id"].as_str().filter(|s| !s.is_empty());
    // In a thread, `m.in_reply_to` is only a fallback for older clients unless said otherwise.
    let falling_back = e.rel_type() == Some("m.thread") && e.relates()["is_falling_back"].as_bool().unwrap_or(false);
    m.reply_to = reply.filter(|_| !falling_back).map(str::to_string);
    m.edited_at = edit
        .map(|ed| ed.at_ms)
        .or_else(|| e.unsigned["m.relations"]["m.replace"]["origin_server_ts"].as_u64())
        .map(utc_iso);
    m.mention_ids = content["m.mentions"]["user_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();

    let people = html::Names { people: names };
    let text = || -> String {
        let formatted = content["format"] == "org.matrix.custom.html";
        match str_of(&content["formatted_body"]) {
            Some(h) if formatted => html::to_markdown(h, &people),
            _ => {
                let body = content["body"].as_str().unwrap_or_default();
                let body = if reply.is_some() { strip_reply_fallback(body) } else { body };
                html::escape_lines(body)
            }
        }
    };

    let is_file = e.kind == "m.sticker" || matches!(msgtype, "m.image" | "m.file" | "m.audio" | "m.video");
    if e.kind.ends_with("poll.start") {
        m.content = poll(content)?;
    } else if is_file {
        let body = content["body"].as_str().unwrap_or_default().trim();
        let filename = str_of(&content["filename"]).map(str::trim);
        let file_name = filename.or(Some(body).filter(|b| !b.is_empty())).unwrap_or("file").to_string();
        // With a separate `filename`, `body` is a caption.
        if filename.is_some_and(|f| f != body) && !body.is_empty() && e.kind != "m.sticker" {
            m.content = text();
        }
        let declared = content["info"]["size"].as_u64();
        let (where_, size) = match media.get(&safe_id(&e.event_id)) {
            Some((at, size)) => (at.clone(), declared.unwrap_or(*size).max(*size)),
            None => {
                let url = str_of(&content["url"]).or_else(|| str_of(&content["file"]["url"])).unwrap_or_default();
                (Media::Remote(url.to_string()), declared.unwrap_or(0))
            }
        };
        m.attachments.push(Attachment { id: e.event_id.clone(), file_name, size_bytes: size, media: where_ });
    } else if msgtype == "m.location" {
        let body = html::escape_lines(content["body"].as_str().unwrap_or_default().trim());
        let geo = content["geo_uri"].as_str().unwrap_or_default();
        m.content = if geo.is_empty() { body } else { format!("{body} ({geo})") };
    } else {
        m.content = text();
        if msgtype == "m.emote" {
            let who = names.get(&e.sender).map_or(e.sender.as_str(), String::as_str);
            m.content = format!("\\* {} {}", html::escape(who), m.content);
        }
    }
    if m.content.chars().count() > TEXT_MAX_CHARS {
        m.content = m.content.chars().take(TEXT_MAX_CHARS).collect::<String>() + "…";
    }
    if m.content.trim().is_empty() && m.attachments.is_empty() {
        return None;
    }
    Some(m)
}

/// A reply's plain body begins with the quoted original (`> <@a:b> text`
/// lines, then a blank line): the reply link replaces it.
fn strip_reply_fallback(body: &str) -> &str {
    if !body.starts_with("> ") {
        return body;
    }
    let mut rest = body;
    while let Some(line_end) = rest.find('\n') {
        if !rest.starts_with('>') {
            break;
        }
        rest = &rest[line_end + 1..];
    }
    if rest.starts_with('>') {
        return body;
    }
    rest.trim_start_matches('\n')
}

/// A poll as text: its question and answers (votes are not exported in a usable form).
fn poll(content: &Value) -> Option<String> {
    let start = if content["org.matrix.msc3381.poll.start"].is_object() {
        &content["org.matrix.msc3381.poll.start"]
    } else {
        &content["m.poll.start"]
    };
    let text_of = |v: &Value| -> Option<String> {
        str_of(&v["body"])
            .or_else(|| str_of(&v["org.matrix.msc1767.text"]))
            .or_else(|| str_of(&v["m.text"]))
            .or_else(|| v["m.text"].as_array().and_then(|a| a.first()).and_then(|t| str_of(&t["body"])))
            .map(str::to_string)
    };
    let question = text_of(&start["question"]).or_else(|| text_of(content))?;
    let mut out = format!("Poll: {}", html::escape(question.trim()));
    for a in start["answers"].as_array().into_iter().flatten() {
        if let Some(t) = text_of(a) {
            out.push_str(&format!("\n- {}", html::escape(t.trim())));
        }
    }
    Some(out)
}

/// Read-only counts: from `m.reaction` events in the export, or the server's
/// bundled aggregation where the export carries one; the larger count wins.
fn reactions(e: &Event, seen: Option<&BTreeMap<String, BTreeSet<String>>>) -> Vec<Reaction> {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for (key, who) in seen.into_iter().flatten() {
        counts.insert(key.clone(), who.len() as u64);
    }
    for r in e.unsigned["m.relations"]["m.annotation"]["chunk"].as_array().into_iter().flatten() {
        if let (Some(key), Some(n)) = (str_of(&r["key"]), r["count"].as_u64()) {
            let c = counts.entry(key.to_string()).or_default();
            *c = (*c).max(n);
        }
    }
    let mut out: Vec<Reaction> = counts
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(emoji, count)| Reaction { emoji_id: None, emoji, count })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.emoji.cmp(&b.emoji)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_names_files_by_the_bare_event_id() {
        assert_eq!(safe_id("$Rqnc-F-dvnEYJTyHq_iKxU2bZ1CI92-kuZq3a5lr5Zg"), "RqncFdvnEYJTyHqiKxU2bZ1CI92kuZq3a5lr5Zg");
        assert_eq!(stem("RqncF.png"), "RqncF");
        assert_eq!(stem("RqncF_(1).png"), "RqncF");
    }

    #[test]
    fn a_reply_fallback_is_dropped() {
        assert_eq!(strip_reply_fallback("> <@a:b> original\n> more\n\nmy reply"), "my reply");
        assert_eq!(strip_reply_fallback("> just a quote"), "> just a quote");
        assert_eq!(strip_reply_fallback("plain"), "plain");
    }
}
