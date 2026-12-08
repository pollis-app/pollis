//! Reading `result.json` one message at a time.
//!
//! The top-level object is walked with a serde visitor, and `messages` is
//! read element by element, so a JSON of hundreds of MB never becomes one
//! tree in memory: each message is a small `serde_json::Value`, turned into
//! the model and dropped. Media files are only ever stat'ed, never read.
//!
//! Every field is optional and read by name, and unknown fields are ignored,
//! so a newer or older Telegram Desktop's export still reads. A message that
//! can't be understood is counted and skipped, never a failed import.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use super::text;
use crate::model::{Attachment, Channel, ChannelKind, Community, Export, Media, Message, MessageKind, Person, Reaction, Source};

/// The General topic's channel id (a topic's own id is its `topic_created` message's id).
pub const GENERAL_ID: &str = "general";
const GENERAL_NAME: &str = "general";

/// Fields that may name a message's topic directly. The documented schema
/// has none; these are the names a later export might use. Without one, a
/// message's topic follows its reply chain (see [`Reader::topic_of`]).
const TOPIC_FIELDS: [&str; 4] = ["topic_id", "message_thread_id", "reply_to_top_message_id", "thread_id"];

/// Chat types that are not a group chat: never imported.
const NOT_GROUPS: [&str; 6] = ["personal_chat", "bot_chat", "saved_messages", "replies", "private_channel", "public_channel"];

struct Topic {
    root: i64,
    title: String,
}

/// What the walk has gathered so far.
pub(super) struct Reader {
    base: PathBuf,
    name: Option<String>,
    kind: Option<String>,
    id: Option<String>,
    /// A whole-account export (`chats.list`) rather than one chat's.
    account_export: bool,
    topics: Vec<Topic>,
    /// Message id → topic index (`None` = General).
    topic_of_msg: HashMap<i64, Option<usize>>,
    /// Message id → topic index for renames (`topic_edit`), applied at the end.
    renames: Vec<(Option<usize>, String)>,
    /// Every message in file order, with its topic.
    messages: Vec<(Option<usize>, Message)>,
    index: HashMap<i64, usize>,
    pins: Vec<i64>,
    people: BTreeMap<String, Person>,
    unreadable: u64,
    files_not_exported: u64,
    first_file_warning: Option<String>,
    unsafe_paths: u64,
}

impl Reader {
    pub(super) fn new(base: PathBuf) -> Self {
        Reader {
            base,
            name: None,
            kind: None,
            id: None,
            account_export: false,
            topics: Vec::new(),
            topic_of_msg: HashMap::new(),
            renames: Vec::new(),
            messages: Vec::new(),
            index: HashMap::new(),
            pins: Vec::new(),
            people: BTreeMap::new(),
            unreadable: 0,
            files_not_exported: 0,
            first_file_warning: None,
            unsafe_paths: 0,
        }
    }

    /// Walk a `result.json` stream.
    pub(super) fn read<R: std::io::Read>(&mut self, reader: R) -> serde_json::Result<()> {
        let mut de = serde_json::Deserializer::from_reader(reader);
        Top(self).deserialize(&mut de)?;
        de.end()
    }

