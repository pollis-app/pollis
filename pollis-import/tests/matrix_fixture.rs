//! `tests/fixtures/matrix`: two Element room exports of one space, in the
//! event shapes Element's exporter writes (regenerate with
//! `tests/fixtures/gen_matrix.py`). "Tavern" is a `.json` export without
//! attachments; "Quests" is what the ZIP unpacks to, and is also read zipped,
//! under the folder prefix Element's ZIP has.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use pollis_import::matrix::{copy_archived, read_export, read_rooms};
use pollis_import::model::{Channel, ChannelKind, Export, Media, Message, MessageKind, UNDECRYPTABLE};
use pollis_import::plan::{plan, ImportOptions, Note};
use pollis_import::{report, SourceKind};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/matrix")
}

const TAVERN: &str = "Element - Tavern - Chat Export - 2026-11-30T10-00-00.000Z.json";
const QUESTS: &str = "Element - Quests - Chat Export - 2026-11-30T10-05-00.000Z";

fn space() -> Export {
    read_export(&fixtures()).expect("the fixture space")
}

fn room<'a>(e: &'a Export, name: &str) -> &'a Channel {
    e.channels.iter().find(|c| c.name == name && c.kind == ChannelKind::Text).unwrap_or_else(|| panic!("no room {name}"))
}

fn said<'a>(c: &'a Channel, text: &str) -> &'a Message {
    c.messages.iter().find(|m| m.content == text).unwrap_or_else(|| {
        let all: Vec<&str> = c.messages.iter().map(|m| m.content.as_str()).collect();
        panic!("nobody said {text:?} in {}: {all:?}", c.name)
    })
}

fn first_file(c: &Channel) -> &Message {
    c.messages.iter().find(|m| !m.attachments.is_empty()).expect("a message with a file")
}