    /// The model, once the whole file has been walked.
    pub(super) fn finish(mut self) -> std::io::Result<Export> {
        if self.account_export && self.messages.is_empty() {
            return Err(invalid(
                "this is a whole-account Telegram export; export the group itself (open the group, ⋮, Export chat history, JSON)",
            ));
        }
        let Some(kind) = self.kind.clone() else {
            return Err(invalid("not a Telegram chat export (result.json has no chat type)"));
        };
        if NOT_GROUPS.contains(&kind.as_str()) {
            return Err(invalid(&format!(
                "this Telegram export is a {} chat; only groups and supergroups can be imported",
                kind.replace('_', " ")
            )));
        }
        let mut warnings = Vec::new();
        if kind == "public_supergroup" {
            warnings.push(
                "Telegram exports only your own messages from a public group; other members' messages are not in this export."
                    .to_string(),
            );
        }
        if self.files_not_exported > 0 {
            warnings.push(format!(
                "{} file(s) are not in the export (Telegram wrote \"{}\" in their place): over the export's size limit or of an excluded type.",
                self.files_not_exported,
                self.first_file_warning.as_deref().unwrap_or_default()
            ));
        }
        if self.unsafe_paths > 0 {
            warnings.push(format!("{} file path(s) point outside the export folder and are ignored.", self.unsafe_paths));
        }
        if self.unreadable > 0 {
            warnings.push(format!("{} message(s) could not be read and are left out.", self.unreadable));
        }

        // Pins: a `pin_message` names a message earlier in the file.
        let mut pins_missing = 0;
        for target in std::mem::take(&mut self.pins) {
            match self.index.get(&target) {
                Some(&i) => self.messages[i].1.pinned = true,
                None => pins_missing += 1,
            }
        }
        if pins_missing > 0 {
            warnings.push(format!("{pins_missing} pin(s) name a message that is not in the export."));
        }

        let mut titles: Vec<String> = self.topics.iter().map(|t| t.title.clone()).collect();
        let mut general_name = GENERAL_NAME.to_string();
        for (topic, title) in std::mem::take(&mut self.renames) {
            match topic {
                Some(i) => titles[i] = title,
                None => general_name = title,
            }
        }

        // General first, then each topic in creation order.
        let mut channels: Vec<Channel> = Vec::with_capacity(self.topics.len() + 1);
        channels.push(channel(GENERAL_ID.to_string(), general_name, 0));
        for (i, (t, title)) in self.topics.iter().zip(titles).enumerate() {
            channels.push(channel(t.root.to_string(), title, i as i64 + 1));
        }
        for (topic, m) in self.messages {
            channels[topic.map_or(0, |i| i + 1)].messages.push(m);
        }
        for c in &mut channels {
            c.messages.sort_by(|a, b| a.sent_at_ms.cmp(&b.sent_at_ms).then_with(|| id_cmp(&a.id, &b.id)));
        }

        let id = self.id.unwrap_or_default();
        let name = self.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("Telegram group {id}"));
        Ok(Export {
            source: Source::TelegramExport,
            community: Community { id, name, icon: None },
            channels,
            categories: Vec::new(),
            people: self.people,
            emoji: BTreeMap::new(),
            roles: Vec::new(),
            owner_id: None,
            user_groups: Vec::new(),
            has_snapshot: false,
            warnings,
        })
    }

    /// The topic a message is in: a topic field when the export has one,
    /// else the topic of the message it replies to (in a group with Topics,
    /// Telegram threads each topic's messages under its `topic_created`
    /// message), else General.
    fn topic_of(&self, v: &Value, reply_to: Option<i64>) -> Option<usize> {
        for field in TOPIC_FIELDS {
            if let Some(root) = int(v.get(field)) {
                if let Some(i) = self.topics.iter().position(|t| t.root == root) {
                    return Some(i);
                }
            }
        }
        reply_to.and_then(|r| self.topic_of_msg.get(&r).copied().flatten())
    }

    fn push(&mut self, v: Value) {
        let Some(id) = int(v.get("id")) else {
            self.unreadable += 1;
            return;
        };
        let Some(secs) = int(v.get("date_unixtime")).filter(|s| *s >= 0) else {
            self.unreadable += 1;
            return;
        };
        let reply_to = int(v.get("reply_to_message_id"));
        let mut topic = self.topic_of(&v, reply_to);
        let is_service = str_of(&v, "type") == Some("service");

        let message = if is_service {
            let action = str_of(&v, "action").unwrap_or("unknown").to_string();
            match action.as_str() {
                "topic_created" => {
                    self.topics.push(Topic {
                        root: id,
                        title: str_of(&v, "title").unwrap_or_default().to_string(),
                    });
                    topic = Some(self.topics.len() - 1);
                }
                "topic_edit" => {
                    if let Some(title) = str_of(&v, "new_title").filter(|t| !t.trim().is_empty()) {
                        self.renames.push((topic, title.to_string()));
                    }
                }
                "pin_message" => {
                    if let Some(target) = int(v.get("message_id")) {
                        self.pins.push(target);
                    }
                }
                _ => {}
            }
            let author = self.author(&v, "actor", "actor_id");
            base_message(&v, id, secs, author, MessageKind::System(action), reply_to)
        } else {
            let author = self.author(&v, "from", "from_id");
            let mut m = base_message(&v, id, secs, author, MessageKind::Normal, reply_to);
            self.fill_content(&v, &mut m);
            m
        };
        self.topic_of_msg.insert(id, topic);
        self.index.insert(id, self.messages.len());
        self.messages.push((topic, message));
    }

    /// The author's id (digits of `user123`), recording them as a person.
    fn author(&mut self, v: &Value, name_field: &str, id_field: &str) -> String {
        let raw_id = match v.get(id_field) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let digits: String = raw_id.chars().filter(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return String::new();
        }
        let name = str_of(v, name_field).map(str::trim).filter(|n| !n.is_empty());
        let person = self.people.entry(digits.clone()).or_insert_with(|| Person {
            id: digits.clone(),
            username: String::new(),
            nickname: None,
            is_bot: false,
            avatar: None,
            role_ids: Vec::new(),
            listed_member: false,
            email: None,
            source_admin: false,
            deactivated: false,
        });
        // The newest name the export shows wins (names are as of each message).
        if let Some(name) = name {
            person.username = name.to_string();
        } else if person.username.is_empty() {
            person.username = format!("Telegram user {digits}");
        }
        digits
    }

    /// Text, summaries, files and stickers of an ordinary message.
    fn fill_content(&mut self, v: &Value, m: &mut Message) {
        let mut parts: Vec<String> = Vec::new();
        if let Some(from) = str_of(v, "forwarded_from").filter(|s| !s.trim().is_empty()) {
            parts.push(format!("Forwarded from {}", text::escape(from)));
        }
        let body = text::message_text(v);
        if !body.trim().is_empty() {
            parts.push(body);
        }
        parts.extend(text::summaries(v));
        if let Some(bot) = str_of(v, "via_bot").filter(|s| !s.trim().is_empty()) {
            parts.push(format!("via {bot}"));
        }

        let media_type = str_of(v, "media_type");
        let id = m.id.clone();
        let mut n = 0;
        if let Some(raw) = str_of(v, "photo") {
            let size = int(v.get("photo_file_size")).map(|s| s.max(0) as u64);
            if let Some(a) = self.attachment(&id, &mut n, raw, None, size, "photo") {
                m.attachments.push(a);
            }
        }
        if let Some(raw) = str_of(v, "file") {
            let size = int(v.get("file_size")).map(|s| s.max(0) as u64);
            let name = str_of(v, "file_name");
            if media_type == Some("sticker") {
                let emoji = str_of(v, "sticker_emoji").unwrap_or_default().to_string();
                // Only a still sticker (WebP, PNG) is an image; an animated one
                // (TGS, WebM) or one not exported is its emoji.
                match self.attachment(&id, &mut n, raw, name, size, "sticker") {
                    Some(a) if is_still_image(&a.media) => m.attachments.push(a),
                    _ if !emoji.is_empty() => parts.push(emoji.clone()),
                    _ => {}
                }
                m.stickers.push(emoji);
            } else if let Some(a) = self.attachment(&id, &mut n, raw, name, size, media_type.unwrap_or("file")) {
                m.attachments.push(a);
            }
        }
        if let Some(raw) = str_of(v, "contact_vcard") {
            if let Some(a) = self.attachment(&id, &mut n, raw, None, None, "contact") {
                m.attachments.push(a);
            }
        }
        m.content = parts.join("\n");
        m.reactions = reactions(v);
    }

    /// One file of a message. A path Telegram replaced with a warning, or
    /// one that would leave the export folder, is recorded as missing: a
    /// local path that does not exist, named so the report says what it was.
    fn attachment(
        &mut self,
        message_id: &str,
        n: &mut usize,
        raw: &str,
        file_name: Option<&str>,
        size: Option<u64>,
        kind: &str,
    ) -> Option<Attachment> {
        if raw.trim().is_empty() {
            return None;
        }
        *n += 1;
        let id = format!("{message_id}.{n}");
        let label = || {
            file_name
                .filter(|f| !f.trim().is_empty())
                .map(sanitize_name)
                .unwrap_or_else(|| format!("{kind} in message {message_id}"))
        };
        let media_path = if is_warning(raw) {
            self.files_not_exported += 1;
            if self.first_file_warning.is_none() {
                self.first_file_warning = Some(raw.trim().to_string());
            }
            None
        } else {
            match safe_relative(raw) {
                Some(rel) => Some(self.base.join(rel)),
                None => {
                    self.unsafe_paths += 1;
                    None
                }
            }
        };
        let Some(path) = media_path else {
            return Some(Attachment {
                id,
                file_name: label(),
                size_bytes: size.unwrap_or(0),
                media: Media::Local(self.base.join(NOT_EXPORTED_DIR).join(label())),
            });
        };
        let size_bytes = size.or_else(|| std::fs::metadata(&path).ok().map(|m| m.len())).unwrap_or(0);
        let file_name = file_name
            .filter(|f| !f.trim().is_empty())
            .map(sanitize_name)
            .or_else(|| path.file_name().map(|f| f.to_string_lossy().into_owned()))
            .unwrap_or_else(label);
        Some(Attachment { id, file_name, size_bytes, media: Media::Local(path) })
    }
}

/// A file Telegram left out is reported under this (never existing)
/// folder of the export, so the plan lists it as missing.
pub const NOT_EXPORTED_DIR: &str = "(not in export)";

fn channel(id: String, name: String, position: i64) -> Channel {
    Channel {
        id,
        name,
        kind: ChannelKind::Text,
        topic: None,
        category: None,
        parent_id: None,
        position: Some(position),
        overwrites: Vec::new(),
        private: false,
        archived: false,
        members: Vec::new(),
        messages: Vec::new(),
        file: None,
    }
}

fn base_message(v: &Value, id: i64, secs: i64, author_id: String, kind: MessageKind, reply_to: Option<i64>) -> Message {
    Message {
        id: id.to_string(),
        sent_at_ms: secs as u64 * 1000,
        timestamp: str_of(v, "date").unwrap_or_default().to_string(),
        // Unix seconds, as Telegram writes them.
        edited_at: int(v.get("edited_unixtime")).filter(|s| *s > 0).map(|s| s.to_string()),
        kind,
        author_id,
        content: String::new(),
        reply_to: reply_to.map(|r| r.to_string()),
        thread_root: None,
        pinned: false,
        attachments: Vec::new(),
        reactions: Vec::new(),
        mention_ids: Vec::new(),
        embed_count: 0,
        stickers: Vec::new(),
    }
}