/// The Quests folder as Element's ZIP holds it: everything under `<export name>/`.
fn zipped_quests(dir: &Path) -> PathBuf {
    let out = dir.join(format!("{QUESTS}.zip"));
    let mut zip = zip::ZipWriter::new(File::create(&out).unwrap());
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let root = fixtures().join(QUESTS);
    let mut files = vec![PathBuf::from("export.json")];
    for sub in ["images", "files", "stickers"] {
        for e in std::fs::read_dir(root.join(sub)).unwrap() {
            files.push(Path::new(sub).join(e.unwrap().file_name()));
        }
    }
    for rel in files {
        zip.start_file(format!("{QUESTS}/{}", rel.to_string_lossy()), opts).unwrap();
        zip.write_all(&std::fs::read(root.join(&rel)).unwrap()).unwrap();
    }
    // An entry trying to climb out is never read.
    zip.start_file("../images/evil.png", opts).unwrap();
    zip.write_all(b"nope").unwrap();
    zip.finish().unwrap();
    out
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pollis-matrix-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn several_room_exports_make_one_group_with_a_channel_each() {
    let e = space();
    assert_eq!(SourceKind::of(e.source), SourceKind::Matrix);
    assert_eq!(e.community.name, "matrix", "named after the folder holding the rooms");
    let rooms: Vec<&str> = e.channels.iter().filter(|c| c.kind == ChannelKind::Text).map(|c| c.name.as_str()).collect();
    assert_eq!(rooms, ["Quests", "Tavern"]);
    assert_eq!(room(&e, "Tavern").id, "!tavern:example.org");
    assert_eq!(room(&e, "Tavern").topic.as_deref(), Some("Where the party gathers"));
    assert!(room(&e, "Tavern").private, "invite-only on Matrix");
    assert!(!room(&e, "Quests").private, "no join rule in the export");
    assert!(e.warnings.is_empty(), "{:?}", e.warnings);

    // One room alone is named after the room.
    let one = read_export(&fixtures().join(TAVERN)).unwrap();
    assert_eq!(one.community.name, "Tavern");
    // Several given one by one, as the CLI passes them.
    let two = read_rooms(&[fixtures().join(TAVERN), fixtures().join(QUESTS)], Some("Our space".into())).unwrap();
    assert_eq!(two.community.name, "Our space");
    // The same room twice is read once.
    let dup = read_rooms(&[fixtures().join(TAVERN), fixtures().join(TAVERN)], None).unwrap();
    assert_eq!(dup.channels.iter().filter(|c| c.kind == ChannelKind::Text).count(), 1);
    assert!(dup.warnings.iter().any(|w| w.contains("same room")));
}

#[test]
fn people_come_from_member_events_and_bridged_users_are_their_own() {
    let e = space();
    let name = |id: &str| e.people.get(id).map(|p| p.display_name().to_string());
    assert_eq!(name("@ash:example.org").as_deref(), Some("Ash"));
    assert_eq!(name("@dax_telegram_42:t2bot.io").as_deref(), Some("Dax (Telegram)"));
    assert_eq!(e.people["@ash:example.org"].username, "@ash:example.org");
    assert!(e.people["@ash:example.org"].source_admin, "power level 100");
    assert!(!e.people["@bo:matrix.org"].source_admin, "power level 50");
}

#[test]
fn text_edits_replies_and_formatting_come_through() {
    let e = space();
    let t = room(&e, "Tavern");
    // Element writes the latest text; the bundled edit gives the time.
    let welcome = said(t, "Welcome to the **tavern**, friends");
    assert_eq!(welcome.edited_at.as_deref(), Some("2025-11-24T16:30:00.000Z"));
    assert!(welcome.pinned);
    // A reply: the fallback quote is gone and the mention reads as a name.
    let thanks = said(t, "Thanks @Ash!");
    assert_eq!(thanks.reply_to.as_deref(), Some(welcome.id.as_str()));
    assert_eq!(thanks.mention_ids, ["@ash:example.org"]);
    // A separate m.replace by the sender applies; one by someone else does not.
    let typo = said(t, "typo message");
    assert_eq!(typo.edited_at.as_deref(), Some("2025-11-24T16:16:00.000Z"));
    assert!(!t.messages.iter().any(|m| m.content.contains("hijacked") || m.content.contains("* typo")));
    said(t, "\\* Carol waves at everyone");
    said(t, "Poll: Next session?\n- Friday\n- Saturday");
    // Literal formatting characters stay literal.
    said(t, "2\\*3 = 6, snake_case and \\~tilde\\~");
}

#[test]
fn reactions_are_counts_and_redactions_and_undecryptable_events_are_skipped() {
    let e = space();
    let t = room(&e, "Tavern");
    let welcome = said(t, "Welcome to the **tavern**, friends");
    let counts: Vec<(&str, u64)> = welcome.reactions.iter().map(|r| (r.emoji.as_str(), r.count)).collect();
    assert_eq!(counts, [("👍", 2), ("🎉", 1)], "one 👍 per person; the removed 😂 is gone");
    // The redacted message is not there in any form.
    assert!(!t.messages.iter().any(|m| m.kind == MessageKind::Normal && m.author_id == "@bo:matrix.org" && m.content.is_empty()));
    let undecryptable = t.messages.iter().filter(|m| m.kind == MessageKind::System(UNDECRYPTABLE.into())).count();
    assert_eq!(undecryptable, 2, "m.room.encrypted and m.bad.encrypted");
}

#[test]
fn a_thread_is_its_own_channel_under_its_room() {
    let e = space();
    let t = room(&e, "Tavern");
    let root = said(t, "Who brings snacks?");
    let thread = e.channels.iter().find(|c| c.kind == ChannelKind::Thread).expect("a thread");
    assert_eq!(thread.id, root.id);
    assert_eq!(thread.parent_id.as_deref(), Some(t.id.as_str()));
    assert_eq!(thread.name, "Who brings snacks?");
    let texts: Vec<&str> = thread.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(texts, ["Me!", "Bring dice too"]);
    // The fallback reply to the root is not a reply; a real one is.
    assert_eq!(thread.messages[0].reply_to, None);
    assert_eq!(thread.messages[1].reply_to.as_deref(), Some(thread.messages[0].id.as_str()));
}

#[test]
fn attachments_are_matched_by_event_id_and_missing_ones_listed() {
    let e = space();
    let q = room(&e, "Quests");
    let files: Vec<(&str, bool)> = q
        .messages
        .iter()
        .flat_map(|m| &m.attachments)
        .map(|a| (a.file_name.as_str(), matches!(&a.media, Media::Local(p) if p.is_file())))
        .collect();
    assert_eq!(files, [("map.png", true), ("notes.pdf", true), ("huge-dungeon.png", false), ("a happy dragon", true)]);
    // A file's body is its caption when it has a separate file name.
    let notes = q.messages.iter().find(|m| m.attachments.first().is_some_and(|a| a.file_name == "notes.pdf")).unwrap();
    assert_eq!(notes.content, "Notes from *session 3*");
    // An image without a caption has no text.
    assert!(first_file(q).content.is_empty());
    said(q, "hello from **the bridge**\n\n- one\n- two\n\n```python\nprint(\"*hi*\")\n```");
    // Notices (m.notice) are still messages.
    said(q, "Carol left the quest board");
}

#[test]
fn a_zipped_export_reads_its_files_from_the_zip() {
    let dir = temp_dir("zip");
    let zip = zipped_quests(&dir);
    let e = read_export(&zip).expect("the zip");
    assert_eq!(e.community.name, "Quests");
    let q = room(&e, "Quests");
    let image = &first_file(q).attachments[0];
    let Media::InArchive { archive, entry } = &image.media else {
        panic!("not read from the zip: {:?}", image.media);
    };
    assert_eq!(archive, &zip);
    assert!(entry.starts_with(QUESTS) && entry.contains("/images/"), "{entry}");
    let mut bytes = Vec::new();
    let n = copy_archived(archive, entry, 1 << 20, &mut bytes).unwrap();
    assert_eq!(bytes, std::fs::read(fixtures().join(QUESTS).join("images").join(Path::new(entry).file_name().unwrap())).unwrap());
    assert_eq!(n as usize, bytes.len());
    // The limit is a refusal, not a truncation.
    assert!(copy_archived(archive, entry, 10, &mut Vec::new()).is_err());
    let p = plan(&e, &ImportOptions::default());
    assert_eq!(p.channels[0].history.media.local_present, 3);
    assert_eq!(p.channels[0].history.media.remote_names, ["huge-dungeon.png"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn not_an_export_is_an_error() {
    let dir = temp_dir("bad");
    std::fs::write(dir.join("notes.json"), "{\"hello\": 1").unwrap();
    assert!(read_export(&dir).is_err());
    assert!(read_export(&dir.join("notes.json")).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_plan_imports_history_and_reports_what_it_skips() {
    let p = plan(&space(), &ImportOptions::default());
    assert!(p.source.imports_history());
    assert_eq!(p.group.name, "matrix");
    let names: Vec<&str> = p.channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Quests", "Tavern"]);
    let tavern = &p.channels[1];
    assert_eq!(tavern.threads.len(), 1);
    assert_eq!(tavern.threads[0].root_message_id.as_deref(), Some(tavern.threads[0].source_id.as_str()));
    assert_eq!(p.totals.undecryptable, 2);
    assert!(p.notes.contains(&Note::Undecryptable { count: 2 }));
    assert!(p.notes.contains(&Note::FilesNotInExport { count: 1 }));
    assert!(p.notes.iter().any(|n| matches!(n, Note::HistoryImportable { .. })));
    assert!(!p.notes.iter().any(|n| matches!(n, Note::HistoryNotImported { .. } | Note::NoSnapshot)));
    assert!(p.people.iter().any(|x| x.username == "@ash:example.org" && x.admin));
    let text = report::render(&p);
    assert!(text.contains("files not in the export: huge-dungeon.png"), "{text}");
    assert!(text.contains("could not be decrypted"), "{text}");
}