/// `reactions` as later Telegram Desktop versions write it (not in the
/// documented schema): `[{ "type": "emoji", "emoji": "👍", "count": 2 }]`,
/// or `custom_emoji` with a `document_id`. Counted in the plan, not posted.
fn reactions(v: &Value) -> Vec<Reaction> {
    let Some(Value::Array(items)) = v.get("reactions") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|r| {
            let count = int(r.get("count")).filter(|c| *c > 0)? as u64;
            let custom = int(r.get("document_id")).map(|d| d.to_string());
            let emoji = str_of(r, "emoji").map(str::to_string).or_else(|| custom.clone())?;
            Some(Reaction { emoji_id: custom, emoji, count })
        })
        .collect()
}

/// Telegram writes a sentence in brackets where a file was not exported:
/// "(File not included. Change data exporting settings to download.)",
/// "(File exceeds maximum size. …)" and the like. Any bracketed value counts.
fn is_warning(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with('(') && t.ends_with(')')
}

/// A relative path that stays inside the export folder.
fn safe_relative(raw: &str) -> Option<PathBuf> {
    let p = Path::new(raw.trim());
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// A file name for display: no folders, no control characters.
fn sanitize_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

fn is_still_image(media: &Media) -> bool {
    match media {
        Media::Local(p) => {
            p.is_file()
                && p.extension().is_some_and(|e| {
                    let e = e.to_string_lossy().to_ascii_lowercase();
                    matches!(e.as_str(), "webp" | "png" | "jpg" | "jpeg")
                })
        }
        Media::Remote(_) | Media::InArchive { .. } => false,
    }
}

fn id_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// An integer Telegram may write as a number or a string of digits.
fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn invalid(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.to_string())
}

// --- The streaming walk ------------------------------------------------------------------------

struct Top<'a>(&'a mut Reader);

impl<'de> DeserializeSeed<'de> for Top<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Top<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a Telegram chat export object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "messages" => map.next_value_seed(Messages(&mut *self.0))?,
                "name" => self.0.name = map.next_value::<Value>()?.as_str().map(str::to_string),
                "type" => self.0.kind = map.next_value::<Value>()?.as_str().map(str::to_string),
                "id" => {
                    let v: Value = map.next_value()?;
                    self.0.id = int(Some(&v)).map(|i| i.unsigned_abs().to_string());
                }
                "chats" | "left_chats" | "personal_information" => {
                    self.0.account_export = true;
                    map.next_value::<IgnoredAny>()?;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

struct Messages<'a>(&'a mut Reader);

impl<'de> DeserializeSeed<'de> for Messages<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Messages<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list of messages")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(v) = seq.next_element::<Value>()? {
            if v.is_object() {
                self.0.push(v);
            } else {
                self.0.unreadable += 1;
            }
        }
        Ok(())
    }

    // Anything but a list (`null`, an object): no messages.
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_must_stay_inside_the_export() {
        assert_eq!(safe_relative("photos/a.jpg"), Some(PathBuf::from("photos/a.jpg")));
        assert_eq!(safe_relative("./files/b.pdf"), Some(PathBuf::from("files/b.pdf")));
        assert_eq!(safe_relative("../secret"), None);
        assert_eq!(safe_relative("/etc/passwd"), None);
        assert_eq!(safe_relative("files/../../x"), None);
    }

    #[test]
    fn warnings_are_bracketed_sentences() {
        assert!(is_warning("(File not included. Change data exporting settings to download.)"));
        assert!(is_warning(" (File exceeds maximum size. Change data exporting settings to download.) "));
        assert!(!is_warning("files/(1).pdf"));
    }
}
